//! Statement events run even for an empty change. Row assignments run in trigger name order.
//! An assignment sees the NEW row left by the previous trigger, before any constraint checks.

use super::ast::{Assign, ColumnDef, Expr, From, Insert, Name, Node, Part, Rows, Select, Statement};
use super::bind::{Binder, Source};
use super::catalog::{SCHEMA, Table, entry, misfit, number_at, statement, text_at};
use super::define::{Draft, no_relation};
use super::eval::Exp;
use super::run::{Row, Work, column_of, source};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_row::{copy_row, copy_value};
use std::sync::Arc;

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
    Insert(Box<Insert>, String),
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
    pub old_table: Option<Name>,
    pub new_table: Option<Name>,
}

/// Limit trigger queries to expressions over their transition tables.
pub(super) fn check_select(query: &mut Select) -> Result<(), Error> {
    let mut valid = !query.from.is_empty() && query.locking.is_none() && query.with.queries.is_empty();
    query.each(&mut |part| {
        valid &= match part {
            Part::Source(source) => matches!(&source.from, From::Table(name) if name.schema.is_none()),
            Part::Expr(expr) => match &expr.node {
                Node::Query(_)
                | Node::ArrayQuery(_)
                | Node::Exists(_)
                | Node::InQuery(..)
                | Node::NamedCast(..)
                | Node::Param(_) => false,
                Node::Call(call) => {
                    call.name.schema.is_none()
                        && matches!(
                            call.name.text.as_str(),
                            "abs"
                                | "coalesce"
                                | "length"
                                | "upper"
                                | "lower"
                                | "greatest"
                                | "least"
                                | "nullif"
                                | "count"
                                | "sum"
                                | "avg"
                                | "min"
                                | "max"
                        )
                }
                _ => true,
            },
            Part::Table(_) => true,
        }
    });
    if valid { Ok(()) } else { Err(Error::unsupported("this query in a trigger function")) }
}

impl Trigger {
    pub fn transitions(&self) -> bool {
        self.old_table.is_some() || self.new_table.is_some()
    }

    fn select(&self, table: &Table, event: Event, query: &mut Select) -> Result<(), Error> {
        for join in &query.from {
            let From::Table(name) = &join.source.from else {
                return Err(Error::unsupported("this transition table source"));
            };
            if !self.old_table.iter().chain(&self.new_table).any(|it| it == name) {
                return Err(Error::unsupported("a trigger query over other tables"));
            }
        }
        let mut ambiguous = false;
        query.each(&mut |part| {
            if let Part::Expr(expr) = part
                && let Node::Column(None, name) = &expr.node
                && let Some(text) = self.variable(table, event, name)
            {
                ambiguous |= table.column(&name.text).is_some();
                expr.node = if name.text == "tg_nargs" { Node::Int(0) } else { Node::Text(text.to_string()) };
            }
        });
        if ambiguous {
            return Err(Error::unsupported("a trigger variable that also names a column"));
        }
        Ok(())
    }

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
        if self.transitions() {
            "transition-trigger"
        } else if self.row && !self.before {
            "after-row"
        } else if !self.columns.is_empty() {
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

    fn message(
        &self,
        table: &Table,
        event: Event,
        format: &str,
        args: &[Name],
        row: Option<&After>,
        work: &Work,
    ) -> Result<String, Error> {
        let mut out = String::new();
        let mut args = args.iter();
        let mut chars = format.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '%' || chars.next_if_eq(&'%').is_some() {
                out.push(ch);
            } else {
                let name = args.next().ok_or_else(|| Error::new("42601", "too few parameters specified for RAISE"))?;
                if let Some(record) = &name.schema {
                    let row = row.ok_or_else(|| Error::unsupported("row fields in a statement trigger"))?;
                    let at = field(table, record, name)?;
                    let value = row.record(record)?.map_or(&Value::Null, |row| &row[at]);
                    let text = table.columns[at].kind.print_in(value, work.context.style.get());
                    out.push_str(text.as_deref().unwrap_or("<NULL>"));
                    continue;
                }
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
        if let Rows::Select(query) = &mut insert.rows {
            return self.select(table, event, query);
        }
        let Rows::Values(rows) = &mut insert.rows else {
            return Err(Error::unsupported("this trigger INSERT"));
        };
        for value in rows.iter_mut().flatten().flatten() {
            let mut valid = Ok(());
            value.each(&mut |part| {
                if valid.is_ok()
                    && let Node::Column(source, name) = &part.node
                {
                    if let Some(record) = source {
                        valid = if self.row && record.schema.is_none() {
                            field(table, &record.text, name).map(|_| ())
                        } else {
                            Err(Error::unsupported("this trigger variable"))
                        };
                    } else if let Some(text) = self.variable(table, event, name) {
                        part.node = if name.text == "tg_nargs" { Node::Int(0) } else { Node::Text(text.to_string()) };
                    } else {
                        valid = Err(Error::unsupported("this trigger variable"));
                    }
                }
            });
            valid?;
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

fn field(table: &Table, record: &str, name: &Name) -> Result<usize, Error> {
    if !matches!(record, "new" | "old") {
        return Err(Error::unsupported("this trigger record"));
    }
    table
        .column(&name.text)
        .ok_or_else(|| Error::new("42703", format!("record \"{record}\" has no field \"{}\"", name.text)))
}

#[derive(Clone)]
pub struct After {
    table: Arc<Table>,
    event: Event,
    old: Option<Arc<Row>>,
    new: Option<Arc<Row>>,
}

impl After {
    fn record(&self, name: &str) -> Result<Option<&Row>, Error> {
        match name {
            "new" => Ok(self.new.as_deref()),
            "old" => Ok(self.old.as_deref()),
            _ => Err(Error::unsupported("this trigger record")),
        }
    }

    fn sources(&self) -> [Source; 2] {
        [("old", &self.old), ("new", &self.new)].map(|(name, row)| {
            let mut record = source(&self.table, Some(&Name::new(name, 0)), 0);
            for (i, field) in record.columns.iter_mut().enumerate() {
                field.exp = Exp::value(row.as_ref().map_or(Value::Null, |row| copy_value(&row[i])));
            }
            record
        })
    }
}

pub struct Before {
    uses_old: bool,
    insert: bool,
    update: bool,
    column: usize,
    value: Exp,
}

pub fn fire(all: &[Before], old: Option<&Row>, row: &mut Row, work: &Work) -> Result<(), Error> {
    for trigger in all {
        let applies = if old.is_none() { trigger.insert } else { trigger.update };
        if applies {
            let width = row.len();
            if trigger.uses_old {
                match old {
                    Some(old) => row.extend(copy_row(&old[..width])),
                    None => row.resize_with(width * 2, || Value::Null),
                }
            }
            row[trigger.column] = trigger.value.eval(row, work)?;
            row.truncate(width);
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
        // A trigger keeps the function it was created with, even if the caller's path changes.
        self.list();
        let routine = self
            .listed()?
            .trigger_function(&trigger.function)
            .map(|(_, routine)| routine)
            .ok_or_else(|| misfit("missing trigger function"))?;
        if !routine.trigger {
            return Err(Error::new("42P17", format!("function {} must return type trigger", routine.name)));
        }
        let action = super::parse::trigger_body(routine)?;
        if (trigger.row && trigger.before) != matches!(action, Action::Assign(..)) {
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
        rows: &[After],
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
            self.fire_action(trigger, table, event, None, rows)?;
        }
        Ok(())
    }

    pub(super) fn queue_row(&mut self, table: &Arc<Table>, old: Option<&Row>, new: Option<&Row>) -> Result<(), Error> {
        if table.triggers.is_empty() {
            return Ok(());
        }
        let event = if old.is_none() {
            Event::Insert
        } else if new.is_none() {
            Event::Delete
        } else {
            Event::Update
        };
        if table
            .triggers
            .iter()
            .any(|(t, on)| *on && (t.row || t.transitions()) && !t.before && t.events.contains(&event))
        {
            let bytes = old.iter().chain(new.iter()).map(|r| super::select::bytes_of(r)).sum::<usize>()
                + std::mem::size_of::<After>();
            self.transaction.after_bytes += bytes;
            self.makes(bytes)?;
            let save = |row: &Row| Arc::new(copy_row(&row[..table.columns.len()]));
            self.transaction.after_rows.push(After {
                table: table.clone(),
                event,
                old: old.map(save),
                new: new.map(save),
            });
        }
        Ok(())
    }

    pub(super) fn fire_after(&mut self, table: &Table, events: &[Event], updated: &[String]) -> Result<(), Error> {
        self.transaction.after_bytes = 0;
        let rows = std::mem::take(&mut self.transaction.after_rows);
        for row in &rows {
            for (t, on) in &row.table.triggers {
                if *on
                    && t.row
                    && !t.before
                    && t.events.contains(&row.event)
                    && (row.event != Event::Update || t.matches_update(updated))
                {
                    self.fire_action(t, &row.table, row.event, Some(row), &rows)?;
                }
            }
        }
        for &event in events.iter().rev() {
            self.fire_statement(table, event, false, updated, &rows)?;
        }
        Ok(())
    }

    /// Reuse the private rows of a WITH query. Only the trigger sees these names.
    fn transition_rows(
        &mut self,
        trigger: &Trigger,
        table: &Table,
        event: Event,
        rows: &[After],
        insert: &Insert,
    ) -> Result<(), Error> {
        let columns = super::select::columns_of(table, 0);
        let names = self.context.with.len();
        let saved = self.queries.with.borrow().len();
        let result = (|| {
            for (name, old) in [(&trigger.old_table, true), (&trigger.new_table, false)] {
                let Some(name) = name else { continue };
                let number = self.name_returning(name, &columns);
                let changes = rows.iter().filter(|row| row.table.name == table.name && row.event == event);
                let values = changes.filter_map(|row| if old { row.old.as_ref() } else { row.new.as_ref() });
                self.keep_returning(number, values.map(|row| copy_row(row)).collect())?;
            }
            self.trigger_insert(table, insert, &[])
        })();
        self.context.with.truncate(names);
        self.queries.with.borrow_mut().truncate(saved);
        result
    }

    fn fire_action(
        &mut self,
        trigger: &Trigger,
        table: &Table,
        event: Event,
        row: Option<&After>,
        rows: &[After],
    ) -> Result<(), Error> {
        self.limits.check()?;
        match self.trigger_action(trigger)? {
            Action::Nothing => {}
            Action::Raise { exception, message, args } => {
                let message = trigger.message(table, event, &message, &args, row, self)?;
                if exception {
                    return Err(Error::new("P0001", message));
                }
                self.notices.push(Error::new("00000", message));
            }
            Action::Insert(mut insert, context) => {
                trigger
                    .values(table, event, &mut insert)
                    .and_then(|()| {
                        if matches!(insert.rows, Rows::Select(_)) {
                            return self.transition_rows(trigger, table, event, rows, &insert);
                        }
                        let sources = row.map(After::sources);
                        self.trigger_insert(table, &insert, sources.as_slice().as_flattened())
                    })
                    .map_err(|mut error| {
                        error.context = Some(context.into());
                        error.at = None;
                        error
                    })?;
            }
            Action::Assign(..) => unreachable!(),
        }
        Ok(())
    }

    pub fn before(&mut self, table: &Table, updated: &[String]) -> Result<Vec<Before>, Error> {
        let mut all = Vec::new();
        for (trigger, enabled) in &table.triggers {
            if !enabled || !trigger.row || !trigger.before {
                continue;
            }
            let Action::Assign(name, expr) = self.trigger_action(trigger)? else { unreachable!() };
            let column = column_of(table, &name)?;
            if table.columns[column].generated.is_some() {
                return Err(Error::unsupported("a trigger assignment to a generated column"));
            }
            let mut old = source(table, Some(&Name::new("old", 0)), table.columns.len());
            // Keep an unqualified name bound to NEW, as in existing definitions.
            for field in &mut old.columns {
                field.is_merged = true;
            }
            let sources = [source(table, Some(&Name::new("new", 0)), 0), old];
            let mut binder = Binder::new(&sources, self, "a function body");
            let value = binder.expr(&expr)?;
            let value = binder.assign(value, &name.text, table.columns[column].kind, "expression")?;
            all.push(Before {
                uses_old: value.has(&|e| matches!(e, Exp::Column(i) if *i >= table.columns.len())),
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
            all.push(Before { uses_old: false, column, value, insert: true, update: true });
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
            let mut add = add.clone();
            let (_, routine) = self.exact_function(&add.function, &[])?;
            add.function = routine.name;
            triggers.push((add, true));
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
                if *on && (!trigger.row || !trigger.before) && trigger.name.text == name.text {
                    self.trigger_action(trigger)?;
                }
            }
            self.before(&draft.table, &[])?;
        }
        self.put(&old, entries, draft)?;
        self.tagged(tag)
    }

    pub(super) fn trigger_users(&self, name: &Name) -> Result<Vec<(String, Name)>, Error> {
        let mut users = Vec::new();
        for (_, row) in self.turn.view().scan(self.transaction.xid, SCHEMA).unwrap_or_default() {
            if matches!(
                text_at(&row, 0),
                "transition-trigger" | "after-row" | "before-row" | "statement-trigger" | "column-trigger"
            ) {
                let trigger = read(&row)?.0;
                if super::schema::physical(&trigger.function) == super::schema::physical(name) {
                    users.push((text_at(&row, 2).to_string(), trigger.name));
                }
            }
        }
        Ok(users)
    }

    pub(super) fn check_trigger_users(&mut self, function: &super::routines::Routine) -> Result<(), Error> {
        let users = self.trigger_users(&function.name)?;
        if users.is_empty() {
            return Ok(());
        }
        let name = self.function_display(function)?;
        let details = users
            .into_iter()
            .map(|(table, trigger)| {
                format!("trigger {trigger} on table {} depends on function {name}", self.described(&table))
            })
            .collect::<Vec<_>>()
            .join("\n");
        Err(Error::new("2BP01", format!("cannot drop function {name} because other objects depend on it"))
            .detail(details)
            .hint("Use DROP ... CASCADE to drop the dependent objects too."))
    }
}
