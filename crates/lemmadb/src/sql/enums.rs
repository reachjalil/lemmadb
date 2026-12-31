//! Enum definitions live in the transactional catalog. An expression compares the rank first
//! and keeps the label after it for output. An order or label change replaces those bytes in the same transaction.

use super::ast::{ColumnDef, EnumAction, Expr, Name, Node, Statement, TypeMove};
use super::catalog::{SCHEMA, Table, entry, misfit, number_at, row_named, statement, text_at};
use super::run::{Row, Work, failure, size_in_log};
use super::schema::{physical, stored};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use std::collections::HashSet;

// Longer than a SQL identifier. Relation lookups cannot find this namespace.
pub fn key(name: &str) -> String {
    format!("{:64}{name}", "enum:")
}

pub(super) fn is_enum(kind: &str) -> bool {
    matches!(kind, "enum" | "ordered-enum" | "schema-enum" | "schema-ordered-enum")
}

pub(super) fn in_schema(name: &Name) -> bool {
    name.schema.is_some() && !name.is_in("public")
}

/// Store both the catalog identity used in expressions and the name that must still resolve to it.
pub(super) fn binding(kind: &str, table: &str, at: usize, name: &Name, id: u32) -> Row {
    let key = format!("{:64}{at}:{table}", format!("{kind}:"));
    entry(kind, &key, table, at, Some(format!("{id}:{}", physical(name))))
}

pub(super) fn bound(row: &[Value]) -> Result<(Name, u32), Error> {
    if let Some((id, full)) = text_at(row, 4).split_once(':')
        && let Ok(id @ 1..=1_000_000_000) = id.parse::<u32>()
    {
        let name = stored(full);
        let expected = binding(text_at(row, 0), text_at(row, 2), number_at(row, 3), &name, id);
        if [1, 4].iter().all(|&i| text_at(row, i) == text_at(&expected, i)) {
            return Ok((name, id));
        }
    }
    Err(misfit("invalid named type column binding"))
}

pub struct Labels {
    pub id: u64,
    pub name: Name,
    pub labels: Vec<String>,
    /// Creation index and sort position, both of which survive a rename.
    pub order: Vec<(usize, f32)>,
}

fn validate(labels: &[String]) -> Result<(), Error> {
    let mut unique = HashSet::new();
    for label in labels {
        if label.len() > 63 {
            return Err(Error::new("42602", format!("invalid enum label \"{label}\""))
                .detail("Labels must be 63 bytes or less."));
        }
        if !unique.insert(label) {
            return Err(Error::new("42710", format!("enum label \"{label}\" already exists")));
        }
    }
    Ok(())
}

fn positions(row: &[Value], count: usize) -> Option<Vec<(usize, f32)>> {
    if matches!(text_at(row, 0), "enum" | "schema-enum") {
        return Some((0..count).map(|i| (i, (i + 1) as f32)).collect());
    }
    let (_, order) = text_at(row, 4).strip_suffix("*/")?.rsplit_once(" /*")?;
    let read = |item: &str| {
        let (index, value) = item.split_once(':')?;
        Some((index.parse().ok()?, value.parse::<f32>().ok()?))
    };
    let order: Vec<_> = order.split(' ').map(read).collect::<Option<_>>()?;
    let mut seen = HashSet::new();
    (order.len() == count
        && order.iter().all(|&(i, value)| i < count && seen.insert(i) && value.is_finite())
        && order.windows(2).all(|pair| pair[0].1 < pair[1].1))
    .then_some(order)
}

pub(super) fn definition(id: u64, row: &[Value]) -> Result<Labels, Error> {
    if let Some(Statement::Enum(name, EnumAction::Create(labels))) = statement(row)?
        && matches!(row[3], Value::Int(0))
        && text_at(row, 1) == key(&physical(&name))
        && text_at(row, 2) == text_at(row, 1)
        && validate(&labels).is_ok()
        && let Some(order) = positions(row, labels.len())
    {
        let found = Labels { id, name, labels, order };
        let expected = found.row();
        if text_at(row, 0) == text_at(&expected, 0) && text_at(row, 4) == text_at(&expected, 4) {
            return Ok(found);
        }
    }
    Err(misfit("invalid enum definition"))
}

/// A label and its rank form one index key. A mismatch would also give a wrong comparison on a scan.
pub(super) fn check_columns(db: &Db, xid: u64, table: &Table) -> Result<(), Error> {
    let mut columns = Vec::new();
    for (at, column) in table.columns.iter().enumerate() {
        let Type::Enum(id) = column.kind else { continue };
        let row = db.get(xid, SCHEMA, id.into()).ok_or_else(|| misfit("missing enum type"))?;
        let labels = definition(id.into(), &row)?;
        if column.domain.as_ref().map(physical) != Some(physical(&labels.name)) {
            return Err(misfit("enum column refers to another type"));
        }
        columns.push((at, labels));
    }
    for (_, row) in db.scan(xid, table.number).ok_or_else(|| misfit("missing enum table"))? {
        for (at, labels) in &columns {
            labels.rank(&row[*at])?;
        }
    }
    Ok(())
}

impl Labels {
    fn rank(&self, value: &Value) -> Result<Option<usize>, Error> {
        if matches!(value, Value::Null) {
            return Ok(None);
        }
        if let Value::Text(bytes) = value
            && let Some((rank, text)) = bytes.split_first_chunk::<4>()
        {
            let rank = u32::from_be_bytes(*rank) as usize;
            if self.labels.get(rank).is_some_and(|label| label.as_bytes() == text) {
                return Ok(Some(rank));
            }
        }
        Err(misfit("invalid stored enum value"))
    }

    fn image(&self, rank: usize) -> Value {
        Value::Text([&(rank as u32).to_be_bytes()[..], self.labels[rank].as_bytes()].concat())
    }

    pub(super) fn sql(&self) -> String {
        Statement::Enum(self.name.clone(), EnumAction::Create(self.labels.clone())).to_string()
    }

    pub(super) fn row(&self) -> Row {
        let key = key(&physical(&self.name));
        let named = in_schema(&self.name);
        let mut sql = self.sql();
        if self.order.iter().enumerate().all(|(at, &(i, value))| i == at && value == (at + 1) as f32) {
            return entry(if named { "schema-enum" } else { "enum" }, &key, &key, 0, Some(sql));
        }
        // CREATE alone loses fractional positions. Older readers must refuse this kind of entry.
        let order: Vec<_> = self.order.iter().map(|(i, value)| format!("{i}:{value}")).collect();
        sql.push_str(&format!(" /*{}*/", order.join(" ")));
        entry(if named { "schema-ordered-enum" } else { "ordered-enum" }, &key, &key, 0, Some(sql))
    }

    fn insert(&mut self, at: usize, label: String) -> Result<(), Error> {
        let count = self.order.len();
        let next = |order: &[(usize, f32)]| match at {
            0 => Some(order.first().map_or(1.0, |(_, value)| value - 1.0)),
            _ if at == count => Some(order[at - 1].1 + 1.0),
            _ => {
                let (left, right) = (order[at - 1].1, order[at].1);
                let middle = (left + right) / 2.0;
                (left < middle && middle < right).then_some(middle)
            }
        };
        // PostgreSQL renumbers when there is no representable real between adjacent labels.
        if next(&self.order).is_none() {
            for (i, (_, value)) in self.order.iter_mut().enumerate() {
                *value = (i + 1) as f32;
            }
        }
        let value = next(&self.order).ok_or_else(|| Error::unsupported("more enum positions"))?;
        self.order.insert(at, (count, value));
        self.labels.insert(at, label);
        Ok(())
    }

    pub fn value(&self, label: &str, work: &Work) -> Result<Value, Error> {
        let Some(rank) = self.labels.iter().position(|item| item == label) else {
            return Err(Error::new(
                "22P02",
                format!("invalid input value for enum {}: \"{label}\"", work.type_display(&self.name)),
            ));
        };
        self.at(rank, work)
    }
    pub fn at(&self, rank: usize, work: &Work) -> Result<Value, Error> {
        work.limits.check()?;
        let label = &self.labels[rank];
        if work.transaction.new_labels.contains(&(self.id, label.to_string())) {
            return Err(Error::new(
                "55P04",
                format!("unsafe use of new value \"{label}\" of enum type {}", work.type_display(&self.name)),
            )
            .hint("New enum values must be committed before they can be used."));
        }
        Ok(self.image(rank))
    }
}

impl Work<'_> {
    pub(super) fn new_type_name(&mut self, name: &Name) -> Result<Name, Error> {
        let full = self.for_create(name).map_err(|error| Error { at: None, ..error })?.text;
        let xid = self.transaction.xid;
        if Type::named(&name.text).is_some()
            || row_named(self.turn.view(), xid, &key(&full)).is_some()
            || row_named(self.turn.view(), xid, &full).is_some()
        {
            return Err(Error::new("42710", format!("type \"{}\" already exists", name.text)));
        }
        Ok(stored(&full))
    }

    /// Resolve types on the search path independently of the relation namespace.
    fn find_type(&self, name: &Name) -> Option<(u64, Row)> {
        let db = self.turn.view();
        let xid = self.transaction.xid;
        if name.schema.is_some() {
            return row_named(db, xid, &key(&physical(name)));
        }
        for schema in self.path_names() {
            let full = super::schema::join(&schema, &name.text);
            if let Some(found) = row_named(db, xid, &key(&full)) {
                return Some(found);
            }
            // A table or view has a composite type with its own name.
            if row_named(db, xid, &full)
                .is_some_and(|(_, row)| matches!(super::catalog::sort_of(&row), "table" | "view" | "materialized view"))
            {
                break;
            }
        }
        None
    }

    pub(super) fn type_entry(&mut self, name: &Name) -> Result<Option<(u64, Row)>, Error> {
        self.turn.read_definition(self.transaction.view());
        if let Some(schema) = &name.schema
            && !matches!(schema.as_str(), "public" | "pg_catalog" | "information_schema" | "pg_toast")
            && !self.has_schema(schema)
        {
            return Err(Error::new("3F000", format!("schema \"{schema}\" does not exist")).at(name.at));
        }
        self.require_schema_usage(name)?;
        Ok(self.find_type(name))
    }

    pub(super) fn type_display(&self, name: &Name) -> String {
        let bare = Name::new(&name.text, 0);
        if self.find_type(&bare).is_some_and(|(_, row)| text_at(&row, 1) == key(&physical(name))) {
            bare.to_string()
        } else {
            super::schema::qualified(&physical(name)).to_string()
        }
    }

    pub fn enum_type(&mut self, name: &Name) -> Result<Type, Error> {
        let found = self.type_entry(name)?;
        if found.as_ref().is_some_and(|(_, row)| text_at(row, 0) == "composite") {
            return Err(Error::unsupported("a column of a composite type").at(name.at));
        }
        let Some((id, _)) = found.filter(|(_, row)| is_enum(text_at(row, 0))) else {
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.shown())).at(name.at));
        };
        if id > 1_000_000_000 {
            return Err(Error::unsupported("more enum type identifiers"));
        }
        Ok(Type::Enum(id as u32))
    }

    pub(super) fn named_column(&mut self, column: &mut ColumnDef, name: &Name) -> Result<(), Error> {
        if let Some((id, row)) = self.type_entry(name)?
            && text_at(&row, 0) == "composite"
        {
            if id > 1_000_000_000 {
                return Err(Error::unsupported("more composite type identifiers"));
            }
            if column.generated.is_some() {
                return Err(Error::unsupported("a generated composite column").at(name.at));
            }
            column.kind = Type::Composite(id as u32);
            column.domain = Some(super::composite::definition(&row)?.name);
            return Ok(());
        }
        column.kind = self.enum_type(name)?;
        let Type::Enum(id) = column.kind else { unreachable!() };
        column.domain = Some(self.labels(id)?.name);
        Ok(())
    }

    pub(super) fn enum_default(&mut self, column: &mut ColumnDef) -> Result<(), Error> {
        if let Some(default) = &mut column.default {
            // The column already identifies the type, even under a different search path.
            if let Node::NamedCast(inner, target) = &default.node
                && self.enum_type(target)? == column.kind
            {
                *default = *inner.clone();
            }
            if !matches!(default.node, Node::Null | Node::Text(_)) {
                return Err(Error::unsupported("a nonliteral enum default").at(default.at));
            }
        }
        Ok(())
    }

    pub fn labels(&mut self, id: u32) -> Result<Labels, Error> {
        self.turn.read_definition(self.transaction.view());
        self.read_labels(id)
    }

    pub(super) fn type_label(&self, kind: Type) -> String {
        if let Type::Composite(id) = kind.each()
            && let Ok(shape) = self.shape(id)
        {
            let suffix = if kind.element().is_some() { "[]" } else { "" };
            return format!("{}{suffix}", self.type_display(&shape.name));
        }
        if let Type::Enum(id) = kind.each()
            && let Ok(labels) = self.read_labels(id)
        {
            let suffix = if kind.element().is_some() { "[]" } else { "" };
            return format!("{}{suffix}", self.type_display(&labels.name));
        }
        kind.name().into()
    }

    pub(super) fn read_labels(&self, id: u32) -> Result<Labels, Error> {
        let id = u64::from(id);
        let row = self
            .turn
            .view()
            .get(self.transaction.xid, SCHEMA, id)
            .ok_or_else(|| Error::new("42704", "enum type no longer exists"))?;
        definition(id, &row)
    }

    /// Both ALTER TYPE and ALTER DOMAIN keep the type and implicit array identifiers.
    pub(super) fn move_type(&mut self, name: &Name, change: &TypeMove, domain_only: bool) -> Result<Answer, Error> {
        let tag = if domain_only { "ALTER DOMAIN" } else { "ALTER TYPE" };
        let Some((id, row)) = self.type_entry(name)? else {
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.shown())));
        };
        let full = text_at(&row, 1).strip_prefix(&key("")).ok_or_else(|| misfit("invalid type name"))?;
        let old = stored(full);
        let is_domain = super::domains::is_domain(text_at(&row, 0));
        if domain_only && !is_domain {
            return Err(Error::new("42809", format!("{} is not a domain", self.type_display(&old))));
        }
        let schema = old.schema.as_deref().unwrap_or("public");
        let wanted = match change {
            TypeMove::Rename(target) => target.clone().of(Name::new(schema, 0)),
            TypeMove::SetSchema(target) if target.text == schema => return self.tagged(tag),
            TypeMove::SetSchema(target) => old.clone().of(target.clone()),
        };
        let new = self.new_type_name(&wanted).map_err(|mut error| {
            if error.code == "42710"
                && let TypeMove::SetSchema(target) = change
            {
                error.message.push_str(&format!(" in schema \"{}\"", target.text));
            }
            error
        })?;
        let row = if text_at(&row, 0) == "composite" {
            let mut shape = super::composite::definition(&row)?;
            self.move_type_columns(&old, &new, None)?;
            shape.name = new;
            shape.row()
        } else if is_domain {
            let (_, domain) = super::domains::definition(&row)?;
            self.move_type_columns(&old, &new, Some(&domain))?;
            let row = domain.row(&new);
            super::domains::definition(&row)?;
            row
        } else {
            let mut labels = definition(id, &row)?;
            self.move_type_columns(&old, &new, None)?;
            labels.name = new;
            let row = labels.row();
            definition(id, &row)?;
            row
        };
        let size = size_in_log(&row);
        match self.turn.update(self.transaction.xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size)?,
            Outcome::Blocked(_) | Outcome::Missing => return Err(failure(Outcome::Conflict)),
            other => return Err(failure(other)),
        }
        self.tagged(tag)
    }

    /// The creation index identifies the same label before and after either kind of edit.
    fn rewrite_enum(&mut self, old: &Labels, new: &Labels) -> Result<(), Error> {
        if new.labels.starts_with(&old.labels) {
            return Ok(());
        }
        let mut ranks = vec![0; new.labels.len()];
        for (rank, &(index, _)) in new.order.iter().enumerate() {
            ranks[index] = rank;
        }
        let ranks: Vec<_> = old.order.iter().map(|&(index, _)| ranks[index]).collect();
        let tables = self.close_type_tables(&old.name)?;
        for name in tables {
            let (before, entries) = self.close(&name)?.ok_or_else(|| failure(Outcome::Conflict))?;
            let mut table = Table::clone(&before);
            let mut columns = Vec::new();
            for (at, column) in table.columns.iter_mut().enumerate() {
                if column.kind != Type::Enum(old.id as u32) {
                    continue;
                }
                self.check_unread(&name, at, &column.name.text)?;
                if let Some(Expr { node: Node::Text(label), .. }) = &mut column.default {
                    let at =
                        old.labels.iter().position(|v| v == label).ok_or_else(|| misfit("invalid enum default"))?;
                    label.clone_from(&new.labels[ranks[at]]);
                }
                columns.push(at);
            }
            if !table.checks.is_empty()
                || !table.triggers.is_empty()
                || table.columns.iter().any(|c| c.generated.is_some())
            {
                return Err(Error::unsupported("rewriting enums with stored expressions"));
            }
            self.rewrite_enum_rows(&table, &columns, old, new, &ranks)?;
            self.write_definition(entries, &table)?;
        }
        Ok(())
    }

    fn rewrite_enum_rows(
        &mut self,
        table: &Table,
        columns: &[usize],
        old: &Labels,
        new: &Labels,
        ranks: &[usize],
    ) -> Result<(), Error> {
        let xid = self.transaction.xid;
        let rows = self.turn.view().scan(xid, table.number).ok_or_else(|| misfit("missing enum table"))?;
        for (id, mut row) in rows {
            self.limits.check()?;
            let mut changed = false;
            for &at in columns {
                let Some(rank) = old.rank(&row[at])? else { continue };
                let target = ranks[rank];
                if target != rank || new.labels[target] != old.labels[rank] {
                    row[at] = new.image(target);
                    changed = true;
                }
            }
            if changed {
                row.truncate(table.columns.len());
                table.append_keys(&mut row);
                self.wrote(size_in_log(&row))?;
                match self.turn.update(xid, table.number, id, row) {
                    Outcome::Done => {}
                    other => return Err(failure(other)),
                }
            }
        }
        Ok(())
    }

    pub fn change_enum(&mut self, name: &Name, action: &EnumAction) -> Result<Answer, Error> {
        let xid = self.transaction.xid;
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        if let EnumAction::Move(change) = action {
            return self.move_type(name, change, false);
        }
        if let EnumAction::Create(labels) = action {
            let name = self.new_type_name(name)?;
            let key = key(&physical(&name));
            validate(labels)?;
            let sql = Statement::Enum(name.clone(), EnumAction::Create(labels.clone())).to_string();
            let row = entry(if in_schema(&name) { "schema-enum" } else { "enum" }, &key, &key, 0, Some(sql));
            definition(0, &row)?;
            self.add_entry(row)?;
            if let Some((id, _)) = row_named(self.turn.view(), xid, &key) {
                self.transaction.new_enums.insert(id);
            }
            return self.tagged("CREATE TYPE");
        }
        let found = self.type_entry(name)?;
        if let Some((id, row)) = &found
            && text_at(row, 0) == "composite"
        {
            let shape = super::composite::definition(row)?;
            if matches!(action, EnumAction::Drop(_)) {
                self.drop_type(*id, &shape.name)?;
                return self.tagged("DROP TYPE");
            }
            return Err(Error::new("42809", format!("{} is not an enum", self.type_display(&shape.name))));
        }
        let Some((id, row)) = found.filter(|(_, row)| is_enum(text_at(row, 0))) else {
            if matches!(action, EnumAction::Drop(true)) {
                self.notices.push(Error::new("00000", format!("type \"{}\" does not exist, skipping", name.shown())));
                return self.tagged("DROP TYPE");
            }
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.shown())));
        };
        let mut found = definition(id, &row)?;
        let labels = &found.labels;
        let position = |label: &str| {
            labels
                .iter()
                .position(|it| it == label)
                .ok_or_else(|| Error::new("22023", format!("\"{label}\" is not an existing enum label")))
        };
        match action {
            EnumAction::Drop(_) => {
                self.drop_type(id, &found.name)?;
                return self.tagged("DROP TYPE");
            }
            EnumAction::Add(label, place) => {
                let at = match place {
                    None => labels.len(),
                    Some((before, other)) => position(other)? + usize::from(!before),
                };
                found.insert(at, label.clone())?;
                if !self.transaction.new_enums.contains(&id) {
                    self.transaction.new_labels.insert((id, label.clone()));
                }
            }
            EnumAction::Rename(old, new) => {
                let at = position(old)?;
                found.labels[at] = new.clone();
                if self.transaction.new_labels.remove(&(id, old.clone())) {
                    self.transaction.new_labels.insert((id, new.clone()));
                }
            }
            EnumAction::Move(_) | EnumAction::Create(_) => unreachable!(),
        }
        validate(&found.labels)?;
        self.rewrite_enum(&definition(id, &row)?, &found)?;
        let row = found.row();
        definition(id, &row)?;
        let size = size_in_log(&row);
        match self.turn.update(xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size)?,
            Outcome::Blocked(_) | Outcome::Missing => return Err(failure(Outcome::Conflict)),
            other => return Err(failure(other)),
        }
        self.tagged("ALTER TYPE")
    }
}
