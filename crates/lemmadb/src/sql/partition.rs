//! A range parent has no rows of its own. Each child is an engine table with
//! the same columns. Its catalog entry records the parent and the two bounds.

use super::ast::{Bounds, CreateTable, Name};
use super::catalog::{Table, misfit};
use super::define::no_relation;
use super::run::{Row, Work, clipped};
use crate::{Answer, Error, Type, Value};
use std::sync::Arc;

impl Bounds {
    fn accepts(&self, value: &Value) -> bool {
        matches!(value,Value::Int(n) if (self.low..self.high).contains(n))
    }
}

impl Table {
    pub(super) fn set_range(&mut self, create: &CreateTable) -> Result<(), Error> {
        let Some(key) = &create.range else { return Ok(()) };
        let at = self.column(&key.text).ok_or_else(|| {
            Error::new("42703", format!("column \"{}\" named in partition key does not exist", key.text)).at(key.at)
        })?;
        if !matches!(self.columns[at].kind, Type::Int2 | Type::Int4 | Type::Int8) {
            return Err(Error::unsupported("noninteger partition keys"));
        }
        if !create.keys.is_empty()
            || !create.foreign.is_empty()
            || !create.checks.is_empty()
            || create
                .columns
                .iter()
                .any(|c| c.identity.is_some() || c.generated.is_some() || c.domain.is_some() || c.default.is_some())
        {
            return Err(Error::unsupported("constraints, defaults or computed columns on partitioned tables"));
        }
        self.range = Some(at);
        Ok(())
    }

    pub(super) fn require_plain(&self) -> Result<(), Error> {
        if self.range.is_some() || self.bound.is_some() {
            return Err(Error::unsupported("changing partition definitions"));
        }
        Ok(())
    }

    pub(super) fn route(self: &Arc<Self>, row: &Row, work: &Work) -> Result<&Arc<Self>, Error> {
        if let Some(at) = self.range {
            return self
                .children
                .iter()
                .find(|child| child.bound.as_ref().is_some_and(|(_, b)| b.accepts(&row[at])))
                .ok_or_else(|| {
                    let value = self.columns[at].kind.print(&row[at]).unwrap_or_else(|| "null".into());
                    Error::new("23514", format!("no partition of relation \"{}\" found for row", self.name))
                        .detail(format!(
                            "Partition key of the failing row contains ({}) = ({value}).",
                            self.columns[at].name.text
                        ))
                        .relation(&self.name)
                });
        }
        if let Some((at, bounds)) = &self.bound
            && !bounds.accepts(&row[*at])
        {
            let values: Vec<_> = self
                .columns
                .iter()
                .zip(row)
                .map(|(c, v)| clipped(c.kind.print_in(v, work.context.style.get())))
                .collect();
            return Err(Error::new(
                "23514",
                format!("new row for relation \"{}\" violates partition constraint", self.name),
            )
            .detail(format!("Failing row contains ({}).", values.join(", ")))
            .relation(&self.name));
        }
        Ok(self)
    }
}

impl Work<'_> {
    pub(super) fn with_children(&mut self, mut table: Arc<Table>, writing: bool) -> Result<Arc<Table>, Error> {
        let Some(at) = table.range else { return Ok(table) };
        let listing = self.kept().list(self.turn.view(), self.transaction.xid);
        let children = listing.partitions(&table.name)?;
        for child in &children {
            if child.bound.as_ref().map(|pair| pair.0) != Some(at)
                || child.columns != table.columns
                || child.range.is_some()
            {
                return Err(misfit("partition columns differ from the parent"));
            }
            if writing {
                let entries = self.claim(&child.name, false)?;
                if entries.is_empty() || self.kept().read(&entries)?.number != child.number {
                    return Err(Error::new("40001", "could not serialize access due to concurrent update"));
                }
            }
        }
        Arc::make_mut(&mut table).children = children;
        Ok(table)
    }

    pub(super) fn create_partition(&mut self, name: &Name, skip: bool, bounds: &Bounds) -> Result<Answer, Error> {
        if self.is_there(name, skip)? {
            return self.tagged("CREATE TABLE");
        }
        let (parent, at) = self.partition_parent(name, bounds)?;
        let table = Table {
            name: name.text.clone(),
            columns: parent.columns.clone(),
            bound: Some((at, bounds.clone())),
            ..Table::default()
        };
        self.put_new(table, Vec::new())?;
        self.tagged("CREATE TABLE")
    }

    fn partition_parent(&mut self, name: &Name, bounds: &Bounds) -> Result<(Arc<Table>, usize), Error> {
        if self.known.temporary.find(&bounds.parent).is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        let target = self.sought(&bounds.parent);
        let (parent, _) =
            self.close(target)?.filter(|(t, _)| t.name == target).ok_or_else(|| no_relation(&bounds.parent.shown()))?;
        let Some(at) = parent.range else {
            return Err(Error::new("42P17", format!("\"{target}\" is not partitioned")));
        };
        self.guard_objects()?;
        if bounds.low >= bounds.high {
            return Err(Error::new("42P17", format!("empty range bound specified for partition \"{}\"", name.text)));
        }
        for value in [bounds.low, bounds.high] {
            parent.columns[at].kind.parse(&value.to_string())?;
        }
        let parent = self.with_children(parent, false)?;
        for child in &parent.children {
            if let Some((_, other)) = &child.bound
                && bounds.low < other.high
                && other.low < bounds.high
            {
                return Err(Error::new(
                    "42P17",
                    format!("partition \"{}\" would overlap partition \"{}\"", name.text, child.name),
                ));
            }
        }
        Ok((parent, at))
    }

    pub(super) fn attach_partition(&mut self, name: &Name, bounds: &Bounds) -> Result<Answer, Error> {
        if self.known.temporary.find(name).is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        let (parent, at) = self.partition_parent(name, bounds)?;
        let sought = self.sought(name);
        let (child, entries) =
            self.close(sought)?.filter(|(t, _)| t.name == sought).ok_or_else(|| no_relation(&name.shown()))?;
        child.require_plain()?;
        if child.columns != parent.columns
            || child.view.is_some()
            || child.sequence.is_some()
            || !child.indexes.is_empty()
            || !child.triggers.is_empty()
            || !child.checks.is_empty()
            || !child.foreign.is_empty()
        {
            return Err(Error::unsupported("attaching a table with a different definition"));
        }
        let rows =
            self.turn.view().scan(self.transaction.xid, child.number).ok_or_else(|| misfit("missing partition"))?;
        for (_, row) in rows {
            self.limits.check()?;
            if !bounds.accepts(&row[at]) {
                return Err(Error::new(
                    "23514",
                    format!("partition constraint of relation \"{}\" is violated by some row", child.name),
                )
                .relation(&child.name));
            }
        }
        let mut child = (*child).clone();
        child.bound = Some((at, bounds.clone()));
        self.write_definition(entries, &child)?;
        self.tagged("ALTER TABLE")
    }

    /// Close the parent before expanding DROP or TRUNCATE so no new child can
    /// appear between reading the catalog and changing the tables.
    pub(super) fn with_partitions(&mut self, names: &[Name], only: &[usize]) -> Result<Vec<Name>, Error> {
        let mut all = names.to_vec();
        for (i, name) in names.iter().enumerate() {
            let target = self.sought(name);
            if target == super::catalog::SCHEMA_NAME {
                continue;
            }
            let rows = self.claim(target, true)?;
            if rows.is_empty() {
                continue;
            }
            let table = match self.kept().read(&rows) {
                Ok(table) => table,
                // DROP also works on a table with a type that only a newer version knows.
                Err(error) if error.code == "0A000" => continue,
                Err(error) => return Err(error),
            };
            if table.bound.is_none() && table.range.is_none() {
                continue;
            }
            let owner = table.bound.as_ref().map_or(target, |(_, b)| &b.parent.text);
            self.claim(owner, true)?;
            self.guard_objects()?;
            if table.range.is_some() {
                if only.contains(&i) {
                    return Err(Error::new("42809", "cannot truncate only a partitioned table")
                        .hint("Do not specify the ONLY keyword, or use TRUNCATE ONLY on the partitions directly."));
                }
                let parent = self.with_children(table, false)?;
                for child in &parent.children {
                    if !all.iter().any(|name| name.text == child.name) {
                        all.push(Name::known(&child.name));
                    }
                }
            }
        }
        Ok(all)
    }
}
