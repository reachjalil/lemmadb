//! Domain values use the base type's encoding. The catalog retains the domain name and
//! base type for each dependent column. Writers bind the current checks under the table claim.

use super::ast::{Expr, Name, Statement};
use super::bind::{Binder, CHECKS, DEFAULTS, Field, Source};
use super::catalog::{SCHEMA, Table, entry, misfit, number_at, row_named, statement, text_at};
use super::eval::{Exp, is_null};
use super::run::{Row, Work, failure, size_in_log};
use super::types::Type;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;
use std::slice;

#[derive(Clone, Debug, PartialEq)]
pub struct Domain {
    pub base: Type,
    pub required: bool,
    pub default: Option<Expr>,
    pub checks: Vec<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Create(Box<Domain>),
    Add(Box<Expr>),
    Drop,
}

#[derive(Clone, PartialEq)]
pub struct Rule {
    name: String,
    required: bool,
    checks: Vec<Exp>,
}

impl Rule {
    pub fn check(&self, value: &Value, work: &Work) -> Result<(), Error> {
        let name = &self.name;
        if self.required && is_null(value) {
            return Err(Error::new("23502", format!("domain {name} does not allow null values")).domain(name, None));
        }
        for (i, test) in self.checks.iter().enumerate() {
            if let Value::Flag(false) = test.eval(slice::from_ref(value), work)? {
                let suffix = if i == 0 { String::new() } else { i.to_string() };
                let constraint = format!("{}_check{suffix}", super::lex::clip(name, 57 - suffix.len()));
                let message = format!("value for domain {name} violates check constraint \"{constraint}\"");
                return Err(Error::new("23514", message).domain(name, Some(constraint)));
            }
        }
        Ok(())
    }
}

impl Domain {
    pub(super) fn compile(&self, name: &Name, work: &mut Work) -> Result<Rule, Error> {
        let column = Field::new("value".into(), self.base, Exp::Column(0));
        let inputs = [Source { columns: vec![column], ..Source::default() }];
        let mut binder = Binder::new(&inputs, work, CHECKS);
        let mut checks = Vec::new();
        for expr in &self.checks {
            checks.push(binder.condition(expr, "CHECK")?);
        }
        Ok(Rule { name: name.text.clone(), required: self.required, checks })
    }

    fn sql(&self, name: &Name) -> String {
        Statement::Domain(name.clone(), Change::Create(Box::new(self.clone()))).to_string()
    }
}

pub fn definition(row: &[Value]) -> Result<(Name, Domain), Error> {
    if let Some(Statement::Domain(name, Change::Create(domain))) = statement(row)?
        && domain.sql(&name) == text_at(row, 4)
        && (text_at(row, 0) == "domain-column" || super::enums::key(&name.text) == text_at(row, 1))
    {
        return Ok((name, *domain));
    }
    Err(misfit("invalid domain definition"))
}

pub fn binding(table: &str, at: usize, name: &Name, base: Type) -> Row {
    let domain = Domain { base, required: false, default: None, checks: Vec::new() };
    let key = format!("{:64}{at}:{table}", "domain-column:");
    entry("domain-column", &key, table, at, Some(domain.sql(name)))
}

impl Work<'_> {
    pub fn domain(&mut self, name: &Name) -> Result<Option<(u64, Domain)>, Error> {
        if name.is_in("pg_catalog") {
            return Ok(None);
        }
        self.turn.read_definition(self.transaction.view());
        let found = row_named(self.turn.view(), self.transaction.xid, &super::enums::key(&name.text));
        let Some((id, row)) = found.filter(|(_, row)| text_at(row, 0) == "domain") else { return Ok(None) };
        Ok(Some((id, definition(&row)?.1)))
    }

    pub fn domain_rules(&mut self, table: &Table) -> Result<Vec<(usize, Rule)>, Error> {
        let mut rules = Vec::new();
        for (at, column) in table.columns.iter().enumerate() {
            if let Some(name) = &column.domain {
                if self.turn.changed_after(self.transaction.sees) {
                    return Err(failure(Outcome::Conflict));
                }
                let (_, domain) = self.domain(name)?.ok_or_else(|| misfit("missing domain"))?;
                if domain.base != column.kind {
                    return Err(misfit("domain type mismatch"));
                }
                rules.push((at, domain.compile(name, self)?));
            }
        }
        Ok(rules)
    }

    pub fn change_domain(&mut self, name: &Name, action: &Change) -> Result<Answer, Error> {
        if name.schema.is_some() && !name.is_in("public") {
            return Err(Error::unsupported("functions and types in user schemas"));
        }
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let key = super::enums::key(&name.text);
        let xid = self.transaction.xid;
        let make = |domain: &Domain| entry("domain", &key, &key, 0, Some(domain.sql(name)));
        if let Change::Create(domain) = action {
            if Type::named(&name.text).is_some()
                || row_named(self.turn.view(), xid, &key).is_some()
                || row_named(self.turn.view(), xid, &name.text).is_some()
            {
                return Err(Error::new("42710", format!("type \"{}\" already exists", name.text)));
            }
            domain.compile(name, self)?;
            if let Some(default) = &domain.default {
                let mut binder = Binder::new(&[], self, DEFAULTS);
                let value = binder.expr(default)?;
                binder.assign(value, &name.text, domain.base, "default expression")?;
            }
            let row = make(domain);
            definition(&row)?;
            self.add_entry(row)?;
            return self.tagged("CREATE DOMAIN");
        }
        let (id, mut domain) =
            self.domain(name)?.ok_or_else(|| Error::new("42704", format!("type \"{}\" does not exist", name.text)))?;
        let mut dependents = Vec::new();
        for (_, row) in self.turn.view().scan(xid, SCHEMA).unwrap_or_default() {
            if text_at(&row, 0) == "domain-column" && definition(&row)?.0.text == name.text {
                dependents.push((text_at(&row, 2).to_string(), number_at(&row, 3)));
            }
        }
        let Change::Add(test) = action else {
            if !dependents.is_empty() {
                return Err(Error::new("2BP01", format!("cannot drop type {name} because other objects depend on it")));
            }
            self.drop_entry(id)?;
            return self.tagged("DROP DOMAIN");
        };
        domain.checks.push(*test.clone());
        let rules = domain.compile(name, self)?;
        dependents.sort();
        for (table, at) in dependents {
            let (old, _) = self.close(&table)?.ok_or_else(|| failure(Outcome::Conflict))?;
            let column = old
                .columns
                .get(at)
                .filter(|column| column.domain.as_ref().is_some_and(|n| n.text == name.text))
                .ok_or_else(|| failure(Outcome::Conflict))?;
            for (_, row) in self.turn.view().scan(xid, old.number).unwrap_or_default() {
                self.limits.check()?;
                if let Err(error) = rules.check(&row[at], self) {
                    if error.code != "23514" {
                        return Err(error);
                    }
                    let column = &column.name.text;
                    return Err(Error::new(
                        "23514",
                        format!(
                            "column \"{column}\" of table \"{table}\" contains values that violate the new constraint"
                        ),
                    )
                    .column(&table, column));
                }
            }
        }
        let row = make(&domain);
        definition(&row)?;
        let size = size_in_log(&row);
        match self.turn.update(xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size)?,
            other => return Err(failure(other)),
        }
        self.tagged("ALTER DOMAIN")
    }
}
