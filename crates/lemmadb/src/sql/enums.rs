//! Enum definitions live in the transactional catalog. An expression compares the rank first
//! and keeps the label after it for output. Ranks are local to a statement, never stored in rows.

use super::ast::{EnumAction, Name, Statement};
use super::catalog::{SCHEMA, entry, misfit, row_named, statement, text_at};
use super::run::{Row, Work, failure, size_in_log};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;
use std::collections::HashSet;

// Longer than a SQL identifier. Relation lookups cannot find this namespace.
pub fn key(name: &str) -> String {
    format!("{:64}{name}", "enum:")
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
    if text_at(row, 0) == "enum" {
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
        && text_at(row, 1) == key(&name.text)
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

    fn row(&self) -> Row {
        let key = key(&self.name.text);
        let mut sql = self.sql();
        if self.order.iter().enumerate().all(|(at, &(i, value))| i == at && value == (at + 1) as f32) {
            return entry("enum", &key, &key, 0, Some(sql));
        }
        // CREATE alone loses fractional positions. Older readers must refuse this kind of entry.
        let order: Vec<_> = self.order.iter().map(|(i, value)| format!("{i}:{value}")).collect();
        sql.push_str(&format!(" /*{}*/", order.join(" ")));
        entry("ordered-enum", &key, &key, 0, Some(sql))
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
            return Err(Error::new("22P02", format!("invalid input value for enum {}: \"{label}\"", self.name)));
        };
        self.at(rank, work)
    }
    pub fn at(&self, rank: usize, work: &Work) -> Result<Value, Error> {
        work.limits.check()?;
        let label = &self.labels[rank];
        if work.transaction.new_labels.contains(&(self.id, label.to_string())) {
            return Err(Error::new("55P04", format!("unsafe use of new value \"{label}\" of enum type {}", self.name))
                .hint("New enum values must be committed before they can be used."));
        }
        Ok(Value::Text([&(rank as u32).to_be_bytes()[..], label.as_bytes()].concat()))
    }
}

impl Work<'_> {
    pub fn enum_type(&mut self, name: &Name) -> Result<Type, Error> {
        self.turn.read_definition(self.transaction.view());
        let found = row_named(self.turn.view(), self.transaction.xid, &key(&name.text));
        let Some((id, _)) = found.filter(|_| !name.is_in("pg_catalog")) else {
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

    pub fn change_enum(&mut self, name: &Name, action: &EnumAction) -> Result<Answer, Error> {
        if name.schema.is_some() && !name.is_in("public") {
            return Err(Error::unsupported("functions and types in user schemas"));
        }
        let key = key(&name.text);
        let xid = self.transaction.xid;
        self.settle(false)?;
        self.turn.rest_on_all();
        let found = row_named(self.turn.view(), xid, &key);
        if let EnumAction::Create(labels) = action {
            if found.is_some()
                || Type::named(&name.text).is_some()
                || row_named(self.turn.view(), xid, &name.text).is_some()
            {
                return Err(Error::new("42710", format!("type \"{}\" already exists", name.text)));
            }
            validate(labels)?;
            let sql = Statement::Enum(name.clone(), EnumAction::Create(labels.clone())).to_string();
            let row = entry("enum", &key, &key, 0, Some(sql));
            definition(0, &row)?;
            self.add_entry(row)?;
            if let Some((id, _)) = row_named(self.turn.view(), xid, &key) {
                self.transaction.new_enums.insert(id);
            }
            return self.tagged("CREATE TYPE");
        }
        let Some((id, row)) = found.filter(|(_, row)| matches!(text_at(row, 0), "enum" | "ordered-enum")) else {
            if matches!(action, EnumAction::Drop(true)) {
                self.notices.push(Error::new("00000", format!("type \"{}\" does not exist, skipping", name.text)));
                return self.tagged("DROP TYPE");
            }
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.text)));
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
            EnumAction::Create(_) => unreachable!(),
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
