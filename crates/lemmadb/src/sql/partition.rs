//! A partitioned parent has no rows of its own. Each child is an engine table with
//! the same columns. Its catalog entry records the parent and the accepted values.

use super::ast::{Bounds, CreateTable, IndexKey, Name, Node, PartitionBy, PartitionValues};
use super::catalog::{Index, Kept, Table, misfit};
use super::define::no_relation;
use super::define::{Draft, free_name, joined};
use super::run::{Work, clipped};
use super::schema::bare;
use crate::{Answer, Error, Type, Value};
use std::sync::Arc;

/// PostgreSQL numbers leaves by their smallest non-null key, then NULL, then DEFAULT.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum First<'a> {
    Integer(i64),
    Text(&'a str),
    Flag(bool),
    Null,
    Default,
}

impl Bounds {
    pub(super) fn first(&self) -> First<'_> {
        match &self.values {
            PartitionValues::Range(low, _) => First::Integer(*low),
            PartitionValues::Default => First::Default,
            PartitionValues::List(values) => values
                .iter()
                .map(|item| match &item.node {
                    Node::Int(n) => First::Integer(*n),
                    Node::Text(t) => First::Text(t),
                    Node::Bool(b) => First::Flag(*b),
                    _ => First::Null,
                })
                .min()
                .unwrap_or(First::Null),
        }
    }

    pub(super) fn is_list(&self) -> bool {
        !matches!(self.values, PartitionValues::Range(..))
    }

    pub(super) fn valid(&self, kind: Type) -> bool {
        match &self.values {
            PartitionValues::Range(low, high) => low < high,
            PartitionValues::List(values) => {
                !values.is_empty()
                    && values.iter().all(|item| {
                        matches!(
                            (&item.node, kind),
                            (Node::Null, _)
                                | (Node::Int(_), Type::Int2 | Type::Int4 | Type::Int8)
                                | (Node::Text(_), Type::Text | Type::Varchar(_))
                                | (Node::Bool(_), Type::Bool)
                        )
                    })
            }
            PartitionValues::Default => true,
        }
    }

    fn normalize(&mut self, kind: Type) -> Result<(), Error> {
        let PartitionValues::List(values) = &mut self.values else { return Ok(()) };
        for item in values.iter_mut() {
            let text = match &item.node {
                Node::Null => continue,
                Node::Text(text) => text.clone(),
                Node::Int(n) if matches!(kind, Type::Int2 | Type::Int4 | Type::Int8) => n.to_string(),
                Node::Bool(_) if kind == Type::Bool => continue,
                _ => return Err(Error::unsupported("this list partition value").at(item.at)),
            };
            item.node = match kind.parse(&text).map_err(|e| e.at(item.at))? {
                Value::Int(n) => Node::Int(n),
                Value::Text(bytes) => {
                    Node::Text(String::from_utf8(bytes).map_err(|_| misfit("invalid list partition text"))?)
                }
                Value::Flag(b) => Node::Bool(b),
                Value::Null => Node::Null,
            };
        }
        let mut seen = std::collections::HashSet::new();
        values.retain(|item| seen.insert(item.to_string()));
        Ok(())
    }

    pub(super) fn catalog_text(&self, kind: Type) -> String {
        let number = |n: i64| if kind == Type::Int4 && n >= 0 { n.to_string() } else { format!("'{n}'") };
        match &self.values {
            PartitionValues::Range(low, high) => format!("FOR VALUES FROM ({}) TO ({})", number(*low), number(*high)),
            PartitionValues::List(values) => {
                let entries = values
                    .iter()
                    .map(|entry| match entry.node {
                        Node::Int(n) => number(n),
                        Node::Bool(b) => b.to_string(),
                        _ => entry.to_string(),
                    })
                    .collect::<Vec<_>>();
                format!("FOR VALUES IN ({})", entries.join(", "))
            }
            PartitionValues::Default => "DEFAULT".to_string(),
        }
    }

    fn accepts(&self, value: &Value) -> bool {
        match &self.values {
            PartitionValues::Range(low, high) => matches!(value,Value::Int(n) if (*low..*high).contains(n)),
            PartitionValues::List(values) => values.iter().any(|item| match (&item.node, value) {
                (Node::Null, Value::Null) => true,
                (Node::Int(n), Value::Int(v)) => n == v,
                (Node::Text(t), Value::Text(v)) => t.as_bytes() == v,
                (Node::Bool(b), Value::Flag(v)) => b == v,
                _ => false,
            }),
            PartitionValues::Default => false,
        }
    }

    pub(super) fn fits(&self, value: &Value, work: &Work) -> Result<bool, Error> {
        if self.values != PartitionValues::Default {
            return Ok(self.accepts(value));
        }
        let listing = work.listing.clone().unwrap_or_else(|| work.kept().list(work.turn.view(), work.transaction.xid));
        Ok(explicit(&listing.partitions(&self.parent.text)?, value).is_none())
    }
}

fn explicit<'a>(children: &'a [Arc<Table>], value: &Value) -> Option<&'a Arc<Table>> {
    children.iter().find(|child| child.bound.as_ref().is_some_and(|(_, b)| b.accepts(value)))
}

pub(super) fn destination<'a>(children: &'a [Arc<Table>], value: &Value) -> Option<&'a Arc<Table>> {
    explicit(children, value).or_else(|| children.iter().find(|child| child.is_default_partition()))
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
    pub(super) fn is_default_partition(&self) -> bool {
        self.bound.as_ref().is_some_and(|(_, b)| b.values == PartitionValues::Default)
    }

    pub(super) fn check_partition_index(&self, index: &Index) -> Result<(), Error> {
        let Some(at) = self.partition_key else { return Ok(()) };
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

    pub(super) fn set_partition(&mut self, create: &CreateTable) -> Result<(), Error> {
        let Some((by, key)) = &create.partition else { return Ok(()) };
        let at = self.column(&key.text).ok_or_else(|| {
            Error::new("42703", format!("column \"{}\" named in partition key does not exist", key.text)).at(key.at)
        })?;
        let kind = self.columns[at].kind;
        if !matches!(kind, Type::Int2 | Type::Int4 | Type::Int8) {
            if *by == PartitionBy::Range {
                return Err(Error::unsupported("noninteger partition keys"));
            }
            if !matches!(kind, Type::Text | Type::Varchar(_) | Type::Bool) {
                return Err(Error::unsupported("this list partition key type"));
            }
        }
        self.partition_by = *by;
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
        self.partition_key = Some(at);
        Ok(())
    }

    pub(super) fn require_plain(&self) -> Result<(), Error> {
        if self.partition_key.is_some() || self.bound.is_some() {
            return Err(Error::unsupported("changing partition definitions"));
        }
        Ok(())
    }

    pub(super) fn route(self: &Arc<Self>, row: &[Value], work: &Work) -> Result<&Arc<Self>, Error> {
        if let Some(at) = self.partition_key {
            return destination(&self.children, &row[at]).ok_or_else(|| {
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
            && !bounds.fits(&row[*at], work)?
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
        if table.partition_key.is_none() {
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

    /// A repeatable read can still see the old partition set. It must not route a
    /// write to the default after another transaction split that key out.
    fn check_partition_snapshot(&mut self, parent: &str) -> Result<(), Error> {
        if self.turn.definitions(self.transaction.view()).is_some() {
            return Ok(());
        }
        let snapshot = self.kept().list(self.turn.view(), self.transaction.xid).partitions(parent)?;
        let current = self.look(|db, xid| Kept::default().list(db, xid).partitions(parent))?;
        let same = snapshot.len() == current.len()
            && snapshot
                .iter()
                .all(|part| current.iter().any(|now| now.number == part.number && now.bound == part.bound));
        if same { Ok(()) } else { Err(Error::new("40001", "could not serialize access due to concurrent update")) }
    }

    pub(super) fn with_children(&mut self, mut table: Arc<Table>, writing: bool) -> Result<Arc<Table>, Error> {
        if writing
            && table.is_default_partition()
            && let Some((_, bounds)) = &table.bound
        {
            self.check_partition_snapshot(&bounds.parent.text)?;
            self.list();
        }
        if writing && table.partition_key.is_some() {
            self.check_partition_snapshot(&table.name)?;
        }
        let Some(at) = table.partition_key else { return Ok(table) };
        let listing = self.kept().list(self.turn.view(), self.transaction.xid);
        let mut children = listing.partitions(&table.name)?;
        if table.partition_by == PartitionBy::List {
            order_partitions(&mut children);
        }
        for child in &children {
            if child.bound.as_ref().map(|pair| pair.0) != Some(at)
                || child.bound.as_ref().is_some_and(|(_, b)| b.is_list() != (table.partition_by == PartitionBy::List))
                || child.columns != table.columns
                || child.checks != table.checks
                || child.foreign != table.foreign
                || child.partition_key.is_some()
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
        if table.partition_key.is_none() {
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
        let (parent, at, bounds) = self.partition_parent(&name, bounds)?;
        let mut table = Table {
            name: name.text,
            owner: self.creator(),
            columns: parent.columns.clone(),
            checks: parent.checks.clone(),
            foreign: parent.foreign.clone(),
            bound: Some((at, bounds)),
            ..Table::default()
        };
        for index in &parent.indexes {
            self.copy_index(&mut table, index)?;
        }
        self.put_new(table, Vec::new())?;
        self.tagged("CREATE TABLE")
    }

    fn partition_parent(&mut self, name: &Name, bounds: &Bounds) -> Result<(Arc<Table>, usize, Bounds), Error> {
        if self.known.temporary.find(&bounds.parent).is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        self.require_schema_usage(&bounds.parent)?;
        let resolved = self.sought(&bounds.parent);
        let target = resolved.as_str();
        let (parent, _) =
            self.close(target)?.filter(|(t, _)| t.name == target).ok_or_else(|| no_relation(&bounds.parent.shown()))?;
        self.require_owner(&parent)?;
        let Some(at) = parent.partition_key else {
            return Err(Error::new("42P17", format!("\"{}\" is not partitioned", bare(target))));
        };
        self.guard_objects()?;
        let parent = self.with_children(parent, false)?;
        let mut bounds = bounds.clone();
        bounds.parent = Name::new(&parent.name, 0);
        let kind = parent.columns[at].kind;
        if bounds.is_list() != (parent.partition_by == PartitionBy::List) {
            if bounds.values == PartitionValues::Default {
                return Err(Error::unsupported("a default range partition"));
            }
            let by = if bounds.is_list() { "range" } else { "list" };
            return Err(Error::new("42P16", format!("invalid bound specification for a {by} partition")).at(bounds.at));
        }
        bounds.normalize(kind)?;
        let leaf = bare(&name.text);
        match &bounds.values {
            PartitionValues::Range(low, high) => check_range(&parent, kind, leaf, &bounds, *low, *high)?,
            PartitionValues::List(values) => {
                for item in values {
                    self.limits.check()?;
                    for child in &parent.children {
                        if let Some((_, Bounds { values: PartitionValues::List(others), .. })) = &child.bound
                            && others.contains(item)
                        {
                            return Err(overlap(leaf, child, item.at));
                        }
                    }
                }
                if let Some(child) = parent.children.iter().find(|child| child.is_default_partition()) {
                    self.check_default(child, at, &bounds)?;
                }
            }
            PartitionValues::Default => {
                if let Some(child) = parent.children.iter().find(|child| child.is_default_partition()) {
                    let msg = format!(
                        r#"partition "{leaf}" conflicts with existing default partition "{}""#,
                        bare(&child.name)
                    );
                    return Err(Error::new("42P17", msg).at(bounds.at));
                }
            }
        }
        Ok((parent, at, bounds))
    }

    /// An explicit bound also narrows the constraint on the default partition.
    fn check_default(&mut self, child: &Table, at: usize, bounds: &Bounds) -> Result<(), Error> {
        let (locked, _) = self.close(&child.name)?.ok_or_else(|| misfit("missing default partition"))?;
        if locked.number != child.number || locked.bound != child.bound {
            return Err(Error::new("40001", "could not serialize access due to concurrent update"));
        }
        let rows = self
            .turn
            .view()
            .scan(self.transaction.xid, locked.number)
            .ok_or_else(|| misfit("missing default partition"))?;
        for (_, row) in rows {
            self.limits.check()?;
            if bounds.accepts(&row[at]) {
                let msg = format!(
                    r#"updated partition constraint for default partition "{}" would be violated by some row"#,
                    bare(&child.name)
                );
                return Err(Error::new("23514", msg).relation(&child.name));
            }
        }
        Ok(())
    }

    pub(super) fn attach_partition(&mut self, name: &Name, bounds: &Bounds) -> Result<Answer, Error> {
        if self.known.temporary.find(name).is_some() {
            return Err(Error::unsupported("temporary partitions"));
        }
        let (parent, at, bounds) = self.partition_parent(name, bounds)?;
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
            let accepts = if bounds.values == PartitionValues::Default {
                explicit(&parent.children, &row[at]).is_none()
            } else {
                bounds.accepts(&row[at])
            };
            if !accepts {
                return Err(Error::new(
                    "23514",
                    format!("partition constraint of relation \"{}\" is violated by some row", bare(&child.name)),
                )
                .relation(&child.name));
            }
        }
        let mut draft = Draft::of(&child);
        draft.table.bound = Some((at, bounds));
        draft.table.foreign = parent.foreign.clone();
        for index in &parent.indexes {
            self.copy_index(&mut draft.table, index)?;
        }
        self.put(&child, entries, draft)?;
        self.tagged("ALTER TABLE")
    }

    pub(super) fn detach_partition(&mut self, parent: &Name, name: &Name) -> Result<Answer, Error> {
        self.require_schema_usage(parent)?;
        self.require_schema_usage(name)?;
        let target = self.sought(parent);
        let (root, _) =
            self.close(&target)?.filter(|(t, _)| t.name == target).ok_or_else(|| no_relation(&parent.shown()))?;
        self.require_owner(&root)?;
        if root.partition_key.is_none() {
            return Err(Error::new("42P17", format!(r#""{}" is not partitioned"#, bare(&target))));
        }
        self.guard_objects()?;
        let child_name = self.sought(name);
        let (child, entries) =
            self.close(&child_name)?.filter(|(t, _)| t.name == child_name).ok_or_else(|| no_relation(&name.shown()))?;
        self.require_owner(&child)?;
        if !child.bound.as_ref().is_some_and(|(_, b)| b.parent.text == target) {
            let msg = format!(r#"relation "{}" is not a partition of relation "{}""#, bare(&child_name), bare(&target));
            return Err(Error::new("42P01", msg));
        }
        let listing = self.kept().list(self.turn.view(), self.transaction.xid);
        if listing.references(&target).next().is_some() || !root.foreign.is_empty() {
            return Err(Error::unsupported("detaching a partition with foreign key dependencies"));
        }
        let mut draft = Draft::of(&child);
        draft.table.bound = None;
        for index in &mut draft.table.indexes {
            index.parent = None;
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
            if table.bound.is_none() && table.partition_key.is_none() {
                continue;
            }
            let owner = table.bound.as_ref().map_or(target, |(_, b)| &b.parent.text);
            self.claim(owner, true)?;
            self.guard_objects()?;
            if table.partition_key.is_some() {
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

pub(super) fn order_partitions(leaves: &mut [Arc<Table>]) {
    fn first(table: &Table) -> Option<First<'_>> {
        table.bound.as_ref().map(|(_, b)| b.first())
    }
    leaves.sort_by(|a, b| first(a).cmp(&first(b)));
}

fn overlap(name: &str, child: &Table, at: usize) -> Error {
    Error::new("42P17", format!(r#"partition "{name}" would overlap partition "{}""#, bare(&child.name))).at(at)
}

fn check_range(parent: &Table, kind: Type, name: &str, bounds: &Bounds, low: i64, high: i64) -> Result<(), Error> {
    if low >= high {
        return Err(Error::new("42P17", format!(r#"empty range bound specified for partition "{name}""#))
            .at(bounds.low_at)
            .detail(format!("Specified lower bound ({low}) is greater than or equal to upper bound ({high}).")));
    }
    for value in [low, high] {
        kind.parse(&value.to_string())?;
    }
    let overlaps = parent.children.iter().filter_map(|child| {
        let (_, other) = child.bound.as_ref()?;
        let PartitionValues::Range(first, last) = other.values else { return None };
        (low < last && first < high).then_some((first, child))
    });
    if let Some((first, child)) = overlaps.min_by_key(|(first, _)| *first) {
        return Err(overlap(name, child, if low < first { bounds.high_at } else { bounds.low_at }));
    }
    Ok(())
}
