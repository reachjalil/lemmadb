//! Domain values use the base type's encoding. The catalog retains the domain name and
//! base type for each dependent column. Writers bind the current checks under the table claim.

use super::ast::{Expr, Name, Statement};
use super::bind::{Binder, CHECKS, DEFAULTS, Field, Source};
use super::catalog::{SCHEMA, Table, entry, misfit, number_at, row_named, statement, text_at};
use super::enums::{in_schema, key};
use super::eval::{Exp, is_null};
use super::run::{Row, Work, failure, size_in_log};
use super::schema::physical;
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
    pub(super) name: Name,
    required: bool,
    checks: Vec<Exp>,
}

pub(super) fn check_name(name: &str, at: usize) -> String {
    let suffix = if at == 0 { String::new() } else { at.to_string() };
    format!("{}_check{suffix}", super::lex::clip(name, 57 - suffix.len()))
}

impl Rule {
    pub fn check(&self, value: &Value, work: &Work) -> Result<(), Error> {
        if self.required && is_null(value) {
            let name = work.type_display(&self.name);
            return Err(Error::new("23502", format!("domain {name} does not allow null values"))
                .domain(&physical(&self.name), None));
        }
        for (i, test) in self.checks.iter().enumerate() {
            if let Value::Flag(false) = test.eval(slice::from_ref(value), work)? {
                let constraint = check_name(&self.name.text, i);
                let name = work.type_display(&self.name);
                let message = format!("value for domain {name} violates check constraint \"{constraint}\"");
                return Err(Error::new("23514", message).domain(&physical(&self.name), Some(constraint)));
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
        Ok(Rule { name: name.clone(), required: self.required, checks })
    }

    pub(super) fn row(&self, name: &Name) -> Row {
        let key = key(&physical(name));
        let kind = if in_schema(name) { "schema-domain" } else { "domain" };
        entry(kind, &key, &key, 0, Some(self.sql(name)))
    }

    fn sql(&self, name: &Name) -> String {
        Statement::Domain(name.clone(), Change::Create(Box::new(self.clone()))).to_string()
    }
}

pub(super) fn is_domain(kind: &str) -> bool {
    matches!(kind, "domain" | "schema-domain")
}

pub(super) fn is_binding(kind: &str) -> bool {
    matches!(kind, "domain-column" | "schema-domain-column")
}

pub fn definition(row: &[Value]) -> Result<(Name, Domain), Error> {
    if let Some(Statement::Domain(name, Change::Create(domain))) = statement(row)? {
        let expected = if is_binding(text_at(row, 0)) {
            binding(text_at(row, 2), number_at(row, 3), &name, domain.base)
        } else {
            domain.row(&name)
        };
        if [0, 1, 2, 4].iter().all(|&at| text_at(row, at) == text_at(&expected, at))
            && number_at(row, 3) == number_at(&expected, 3)
        {
            return Ok((name, *domain));
        }
    }
    Err(misfit("invalid domain definition"))
}

pub fn binding(table: &str, at: usize, name: &Name, base: Type) -> Row {
    let domain = Domain { base, required: false, default: None, checks: Vec::new() };
    let key = format!("{:64}{at}:{table}", "domain-column:");
    let kind = if in_schema(name) { "schema-domain-column" } else { "domain-column" };
    entry(kind, &key, table, at, Some(domain.sql(name)))
}

impl Work<'_> {
    pub fn domain(&mut self, name: &Name) -> Result<Option<(u64, Name, Domain)>, Error> {
        let Some((id, row)) = self.type_entry(name)?.filter(|(_, row)| is_domain(text_at(row, 0))) else {
            return Ok(None);
        };
        let (name, domain) = definition(&row)?;
        Ok(Some((id, name, domain)))
    }

    pub(super) fn domain_columns(&self, name: &Name) -> Result<Vec<(String, usize)>, Error> {
        let mut dependents = Vec::new();
        for (_, row) in self.turn.view().scan(self.transaction.xid, SCHEMA).unwrap_or_default() {
            if is_binding(text_at(&row, 0)) && physical(&definition(&row)?.0) == physical(name) {
                dependents.push((text_at(&row, 2).to_string(), number_at(&row, 3)));
            }
        }
        Ok(dependents)
    }

    pub(super) fn domain_dependency(&self, name: &Name, table: &str, at: usize) -> Result<String, Error> {
        let table = self
            .kept()
            .table(self.turn.view(), self.transaction.xid, table)?
            .ok_or_else(|| misfit("missing table for domain column"))?;
        let column = table.columns.get(at).ok_or_else(|| misfit("missing domain column"))?;
        Ok(format!(
            "column {} of table {} depends on type {}",
            column.name,
            self.described(&table.name),
            self.type_display(name)
        ))
    }

    pub(super) fn stored_domain(&mut self, name: &Name) -> Result<Domain, Error> {
        if self.turn.changed_after(self.transaction.sees) {
            return Err(failure(Outcome::Conflict));
        }
        // A stored binding is independent of the writer's search path and schema access.
        self.turn.read_definition(self.transaction.view());
        let (_, row) = row_named(self.turn.view(), self.transaction.xid, &key(&physical(name)))
            .filter(|(_, row)| is_domain(text_at(row, 0)))
            .ok_or_else(|| misfit("missing domain"))?;
        let (_, domain) = definition(&row)?;
        Ok(domain)
    }

    pub fn domain_rules(&mut self, table: &Table) -> Result<Vec<(usize, Rule)>, Error> {
        let mut rules = Vec::new();
        for (at, column) in table.columns.iter().enumerate() {
            if let Some(name) = &column.domain {
                let domain = self.stored_domain(name)?;
                if domain.base != column.kind {
                    return Err(misfit("domain type mismatch"));
                }
                rules.push((at, domain.compile(name, self)?));
            }
        }
        Ok(rules)
    }

    pub fn change_domain(&mut self, name: &Name, action: &Change) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let xid = self.transaction.xid;
        if let Change::Create(domain) = action {
            let name = self.new_type_name(name)?;
            domain.compile(&name, self)?;
            if let Some(default) = &domain.default {
                let mut binder = Binder::new(&[], self, DEFAULTS);
                let value = binder.expr(default)?;
                binder.assign(value, &name.text, domain.base, "default expression")?;
            }
            let row = domain.row(&name);
            definition(&row)?;
            self.add_entry(row)?;
            return self.tagged("CREATE DOMAIN");
        }
        let (id, name, mut domain) = self
            .domain(name)?
            .ok_or_else(|| Error::new("42704", format!("type \"{}\" does not exist", name.shown())))?;
        let mut dependents = self.domain_columns(&name)?;
        let Change::Add(test) = action else {
            if !dependents.is_empty() {
                let detail = dependents
                    .iter()
                    .map(|(table, at)| self.domain_dependency(&name, table, *at))
                    .collect::<Result<Vec<_>, _>>()?
                    .join("\n");
                let shown = self.type_display(&name);
                return Err(Error::new(
                    "2BP01",
                    format!("cannot drop type {shown} because other objects depend on it"),
                )
                .detail(detail)
                .hint("Use DROP ... CASCADE to drop the dependent objects too."));
            }
            self.drop_entry(id)?;
            return self.tagged("DROP DOMAIN");
        };
        domain.checks.push(*test.clone());
        let rules = domain.compile(&name, self)?;
        dependents.sort();
        for (table, at) in dependents {
            let (old, _) = self.close(&table)?.ok_or_else(|| failure(Outcome::Conflict))?;
            let column = old
                .columns
                .get(at)
                .filter(|column| column.domain.as_ref().is_some_and(|n| physical(n) == physical(&name)))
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
                            "column \"{column}\" of table \"{}\" contains values that violate the new constraint",
                            super::schema::bare(&table)
                        ),
                    )
                    .column(&table, column));
                }
            }
        }
        let row = domain.row(&name);
        definition(&row)?;
        let size = size_in_log(&row);
        match self.turn.update(xid, SCHEMA, id, row) {
            Outcome::Done => self.wrote_definition(size)?,
            other => return Err(failure(other)),
        }
        self.tagged("ALTER DOMAIN")
    }
}
