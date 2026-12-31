//! A range parent has no rows of its own. Each child is an engine table with
//! the same columns. Its catalog entry records the parent and the two bounds.

use super::ast::{Bounds, CreateTable, IndexKey, Name};
use super::catalog::{Index, Table, misfit};
use super::define::no_relation;
use super::define::{Draft, free_name, joined};
use super::run::{Work, clipped};
use super::schema::bare;
use crate::{Answer, Error, Type, Value};
use std::sync::Arc;

impl Bounds {
    pub(super) fn accepts(&self, value: &Value) -> bool {
        matches!(value,Value::Int(n) if (self.low..self.high).contains(n))
    }
}

impl Index {
    fn matches_parent(&self, index: &Index) -> bool {
        self.key == index.key
            && self.columns == index.columns
            && self.unique == index.unique
            && self.primary == index.primary
            && self.is_key == index.is_key
            && self.exclusion == index.exclusion
            && self.included == index.included
            && self.descending == index.descending
            && self.nulls_equal == index.nulls_equal
    }
}

impl Table {
    pub(super) fn check_partition_index(&self, index: &Index) -> Result<(), Error> {
        let Some(at) = self.range else { return Ok(()) };
        if !matches!(index.key, IndexKey::Direct | IndexKey::Expression(..)) {
            return Err(Error::unsupported("this index on a partitioned table"));
        }
        // Child trees enforce uniqueness only if equal keys route to the same child.
        let plain = |(i, &column): (usize, &usize)| column == at && index.key.function(i).is_none();
        if index.unique && !index.parts().iter().enumerate().any(plain) {
            let kind = if index.primary { "PRIMARY KEY" } else { "UNIQUE" };
            return Err(Error::new(
                "0A000",
                format!("{kind} constraint on partitioned table must include all partitioning columns"),
            )
            .detail(format!(
                r#"{kind} constraint on table "{}" lacks column "{}" which is part of the partition key."#,
                bare(&self.name),
                self.columns[at].name.text
            )));
        }
        Ok(())
    }

    pub(super) fn set_range(&mut self, create: &CreateTable) -> Result<(), Error> {
        let Some(key) = &create.range else { return Ok(()) };
        let at = self.column(&key.text).ok_or_else(|| {
            Error::new("42703", format!("column \"{}\" named in partition key does not exist", key.text)).at(key.at)
        })?;
        if !matches!(self.columns[at].kind, Type::Int2 | Type::Int4 | Type::Int8) {
            return Err(Error::unsupported("noninteger partition keys"));
        }
        if create.keys.iter().any(|key| key.exclusion)
            || create.columns.iter().any(|c| c.identity.is_some() || c.generated.is_some() || c.domain.is_some())
        {
            return Err(Error::unsupported(
                "exclusions, identities, domains or computed columns on partitioned tables",
            ));
        }
        // Sequence defaults need a separate restore step after all tables exist.
        for expr in self.columns.iter_mut().filter_map(|c| c.default.as_mut()) {
            let mut counts = false;
            expr.each(&mut |part| {
                counts |=
                    matches!(&part.node, super::ast::Node::Call(call) if super::parse::asks_sequence(&call.name.text))
            });
            if counts {
                return Err(Error::unsupported("sequence defaults on partitioned tables"));
            }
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

    pub(super) fn route(self: &Arc<Self>, row: &[Value], work: &Work) -> Result<&Arc<Self>, Error> {
        if let Some(at) = self.range {
            return self
                .children
                .iter()
                .find(|child| child.bound.as_ref().is_some_and(|(_, b)| b.accepts(&row[at])))
                .ok_or_else(|| {
                    let value = self.columns[at].kind.print(&row[at]).unwrap_or_else(|| "null".into());
                    Error::new("23514", format!("no partition of relation \"{}\" found for row", bare(&self.name)))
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
                format!("new row for relation \"{}\" violates partition constraint", bare(&self.name)),
            )
            .detail(format!("Failing row contains ({}).", values.join(", ")))
            .relation(&self.name));
        }
        Ok(self)
    }
}

impl Work<'_> {
    fn copy_index(&mut self, child: &mut Table, index: &Index) -> Result<(), Error> {
        if let Some(existing) = child.indexes.iter_mut().find(|i| i.parent.is_none() && i.matches_parent(index)) {
            existing.parent = Some(index.name.clone());
            return Ok(());
        }
        if index.primary && child.indexes.iter().any(|i| i.primary) {
            return Err(Error::new(
                "42P16",
                format!(r#"multiple primary keys for table "{}" are not allowed"#, bare(&child.name)),
            ));
        }
        let label = if index.primary {
            "pkey"
        } else if index.is_key {
            "key"
        } else {
            "idx"
        };
        let columns = if index.primary {
            String::new()
        } else if matches!(index.key, IndexKey::Expression(..)) {
            index.key.labels(child, &index.columns).join("_")
        } else {
            joined(child, &index.columns)
        };
        let name = free_name(&child.name, &columns, label, |name| self.is_taken(child, name) || name == index.name);
        child.indexes.push(Index {
            name,
            number: child.indexes.len(),
            parent: Some(index.name.clone()),
            ..index.clone()
        });
        Ok(())
    }

    pub(super) fn child_indexes(&mut self, table: &Table, index: &Index, add: bool) -> Result<(), Error> {
        if table.range.is_none() {
            return Ok(());
        }
        self.guard_objects()?;
        let listing = self.kept().list(self.turn.view(), self.transaction.xid);
        for child in listing.partitions(&table.name)? {
            let (child, entries) = self.close(&child.name)?.ok_or_else(|| misfit("missing partition"))?;
            let mut draft = Draft::of(&child);
            if add {
                self.copy_index(&mut draft.table, index)?;
            } else {
                draft.table.indexes.retain(|i| i.parent.as_deref() != Some(&index.name));
            }
            self.put(&child, entries, draft)?;
        }
        Ok(())
    }

    pub(super) fn with_children(&mut self, mut table: Arc<Table>, writing: bool) -> Result<Arc<Table>, Error> {
        let Some(at) = table.range else { return Ok(table) };
        let listing = self.kept().list(self.turn.view(), self.transaction.xid);
        let children = listing.partitions(&table.name)?;
        for child in &children {
            if child.bound.as_ref().map(|pair| pair.0) != Some(at)
                || child.columns != table.columns
                || child.checks != table.checks
                || child.foreign != table.foreign
                || child.range.is_some()
            {
                return Err(misfit("partition columns differ from the parent"));
            }
            if child.indexes.iter().filter(|i| i.parent.is_some()).count() != table.indexes.len()
                || table.indexes.iter().any(|parent| {
                    !child.indexes.iter().any(|i| i.parent.as_deref() == Some(&parent.name) && i.matches_parent(parent))
                })
            {
                return Err(misfit("partition indexes differ from the parent"));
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

    /// Constraints on the root must hold even for statements naming a leaf directly.
    pub(super) fn copy_foreign(&mut self, table: &Table) -> Result<(), Error> {
        if table.range.is_none() {
            return Ok(());
        }
        self.guard_objects()?;
        let listing = self.kept().list(self.turn.view(), self.transaction.xid);
        for child in listing.partitions(&table.name)? {
            let (child, entries) = self.close(&child.name)?.ok_or_else(|| misfit("missing partition"))?;
            let mut next = (*child).clone();
            next.foreign = table.foreign.clone();
            self.write_definition(entries, &next)?;
        }
        Ok(())
    }

    pub(super) fn create_partition(&mut self, name: &Name, skip: bool, bounds: &Bounds) -> Result<Answer, Error> {
        let name = self.for_create(name)?;
        if self.is_there(&name, skip)? {
            return self.tagged("CREATE TABLE");
        }
        let (parent, at) = self.partition_parent(&name, bounds)?;
        let mut table = Table {
            name: name.text,
            owner: self.creator(),
            columns: parent.columns.clone(),
            checks: parent.checks.clone(),
            foreign: parent.foreign.clone(),
            bound: Some((at, Bounds { parent: Name::new(&parent.name, 0), ..*bounds })),
            ..Table::default()
        };
        for index in &parent.indexes {
            self.copy_index(&mut table, index)?;
        }
        self.put_new(table, Vec::new())?;
        self.tagged("CREATE TABLE")
    }

    fn partition_parent(&mut self, name: &Name, bounds: &Bounds) -> Result<(Arc<Table>, usize), Error> {
        if self.known.temporary.find(&bounds.parent).is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        self.require_schema_usage(&bounds.parent)?;
        let resolved = self.sought(&bounds.parent);
        let target = resolved.as_str();
        let (parent, _) =
            self.close(target)?.filter(|(t, _)| t.name == target).ok_or_else(|| no_relation(&bounds.parent.shown()))?;
        self.require_owner(&parent)?;
        let Some(at) = parent.range else {
            return Err(Error::new("42P17", format!("\"{}\" is not partitioned", bare(target))));
        };
        self.guard_objects()?;
        if bounds.low >= bounds.high {
            return Err(Error::new(
                "42P17",
                format!("empty range bound specified for partition \"{}\"", bare(&name.text)),
            )
            .at(bounds.low_at)
            .detail(format!(
                "Specified lower bound ({}) is greater than or equal to upper bound ({}).",
                bounds.low, bounds.high
            )));
        }
        for value in [bounds.low, bounds.high] {
            parent.columns[at].kind.parse(&value.to_string())?;
        }
        let parent = self.with_children(parent, false)?;
        let overlaps = parent.children.iter().filter_map(|child| {
            let (_, other) = child.bound.as_ref()?;
            (bounds.low < other.high && other.low < bounds.high).then_some((other.low, child))
        });
        if let Some((low, child)) = overlaps.min_by_key(|(low, _)| *low) {
            return Err(Error::new(
                "42P17",
                format!("partition \"{}\" would overlap partition \"{}\"", bare(&name.text), bare(&child.name)),
            )
            .at(if bounds.low < low { bounds.high_at } else { bounds.low_at }));
        }
        Ok((parent, at))
    }

    pub(super) fn attach_partition(&mut self, name: &Name, bounds: &Bounds) -> Result<Answer, Error> {
        if self.known.temporary.find(name).is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        let (parent, at) = self.partition_parent(name, bounds)?;
        self.require_schema_usage(name)?;
        let resolved = self.sought(name);
        let sought = resolved.as_str();
        let (child, entries) =
            self.close(sought)?.filter(|(t, _)| t.name == sought).ok_or_else(|| no_relation(&name.shown()))?;
        self.require_owner(&child)?;
        child.require_plain()?;
        if child.columns != parent.columns
            || child.view.is_some()
            || child.sequence.is_some()
            || child.indexes.iter().any(|i| i.is_key && !parent.indexes.iter().any(|p| i.matches_parent(p)))
            || !child.triggers.is_empty()
            || child.checks != parent.checks
            || !child.foreign.is_empty()
        {
            return Err(Error::unsupported("attaching a table with a different definition"));
        }
        let rows =
            self.turn.view().scan(self.transaction.xid, child.number).ok_or_else(|| misfit("missing partition"))?;
        for (_, row) in rows {
            self.limits.check()?;
            for key in &parent.foreign {
                self.check_parent(&child, key, &row)?;
            }
            if !bounds.accepts(&row[at]) {
                return Err(Error::new(
                    "23514",
                    format!("partition constraint of relation \"{}\" is violated by some row", bare(&child.name)),
                )
                .relation(&child.name));
            }
        }
        let mut draft = Draft::of(&child);
        draft.table.bound = Some((at, Bounds { parent: Name::new(&parent.name, 0), ..*bounds }));
        draft.table.foreign = parent.foreign.clone();
        for index in &parent.indexes {
            self.copy_index(&mut draft.table, index)?;
        }
        self.put(&child, entries, draft)?;
        self.tagged("ALTER TABLE")
    }

    /// Close the parent before expanding DROP or TRUNCATE so no new child can
    /// appear between reading the catalog and changing the tables.
    pub(super) fn with_partitions(&mut self, names: &[Name], only: &[usize]) -> Result<Vec<Name>, Error> {
        let mut all = names.to_vec();
        for (i, name) in names.iter().enumerate() {
            let resolved = self.sought(name);
            let target = resolved.as_str();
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
                    if !all.iter().any(|name| self.sought(name) == child.name) {
                        all.push(Name::known(&child.name));
                    }
                }
            }
        }
        Ok(all)
    }
}
