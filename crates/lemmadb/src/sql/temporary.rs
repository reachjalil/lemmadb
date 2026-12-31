//! Session-local tables. A transaction and each savepoint keep the previous map.
//! The first write copies only the map and the changed table's row references.

use super::ast::{CreateTable, Name, OnCommit, Statement};
use super::catalog::{SCHEMA_NAME, Table};
use super::define::exists;
use super::run::{Row, Work};
use crate::{Answer, Error};
use lemmadb_core::lemma_row::copy_row;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct Temporary(Arc<HashMap<String, Local>>);

#[derive(Clone)]
struct Local {
    table: Arc<Table>,
    rows: Arc<BTreeMap<u64, Arc<Row>>>,
    next: u64,
    action: OnCommit,
}

impl Table {
    pub(super) fn local_error(&self, mut error: Error) -> Error {
        if self.temporary()
            && let Some(names) = &mut error.names
        {
            names.schema = "pg_temp";
        }
        error
    }

    pub(super) fn temporary(&self) -> bool {
        self.number == usize::MAX
    }
}

impl Temporary {
    pub fn commit(&mut self) {
        if self.0.values().all(|t| t.action == OnCommit::Preserve) {
            return;
        }
        Arc::make_mut(&mut self.0).retain(|_, local| {
            if local.action == OnCommit::Delete {
                local.rows = Arc::default();
            }
            local.action != OnCommit::Drop
        });
    }

    fn index_table(&self, name: &Name) -> Option<Arc<Table>> {
        if name.schema.is_some() {
            return None;
        }
        self.tables().find(|t| t.indexes.iter().any(|i| i.name == name.text))
    }

    pub fn taken(&self, name: &str) -> bool {
        self.0.contains_key(name) || self.tables().any(|t| t.indexes.iter().any(|i| i.name == name))
    }

    pub fn owns(&self, who: &str, statement: &Statement) -> bool {
        let owned = |table: Arc<Table>| table.temp_owner.as_deref() == Some(who);
        match statement {
            Statement::CreateTemp(..) => true,
            Statement::CreateIndex(index) => self.find(&index.table).is_some_and(owned),
            Statement::Drop(drop) if drop.what == "table" => drop.names.iter().all(|n| self.find(n).is_some_and(owned)),
            Statement::Drop(drop) if drop.what == "index" => {
                drop.names.iter().all(|n| self.index_table(n).is_some_and(owned))
            }
            _ => false,
        }
    }

    pub fn replace(&mut self, mut table: Table) {
        for (at, index) in table.indexes.iter_mut().enumerate() {
            index.number = at;
        }
        let local = Arc::make_mut(&mut self.0).get_mut(&table.name).expect("bound temporary table");
        local.table = Arc::new(table);
    }

    pub fn drop_index(&mut self, name: &Name) -> Result<bool, Error> {
        let Some(table) = self.index_table(name) else { return Ok(false) };
        if let Some(key) = table.indexes.iter().find(|i| i.name == name.text && i.is_key) {
            return Err(Error::new(
                "2BP01",
                format!(
                    "cannot drop index {} because constraint {} on table {} requires it",
                    key.name, key.name, table.name
                ),
            )
            .hint(format!("You can drop constraint {} on table {} instead.", key.name, table.name)));
        }
        let mut table = (*table).clone();
        table.indexes.retain(|i| i.name != name.text);
        self.replace(table);
        Ok(true)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn find(&self, name: &Name) -> Option<Arc<Table>> {
        if name.schema.is_some() && !name.is_in("pg_temp") {
            return None;
        }
        self.0.get(&name.text).map(|local| local.table.clone())
    }

    pub(super) fn tables(&self) -> impl Iterator<Item = Arc<Table>> + '_ {
        self.0.values().map(|local| local.table.clone())
    }

    pub fn rows(&self, name: &str) -> impl Iterator<Item = (u64, Row)> + '_ {
        self.0[name].rows.iter().map(|(&id, row)| (id, copy_row(row)))
    }

    pub fn borrowed(&self, name: &str) -> impl Iterator<Item = (u64, &Row)> {
        self.0[name].rows.iter().map(|(&id, row)| (id, row.as_ref()))
    }

    pub fn change(&mut self, name: &str, id: Option<u64>, value: Option<&Row>) -> u64 {
        let local = Arc::make_mut(&mut self.0).get_mut(name).expect("bound temporary table");
        let id = id.unwrap_or_else(|| {
            local.next += 1;
            local.next
        });
        let rows = Arc::make_mut(&mut local.rows);
        if let Some(row) = value {
            rows.insert(id, Arc::new(copy_row(row)));
        } else {
            rows.remove(&id);
        }
        id
    }

    pub fn remove(&mut self, names: &[Name], truncate: bool) -> Result<bool, Error> {
        if !names.iter().any(|name| self.find(name).is_some()) {
            return Ok(false);
        }
        if names.iter().any(|name| self.find(name).is_none()) {
            return Err(Error::unsupported("mixing temporary and permanent tables in DROP or TRUNCATE"));
        }
        let tables = Arc::make_mut(&mut self.0);
        for name in names {
            if truncate {
                if let Some(local) = tables.get_mut(&name.text) {
                    local.rows = Arc::default();
                }
            } else {
                tables.remove(&name.text);
            }
        }
        Ok(true)
    }
}

impl Work<'_> {
    pub(super) fn check_temp_target(&self, statement: &Statement) -> Result<(), Error> {
        if self.known.temporary.is_empty() {
            return Ok(());
        }
        let local = |name: &Name| self.known.temporary.find(name).is_some();
        let unsupported = match statement {
            Statement::TableGrant(tables, ..) => tables.iter().any(local),
            Statement::Reindex(name) if self.known.temporary.index_table(name).is_some() => true,
            Statement::AlterTable(alter) => local(&alter.name),
            Statement::Trigger(name, ..)
            | Statement::ChangeTrigger(name, ..)
            | Statement::Reindex(name)
            | Statement::Refresh(name) => local(name),
            Statement::Drop(drop) if drop.what != "table" => drop.names.iter().any(local),
            _ => false,
        };
        if unsupported {
            return Err(Error::unsupported("this operation on a temporary table"));
        }
        Ok(())
    }

    pub(super) fn create_temp(&mut self, create: &CreateTable, action: OnCommit) -> Result<Answer, Error> {
        let name = &create.name;
        if name.schema.is_some() {
            return Err(Error::new("42P16", "cannot create temporary relation in non-temporary schema"));
        }
        if self.known.temporary.taken(&name.text) {
            if !create.if_not_exists {
                return Err(exists(&name.text));
            }
            self.skipped(exists(&name.text));
            return self.tagged("CREATE TABLE");
        }
        if name.text == SCHEMA_NAME || super::system::system(name).is_some() {
            return Err(Error::unsupported("a temporary table with a catalog name"));
        }
        if create.range.is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        if create.keys.iter().any(|k| k.exclusion)
            || !create.foreign.is_empty()
            || create.columns.iter().any(|c| c.identity.is_some() || c.domain.is_some() || c.generated.is_some())
        {
            return Err(Error::unsupported(
                "exclusions, foreign keys, domains, identity or generated columns on temporary tables",
            ));
        }
        let mut table = self.checked(create, true)?;
        table.temp_owner = self.context.settings.borrow().selected_role().map(str::to_owned);
        for (at, index) in table.indexes.iter_mut().enumerate() {
            index.number = at;
        }
        let local = Local { table: Arc::new(table), rows: Arc::default(), next: 0, action };
        Arc::make_mut(&mut self.known.temporary.0).insert(name.text.clone(), local);
        self.tagged("CREATE TABLE")
    }
}
