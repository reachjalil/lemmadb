//! A foreign key checks a new child row and the old key of a changed parent.
//! The check takes a share of the key until commit, so a concurrent delete has to wait.

use super::ast::{ForeignKey, Name};
use super::catalog::{Index, Table};
use super::define::{free_name, has_constraint, no_relation};
use super::eval::{internal, is_null};
use super::run::{Row, Work, failure, key_text};
use super::types::Type;
use crate::Error;
use lemmadb_core::lemma_core::{Outcome, rowlock::RowMode};
use lemmadb_core::lemma_row::{compare, copy_row, copy_value};
use std::sync::Arc;

fn columns(table: &Table, names: &[Name]) -> Result<Vec<usize>, Error> {
    names
        .iter()
        .map(|name| {
            table.column(&name.text).ok_or_else(|| {
                Error::new(
                    "42703",
                    format!("column \"{}\" referenced in foreign key constraint does not exist", name.text),
                )
            })
        })
        .collect()
}

fn compatible(left: Type, right: Type) -> bool {
    use Type::{Int2, Int4, Int8, Text, Varchar};
    let integer = |kind| matches!(kind, Int2 | Int4 | Int8);
    let string = |kind| matches!(kind, Text | Varchar(_) | Type::Name);
    left.plain() == right.plain()
        || integer(left) && integer(right)
        || string(left) && string(right)
        || left.is_float() && right.is_float()
}

impl ForeignKey {
    pub fn index<'t>(&self, parent: &'t Table) -> Option<&'t Index> {
        let places = columns(parent, &self.referenced).ok()?;
        parent.indexes.iter().find(|index| {
            index.unique
                && index.is_key
                && index.columns.len() == places.len()
                && index.columns.iter().all(|at| places.contains(at))
        })
    }

    fn resolve(&mut self, child: &Table, parent: &Table) -> Result<(), Error> {
        let local = columns(child, &self.columns)?;
        if self.referenced.is_empty() {
            if parent.key().is_empty() {
                let message = format!("there is no primary key for referenced table \"{}\"", parent.name);
                return Err(Error::new("42704", message));
            }
            self.referenced = parent.key().iter().map(|at| parent.columns[*at].name.clone()).collect();
        }
        let remote = columns(parent, &self.referenced)?;
        if remote.iter().enumerate().any(|(at, place)| remote[..at].contains(place)) {
            return Err(Error::new("42830", "foreign key referenced-columns list must not contain duplicates"));
        }
        if self.index(parent).is_none() {
            let msg =
                format!("there is no unique constraint matching given keys for referenced table \"{}\"", parent.name);
            return Err(Error::new("42830", msg));
        }
        if local.len() != remote.len() {
            return Err(Error::new("42830", "number of referencing and referenced columns for foreign key disagree"));
        }
        for (a, b) in local.into_iter().zip(remote) {
            let (a, b) = (&child.columns[a], &parent.columns[b]);
            if !compatible(a.kind, b.kind) {
                let message = format!("foreign key constraint \"{}\" cannot be implemented", self.name.text);
                let detail = format!(
                    "Key columns \"{}\" of the referencing table and \"{}\" of the referenced table are of incompatible types: {} and {}.",
                    a.name.text,
                    b.name.text,
                    a.kind.plain(),
                    b.kind.plain()
                );
                return Err(Error::new("42804", message).detail(detail));
            }
        }
        Ok(())
    }
}

impl Work<'_> {
    pub fn add_foreign(&mut self, table: &mut Table, mut key: ForeignKey) -> Result<(), Error> {
        let name = self.sought(&key.parent);
        let other;
        let parent = if name == table.name {
            &*table
        } else {
            (other, _) = self.close(name)?.ok_or_else(|| no_relation(&key.parent.shown()))?;
            &other
        };
        if parent.name != name || parent.view.is_some() || parent.sequence.is_some() {
            return Err(Error::new("42809", format!("referenced relation \"{name}\" is not a table")));
        }
        key.parent = Name::new(name, 0);
        if key.name.text.is_empty() {
            let names = key.columns.iter().map(|it| it.text.as_str()).collect::<Vec<_>>().join("_");
            key.name.text = free_name(&table.name, &names, "fkey", |name| table.has_constraint(name));
        } else if table.has_constraint(&key.name.text) {
            return Err(has_constraint(table, &key.name.text));
        }
        key.resolve(table, parent)?;
        table.foreign.push(key);
        Ok(())
    }

    fn related(&mut self, name: &str) -> Result<Arc<Table>, Error> {
        let entries = self.claim(name, false)?;
        if entries.is_empty() {
            return Err(failure(Outcome::Conflict));
        }
        self.kept().read(&entries)
    }

    fn share(&mut self, table: &Table, id: u64) -> Result<bool, Error> {
        self.turn.rest_on_all();
        match self.turn.db().lock(self.transaction.xid, table.number, id, RowMode::KeyShare, true) {
            Outcome::Done => Ok(true),
            Outcome::Blocked(holder) => self.wait(holder).map(|_| false),
            Outcome::Missing => Ok(false),
            other => Err(failure(other)),
        }
    }

    pub fn check_parent(&mut self, child: &Table, key: &ForeignKey, row: &Row) -> Result<(), Error> {
        let local = columns(child, &key.columns)?;
        if local.iter().any(|at| is_null(&row[*at])) {
            return Ok(());
        }
        let parent = self.related(&key.parent.text)?;
        let index = key.index(&parent).ok_or_else(|| internal("the referenced key is gone"))?;
        // REFERENCES can list a composite key in a different order than its index.
        let remote = columns(&parent, &key.referenced)?;
        let values: Row = index
            .columns
            .iter()
            .map(|at| {
                let pos = remote.iter().position(|place| place == at).expect("the matching index");
                copy_value(&row[local[pos]])
            })
            .collect();
        loop {
            let rows = self.turn.db().index_scan(self.transaction.xid, parent.number, index.number, &values);
            let Some((id, _)) = rows.and_then(|mut rows| rows.pop()) else {
                let name = &key.name.text;
                let msg =
                    format!("insert or update on table \"{}\" violates foreign key constraint \"{name}\"", child.name);
                let shown = key_text(child, &local, row, self.context.style.get());
                let detail = format!("Key {shown} is not present in table \"{}\".", parent.name);
                return Err(Error::new("23503", msg).detail(detail).constraint(&child.name, name));
            };
            if self.share(&parent, id)? {
                return Ok(());
            }
        }
    }

    /// Another row in this statement may now supply the same key.
    fn replaced(&self, parent: &Table, key: &ForeignKey, old: &Row) -> bool {
        let Some(index) = key.index(parent) else { return false };
        let values: Row = index.columns.iter().map(|at| copy_value(&old[*at])).collect();
        self.turn
            .view()
            .index_scan(self.transaction.xid, parent.number, index.number, &values)
            .is_some_and(|rows| !rows.is_empty())
    }

    fn check_children(
        &mut self,
        parent: &Table,
        child: &Table,
        key: &ForeignKey,
        old: &Row,
        new: Option<&Row>,
    ) -> Result<(), Error> {
        let remote = columns(parent, &key.referenced)?;
        if remote.iter().any(|at| is_null(&old[*at])) || new.is_some_and(|row| same(&remote, row, &remote, old)) {
            return Ok(());
        }
        if self.replaced(parent, key, old) {
            return Ok(());
        }
        let local = columns(child, &key.columns)?;
        loop {
            let xid = self.transaction.xid;
            let rows = self.turn.db().scan(xid, child.number).unwrap_or_default();
            let fits = |(_, row): &(u64, Row)| same(&local, row, &remote, old);
            if self.transaction.repeatable && !self.transaction.made.contains(&child.number) {
                let now = self.look(|db, xid| db.scan(xid, child.number).unwrap_or_default());
                if now.iter().filter(|it| fits(it)).any(|(id, _)| !rows.iter().any(|it| it.0 == *id)) {
                    return Err(failure(Outcome::Conflict));
                }
            }
            let Some((id, _)) = rows.iter().find(|it| fits(it)) else { return Ok(()) };
            if self.share(child, *id)? {
                let name = &key.name.text;
                let msg = format!(
                    "update or delete on table \"{}\" violates foreign key constraint \"{name}\" on table \"{}\"",
                    parent.name, child.name
                );
                let shown = key_text(parent, &remote, old, self.context.style.get());
                let detail = format!("Key {shown} is still referenced from table \"{}\".", child.name);
                return Err(Error::new("23503", msg).detail(detail).constraint(&child.name, name));
            }
        }
    }
}

fn same(left: &[usize], a: &Row, right: &[usize], b: &Row) -> bool {
    left.iter().zip(right).all(|(i, j)| compare(&a[*i], &b[*j]) == 1)
}

/// The rows of one statement. A failed write leaves no checks for the next statement.
pub struct Changed {
    table: Arc<Table>,
    old: Option<Row>,
    new: Option<Row>,
}

impl Work<'_> {
    pub fn changed(&mut self, table: &Arc<Table>, old: Option<&Row>, new: Option<&Row>) {
        if old.is_some() {
            self.list();
        }
        if !table.foreign.is_empty()
            || old.is_some() && self.listing.as_ref().is_some_and(|all| all.references(&table.name).next().is_some())
        {
            self.changes.push(Changed {
                table: table.clone(),
                old: old.map(|row| copy_row(row)),
                new: new.map(|row| copy_row(row)),
            });
        }
    }

    pub fn check_foreign(&mut self) -> Result<(), Error> {
        for Changed { table, old, new } in std::mem::take(&mut self.changes) {
            self.limits.check()?;
            if let (Some(old), Some(all)) = (&old, self.listing.clone()) {
                for name in all.references(&table.name) {
                    let child = self.related(name)?;
                    for key in child.foreign.iter().filter(|key| key.parent.text == table.name) {
                        self.check_children(&table, &child, key, old, new.as_ref())?;
                    }
                }
            }
            if let Some(row) = new {
                for key in &table.foreign {
                    self.check_parent(&table, key, &row)?;
                }
            }
        }
        Ok(())
    }
}

impl Work<'_> {
    fn children(&mut self, parent: &str) -> Vec<Arc<Table>> {
        self.relations("CREATE TABLE")
            .into_iter()
            .filter(|table| table.foreign.iter().any(|key| key.parent.text == parent))
            .collect()
    }

    pub fn drop_references(&mut self, parent: &str, cascade: bool) -> Result<Vec<(String, String)>, Error> {
        let mut lost = Vec::new();
        for child in self.children(parent) {
            let Some((child, entries)) = self.close(&child.name)? else { continue };
            let mut table = (*child).clone();
            table.foreign.retain(|key| {
                if key.parent.text != parent {
                    return true;
                }
                let what = format!("constraint {} on table {}", key.name, self.described(&child.name));
                lost.push((what, format!("table {}", self.described(parent))));
                false
            });
            if cascade {
                self.write_definition(entries, &table)?;
            }
        }
        Ok(lost)
    }

    pub fn truncated(&mut self, names: &[Name], cascade: bool) -> Result<Vec<Name>, Error> {
        let mut all = names.to_vec();
        let mut next = 0;
        while next < all.len() {
            let parent = self.sought(&all[next]).to_string();
            next += 1;
            self.claim(&parent, true)?;
            for child in self.children(&parent) {
                if all.iter().any(|name| self.sought(name) == child.name) {
                    continue;
                }
                let name = &child.name;
                if !cascade {
                    let msg = "cannot truncate a table referenced in a foreign key constraint";
                    let detail = format!("Table \"{name}\" references \"{parent}\".");
                    let hint = format!("Truncate table \"{name}\" at the same time, or use TRUNCATE ... CASCADE.");
                    return Err(Error::new("0A000", msg).detail(detail).hint(hint));
                }
                self.notices.push(Error::new("00000", format!("truncate cascades to table \"{name}\"")));
                all.push(Name::known(name));
            }
        }
        Ok(all)
    }

    pub fn protect_references(&mut self, table: &Table, actions: &[super::ast::Action]) -> Result<(), Error> {
        use super::ast::Action;
        for action in actions {
            let breaks_link = match action {
                Action::Rename(_) => !self.children(&table.name).is_empty(),
                Action::RenameColumn(name, _) | Action::DropColumn(name, ..) | Action::Type(name, ..) => {
                    table.foreign.iter().any(|key| key.columns.contains(name))
                        || self.children(&table.name).iter().any(|child| {
                            child
                                .foreign
                                .iter()
                                .any(|key| key.parent.text == table.name && key.referenced.contains(name))
                        })
                }
                Action::RenameConstraint(name, _) | Action::DropConstraint(name, ..) => {
                    table.foreign.iter().any(|key| key.name == *name)
                        || self.children(&table.name).iter().any(|child| {
                            child.foreign.iter().any(|key| {
                                key.parent.text == table.name
                                    && key.index(table).is_some_and(|index| index.name == name.text)
                            })
                        })
                }
                _ => false,
            };
            if breaks_link {
                return Err(Error::unsupported("changing a column or constraint used by a foreign key"));
            }
        }
        Ok(())
    }
}
