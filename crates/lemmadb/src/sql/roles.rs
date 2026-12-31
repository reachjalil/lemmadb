//! Database-local NOLOGIN roles and table SELECT grants. Server authentication stays with the login.
use super::ast::{Name, Statement};
use super::catalog::{SCHEMA, Table, entry, misfit, row_named, statement, text_at};
use super::run::{Row, Work};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Db;
use std::sync::Arc;

fn key(role: &str) -> String {
    format!("{:64}{role}", "role:")
}

pub fn find(db: &Db, xid: u64, role: &str) -> Option<u64> {
    row_named(db, xid, &key(role)).filter(|(_, row)| text_at(row, 0) == "role").map(|(id, _)| id)
}

pub fn definition(row: &[Value]) -> Result<Name, Error> {
    if let Some(Statement::CreateRole(name)) = statement(row)?
        && text_at(row, 1) == key(&name.text)
        && text_at(row, 2) == text_at(row, 1)
        && Statement::CreateRole(name.clone()).to_string() == text_at(row, 4)
    {
        return Ok(name);
    }
    Err(misfit("invalid role definition"))
}

pub fn permission(table: &str, role: &str) -> Row {
    let key = format!("{:64}{}:{table}{role}", "read:", table.len());
    let sql = Statement::ReadGrant(Name::new(table, 0), Name::new(role, 0), true);
    entry("reader", &key, table, 0, Some(sql.to_string()))
}

pub fn reader(row: &[Value]) -> Result<String, Error> {
    if let Some(Statement::ReadGrant(table, role, true)) = statement(row)?
        && lemmadb_core::lemma_row::compare_rows(row, &permission(&table.text, &role.text)) == 1
    {
        return Ok(role.text);
    }
    Err(misfit("invalid SELECT grant"))
}

pub fn denied(table: &str) -> Error {
    Error::new("42501", format!("permission denied for table {table}"))
}

impl Work<'_> {
    pub fn create_role(&mut self, name: &Name) -> Result<Answer, Error> {
        self.guard_objects()?;
        let role = &name.text;
        if role.starts_with("pg_") || matches!(role.as_str(), "public" | "none") {
            return Err(Error::new("42939", format!("role name \"{role}\" is reserved")));
        }
        if role == "postgres"
            || *role == self.context.login.user
            || find(self.turn.view(), self.transaction.xid, role).is_some()
        {
            return Err(Error::new("42710", format!("role \"{role}\" already exists")));
        }
        let key = key(role);
        let sql = Statement::CreateRole(name.clone()).to_string();
        self.add_entry(entry("role", &key, &key, 0, Some(sql)))?;
        self.tagged("CREATE ROLE")
    }

    pub fn drop_roles(&mut self, names: &[Name], skip: bool) -> Result<Answer, Error> {
        self.guard_objects()?;
        let xid = self.transaction.xid;
        for name in names {
            let role = &name.text;
            if *role == self.context.login.user || role == "postgres" {
                return Err(Error::new("55006", "current user cannot be dropped"));
            }
            let Some(id) = find(self.turn.view(), xid, role) else {
                let msg = format!("role \"{role}\" does not exist");
                if !skip {
                    return Err(Error::new("42704", msg));
                }
                self.skipped(Error::new("00000", msg));
                continue;
            };
            for (_, row) in self.turn.view().scan(xid, SCHEMA).unwrap_or_default() {
                if text_at(&row, 0) == "reader" && reader(&row)? == *role {
                    let msg = format!("role \"{role}\" cannot be dropped because some objects depend on it");
                    return Err(Error::new("2BP01", msg).detail(format!("privileges for table {}", text_at(&row, 2))));
                }
            }
            self.drop_entry(id)?;
        }
        self.tagged("DROP ROLE")
    }

    pub fn select_role(&mut self, role: &str, local: bool) -> Result<Answer, Error> {
        if find(self.turn.view(), self.transaction.xid, role).is_none() {
            return Err(Error::new("22023", format!("role \"{role}\" does not exist")));
        }
        Arc::make_mut(&mut self.context.settings.borrow_mut()).select_role(role, local);
        self.tagged("SET")
    }

    pub fn grant_read(&mut self, name: &Name, role: &Name, grant: bool) -> Result<Answer, Error> {
        self.guard_objects()?;
        let role = &role.text;
        if find(self.turn.view(), self.transaction.xid, role).is_none() {
            return Err(Error::new("42704", format!("role \"{role}\" does not exist")));
        }
        let (mut table, entries) =
            self.close(self.sought(name))?.ok_or_else(|| super::define::no_relation(&name.text))?;
        if table.view.is_some() || table.sequence.is_some() || table.name != name.text {
            return Err(Error::unsupported("SELECT grants on objects other than tables"));
        }
        let readers = &mut Arc::make_mut(&mut table).readers;
        if grant && !readers.contains(role) {
            readers.push(role.clone());
        } else if !grant {
            readers.retain(|reader| reader != role);
        }
        self.write_definition(entries, &table)?;
        self.tagged(if grant { "GRANT" } else { "REVOKE" })
    }

    pub fn check_read(&self, table: &Table) -> Result<(), Error> {
        if let Some(role) = self.context.settings.borrow().selected_role()
            && !table.readers.iter().any(|reader| reader == role)
        {
            return Err(denied(&table.name));
        }
        Ok(())
    }
}
