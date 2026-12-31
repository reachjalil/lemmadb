//! Domain values use the base type's encoding. The catalog retains the domain name and
//! base type for each dependent column. Writers bind the current checks under the table claim.

use super::ast::{Expr, Name, Statement, TypeMove};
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
    pub required: Option<Name>,
    pub default: Option<Expr>,
    pub checks: Vec<(Name, Expr)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Create(Box<Domain>),
    Add(Box<Expr>),
    Move(TypeMove),
    Drop,
}

#[derive(Clone, PartialEq)]
pub struct Rule {
    pub(super) name: Name,
    required: bool,
    checks: Vec<(String, Exp)>,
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
        for (constraint, test) in &self.checks {
            if let Value::Flag(false) = test.eval(slice::from_ref(value), work)? {
                let name = work.type_display(&self.name);
                let message = format!("value for domain {name} violates check constraint \"{constraint}\"");
                return Err(Error::new("23514", message).domain(&physical(&self.name), Some(constraint.clone())));
            }
        }
        Ok(())
    }
}

impl Domain {
    pub(super) fn unused_name(&self, domain: &Name, tag: &str) -> Name {
        let taken = |candidate: &str| {
            self.required.as_ref().is_some_and(|n| n.text == candidate)
                || self.checks.iter().any(|(n, _)| n.text == candidate)
        };
        Name::new(super::define::free_name(&domain.text, "", tag, taken), 0)
    }

    pub(super) fn compile(&self, name: &Name, work: &mut Work) -> Result<Rule, Error> {
        let column = Field::new("value".into(), self.base, Exp::Column(0));
        let inputs = [Source { columns: vec![column], ..Source::default() }];
        let mut binder = Binder::new(&inputs, work, CHECKS);
        let mut checks = Vec::new();
        let mut names = std::collections::HashSet::new();
        if let Some(label) = &self.required {
            names.insert(&label.text);
        }
        for (label, expr) in &self.checks {
            if !names.insert(&label.text) {
                return Err(Error::new(
                    "42710",
                    format!("constraint \"{}\" for domain \"{}\" already exists", label.text, name.text),
                ));
            }
            checks.push((label.text.clone(), binder.condition(expr, "CHECK")?));
        }
        Ok(Rule { name: name.clone(), required: self.required.is_some(), checks })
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
    let domain = Domain { base, required: None, default: None, checks: Vec::new() };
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

    pub(super) fn type_columns(&self, name: &Name) -> Result<Vec<(String, usize)>, Error> {
        let mut dependents = Vec::new();
        let xid = self.transaction.xid;
        let key = physical(name);
        for (_, row) in self.turn.view().scan(xid, SCHEMA).unwrap_or_default() {
            let bound = match text_at(&row, 0) {
                "enum-column" | "composite-column" => super::enums::bound(&row)?.0,
                kind if is_binding(kind) => definition(&row)?.0,
                _ => continue,
            };
            if physical(&bound) == key {
                let table = text_at(&row, 2);
                let (_, relation) =
                    row_named(self.turn.view(), xid, table).ok_or_else(|| misfit("missing table for typed column"))?;
                dependents.push((number_at(&relation, 3), table.to_string(), number_at(&row, 3)));
            }
        }
        // Rewriting a binding must not change the order in which dependency errors name the tables.
        dependents.sort_by_key(|(table, _, at)| (*table, std::cmp::Reverse(*at)));
        Ok(dependents.into_iter().map(|(_, table, at)| (table, at)).collect())
    }

    pub(super) fn type_dependency(&self, name: &Name, table: &str, at: usize) -> Result<String, Error> {
        let table = self
            .kept()
            .table(self.turn.view(), self.transaction.xid, table)?
            .ok_or_else(|| misfit("missing table for typed column"))?;
        let column = table.columns.get(at).ok_or_else(|| misfit("missing typed column"))?;
        Ok(format!(
            "column {} of table {} depends on type {}",
            column.name,
            self.described(&table.name),
            self.type_display(name)
        ))
    }

    pub(super) fn drop_type(&mut self, id: u64, name: &Name) -> Result<(), Error> {
        let dependents = self.type_columns(name)?;
        if !dependents.is_empty() {
            let detail = dependents
                .iter()
                .map(|(table, at)| self.type_dependency(name, table, *at))
                .collect::<Result<Vec<_>, _>>()?
                .join("\n");
            let shown = self.type_display(name);
            return Err(Error::new("2BP01", format!("cannot drop type {shown} because other objects depend on it"))
                .detail(detail)
                .hint("Use DROP ... CASCADE to drop the dependent objects too."));
        }
        self.drop_entry(id)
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
            if matches!(column.kind, Type::Enum(_) | Type::Composite(_)) {
                // An old snapshot must never put back an obsolete rank, label or record layout.
                if self.turn.changed_after(self.transaction.sees) {
                    return Err(failure(Outcome::Conflict));
                }
            } else if let Some(name) = &column.domain {
                let domain = self.stored_domain(name)?;
                if domain.base != column.kind {
                    return Err(misfit("domain type mismatch"));
                }
                rules.push((at, domain.compile(name, self)?));
            }
        }
        Ok(rules)
    }

    pub(super) fn close_type_tables(&mut self, old: &Name) -> Result<Vec<String>, Error> {
        self.close_each(|work| {
            let mut tables: Vec<_> = work.type_columns(old)?.into_iter().map(|(table, _)| table).collect();
            tables.sort();
            tables.dedup();
            Ok(tables)
        })
    }

    /// Retarget all bindings under the table claims without converting stored values.
    pub(super) fn move_type_columns(&mut self, old: &Name, new: &Name, domain: Option<&Domain>) -> Result<(), Error> {
        let old_key = physical(old);
        for table in self.close_type_tables(old)? {
            self.limits.check()?;
            let (before, entries) = self.close(&table)?.ok_or_else(|| failure(Outcome::Conflict))?;
            let mut after = Table::clone(&before);
            for column in &mut after.columns {
                if column.domain.as_ref().is_some_and(|n| physical(n) == old_key) {
                    column.domain = Some(new.clone());
                    // Older readers take the default from the column for a public domain.
                    if let Some(domain) = domain
                        && !in_schema(new)
                        && column.default.is_none()
                    {
                        column.default.clone_from(&domain.default);
                    }
                }
            }
            self.write_definition(entries, &after)?;
        }
        Ok(())
    }

    pub fn change_domain(&mut self, name: &Name, action: &Change) -> Result<Answer, Error> {
        self.settle(false)?;
        self.guard_objects()?;
        self.turn.rest_on_all();
        let xid = self.transaction.xid;
        if let Change::Move(change) = action {
            return self.move_type(name, change, true);
        }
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
        let Change::Add(test) = action else {
            self.drop_type(id, &name)?;
            return self.tagged("DROP DOMAIN");
        };
        let mut dependents = self.type_columns(&name)?;
        domain.checks.push((domain.unused_name(&name, "check"), *test.clone()));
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
