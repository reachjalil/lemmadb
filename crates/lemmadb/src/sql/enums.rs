//! Enum definitions live in the transactional catalog. An expression compares the rank first
//! and keeps the label after it for output. Ranks are local to a statement, never stored in rows.

use super::ast::{EnumAction, Name, Statement};
use super::catalog::{SCHEMA, entry, misfit, row_named, statement, text_at};
use super::run::{Work, failure, size_in_log};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;
use std::collections::HashSet;

// Longer than a SQL identifier. Relation lookups cannot find this namespace.
pub fn key(name: &str) -> String {
    format!("{:64}{name}", "enum:")
}

pub struct Labels {
    id: u64,
    pub name: Name,
    pub labels: Vec<String>,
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

pub fn definition(row: &[Value]) -> Result<(Name, Vec<String>), Error> {
    if let Some(Statement::Enum(name, EnumAction::Create(labels))) = statement(row)?
        && text_at(row, 0) == "enum"
        && text_at(row, 1) == key(&name.text)
        && text_at(row, 2) == text_at(row, 1)
        && validate(&labels).is_ok()
        && Statement::Enum(name.clone(), EnumAction::Create(labels.clone())).to_string() == text_at(row, 4)
    {
        return Ok((name, labels));
    }
    Err(misfit("invalid enum definition"))
}

impl Labels {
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
        let (name, labels) = definition(&row)?;
        Ok(Labels { id, name, labels })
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
        let make = |labels| {
            let sql = Statement::Enum(name.clone(), EnumAction::Create(labels)).to_string();
            entry("enum", &key, &key, 0, Some(sql))
        };
        if let EnumAction::Create(labels) = action {
            if found.is_some()
                || Type::named(&name.text).is_some()
                || row_named(self.turn.view(), xid, &name.text).is_some()
            {
                return Err(Error::new("42710", format!("type \"{}\" already exists", name.text)));
            }
            validate(labels)?;
            let row = make(labels.clone());
            definition(&row)?;
            self.add_entry(row)?;
            if let Some((id, _)) = row_named(self.turn.view(), xid, &key) {
                self.transaction.new_enums.insert(id);
            }
            return self.tagged("CREATE TYPE");
        }
        let Some((id, row)) = found.filter(|(_, row)| text_at(row, 0) == "enum") else {
            if matches!(action, EnumAction::Drop(true)) {
                self.notices.push(Error::new("00000", format!("type \"{}\" does not exist, skipping", name.text)));
                return self.tagged("DROP TYPE");
            }
            return Err(Error::new("42704", format!("type \"{}\" does not exist", name.text)));
        };
        let (_, mut labels) = definition(&row)?;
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
                labels.insert(at, label.clone());
                if !self.transaction.new_enums.contains(&id) {
                    self.transaction.new_labels.insert((id, label.clone()));
                }
            }
            EnumAction::Rename(old, new) => {
                let at = position(old)?;
                labels[at] = new.clone();
                if self.transaction.new_labels.remove(&(id, old.clone())) {
                    self.transaction.new_labels.insert((id, new.clone()));
                }
            }
            EnumAction::Create(_) => unreachable!(),
        }
        validate(&labels)?;
        let row = make(labels);
        let size = size_in_log(&row);
        match self.turn.update(xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size)?,
            Outcome::Blocked(_) | Outcome::Missing => return Err(failure(Outcome::Conflict)),
            other => return Err(failure(other)),
        }
        self.tagged("ALTER TYPE")
    }
}
