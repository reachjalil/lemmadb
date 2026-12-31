//! Subqueries: what they get from the queries around them, and when they run.
//!
//! What a subquery gives depends on nothing but the columns that it uses of the queries around it. One that uses none
//! runs once, while the names of its statement are settled, so that an index can find what it gives. Any other one, and
//! one that is about settings, runs when a row asks for it, and remembers what it gave for the same values.

use super::arrays::gather;
use super::ast::Select;
use super::bind::Source;
use super::eval::{Exp, Set, internal, is_random, is_setting, size};
use super::run::{Row, Work, failure};
use super::select::Query;
use super::types::Type;
use super::with::Rounds;
use crate::{Error, Value};
use lemmadb_core::lemma_core::Outcome;
use lemmadb_core::lemma_row::{copy_value, encode_row};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Up to this many bytes, a statement that only reads remembers what its subqueries gave.
const MOST_REMEMBERED: usize = 256 << 20;

/// What a query gets from outside, as expressions over the rows there, and where each first stands in the text
pub type Args = Vec<(Exp, usize)>;

/// A query around the one whose names are being settled
#[derive(Default)]
pub struct Scope {
    pub sources: Vec<Source>,
    /// What stands before a query in FROM that isn't LATERAL, and so can't use that
    pub barred: Vec<Source>,
    /// The part of the statement that the subquery is in, as the binder calls it
    pub place: &'static str,
    /// What the subquery gets from it
    pub args: Args,
}

/// What a column of the first of these queries is for the innermost subquery, which has it at this place in the text.
/// Each query between them hands it on.
pub fn from_outside(around: &mut [Scope], exp: Exp, at: usize) -> Exp {
    around.iter_mut().fold(exp, |exp, scope| handed(&mut scope.args, exp, at))
}

/// What something outside of a query is in there
pub fn handed(args: &mut Args, exp: Exp, at: usize) -> Exp {
    let known = args.iter().position(|(arg, _)| *arg == exp);
    Exp::Outer(known.unwrap_or_else(|| {
        args.push((exp, at));
        args.len() - 1
    }))
}

/// What an expression asks of a subquery
#[derive(PartialEq)]
pub enum Asks {
    /// The value in its only row
    Value,
    /// Whether it has a row
    Exists,
    /// All values of its column, made ready for a comparison by this expression
    Set(Exp),
    /// The same as an array, if the column has this type
    Array(Type),
}

pub struct Sub {
    query: Query,
    asks: Asks,
    /// What it says, by which two of them are the same
    select: Select,
    /// Where each thing that it gets from outside stands in it
    pub places: Vec<usize>,
    /// Whether it can give something else each time
    pub is_random: bool,
    pub has_settings: bool,
    /// What it gave so far, by the values that it got
    answers: RefCell<HashMap<Vec<u8>, Exp>>,
    /// The steps of its last run, for EXPLAIN
    pub steps: RefCell<Vec<String>>,
}

impl Sub {
    /// A scalar SELECT with no input or filter returns exactly its expression, with outer columns substituted.
    pub fn scalar(&self, args: &[Exp]) -> Option<Exp> {
        let select = &self.select;
        if self.asks != Asks::Value
            || args.is_empty()
            || !self.query.inputs.is_empty()
            || select.filter.is_some()
            || select.limit.is_some()
            || select.offset.is_some()
            || select.having.is_some()
            || !select.group.is_empty()
            || select.grouping.is_some()
            || !select.order.is_empty()
            || !select.distinct_on.is_empty()
            || self.is_random
            || self.has_settings
        {
            return None;
        }
        let [item] = &self.query.items[..] else { return None };
        if item.has(&|it| matches!(it, Exp::Sub(..) | Exp::Aggregate(_) | Exp::Window(_) | Exp::Column(_))) {
            return None;
        }
        Some(item.replace(&mut |it| match it {
            Exp::Outer(at) => args.get(*at).cloned(),
            _ => None,
        }))
    }
}

impl PartialEq for Sub {
    fn eq(&self, other: &Sub) -> bool {
        self.asks == other.asks && self.select == other.select
    }
}

pub fn failed(error: Error) -> Exp {
    Exp::Failed(Box::new(error))
}

/// How many bytes an answer takes in memory
fn bytes_of(answer: &Exp) -> usize {
    let more = match answer {
        Exp::Set(set) => set.values.iter().map(|value| size_of::<Value>() + size(&value.0)).sum(),
        Exp::Const(value) => size(&value.0),
        _ => 0,
    };
    size_of::<Exp>() + more
}

/// How far a statement has come. Its subqueries see nothing of what it writes, so it asks them before that.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Stage {
    #[default]
    Reads,
    /// It will write, and needs all answers again then.
    Prepares,
    Writes,
}

/// What the queries of a statement have in common while they run
#[derive(Default)]
pub struct Queries {
    /// What the innermost subquery that runs has got from outside
    outer: RefCell<Row>,
    pub stage: Cell<Stage>,
    /// How many bytes the rows take that they have made, without those of subqueries that have ended
    pub made: Cell<usize>,
    /// How many bytes stay until the end: what subqueries gave, and what they keep for their next run
    pub kept: Cell<usize>,
    /// How many pairs of rows their joins have looked at
    pub pairs: Cell<usize>,
    /// Those of each WITH, once their names are settled
    pub with: RefCell<Vec<Option<Rc<Rounds>>>>,
    /// Where it began
    pub stack: Stack,
}

/// About where the stack of this thread ends, as an address
pub struct Stack(pub usize);

impl Default for Stack {
    fn default() -> Stack {
        let here = 0_u8;
        Stack(&raw const here as usize)
    }
}

impl Work<'_> {
    pub fn outer(&self, at: usize) -> Result<Value, Error> {
        self.queries.outer.borrow().get(at).map(copy_value).ok_or_else(|| internal("a subquery misses a value"))
    }

    /// Settles names inside of this scope, and gives it back with what they use of it.
    pub fn scoped<T>(
        &mut self,
        scope: Scope,
        read: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<(T, Scope), Error> {
        self.context.around.push(scope);
        let found = read(self);
        let scope = self.context.around.pop().expect("each one takes its own away");
        Ok((found?, scope))
    }

    /// Runs something that gets these values from outside.
    pub fn given<T>(&self, values: Row, run: impl FnOnce() -> T) -> T {
        let outer = self.queries.outer.replace(values);
        let found = run();
        self.queries.outer.replace(outer);
        found
    }

    /// What a subquery is in an expression: its answer, or itself if that depends on the row
    pub fn subquery(&self, query: Query, args: Args, asks: Asks, select: &Select, defer: bool) -> Exp {
        let (args, places): (Vec<Exp>, _) = args.into_iter().unzip();
        // One that gets nothing from outside runs only once.
        let is_random = !args.is_empty() && query.has(&is_random);
        let (has_settings, select) = (query.has(&is_setting), select.clone());
        let (answers, steps) = (RefCell::default(), RefCell::default());
        let sub = Rc::new(Sub { query, asks, select, places, is_random, has_settings, answers, steps });
        if self.plan.borrow().is_some() {
            let kind = if args.is_empty() { "InitPlan" } else { "SubPlan" };
            self.subplans.borrow_mut().push((kind, sub.clone()));
        }
        if defer || !args.is_empty() || has_settings {
            return Exp::Sub(sub, args);
        }
        let answer = self.ask(&sub);
        self.keep(bytes_of(&answer)).map_or_else(failed, |()| answer)
    }

    /// What a subquery gives for a row around it: a value, a set or an error
    pub fn answer_of(&self, sub: &Sub, args: &[Exp], row: &[Value]) -> Result<Exp, Error> {
        let args = args.iter().map(|arg| arg.eval(row, self)).collect::<Result<Row, _>>()?;
        let key = encode_row(&args).filter(|_| !sub.is_random);
        let known = key.as_ref().and_then(|key| sub.answers.borrow().get(key).cloned());
        if let Some(known) = known {
            return Ok(known);
        }
        let queries = &self.queries;
        if queries.stage.get() == Stage::Writes {
            // It waited for a row that is another one now, and the state from before the statement is gone.
            return Err(failure(Outcome::Conflict));
        }
        let mut answer = self.given(args, || self.ask(sub));
        if let Some(key) = key {
            let bytes = key.len() + bytes_of(&answer);
            if queries.stage.get() == Stage::Prepares
                || queries.kept.get() + bytes <= self.context.work_mem.min(MOST_REMEMBERED)
            {
                answer = self.keep(bytes).map_or_else(failed, |()| answer);
                sub.answers.borrow_mut().insert(key, answer.clone());
            }
        }
        Ok(answer)
    }

    /// Runs a subquery. As long as its statement is only prepared, there are no rows.
    fn ask(&self, sub: &Sub) -> Exp {
        let most = match sub.asks {
            Asks::Value => 2,
            Asks::Exists => 1,
            Asks::Set(_) | Asks::Array(_) => usize::MAX,
        };
        let (steps, before) = (self.steps(), self.queries.made.get());
        let rows = if self.context.values.is_some() { self.first_rows(&sub.query, most) } else { Ok(Vec::new()) };
        if let Some(steps) = steps {
            sub.steps.replace(self.plan.replace(Some(steps)).unwrap_or_default());
        }
        let answer = rows.and_then(|mut rows| {
            self.keeps(&rows, before)?;
            Ok(match &sub.asks {
                Asks::Value if rows.len() > 1 => {
                    return Err(Error::new("21000", "more than one row returned by a subquery used as an expression"));
                }
                Asks::Value => Exp::value(rows.pop().and_then(|mut row| row.pop()).unwrap_or(Value::Null)),
                Asks::Exists => Exp::value(Value::Flag(!rows.is_empty())),
                Asks::Array(kind) => Exp::value(gather(rows.iter().flatten(), *kind)?),
                Asks::Set(own) => {
                    let values = rows.iter().map(|row| own.eval(row, self)).collect::<Result<Row, _>>()?;
                    Exp::Set(Arc::new(Set::new(values)))
                }
            })
        });
        self.queries.made.set(before);
        answer.unwrap_or_else(failed)
    }
}
