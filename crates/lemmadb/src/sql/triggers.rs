//! BEFORE row triggers. Compile each assignment once per statement, in trigger name order.
//! An assignment sees the NEW row left by the previous trigger, before any constraint checks.

use super::ast::{Name, Statement};
use super::bind::Binder;
use super::catalog::{SCHEMA, Table, entry, misfit, number_at, statement, text_at};
use super::define::{Draft, no_relation};
use super::eval::Exp;
use super::run::{Row, Work, column_of, source};
use crate::{Answer, Error, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    pub name: Name,
    pub insert: bool,
    pub update: bool,
    pub function: Name,
}

impl Trigger {
    pub fn sql(&self, table: &str) -> Statement {
        Statement::Trigger(super::schema::qualified(table), self.clone())
    }

    pub fn key(&self, table: &str) -> String {
        format!("{:64}{}:{table}:{}", "trigger:", table.len(), self.name.text)
    }

    pub fn entry(&self, table: &str, enabled: bool) -> Row {
        entry("before-row", &self.key(table), table, usize::from(enabled), Some(self.sql(table).to_string()))
    }
}

pub fn read(row: &[Value]) -> Result<(Trigger, bool), Error> {
    if let Some(Statement::Trigger(table, trigger)) = statement(row)?
        && super::schema::physical(&table) == text_at(row, 2)
        && trigger.key(text_at(row, 2)) == text_at(row, 1)
        && number_at(row, 3) <= 1
    {
        return Ok((trigger, number_at(row, 3) == 1));
    }
    Err(misfit("invalid trigger definition"))
}

pub struct Before {
    insert: bool,
    update: bool,
    column: usize,
    value: Exp,
}

pub fn fire(all: &[Before], insert: bool, row: &mut Row, work: &Work) -> Result<(), Error> {
    for trigger in all {
        let applies = if insert { trigger.insert } else { trigger.update };
        if applies {
            row[trigger.column] = trigger.value.eval(row, work)?;
        }
    }
    Ok(())
}

impl Work<'_> {
    pub fn before(&mut self, table: &Table) -> Result<Vec<Before>, Error> {
        let mut all = Vec::new();
        for (trigger, enabled) in &table.triggers {
            if !enabled {
                continue;
            }
            let Some((_, routine)) = self.routine(&trigger.function)? else {
                return Err(Error::new("42883", format!("function {}() does not exist", trigger.function)));
            };
            if !routine.trigger {
                return Err(Error::new("42P17", format!("function {} must return type trigger", routine.name)));
            }
            let (name, expr) = super::parse::trigger_body(&routine)?;
            let column = column_of(table, &name)?;
            if table.columns[column].generated.is_some() {
                return Err(Error::unsupported("a trigger assignment to a generated column"));
            }
            let sources = [source(table, Some(&Name::new("new", 0)), 0)];
            let mut binder = Binder::new(&sources, self, "a function body");
            let value = binder.expr(&expr)?;
            let value = binder.assign(value, &name.text, table.columns[column].kind, "expression")?;
            all.push(Before { column, value, insert: trigger.insert, update: trigger.update });
        }
        // The stored expression sees the row left by the last trigger. Limit it to arithmetic that
        // cannot read the clock, another table, a sequence, or a user-defined function.
        use super::ast::{Binary, Node};
        use super::types::Type;
        let integer = |kind| matches!(kind, Type::Int2 | Type::Int4 | Type::Int8);
        for (column, definition) in table.columns.iter().enumerate() {
            let Some(expr) = &definition.generated else { continue };
            let mut allowed = integer(definition.kind) && definition.domain.is_none();
            expr.clone().each(&mut |part| {
                allowed &= match &part.node {
                    Node::Int(_)
                    | Node::Null
                    | Node::Binary(Binary::Math(_), _, _)
                    | Node::Prefix(_, _)
                    | Node::QualifiedPrefix(_, _) => true,
                    Node::Column(None, name) => table
                        .columns
                        .iter()
                        .any(|other| other.name.text == name.text && other.generated.is_none() && integer(other.kind)),
                    _ => false,
                };
            });
            if !allowed {
                return Err(Error::unsupported("a stored expression other than integer arithmetic").at(expr.at));
            }
            let sources = [source(table, None, 0)];
            let mut binder = Binder::new(&sources, self, "generation expression");
            let value = binder.expr(expr)?;
            let value = binder.assign(value, &definition.name.text, definition.kind, "expression")?;
            all.push(Before { column, value, insert: true, update: true });
        }
        Ok(all)
    }

    pub fn trigger(
        &mut self,
        relation: &Name,
        name: &Name,
        add: Option<&Trigger>,
        enabled: Option<bool>,
    ) -> Result<Answer, Error> {
        let resolved = self.sought(relation);
        let target = resolved.as_str();
        if target == super::catalog::SCHEMA_NAME {
            return Err(super::run::is_catalog(target));
        }
        let found = self.close(target)?.filter(|(table, _)| table.name == target && table.sorts() == "tables");
        let (old, entries) = found.ok_or_else(|| no_relation(&relation.shown()))?;
        old.require_plain()?;
        self.guard_objects()?;
        let mut draft = Draft::of(&old);
        let triggers = &mut draft.table.triggers;
        let place = triggers.iter().position(|(trigger, _)| trigger.name.text == name.text);
        let tag = if let Some(add) = add {
            if place.is_some() {
                return Err(Error::new(
                    "42710",
                    format!("trigger \"{name}\" for relation \"{target}\" already exists"),
                ));
            }
            triggers.push((add.clone(), true));
            triggers.sort_by(|(a, _), (b, _)| a.name.text.cmp(&b.name.text));
            "CREATE TRIGGER"
        } else {
            let at = place.ok_or_else(|| {
                Error::new("42704", format!("trigger \"{name}\" for table \"{target}\" does not exist"))
            })?;
            if let Some(on) = enabled {
                triggers[at].1 = on;
                "ALTER TABLE"
            } else {
                triggers.remove(at);
                "DROP TRIGGER"
            }
        };
        if add.is_some() || enabled == Some(true) {
            self.before(&draft.table)?;
        }
        self.put(&old, entries, draft)?;
        self.tagged(tag)
    }

    pub fn check_trigger_users(&mut self, name: &Name) -> Result<(), Error> {
        self.guard_objects()?;
        for (_, row) in self.turn.view().scan(self.transaction.xid, SCHEMA).unwrap_or_default() {
            if text_at(&row, 0) == "before-row" && read(&row)?.0.function.text == name.text {
                return Err(Error::new(
                    "2BP01",
                    format!("cannot drop function {name}() because other objects depend on it"),
                ));
            }
        }
        Ok(())
    }
}
