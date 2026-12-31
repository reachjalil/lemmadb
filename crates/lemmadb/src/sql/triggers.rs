//! Statement events run even for an empty change. Row assignments run in trigger name order.
//! An assignment sees the NEW row left by the previous trigger, before any constraint checks.

use super::ast::{Assign, ColumnDef, Expr, Insert, Name, Node, Rows, Statement};
use super::bind::Binder;
use super::catalog::{SCHEMA, Table, entry, misfit, number_at, statement, text_at};
use super::define::{Draft, no_relation};
use super::eval::Exp;
use super::run::{Row, Work, column_of, source};
use crate::{Answer, Error, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Insert = 4,
    Delete = 8,
    Update = 16,
    Truncate = 32,
}

impl Event {
    pub fn name(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Update => "UPDATE",
            Self::Delete => "DELETE",
            Self::Truncate => "TRUNCATE",
        }
    }
}

pub enum Action {
    Assign(Name, Box<Expr>),
    Insert(Box<Insert>),
    Raise { exception: bool, message: String, args: Vec<Name> },
    Nothing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    pub name: Name,
    pub before: bool,
    pub row: bool,
    pub events: Vec<Event>,
    pub columns: Vec<Name>,
    pub function: Name,
}

impl Trigger {
    pub fn validate_columns(&self, table: &str, columns: &[ColumnDef]) -> Result<(), Error> {
        for (i, name) in self.columns.iter().enumerate() {
            if !columns.iter().any(|column| column.name.text == name.text) {
                let bare = super::schema::bare(table);
                return Err(Error::new(
                    "42703",
                    format!("column \"{}\" of relation \"{bare}\" does not exist", name.text),
                ));
            }
            if self.columns[..i].iter().any(|column| column.text == name.text) {
                return Err(Error::new("42701", format!("column \"{}\" specified more than once", name.text)));
            }
        }
        Ok(())
    }

    fn matches_update(&self, updated: &[String]) -> bool {
        self.columns.is_empty() || self.columns.iter().any(|name| updated.contains(&name.text))
    }

    pub fn timing(&self) -> &'static str {
        if self.before { "BEFORE" } else { "AFTER" }
    }

    pub fn level(&self) -> &'static str {
        if self.row { "ROW" } else { "STATEMENT" }
    }

    pub fn flags(&self) -> i32 {
        self.events.iter().fold(i32::from(self.row) | (i32::from(self.before) << 1), |bits, event| bits | *event as i32)
    }

    fn kind(&self) -> &'static str {
        if !self.columns.is_empty() {
            "column-trigger"
        } else if self.row {
            "before-row"
        } else {
            "statement-trigger"
        }
    }

    fn variable<'a>(&'a self, table: &'a Table, event: Event, name: &Name) -> Option<&'a str> {
        Some(match name.text.as_str() {
            "tg_name" => &self.name.text,
            "tg_when" => self.timing(),
            "tg_level" => self.level(),
            "tg_op" => event.name(),
            "tg_table_schema" => super::schema::of(&table.name),
            "tg_table_name" | "tg_relname" => super::schema::bare(&table.name),
            "tg_nargs" => "0",
            _ => return None,
        })
    }

    fn message(&self, table: &Table, event: Event, format: &str, args: &[Name]) -> Result<String, Error> {
        let mut out = String::new();
        let mut args = args.iter();
        let mut chars = format.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '%' || chars.next_if_eq(&'%').is_some() {
                out.push(ch);
            } else {
                let name = args.next().ok_or_else(|| Error::new("42601", "too few parameters specified for RAISE"))?;
                let value =
                    self.variable(table, event, name).ok_or_else(|| Error::unsupported("this RAISE argument"))?;
                out.push_str(value);
            }
        }
        if args.next().is_some() {
            return Err(Error::new("42601", "too many parameters specified for RAISE"));
        }
        Ok(out)
    }

    fn values(&self, table: &Table, event: Event, insert: &mut Insert) -> Result<(), Error> {
        let Rows::Values(rows) = &mut insert.rows else {
            return Err(Error::unsupported("this trigger INSERT"));
        };
        for value in rows.iter_mut().flatten().flatten() {
            let mut valid = true;
            value.each(&mut |part| {
                if let Node::Column(source, name) = &part.node {
                    valid &= source.is_none();
                    if let Some(text) = self.variable(table, event, name) {
                        part.node = if name.text == "tg_nargs" { Node::Int(0) } else { Node::Text(text.to_string()) };
                    } else {
                        valid = false;
                    }
                }
            });
            if !valid {
                return Err(Error::unsupported("this statement trigger variable"));
            }
        }
        Ok(())
    }

    pub fn sql(&self, table: &str) -> Statement {
        Statement::Trigger(super::schema::qualified(table), self.clone())
    }

    pub fn key(&self, table: &str) -> String {
        format!("{:64}{}:{table}:{}", "trigger:", table.len(), self.name.text)
    }

    pub fn entry(&self, table: &str, enabled: bool) -> Row {
        entry(self.kind(), &self.key(table), table, usize::from(enabled), Some(self.sql(table).to_string()))
    }
}

pub fn read(row: &[Value]) -> Result<(Trigger, bool), Error> {
    if let Some(Statement::Trigger(table, trigger)) = statement(row)?
        && trigger.kind() == text_at(row, 0)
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

impl Table {
    /// UPDATE OF checks the SET targets even if their values stay the same.
    /// A stored generated column also counts when SET targets one of its inputs.
    pub fn trigger_targets(&self, set: &[Assign]) -> Vec<String> {
        if set.is_empty() || self.triggers.iter().all(|(t, enabled)| !enabled || t.columns.is_empty()) {
            return Vec::new();
        }
        let mut targets: Vec<_> = set.iter().map(|item| item.column.text.clone()).collect();
        for column in &self.columns {
            let Some(expr) = &column.generated else { continue };
            let mut depends = false;
            expr.clone().each(&mut |part| {
                if let Node::Column(_, name) = &part.node {
                    depends |= set.iter().any(|item| item.column.text == name.text);
                }
            });
            if depends {
                targets.push(column.name.text.clone());
            }
        }
        targets
    }

    pub fn has_statement_trigger(&self, event: Event) -> bool {
        self.triggers.iter().any(|(trigger, enabled)| *enabled && !trigger.row && trigger.events.contains(&event))
    }
}

impl Work<'_> {
    fn trigger_action(&mut self, trigger: &Trigger) -> Result<Action, Error> {
        if trigger.function.schema.is_some() && !trigger.function.is_in("public") {
            return Err(Error::unsupported("trigger functions outside the public schema"));
        }
        let Some((_, routine)) = self.routine(&trigger.function)? else {
            return Err(Error::new("42883", format!("function {}() does not exist", trigger.function)));
        };
        if !routine.trigger {
            return Err(Error::new("42P17", format!("function {} must return type trigger", routine.name)));
        }
        let action = super::parse::trigger_body(&routine)?;
        if trigger.row != matches!(action, Action::Assign(..)) {
            return Err(Error::unsupported("this function for the trigger level"));
        }
        Ok(action)
    }

    pub fn fire_statement(
        &mut self,
        table: &Table,
        event: Event,
        before: bool,
        updated: &[String],
    ) -> Result<(), Error> {
        for (trigger, enabled) in &table.triggers {
            if !enabled
                || trigger.row
                || trigger.before != before
                || !trigger.events.contains(&event)
                || (event == Event::Update && !trigger.matches_update(updated))
            {
                continue;
            }
            self.limits.check()?;
            match self.trigger_action(trigger)? {
                Action::Nothing => {}
                Action::Raise { exception, message, args } => {
                    let message = trigger.message(table, event, &message, &args)?;
                    if exception {
                        return Err(Error::new("P0001", message));
                    }
                    self.notices.push(Error::new("00000", message));
                }
                Action::Insert(mut insert) => {
                    trigger.values(table, event, &mut insert)?;
                    self.trigger_insert(table, &insert)?;
                }
                Action::Assign(..) => unreachable!(),
            }
        }
        Ok(())
    }

    pub fn before(&mut self, table: &Table, updated: &[String]) -> Result<Vec<Before>, Error> {
        let mut all = Vec::new();
        for (trigger, enabled) in &table.triggers {
            if !enabled || !trigger.row {
                continue;
            }
            let Action::Assign(name, expr) = self.trigger_action(trigger)? else { unreachable!() };
            let column = column_of(table, &name)?;
            if table.columns[column].generated.is_some() {
                return Err(Error::unsupported("a trigger assignment to a generated column"));
            }
            let sources = [source(table, Some(&Name::new("new", 0)), 0)];
            let mut binder = Binder::new(&sources, self, "a function body");
            let value = binder.expr(&expr)?;
            let value = binder.assign(value, &name.text, table.columns[column].kind, "expression")?;
            all.push(Before {
                column,
                value,
                insert: trigger.events.contains(&Event::Insert),
                update: trigger.events.contains(&Event::Update) && trigger.matches_update(updated),
            });
        }
        // The stored expression sees the row left by the last trigger. Limit it to arithmetic that
        // cannot read the clock, another table, a sequence, or a user-defined function.
        use super::ast::Binary;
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
            add.validate_columns(&old.name, &old.columns)?;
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
            for (trigger, on) in triggers {
                if *on && !trigger.row && trigger.name.text == name.text {
                    self.trigger_action(trigger)?;
                }
            }
            self.before(&draft.table, &[])?;
        }
        self.put(&old, entries, draft)?;
        self.tagged(tag)
    }

    pub fn check_trigger_users(&mut self, name: &Name) -> Result<(), Error> {
        self.guard_objects()?;
        for (_, row) in self.turn.view().scan(self.transaction.xid, SCHEMA).unwrap_or_default() {
            if matches!(text_at(&row, 0), "before-row" | "statement-trigger" | "column-trigger")
                && read(&row)?.0.function.text == name.text
            {
                return Err(Error::new(
                    "2BP01",
                    format!("cannot drop function {name}() because other objects depend on it"),
                ));
            }
        }
        Ok(())
    }
}
