//! A foreign key checks a new child row and the old key of a changed parent.
//! The check takes a share of the key until commit, so a concurrent delete has to wait.

use super::ast::{ForeignKey, Name, ReferenceAction};
use super::catalog::{Index, Kept, Table};
use super::define::{free_name, has_constraint, no_relation};
use super::eval::{internal, is_null};
use super::run::{Row, Work, failure, key_text};
use super::types::Type;
use crate::tables::RowAction;
use crate::{Error, Value};
use lemmadb_core::lemma_core::{Outcome, rowlock::RowMode};
use lemmadb_core::lemma_row::{compare, copy_row, copy_value};
use std::collections::{HashMap, HashSet};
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
                && !index.exclusion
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
        for at in columns(child, &self.delete_columns)? {
            if !local.contains(&at) {
                let name = &child.columns[at].name.text;
                let msg = format!("column \"{name}\" referenced in ON DELETE SET action must be part of foreign key");
                return Err(Error::new("42P10", msg));
            }
        }
        self.check_types(child, parent, local, remote)
    }

    fn check_types(&self, child: &Table, parent: &Table, local: Vec<usize>, remote: Vec<usize>) -> Result<(), Error> {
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
        let local = self.known.temporary.find(&key.parent);
        let temp_self = table.temporary()
            && key.parent.text == table.name
            && (key.parent.schema.is_none() || key.parent.is_in("pg_temp"));
        let name = if local.is_some() || temp_self { &key.parent.text[..] } else { &self.sought(&key.parent)[..] };
        let other;
        let parent = if temp_self {
            &*table
        } else if let Some(ref target) = local {
            target.as_ref()
        } else if !table.temporary() && name == table.name {
            &*table
        } else {
            (other, _) = self.close(name)?.ok_or_else(|| no_relation(&key.parent.shown()))?;
            &other
        };
        if table.temporary() != parent.temporary() {
            let kind = if table.temporary() { "temporary" } else { "permanent" };
            return Err(Error::new("42P16", format!("constraints on {kind} tables may reference only {kind} tables")));
        }
        if parent.name != name || parent.view.is_some() || parent.sequence.is_some() {
            return Err(Error::new("42809", format!("referenced relation \"{name}\" is not a table")));
        }
        self.require_schema_usage(&key.parent)?;
        key.parent = Name::new(name, 0);
        if key.name.text.is_empty() {
            let names = key.columns.iter().map(|it| it.text.as_str()).collect::<Vec<_>>().join("_");
            key.name.text =
                free_name(super::schema::bare(&table.name), &names, "fkey", |name| table.has_constraint(name));
        } else if table.has_constraint(&key.name.text) {
            return Err(has_constraint(table, &key.name.text));
        }
        key.resolve(table, parent)?;
        if !temp_self && parent.name != table.name {
            self.require_columns(parent, "REFERENCES", &columns(parent, &key.referenced)?)?;
        }
        table.partition_fk |= parent.range.is_some() || parent.bound.is_some();
        table.foreign.push(key);
        Ok(())
    }

    /// Read the new definition and rows together, including defaults and any references to the table itself.
    pub fn validate_foreign(&mut self, name: &str, names: &[String]) -> Result<(), Error> {
        let table = self.related(name)?;
        if table.range.is_some() {
            let root = self.with_children(table, true)?;
            for leaf in &root.children {
                self.validate_foreign(&leaf.name, names)?;
            }
            return Ok(());
        }
        let rows = self.turn.view().scan(self.transaction.xid, table.number).unwrap_or_default();
        for (_, row) in rows {
            self.limits.check()?;
            for key in table.foreign.iter().filter(|key| names.contains(&key.name.text)) {
                self.check_parent(&table, key, &row)?;
            }
        }
        Ok(())
    }

    fn related(&mut self, name: &str) -> Result<Arc<Table>, Error> {
        let entries = self.claim(name, false)?;
        if entries.is_empty() {
            return Err(failure(Outcome::Conflict));
        }
        self.kept().read(&entries)
    }

    // A foreign key stays in the namespace in which it was defined, even when
    // a temporary table later hides a permanent one with the same name.
    fn reference_table(&mut self, source: &Table, name: &str) -> Result<Arc<Table>, Error> {
        if source.temporary() {
            self.known.temporary.find(&Name::new(name, 0)).ok_or_else(|| no_relation(name))
        } else {
            self.related(name)
        }
    }

    fn foreign_row(&self, table: &Table, id: u64) -> Option<Row> {
        if table.temporary() {
            self.known.temporary.get(&table.name, id)
        } else {
            self.turn.view().get(self.transaction.xid, table.number, id)
        }
    }

    fn lock_reference(&mut self, table: &Table, id: u64, mode: RowMode) -> Result<bool, Error> {
        self.turn.rest_on_all();
        match self.turn.lock_row(self.transaction.xid, table.number, id, mode, true) {
            Outcome::Done => Ok(true),
            Outcome::Blocked(holder) => self.wait(holder).map(|_| false),
            Outcome::Missing => Ok(false),
            other => Err(failure(other)),
        }
    }

    pub fn check_parent(&mut self, child: &Table, key: &ForeignKey, row: &Row) -> Result<(), Error> {
        let local = columns(child, &key.columns)?;
        let violation = |detail: String| {
            let name = &key.name.text;
            let msg =
                format!("insert or update on table \"{}\" violates foreign key constraint \"{name}\"", child.name);
            child.local_error(Error::new("23503", msg).detail(detail).constraint(&child.name, name))
        };
        if local.iter().any(|at| is_null(&row[*at])) {
            if key.match_full && local.iter().any(|at| !is_null(&row[*at])) {
                return Err(violation("MATCH FULL does not allow mixing of null and nonnull key values.".into()));
            }
            return Ok(());
        }
        let parent = self.reference_table(child, &key.parent.text)?;
        let style = self.context.style.get();
        let missing = || {
            let shown = key_text(child, &local, row, style);
            violation(format!("Key {shown} is not present in table \"{}\".", key.parent.text))
        };
        if parent.temporary() {
            let remote = columns(&parent, &key.referenced)?;
            return self
                .known
                .temporary
                .borrowed(&parent.name)
                .any(|(_, candidate)| same(child, &local, row, &parent, &remote, candidate))
                .then_some(())
                .ok_or_else(missing);
        }
        let parent = if let Some(at) = parent.range {
            let pos = key
                .referenced
                .iter()
                .position(|n| n == &parent.columns[at].name)
                .ok_or_else(|| internal("missing partition column"))?;
            let listing = self.kept().list(self.turn.view(), self.transaction.xid);
            let leaf = listing
                .partitions(&parent.name)?
                .into_iter()
                .find(|p| p.bound.as_ref().is_some_and(|(_, b)| b.accepts(&row[local[pos]])))
                .ok_or_else(missing)?;
            let current = self.related(&leaf.name)?;
            if current.number != leaf.number || current.bound != leaf.bound {
                return Err(failure(Outcome::Conflict));
            }
            current
        } else {
            parent
        };
        let index = key.index(&parent).ok_or_else(|| internal("the referenced key is gone"))?;
        // REFERENCES can list a composite key in a different order than its index.
        let remote = columns(&parent, &key.referenced)?;
        let values: Row = index
            .columns
            .iter()
            .map(|at| {
                let pos = remote.iter().position(|place| place == at).expect("the matching index");
                child.columns[local[pos]].kind.bare(&row[local[pos]])
            })
            .collect();
        let values = parent.tree_key(index, values);
        loop {
            let rows = self.turn.db().index_scan(self.transaction.xid, parent.number, index.number, &values);
            let Some((id, _)) = rows.and_then(|mut rows| rows.pop()) else {
                return Err(missing());
            };
            if self.lock_reference(&parent, id, RowMode::KeyShare)? {
                return Ok(());
            }
        }
    }

    /// Another row in this statement may now supply the same key.
    fn replaced(&self, parent: &Table, key: &ForeignKey, old: &Row) -> bool {
        let Some(index) = key.index(parent) else { return false };
        if parent.temporary() {
            return self
                .known
                .temporary
                .borrowed(&parent.name)
                .any(|(_, row)| same(parent, &index.columns, old, parent, &index.columns, row));
        }
        let values = parent.tree_key(index, parent.parts_of(index, old));
        self.turn
            .view()
            .index_scan(self.transaction.xid, parent.number, index.number, &values)
            .is_some_and(|rows| !rows.is_empty())
    }

    /// Check the latest committed references even under REPEATABLE READ. A cascade can only write
    /// rows that its own snapshot can see.
    fn matching_children(
        &mut self,
        table: &Table,
        fits: impl Fn(&Row) -> bool,
        mode: RowMode,
        blocked: impl Fn(&Self) -> Error,
    ) -> Result<Vec<u64>, Error> {
        if table.temporary() {
            return Ok(self
                .known
                .temporary
                .borrowed(&table.name)
                .filter_map(|(id, row)| fits(row).then_some(id))
                .collect());
        }
        self.turn.rest_on_all();
        let matching = |rows: Vec<(u64, Row)>| {
            rows.into_iter().filter_map(|(id, row)| fits(&row).then_some(id)).collect::<Vec<_>>()
        };
        let number = table.number;
        let mut rows = matching(self.turn.db().scan(self.transaction.xid, number).unwrap_or_default());
        if self.transaction.repeatable && !self.transaction.made.contains(&number) {
            let now = self.look(|db, xid| matching(db.scan(xid, number).unwrap_or_default()));
            let own = |id: &u64| self.transaction.own_children.contains(&(number, *id));
            let seen: HashSet<_> = rows.iter().copied().collect();
            if now.iter().any(|id| !own(id) && !seen.contains(id)) {
                return Err(if mode == RowMode::KeyShare { blocked(self) } else { failure(Outcome::Conflict) });
            }
            let current: HashSet<_> = now.into_iter().collect();
            rows.retain(|id| own(id) || current.contains(id));
        }
        Ok(rows)
    }

    fn locked_child(
        &mut self,
        child: &Table,
        id: u64,
        mode: RowMode,
        fits: impl Fn(&Row) -> bool,
    ) -> Result<Option<Row>, Error> {
        if child.temporary() {
            return Ok(self.foreign_row(child, id).filter(fits));
        }
        while let Some(row) = self.turn.view().get(self.transaction.xid, child.number, id) {
            if !fits(&row) {
                break;
            }
            if self.lock_reference(child, id, mode)? {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }

    fn check_children(
        &mut self,
        parent: &Table,
        child: &Arc<Table>,
        key: &ForeignKey,
        old: &Row,
        new: Option<&Row>,
        can_defer: bool,
    ) -> Result<(), Error> {
        use ReferenceAction::{NoAction, Restrict, SetDefault};
        let remote = columns(parent, &key.referenced)?;
        if remote.iter().any(|at| is_null(&old[*at]))
            || new.is_some_and(|row| same(parent, &remote, row, parent, &remote, old))
        {
            return Ok(());
        }
        let action = if new.is_some() { key.on_update } else { key.on_delete };
        if action == NoAction && can_defer && self.transaction.constraints.deferred(child, key) {
            self.transaction.constraints.push(
                child,
                key,
                Event::Parent(parent.name.clone(), copy_row(old), new.map(|row| copy_row(row))),
            );
            return Ok(());
        }
        if action == NoAction && self.replaced(parent, key, old) {
            return Ok(());
        }
        let local = columns(child, &key.columns)?;
        let fits = |row: &Row| same(child, &local, row, parent, &remote, old);
        let mode = if matches!(action, NoAction | Restrict) { RowMode::KeyShare } else { RowMode::Update };
        let subset = columns(child, &key.delete_columns)?;
        let changed = if new.is_none() && !subset.is_empty() { &subset } else { &local };
        // PostgreSQL fires the root UPDATE trigger when the new key crosses a
        // range boundary. A delete or an in-place update fires the leaf trigger.
        let moved = parent.bound.as_ref().is_some_and(|(at, bounds)| {
            bounds.parent.text == key.parent.text && new.is_some_and(|row| !bounds.accepts(&row[*at]))
        });
        let reported = if moved { &key.parent.text } else { &parent.name };
        let mut constraint = key.name.text.clone();
        if key.parent.text != *reported {
            let listing = self.kept().list(self.turn.view(), self.transaction.xid);
            let mut leaves = listing.partitions(&key.parent.text)?;
            leaves.sort_by_key(|p| p.bound.as_ref().map(|(_, b)| b.low));
            let at = leaves
                .iter()
                .position(|p| p.name == parent.name)
                .ok_or_else(|| internal("missing referenced partition"))?;
            constraint = format!("{}_{}", key.name.text, at + 1);
        }
        let error = |work: &Self| {
            let shown = key_text(parent, &remote, old, work.context.style.get());
            blocked(reported, child, &constraint, &shown, action == Restrict)
        };
        let root = self.with_children(child.clone(), true)?;
        if !matches!(action, NoAction | Restrict) {
            use super::triggers::Event::{Delete, Update};
            let event = if action == ReferenceAction::Cascade && new.is_none() { Delete } else { Update };
            if event == Update && root.triggers.iter().any(|(t, enabled)| *enabled && !t.columns.is_empty()) {
                return Err(Error::unsupported("UPDATE OF triggers on cascading foreign key changes"));
            }
            if root.has_statement_trigger(event) {
                return Err(Error::unsupported("statement triggers on cascading foreign key changes"));
            }
        }
        let tables = if root.range.is_some() { root.children.as_slice() } else { std::slice::from_ref(&root) };
        for child in tables {
            for id in self.matching_children(child, fits, mode, error)? {
                self.limits.check()?;
                let Some(row) = self.locked_child(child, id, mode, fits)? else { continue };
                if matches!(action, NoAction | Restrict) {
                    return Err(error(self));
                }
                let next =
                    self.referencing_row(child, &row, changed, action, new.map(|row| (parent, &remote[..], row)))?;
                self.cascade_row(&root, child, id, &row, next.as_ref())?;
                if action == SetDefault && next.as_ref().is_some_and(fits) && !self.replaced(parent, key, old) {
                    return Err(error(self));
                }
            }
        }
        Ok(())
    }

    fn referencing_row(
        &mut self,
        table: &Table,
        row: &Row,
        local: &[usize],
        action: ReferenceAction,
        parent: Option<(&Table, &[usize], &Row)>,
    ) -> Result<Option<Row>, Error> {
        let mut next = copy_row(row);
        for (pos, &at) in local.iter().enumerate() {
            next[at] = match action {
                ReferenceAction::SetNull => Value::Null,
                ReferenceAction::SetDefault => self.default(table, at)?.eval(&[], self)?,
                ReferenceAction::Cascade => {
                    let Some((source, places, values)) = parent else { return Ok(None) };
                    let place = places[pos];
                    let (from, to) = (source.columns[place].kind, table.columns[at].kind);
                    if is_null(&values[place]) {
                        Value::Null
                    } else if from != to && matches!(from.each(), Type::Numeric(_)) {
                        super::eval::cast(&values[place], from, to, false, self.context.style.get())?
                    } else {
                        to.fits(copy_value(&values[place]))?
                    }
                }
                _ => return Err(internal("a foreign key has no action to apply")),
            };
        }
        Ok(Some(next))
    }
}

pub(super) fn truncate_error(parent: &str, name: &str) -> Error {
    let msg = "cannot truncate a table referenced in a foreign key constraint";
    let detail = format!("Table \"{name}\" references \"{parent}\".");
    let hint = format!("Truncate table \"{name}\" at the same time, or use TRUNCATE ... CASCADE.");
    Error::new("0A000", msg).detail(detail).hint(hint)
}

fn blocked(parent: &str, child: &Table, name: &str, shown: &str, restrict: bool) -> Error {
    let (code, setting, still) = if restrict { ("23001", "RESTRICT setting of ", "") } else { ("23503", "", "still ") };
    let msg = format!(
        "update or delete on table \"{}\" violates {setting}foreign key constraint \"{name}\" on table \"{}\"",
        parent, child.name
    );
    let detail = format!("Key {shown} is {still}referenced from table \"{}\".", child.name);
    child.local_error(Error::new(code, msg).detail(detail).constraint(&child.name, name))
}

fn same(one: &Table, left: &[usize], a: &Row, other: &Table, right: &[usize], b: &Row) -> bool {
    left.iter().zip(right).all(|(&i, &j)| {
        let (x, y) = (one.columns[i].kind, other.columns[j].kind);
        if x == y { x.compare(&a[i], &b[j]) == 1 } else { compare(&x.bare(&a[i]), &y.bare(&b[j])) == 1 }
    })
}

/// Savepoints keep the modes and the queue together. The row versions behind a savepoint never change.
#[derive(Clone, Default)]
pub(super) struct Constraints {
    all: Option<bool>,
    named: HashMap<(bool, String), HashMap<String, bool>>,
    events: Vec<Arc<Pending>>,
}

struct Pending {
    child: Arc<Table>,
    key: ForeignKey,
    event: Event,
}

enum Event {
    Child(u64),
    Parent(String, Row, Option<Row>),
}

impl Constraints {
    pub fn has_modes(&self) -> bool {
        self.all.is_some() || !self.named.is_empty()
    }

    pub fn pending(&self) -> bool {
        !self.events.is_empty()
    }

    fn deferred(&self, table: &Table, key: &ForeignKey) -> bool {
        let Some(initial) = key.initially_deferred else { return false };
        let named = self.named.get(&(table.temporary(), table.name.clone())).and_then(|keys| keys.get(&key.name.text));
        named.copied().or(self.all).unwrap_or(initial)
    }

    fn push(&mut self, child: &Arc<Table>, key: &ForeignKey, event: Event) {
        self.events.push(Arc::new(Pending { child: child.clone(), key: key.clone(), event }));
    }

    pub fn check_change(&self, name: &str, operation: &str) -> Result<(), Error> {
        self.check_events(name, operation, false)
    }

    pub fn check_events(&self, name: &str, operation: &str, temporary: bool) -> Result<(), Error> {
        // Child events re-read the parent by name. Parent events also need the old parent key.
        let pending = |e: &Arc<Pending>| {
            e.child.name == name
                || matches!(&e.event, Event::Parent(leaf, ..) if e.key.parent.text == name || leaf == name)
        };
        if self.events.iter().filter(|e| e.child.temporary() == temporary).any(pending) {
            let msg = format!("cannot {operation} \"{name}\" because it has pending trigger events");
            return Err(Error::new("55006", msg));
        }
        Ok(())
    }
}

impl Work<'_> {
    pub fn set_constraints(&mut self, names: &[Name], deferred: bool) -> Result<crate::Answer, Error> {
        if self.is_alone {
            self.notices.push(Error::new("25P01", "SET CONSTRAINTS can only be used in transaction blocks"));
        }
        if names.is_empty() {
            self.transaction.constraints.all = Some(deferred);
            self.transaction.constraints.named.clear();
        } else {
            let mut tables = self.relations("CREATE TABLE");
            tables.extend(self.known.temporary.tables());
            for name in names {
                let mut found = false;
                let local = name.is_in("pg_temp")
                    || name.schema.is_none() && tables.iter().any(|t| t.temporary() && t.has_constraint(&name.text));
                let name = if local { &name.text[..] } else { &self.sought(name)[..] };
                for table in tables.iter().filter(|table| table.temporary() == local && table.has_constraint(name)) {
                    found = true;
                    if table.foreign.iter().any(|key| key.name.text == name && key.initially_deferred.is_some()) {
                        let keys = self.transaction.constraints.named.entry((local, table.name.clone())).or_default();
                        keys.insert(name.to_string(), deferred);
                    } else if deferred {
                        return Err(Error::new("42809", format!("constraint \"{name}\" is not deferrable")));
                    }
                }
                if !found {
                    return Err(Error::new("42704", format!("constraint \"{name}\" does not exist")));
                }
            }
        }
        if !deferred {
            self.check_pending(false)?;
        }
        self.tagged("SET CONSTRAINTS")
    }

    /// Check the final child row, or the old parent key if no replacement supplies it.
    pub fn check_pending(&mut self, all: bool) -> Result<(), Error> {
        for pending in std::mem::take(&mut self.transaction.constraints.events) {
            self.limits.check()?;
            let Pending { child, key, event } = &*pending;
            if !all && self.transaction.constraints.deferred(child, key) {
                self.transaction.constraints.events.push(pending);
                continue;
            }
            match event {
                Event::Child(id) => {
                    if let Some(row) = self.foreign_row(child, *id) {
                        self.check_parent(child, key, &row)?;
                    }
                }
                Event::Parent(name, old, new) => {
                    let parent = self.reference_table(child, name)?;
                    self.check_children(&parent, child, key, old, new.as_ref(), false)?;
                }
            }
        }
        Ok(())
    }
}

/// The rows of one statement. A failed write leaves no checks for the next statement.
pub struct Changed {
    table: Arc<Table>,
    id: u64,
    old: Option<Row>,
    new: Option<Row>,
    legacy: bool,
}

impl Work<'_> {
    pub fn changed(&mut self, table: &Arc<Table>, id: u64, old: Option<&Row>, new: Option<&Row>) -> Result<(), Error> {
        self.queue_row(table, old, new)?;
        self.note_change(table, id, old, new);
        Ok(())
    }

    fn note_change(&mut self, table: &Arc<Table>, id: u64, old: Option<&Row>, new: Option<&Row>) {
        if table.temporary() {
            if !table.foreign.is_empty()
                || old.is_some() && self.known.temporary.references(&table.name).next().is_some()
            {
                self.changes.push(Changed {
                    table: table.clone(),
                    id,
                    legacy: old.is_some()
                        && table.foreign.iter().any(|k| k.not_valid)
                        && self.known.temporary.committed(&table.name, id),
                    old: old.map(|row| copy_row(row)),
                    new: new.map(|row| copy_row(row)),
                });
            }
            return;
        }
        if let (Some(old), Some(new)) = (old, new) {
            let keeps = table.keeps_keys(old, new);
            if !keeps || !self.is_alone {
                let action = if keeps { RowAction::KeepKey } else { RowAction::ChangeKey };
                self.turn.note_row(self.transaction.xid, table.number, id, action);
            }
        }
        // A later statement can add a NOT VALID key even to a table that has none yet.
        let updating = old.is_some() && new.is_some();
        let remember = !self.is_alone && updating || self.transaction.repeatable && !table.foreign.is_empty();
        let first = !remember || self.transaction.own_children.insert((table.number, id));
        // A row inserted before ADD CONSTRAINT has no committed version. Check only
        // after a definition change so ordinary bulk inserts need no list of row ids.
        let legacy = updating
            && first
            && table.foreign.iter().any(|key| key.not_valid)
            && (!self.transaction.made.contains(&table.number)
                || self.look(|db, xid| db.get(xid, table.number, id).is_some()));
        if old.is_some() {
            self.list();
        }
        let parent = table.bound.is_some()
            || self.listing.as_ref().is_some_and(|all| all.references(&table.name).next().is_some());
        if !table.foreign.is_empty() || old.is_some() && (parent || self.older_catalog()) {
            self.changes.push(Changed {
                id,
                legacy,
                table: table.clone(),
                old: old.map(|row| copy_row(row)),
                new: new.map(|row| copy_row(row)),
            });
        }
    }

    /// Each wave acts on rows still present, so a cycle of deletes ends when it reaches the first row again.
    pub fn check_foreign(&mut self) -> Result<(), Error> {
        let mut pending = Vec::new();
        while !self.changes.is_empty() {
            for Changed { table, id, old, new, legacy } in std::mem::take(&mut self.changes) {
                self.limits.check()?;
                if let Some(old) = &old {
                    let root = table.bound.as_ref().map(|(_, b)| &b.parent.text);
                    for target in std::iter::once(&table.name).chain(root) {
                        let related = if table.temporary() {
                            self.known.temporary.references(target).map(|t| t.name.clone()).collect()
                        } else {
                            self.child_names(target)
                        };
                        for name in related {
                            let child = self.reference_table(&table, &name)?;
                            for key in child.foreign.iter().filter(|key| key.parent.text == *target) {
                                self.check_children(&table, &child, key, old, new.as_ref(), true)?;
                            }
                        }
                    }
                }
                if new.is_some() && !table.foreign.is_empty() {
                    pending.push((table, id, old.filter(|_| legacy)));
                }
            }
        }
        // A later cascade can change a self-reference again or delete the row.
        for (table, id, old) in pending {
            if let Some(row) = self.foreign_row(&table, id) {
                for key in &table.foreign {
                    // Only an unchanged reference from a previously committed version can skip the check.
                    if key.not_valid
                        && let Some(old) = &old
                    {
                        let places = columns(&table, &key.columns)?;
                        if (!key.match_full || places.iter().all(|at| !is_null(&row[*at])))
                            && same(&table, &places, old, &table, &places, &row)
                        {
                            continue;
                        }
                    }
                    if self.transaction.constraints.deferred(&table, key) {
                        self.reference_table(&table, &key.parent.text)?;
                        self.transaction.constraints.push(&table, key, Event::Child(id));
                    } else {
                        self.check_parent(&table, key, &row)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Work<'_> {
    fn older_catalog(&self) -> bool {
        self.transaction.repeatable && self.turn.definitions(self.transaction.view()).is_none()
    }

    /// Constraints added after a snapshot still protect their parent. Keep this transaction's own definitions.
    fn child_names(&mut self, parent: &str) -> Vec<String> {
        self.list();
        let Some(all) = self.listing.clone() else { return Vec::new() };
        if !self.older_catalog() {
            return all.references(parent).map(|table| table.name.clone()).collect();
        }
        let now = self.look(|db, xid| Kept::default().list(db, xid));
        let own = |table: &&Arc<Table>| self.transaction.made.contains(&table.number);
        let current = now.references(parent).filter(|table| !own(table));
        current.chain(all.references(parent).filter(own)).map(|table| table.name.clone()).collect()
    }

    fn children(&mut self, parent: &str) -> Result<Vec<Arc<Table>>, Error> {
        let tables: Vec<_> = self
            .relations("CREATE TABLE")
            .into_iter()
            .filter(|table| table.bound.is_none() && table.foreign.iter().any(|key| key.parent.text == parent))
            .collect();
        if self.older_catalog() {
            let now = self.look(|db, xid| Kept::default().list(db, xid));
            for table in now.references(parent) {
                if !self.transaction.made.contains(&table.number)
                    && !tables.iter().any(|old| old.number == table.number && old.foreign == table.foreign)
                {
                    return Err(failure(Outcome::Conflict));
                }
            }
        }
        Ok(tables)
    }

    pub fn drop_references(&mut self, parent: &str, cascade: bool) -> Result<Vec<(String, String)>, Error> {
        let mut lost = Vec::new();
        for child in self.children(parent)? {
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
                self.copy_foreign(&table)?;
                self.write_definition(entries, &table)?;
            }
        }
        Ok(lost)
    }

    pub fn drop_key_references(
        &mut self,
        parent: &mut Table,
        name: &str,
        cascade: bool,
    ) -> Result<Vec<(String, String)>, Error> {
        let mut lost = Vec::new();
        let target = format!("index {}", self.described(name));
        let uses = |key: &ForeignKey| {
            key.parent.text == parent.name && key.index(parent).is_some_and(|index| index.name == name)
        };
        for child in self.children(&parent.name)? {
            if child.name == parent.name {
                continue;
            }
            let Some((child, entries)) = self.close(&child.name)? else { continue };
            let mut table = (*child).clone();
            table.foreign.retain(|key| {
                if !uses(key) {
                    return true;
                }
                let what = format!("constraint {} on table {}", key.name, self.described(&child.name));
                lost.push((what, target.clone()));
                false
            });
            if cascade && table.foreign.len() != child.foreign.len() {
                self.copy_foreign(&table)?;
                self.write_definition(entries, &table)?;
            }
        }
        // The table being altered has a draft that may already have lost some constraints.
        let own: Vec<_> = parent.foreign.iter().filter(|key| uses(key)).map(|key| key.name.clone()).collect();
        for key in own {
            lost.push((format!("constraint {key} on table {}", self.described(&parent.name)), target.clone()));
            if cascade {
                parent.foreign.retain(|other| other.name != key);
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
            let entries = self.claim(&parent, true)?;
            let mut refs = self.children(&parent)?;
            if !entries.is_empty() {
                let table = self.kept().read(&entries)?;
                if let Some((_, bounds)) = &table.bound {
                    refs.extend(self.children(&bounds.parent.text)?);
                }
                if table.range.is_some() {
                    let listing = self.kept().list(self.turn.view(), self.transaction.xid);
                    for partition in listing.partitions(&parent)? {
                        if all.iter().all(|n| n.text != partition.name) {
                            self.notices.push(Error::new(
                                "00000",
                                format!("truncate cascades to table \"{}\"", partition.name),
                            ));
                            all.push(Name::known(&partition.name));
                        }
                    }
                }
            }
            for child in refs {
                if all.iter().any(|name| self.sought(name) == child.name) {
                    continue;
                }
                let name = &child.name;
                if !cascade {
                    return Err(truncate_error(&parent, name));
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
                Action::Rename(_) => !self.children(&table.name)?.is_empty(),
                Action::RenameColumn(name, _) | Action::DropColumn(name, ..) | Action::Type(name, ..) => {
                    table.foreign.iter().any(|key| key.columns.contains(name))
                        || self.children(&table.name)?.iter().any(|child| {
                            child
                                .foreign
                                .iter()
                                .any(|key| key.parent.text == table.name && key.referenced.contains(name))
                        })
                }
                Action::RenameConstraint(name, _) => {
                    table.foreign.iter().any(|key| key.name == *name)
                        || self.children(&table.name)?.iter().any(|child| {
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
