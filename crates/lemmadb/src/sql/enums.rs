//! Enum definitions live in the transactional catalog. An expression compares the rank first
//! and keeps the label after it for output. Ranks are local to a statement, never stored in rows.

use super::ast::{EnumAction, Name, Statement, TypeMove};
use super::catalog::{SCHEMA, entry, misfit, row_named, statement, text_at};
use super::run::{Row, Work, failure, size_in_log};
use super::schema::{physical, stored};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;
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

impl Labels {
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
        Ok(Value::Text([&(rank as u32).to_be_bytes()[..], label.as_bytes()].concat()))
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
        let Some((id, _)) = found.filter(|(_, row)| is_enum(text_at(row, 0))) else {
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.shown())).at(name.at));
        };
        if id > 1_000_000_000 {
            return Err(Error::unsupported("more enum type identifiers"));
        }
        Ok(Type::Enum(id as u32))
    }

    pub fn labels(&mut self, id: u32) -> Result<Labels, Error> {
        self.turn.read_definition(self.transaction.view());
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
        let row = if is_domain {
            let (_, domain) = super::domains::definition(&row)?;
            self.move_domain_columns(&old, &new, &domain)?;
            let row = domain.row(&new);
            super::domains::definition(&row)?;
            row
        } else {
            let mut labels = definition(id, &row)?;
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
        let Some((id, row)) = self.type_entry(name)?.filter(|(_, row)| is_enum(text_at(row, 0))) else {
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
                self.drop_entry(id)?;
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
