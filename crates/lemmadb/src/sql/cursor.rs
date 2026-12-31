//! SQL cursors keep their query's rows and position in the session. Protocol portals share their names.

use super::ast::{Declaration, Direction, Item, Name, Node, Select, Statement};
use super::run::Row;
use super::{Call, Connection, MOST_KEPT, Prepared, check_room, copy_value, other_columns, select, tagged};
use crate::{Answer, Column, Error, Value};
use std::collections::HashMap;
use std::sync::Arc;

struct Bound {
    behind: u64,
    statement: Arc<super::PreparedText>,
    created: i64,
}

#[derive(Default)]
pub(crate) struct Cursors {
    open: HashMap<String, Cursor>,
    /// Named protocol portals and the last savepoint at Bind.
    bound: HashMap<String, Bound>,
    pub closed: Vec<String>,
    pub running: Option<String>,
}

struct Cursor {
    columns: Vec<Column>,
    rows: Vec<Row>,
    bytes: usize,
    /// Zero precedes the first row. One past the last row is a separate position too.
    position: i64,
    scroll: bool,
    hold: bool,
    failed: bool,
    /// None once a holdable cursor has survived its first commit.
    behind: Option<u64>,
    text: String,
    created: i64,
}

fn missing(name: &str) -> Error {
    Error::new("34000", format!("cursor \"{name}\" does not exist"))
}

impl Cursors {
    pub fn description(&self, name: &str) -> Option<&[Column]> {
        self.open.get(name).map(|cursor| cursor.columns.as_slice())
    }

    pub fn clear_bound(&mut self) {
        self.bound.clear();
    }

    pub fn bind(&mut self, name: &str, behind: u64, statement: Arc<super::PreparedText>) {
        self.bound.insert(name.to_owned(), Bound { behind, statement, created: super::now() });
    }

    pub fn check_name(&self, name: &str) -> Result<(), Error> {
        if self.open.contains_key(name) || self.bound.contains_key(name) {
            return Err(Error::new("42P03", format!("cursor \"{name}\" already exists")));
        }
        check_room(&self.open, name, "cursors")
    }

    pub fn remove(&mut self, name: &str) {
        self.open.remove(name);
        self.bound.remove(name);
    }

    pub fn finish(&mut self, commit: bool) {
        self.bound.clear();
        self.open.retain(|_, cursor| cursor.behind.take().is_none() || (commit && cursor.hold && !cursor.failed));
    }

    /// A rollback never reverses FETCH or CLOSE on a cursor opened before the savepoint.
    pub fn rollback_to(&mut self, number: u64) {
        self.bound.retain(|_, portal| portal.behind < number);
        self.open.retain(|_, cursor| cursor.behind.is_none_or(|behind| behind < number));
    }

    pub fn rows(&self) -> impl Iterator<Item = Row> + '_ {
        self.open
            .iter()
            .map(|(name, cursor)| {
                vec![
                    Value::Text(name.as_bytes().to_vec()),
                    Value::Text(cursor.text.as_bytes().to_vec()),
                    Value::Flag(cursor.hold),
                    Value::Flag(false),
                    Value::Flag(cursor.scroll),
                    Value::Int(cursor.created),
                ]
            })
            .chain(self.bound.iter().map(|(name, portal)| {
                vec![
                    Value::Text(name.as_bytes().to_vec()),
                    Value::Text(portal.statement.text.as_bytes().to_vec()),
                    Value::Flag(false),
                    Value::Flag(false),
                    Value::Flag(false),
                    Value::Int(portal.created),
                ]
            }))
    }

    pub fn columns(&self, name: &Name) -> Result<Vec<Column>, Error> {
        self.open.get(&name.text).map(|cursor| cursor.columns.clone()).ok_or_else(|| self.absent(name))
    }

    fn absent(&self, name: &Name) -> Error {
        if self.bound.contains_key(&name.text) {
            return Error::unsupported("SQL FETCH or MOVE on a protocol portal").at(name.at);
        }
        missing(&name.text)
    }

    fn keep(&mut self, name: &str, cursor: Cursor) -> Result<(), Error> {
        if cursor.bytes + self.open.values().map(|other| other.bytes).sum::<usize>() > MOST_KEPT {
            return Err(Error::new("53400", "too much data in open cursors")
                .hint("A connection can keep 64 MiB of cursor data. Close some cursors."));
        }
        self.open.insert(name.to_string(), cursor);
        Ok(())
    }
}

/// Without a SCROLL clause, a simple scan can go backwards. Grouping and set operations cannot.
fn can_scroll(select: &Select) -> bool {
    if select.from.len() != 1
        || select.distinct
        || !select.distinct_on.is_empty()
        || select.is_set()
        || !select.group.is_empty()
        || select.having.is_some()
        || !select.windows.is_empty()
    {
        return false;
    }
    let mut forward_only = false;
    for item in &mut select.items.clone() {
        if let Item::Expr(expr, _) = item {
            expr.each(&mut |part| {
                if let Node::Call(call) = &part.node {
                    forward_only |= call.over.is_some() || super::bind::is_aggregate(&call.name.text);
                }
            });
        }
    }
    !forward_only
}

impl Connection {
    /// An Execute message can name a cursor opened by SQL.
    pub(crate) fn execute_cursor(&mut self, name: &str, limit: i32) -> Result<Answer, Error> {
        self.begin_message();
        let direction = if limit <= 0 { Direction::All { backward: false } } else { Direction::Forward(limit) };
        let statement = Statement::Fetch { name: Name::new(name, 0), direction, moving: false };
        let call = Call { sql: None, prepared: None, values: &[], is_alone: false, is_last: false };
        self.step(&statement, call)
    }

    pub(super) fn declare(
        &mut self,
        statement: &Statement,
        declare: &Declaration,
        call: Call,
    ) -> Result<Answer, Error> {
        if call.is_alone && !declare.hold {
            return Err(Error::new("25P01", "DECLARE CURSOR can only be used in transaction blocks"));
        }
        self.known.cursors.check_name(&declare.name.text)?;
        let text = call.sql.map_or_else(|| statement.to_string(), str::to_owned);
        let answer = self.work(statement, Call { is_last: false, ..call })?;
        let columns = answer.columns.expect("a cursor query has columns");
        let bytes = answer.rows.iter().map(|row| select::bytes_of(row)).sum::<usize>()
            + columns.iter().map(|column| column.name.len() + size_of::<Column>()).sum::<usize>()
            + text.len();
        let scroll = declare.scroll.unwrap_or_else(|| can_scroll(&declare.select));
        let cursor = Cursor {
            columns,
            rows: answer.rows,
            bytes,
            position: 0,
            scroll,
            hold: declare.hold,
            failed: false,
            behind: Some(self.savepoints.count),
            text,
            created: self.came,
        };
        self.known.cursors.keep(&declare.name.text, cursor)?;
        self.tell(answer.notices);
        Ok(tagged("DECLARE CURSOR", None))
    }

    pub(super) fn close_cursor(&mut self, name: Option<&Name>) -> Result<Answer, Error> {
        let cursors = &mut self.known.cursors;
        let Some(name) = name else {
            cursors.open.clear();
            cursors.bound.clear();
            self.savepoints.close(0);
            return Ok(tagged("CLOSE CURSOR ALL", None));
        };
        let name = &name.text;
        if cursors.running.as_ref() == Some(name) {
            return Err(Error::new("55006", format!("cannot drop active portal \"{name}\"")));
        }
        if cursors.bound.remove(name).is_some() {
            cursors.closed.push(name.clone());
        } else if cursors.open.remove(name).is_none() {
            return Err(missing(name));
        }
        Ok(tagged("CLOSE CURSOR", None))
    }

    pub(super) fn fetch(
        &mut self,
        name: &Name,
        direction: Direction,
        moving: bool,
        prepared: Option<&Prepared>,
    ) -> Result<Answer, Error> {
        let style = self.style();
        let cursors = &mut self.known.cursors;
        let Some(cursor) = cursors.open.get_mut(&name.text) else { return Err(cursors.absent(name)) };
        if cursor.failed {
            return Err(Error::new("55000", format!("portal \"{}\" cannot be run", name.text)));
        }
        let columns = (!moving).then(|| cursor.columns.clone());
        if prepared.is_some_and(|it| it.columns != columns) {
            return Err(other_columns());
        }
        let (count, rows) = cursor.advance(direction, moving).inspect_err(|_| cursor.failed = true)?;
        let verb = if moving { "MOVE" } else { "FETCH" };
        Ok(Answer { tag: format!("{verb} {count}"), columns, rows, style, notices: Vec::new() })
    }
}

impl Cursor {
    fn advance(&mut self, direction: Direction, moving: bool) -> Result<(i64, Vec<Row>), Error> {
        let last = self.rows.len() as i64;
        let here = self.position;
        let on_row = (1..=last).contains(&here);
        let (end, many, backwards) = match direction {
            Direction::Forward(0) | Direction::Relative(0) => (here, false, !moving && on_row),
            Direction::Forward(n) => (here + i64::from(n), true, n < 0),
            Direction::Backward(0) => (here, false, !moving),
            Direction::Backward(n) => (here - i64::from(n), true, n > 0),
            Direction::All { backward: true } if moving && here == 0 => return Ok((0, Vec::new())),
            Direction::All { backward } => (if backward { 0 } else { last + 1 }, true, backward),
            Direction::Relative(n) => (here + i64::from(n), false, n < 0),
            Direction::Absolute(n) if n < 0 => (last + 1 + i64::from(n), false, true),
            Direction::Absolute(n) => (i64::from(n), false, here > 0 && i64::from(n) <= here),
        };
        if backwards && !self.scroll {
            return Err(Error::new("55000", "cursor can only scan forward")
                .hint("Declare it with SCROLL option to enable backward scan."));
        }
        self.position = end.clamp(0, last + 1);
        let (low, high) = match (many, backwards) {
            (false, _) => (end, end),
            (true, false) => (here + 1, end),
            (true, true) => (end, here - 1),
        };
        let low = low.max(1);
        let high = high.min(last);
        let count = (high - low + 1).max(0);
        let mut rows = Vec::new();
        if !moving && count > 0 {
            let source = &self.rows[(low - 1) as usize..high as usize];
            rows.extend(source.iter().map(|row| row.iter().map(copy_value).collect()));
            if backwards {
                rows.reverse();
            }
        }
        Ok((count, rows))
    }
}
