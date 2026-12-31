//! Session-local tables and views. A transaction and each savepoint keep the previous map.
//! The first write copies only the map and the changed table's row references.

use super::ast::{Action, AlterTable, CreateTable, From, Name, OnCommit, Part, Statement};
use super::catalog::{SCHEMA_NAME, Table};
use super::define::{exists, is_not};
use super::run::{Row, Work};
use crate::{Answer, Error};
use lemmadb_core::lemma_row::copy_row;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Default)]
pub(super) struct Temporary(Arc<HashMap<String, Local>>);

#[derive(Clone)]
struct Local {
    table: Arc<Table>,
    rows: Arc<BTreeMap<u64, Arc<Row>>>,
    // NOT VALID only exempts unchanged references on previously committed rows.
    committed: Arc<BTreeMap<u64, Arc<Row>>>,
    next: u64,
    action: OnCommit,
    order: u64,
}

impl Table {
    pub(super) fn local_error(&self, mut error: Error) -> Error {
        if self.temporary()
            && let Some(names) = &mut error.names
        {
            names.schema = "pg_temp".into();
        }
        error
    }

    pub(super) fn temporary(&self) -> bool {
        self.number == usize::MAX
    }
}

impl Temporary {
    pub fn committed(&self, name: &str, id: u64) -> bool {
        let local = &self.0[name];
        local.rows.get(&id).zip(local.committed.get(&id)).is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    }

    pub fn commit(&mut self) {
        if self.0.values().all(|t| t.action == OnCommit::Preserve && Arc::ptr_eq(&t.committed, &t.rows)) {
            return;
        }
        let dropped: Vec<_> =
            self.0.iter().filter(|(_, t)| t.action == OnCommit::Drop).map(|(n, _)| n.clone()).collect();
        if !dropped.is_empty() {
            let mut all = dropped;
            all.extend(self.dependent_views(&all).into_iter().map(|(name, _)| name));
            self.drop_tables(&all);
        }
        for local in Arc::make_mut(&mut self.0).values_mut() {
            if local.action == OnCommit::Delete {
                local.rows = Arc::default();
            }
            local.committed = local.rows.clone();
        }
    }

    fn index_table(&self, name: &Name) -> Option<Arc<Table>> {
        if name.schema.is_some() && !name.is_in("pg_temp") {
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
            Statement::AlterTable(alter) => self.find(&alter.name).is_some_and(owned),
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

    pub fn get(&self, name: &str, id: u64) -> Option<Row> {
        self.0.get(name)?.rows.get(&id).map(|row| copy_row(row))
    }

    pub(super) fn references<'a>(&'a self, parent: &'a str) -> impl Iterator<Item = Arc<Table>> + 'a {
        self.tables().filter(move |table| table.foreign.iter().any(|k| k.parent.text == parent))
    }

    pub(super) fn insert(&mut self, table: Table, action: OnCommit) {
        let order = self.0.values().map(|local| local.order).max().unwrap_or(0) + 1;
        let local =
            Local { table: Arc::new(table), rows: Arc::default(), committed: Arc::default(), next: 0, action, order };
        Arc::make_mut(&mut self.0).insert(local.table.name.clone(), local);
    }

    /// Walk only qualified references. A WITH query can have the same name as a table.
    fn dependent_views(&self, roots: &[String]) -> Vec<(String, String)> {
        let mut readers: HashMap<String, Vec<&str>> = HashMap::new();
        let mut views: Vec<_> = self.0.values().filter(|local| local.table.view.is_some()).collect();
        views.sort_by_key(|it| it.order);
        for local in views {
            if let Some(mut view) = local.table.view.clone() {
                view.each(&mut |part| {
                    if let Part::Source(source) = part
                        && let From::Table(name) = &source.from
                        && name.is_in("pg_temp")
                    {
                        readers.entry(name.text.clone()).or_default().push(&local.table.name);
                    }
                });
            }
        }
        // PostgreSQL visits newer dependencies first and reports removals in reverse order.
        let mut seen: HashSet<_> = roots.iter().map(String::as_str).collect();
        let mut todo: Vec<_> = roots.iter().map(|root| (root.as_str(), None, false)).collect();
        let mut lost = Vec::new();
        while let Some((name, parent, leaving)) = todo.pop() {
            if leaving {
                if let Some(parent) = parent {
                    lost.push((name.to_owned(), String::from(parent)));
                }
            } else if parent.is_none() || seen.insert(name) {
                todo.push((name, parent, true));
                if let Some(children) = readers.remove(name) {
                    todo.extend(children.into_iter().map(|child| (child, Some(name), false)));
                }
            }
        }
        lost.reverse();
        lost
    }

    fn rename_view(&mut self, old: &str, new: &str) {
        let tables = Arc::make_mut(&mut self.0);
        let mut own = tables.remove(old).expect("temporary view");
        Arc::make_mut(&mut own.table).name = new.to_owned();
        tables.insert(new.to_owned(), own);
        for local in tables.values_mut().filter(|local| local.table.view.is_some()) {
            if let Some(view) = &mut Arc::make_mut(&mut local.table).view {
                view.each(&mut |part| {
                    if let Part::Source(source) = part
                        && let From::Table(name) = &mut source.from
                        && name.is_in("pg_temp")
                        && name.text == old
                    {
                        name.text = new.to_owned();
                    }
                });
            }
        }
    }

    fn drop_tables(&mut self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let tables = Arc::make_mut(&mut self.0);
        for name in names {
            tables.remove(name);
        }
        for local in tables.values_mut() {
            if local.table.foreign.iter().any(|k| names.contains(&k.parent.text)) {
                Arc::make_mut(&mut local.table).foreign.retain(|k| !names.contains(&k.parent.text));
            }
        }
    }

    pub fn check_commit(&self) -> Result<(), Error> {
        for local in self.0.values().filter(|t| t.action == OnCommit::Preserve) {
            for key in &local.table.foreign {
                let name = &local.table.name;
                let parent = &key.parent.text;
                if self.0.get(parent).is_some_and(|p| p.action == OnCommit::Delete) {
                    let detail = format!(
                        "Table \"{name}\" references \"{parent}\", but they do not have the same ON COMMIT setting."
                    );
                    return Err(Error::new("0A000", "unsupported ON COMMIT and foreign key combination").detail(detail));
                }
            }
        }
        Ok(())
    }
}

impl Work<'_> {
    /// pg_temp comes first unless it has been placed explicitly on the path.
    pub(super) fn local_first(&self, name: &Name) -> bool {
        if name.schema.is_some() {
            return name.is_in("pg_temp");
        }
        let path = self.search_path(true);
        let Some(at) = path.iter().position(|s| s == "pg_temp") else { return true };
        let full = self.sought(name);
        !path[..at].iter().any(|s| s == super::schema::of(&full))
            || super::catalog::row_named(self.turn.view(), self.transaction.xid, &full).is_none()
    }

    pub(super) fn local_relation(&self, name: &Name) -> Option<Arc<Table>> {
        self.known.temporary.find(name).filter(|_| self.local_first(name))
    }

    pub(super) fn drop_temp_index(&mut self, name: &Name) -> Result<bool, Error> {
        let Some(table) = self.known.temporary.index_table(name) else { return Ok(false) };
        if let Some(who) = self.context.settings.borrow().selected_role()
            && !self.owns_relation(&table, who)?
        {
            return Err(Error::new("42501", format!("must be owner of index {}", name.text)));
        }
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
        self.known.temporary.replace(table);
        Ok(true)
    }

    pub(super) fn remove_temp(&mut self, names: &[Name], kind: &str, cascade: bool) -> Result<bool, Error> {
        let truncate = kind == "truncate";
        let temp = &self.known.temporary;
        if !names.iter().any(|name| self.local_relation(name).is_some()) {
            return Ok(false);
        }
        if names.iter().any(|name| self.local_relation(name).is_none()) {
            return Err(Error::unsupported("mixing temporary and permanent tables in DROP or TRUNCATE"));
        }
        for table in names.iter().filter_map(|name| temp.find(name)) {
            let actual = if table.view.is_some() { "view" } else { "table" };
            if truncate && actual == "view" {
                return Err(Error::new("42809", format!("\"{}\" is not a table", table.name)));
            }
            if !truncate {
                if actual != kind {
                    return Err(is_not(&table.name, kind, actual));
                }
                self.require_owner(&table)?;
            }
        }
        let mut selected: Vec<_> = names.iter().map(|n| n.text.clone()).collect();
        let lost = if truncate { Vec::new() } else { temp.dependent_views(&selected) };
        let mut i = 0;
        while i < selected.len() {
            let parent = selected[i].clone();
            i += 1;
            let operation = if truncate { "TRUNCATE" } else { "DROP TABLE" };
            self.transaction.constraints.check_events(&parent, operation, true)?;
            let mut children: Vec<_> = temp.references(&parent).collect();
            children.sort_by(|a, b| a.name.cmp(&b.name));
            for child in children {
                let name = &child.name;
                if selected.contains(name) {
                    continue;
                }
                if truncate {
                    if !cascade {
                        return Err(super::foreign::truncate_error(&parent, name));
                    }
                    self.require(&child, "TRUNCATE")?;
                    self.notices.push(Error::new("00000", format!("truncate cascades to table \"{name}\"")));
                    selected.push(name.clone());
                } else {
                    for key in child.foreign.iter().filter(|k| k.parent.text == parent) {
                        let dependency = format!("constraint {} on table {name}", key.name.text);
                        if !cascade {
                            return Err(Error::new(
                                "2BP01",
                                format!("cannot drop table {parent} because other objects depend on it"),
                            )
                            .detail(format!("{dependency} depends on table {parent}"))
                            .hint("Use DROP ... CASCADE to drop the dependent objects too."));
                        }
                        self.transaction.constraints.check_events(name, "ALTER TABLE", true)?;
                        self.notices.push(Error::new("00000", format!("drop cascades to {dependency}")));
                    }
                }
            }
        }
        if truncate {
            let tables = Arc::make_mut(&mut self.known.temporary.0);
            for name in selected {
                if let Some(local) = tables.get_mut(&name) {
                    local.rows = Arc::default();
                }
            }
        } else {
            if !lost.is_empty() {
                let details = lost
                    .iter()
                    .map(|(child, parent)| {
                        let what = if temp.0[parent].table.view.is_some() { "view" } else { "table" };
                        (format!("view {child}"), format!("{what} {parent}"))
                    })
                    .collect::<Vec<_>>();
                let what = match &selected[..] {
                    [name] => format!("{kind} {name} because other objects depend on it"),
                    _ => "desired object(s) because other objects depend on them".to_string(),
                };
                self.report_dependencies(&what, &details, cascade)?;
                selected.extend(lost.into_iter().map(|(view, _)| view));
            }
            self.known.temporary.drop_tables(&selected);
        }
        Ok(true)
    }

    pub(super) fn check_temp_target(&self, statement: &Statement) -> Result<(), Error> {
        if self.known.temporary.is_empty() {
            return Ok(());
        }
        let local = |name: &Name| self.local_relation(name).is_some();
        let unsupported = match statement {
            Statement::TableGrant(tables, ..) => tables.iter().any(local),
            Statement::Reindex(name) if self.known.temporary.index_table(name).is_some() => true,
            Statement::Trigger(name, ..)
            | Statement::ChangeTrigger(name, ..)
            | Statement::Reindex(name)
            | Statement::Refresh { name, .. } => local(name),
            Statement::Drop(drop) if !matches!(drop.what, "table" | "view") => drop.names.iter().any(local),
            _ => false,
        };
        if unsupported {
            return Err(Error::unsupported("this operation on a temporary table"));
        }
        Ok(())
    }

    pub(super) fn alter_temp(&mut self, old: &Table, alter: &AlterTable) -> Result<Answer, Error> {
        self.require_owner(old)?;
        if old.view.is_some() {
            return self.alter_temp_view(old, alter);
        }
        if alter.what == "view" {
            return Err(Error { hint: None, ..is_not(&old.name, "view", "") });
        }
        self.transaction.constraints.check_events(&old.name, "ALTER TABLE", true)?;
        let mut table = old.clone();
        let mut validate = Vec::new();
        for action in &alter.actions {
            match action {
                Action::Add(part)
                    if !part.foreign.is_empty()
                        && part.columns.is_empty()
                        && part.keys.is_empty()
                        && part.checks.is_empty() =>
                {
                    for key in &part.foreign {
                        self.add_foreign(&mut table, key.clone())?;
                        if !key.not_valid {
                            validate.push(table.foreign.len() - 1);
                        }
                    }
                }
                Action::ValidateConstraint(name)
                | Action::AlterConstraint(name, _)
                | Action::DropConstraint(name, ..) => {
                    let Some(at) = table.foreign.iter().position(|k| k.name == *name) else {
                        if table.has_constraint(&name.text) {
                            return Err(Error::unsupported("altering a non-foreign constraint on a temporary table"));
                        }
                        let missing = Error::new(
                            "42704",
                            format!("constraint \"{}\" of relation \"{}\" does not exist", name.text, old.name),
                        );
                        if matches!(action, Action::DropConstraint(_, true, _)) {
                            self.skipped(missing);
                            continue;
                        }
                        return Err(missing);
                    };
                    if let Action::AlterConstraint(_, timing) = action {
                        table.foreign[at].initially_deferred = *timing;
                    } else if matches!(action, Action::ValidateConstraint(_)) {
                        if table.foreign[at].not_valid {
                            validate.push(at);
                        }
                        table.foreign[at].not_valid = false;
                    } else {
                        table.foreign.remove(at);
                        validate.retain(|i| *i != at);
                        for i in &mut validate {
                            if *i > at {
                                *i -= 1;
                            }
                        }
                    }
                }
                _ => return Err(Error::unsupported("this ALTER TABLE on a temporary table")),
            }
        }
        if !validate.is_empty() {
            let snapshot = self.known.temporary.clone();
            for (_, row) in snapshot.borrowed(&table.name) {
                self.limits.check()?;
                for &at in &validate {
                    self.check_parent(&table, &table.foreign[at], row)?;
                }
            }
        }
        self.known.temporary.replace(table);
        self.tagged("ALTER TABLE")
    }

    fn alter_temp_view(&mut self, old: &Table, alter: &AlterTable) -> Result<Answer, Error> {
        if alter.what != "view" {
            return Err(Error::unsupported("this change to a temporary view"));
        }
        match &alter.actions[..] {
            [Action::Rename(to)] => {
                if to.text == SCHEMA_NAME || super::system::system(to).is_some() {
                    return Err(Error::unsupported("a temporary view with a catalog name").at(to.at));
                }
                if self.known.temporary.taken(&to.text) {
                    return Err(exists(&to.text));
                }
                self.known.temporary.rename_view(&old.name, &to.text);
            }
            [Action::RenameColumn(from, to)] => {
                let at = super::run::column_of(old, from)?;
                let mut view = old.clone();
                view.columns[at].name = to.clone();
                super::define::check_columns(&view)?;
                self.known.temporary.replace(view);
            }
            _ => return Err(Error::unsupported("this change to a temporary view")),
        }
        self.tagged("ALTER VIEW")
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
        if create.partition.is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        if create.keys.iter().any(|k| k.exclusion)
            || create.columns.iter().any(|c| c.identity.is_some() || c.domain.is_some() || c.generated.is_some())
        {
            return Err(Error::unsupported("exclusions, domains, identity or generated columns on temporary tables"));
        }
        let mut table = self.checked(create, true)?;
        table.temp_owner = self.context.settings.borrow().selected_role().map(str::to_owned);
        for (at, index) in table.indexes.iter_mut().enumerate() {
            index.number = at;
        }
        self.known.temporary.insert(table, action);
        self.tagged("CREATE TABLE")
    }
}
