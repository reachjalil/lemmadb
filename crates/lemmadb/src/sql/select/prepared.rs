//! Keep the names and types of a read. Each execution gets fresh parameters, counters and join buffers.

use super::{Condition, Exp, Input, Op, Query, Reads, Table, Type, Use, Work, copy_value};
use crate::sql::Settings;
use crate::sql::ast::{From, Node, Part, Statement};
use crate::sql::eval::{Const, Set};
use crate::sql::run::Ready;
use crate::{Column, Error, Value};
use std::sync::{Arc, Mutex, Weak};

/// A parameterized expression without the session-local state of a subquery.
enum Bound {
    Value(Const),
    Column(usize),
    Parameter(usize),
    Set(Arc<Set>),
    Call(Op, Vec<Bound>),
}

impl Bound {
    fn of(exp: &Exp) -> Option<Self> {
        Some(match exp {
            Exp::Const(value) => Self::Value(value.clone()),
            Exp::Column(at) => Self::Column(*at),
            Exp::Param(at) => Self::Parameter(*at),
            Exp::Set(set) => Self::Set(set.clone()),
            Exp::Call(op, args) => Self::Call(*op, args.iter().map(Self::of).collect::<Option<_>>()?),
            _ => return None,
        })
    }

    fn fill(&self, values: &[Value]) -> Exp {
        match self {
            Self::Value(value) => Exp::Const(value.clone()),
            Self::Column(at) => Exp::Column(*at),
            Self::Parameter(at) => Exp::value(copy_value(&values[*at])),
            Self::Set(set) => Exp::Set(set.clone()),
            Self::Call(op, args) => Exp::Call(*op, args.iter().map(|arg| arg.fill(values)).collect()).known(),
        }
    }
}

struct Source {
    table: Arc<Table>,
    first: usize,
    kinds: Vec<Type>,
    left: bool,
    full: bool,
    depth: usize,
}

impl Source {
    fn of(input: &Input) -> Option<Self> {
        let Reads::Table(table) = &input.from else { return None };
        if table.temporary()
            || table.partition_key.is_some()
            || !input.args.is_empty()
            || table.sequence.is_some()
            || table.view.is_some()
        {
            return None;
        }
        Some(Self {
            table: table.clone(),
            first: input.first,
            kinds: input.kinds.clone(),
            left: input.is_left,
            full: input.is_full,
            depth: input.depth,
        })
    }

    fn input(&self) -> Input {
        let from = Reads::Table(self.table.clone());
        let mut input = Input::new(from, String::new(), self.first, self.kinds.clone(), Vec::new());
        (input.is_left, input.is_full, input.depth) = (self.left, self.full, self.depth);
        input
    }
}

struct Plan {
    defined: u64,
    settings: Weak<Settings>,
    params: Vec<Type>,
    columns: Vec<Column>,
    sources: Vec<Source>,
    filters: Vec<(Bound, usize, Use)>,
    items: Vec<Bound>,
    order: Vec<(usize, bool)>,
    distinct: bool,
    compared: usize,
    limit: Option<Bound>,
    offset: Option<Bound>,
}

impl Plan {
    fn of(work: &Work, ready: &Ready) -> Option<Self> {
        let Ready::Query(query) = ready else { return None };
        if query.groups.is_some() || query.having.is_some() || !work.notices.is_empty() {
            return None;
        }
        let filter = |it: &Condition| Some((Bound::of(&it.exp)?, it.level, it.what));
        let optional = |it: &Option<Exp>| it.as_ref().map_or(Some(None), |exp| Bound::of(exp).map(Some));
        Some(Self {
            defined: work.transaction.definitions(&work.turn)?,
            settings: Arc::downgrade(&work.context.settings.borrow()),
            params: work.context.params.clone(),
            columns: query.columns.clone(),
            sources: query.inputs.iter().map(Source::of).collect::<Option<_>>()?,
            filters: query.conditions.iter().map(filter).collect::<Option<_>>()?,
            items: query.items.iter().map(Bound::of).collect::<Option<_>>()?,
            order: query.order.clone(),
            distinct: query.distinct,
            compared: query.compared,
            limit: optional(&query.limit)?,
            offset: optional(&query.offset)?,
        })
    }

    fn fill(&self, values: &[Value]) -> Ready<'static> {
        let fill = |exp: &Bound| exp.fill(values);
        let filter = |(exp, level, what): &(Bound, usize, Use)| Condition {
            exp: fill(exp),
            text: String::new(),
            level: *level,
            what: *what,
        };
        Ready::Query(Box::new(Query {
            columns: self.columns.clone(),
            inputs: self.sources.iter().map(Source::input).collect(),
            items: self.items.iter().map(fill).collect(),
            conditions: self.filters.iter().map(filter).collect(),
            order: self.order.clone(),
            distinct: self.distinct,
            compared: self.compared,
            limit: self.limit.as_ref().map(fill),
            offset: self.offset.as_ref().map(fill),
            ..Query::default()
        }))
    }
}

pub struct Cache(Mutex<Plan>);

impl Cache {
    pub fn new(statement: &Statement, work: &Work, ready: &Ready) -> Option<Self> {
        let Statement::Select(select) = statement else { return None };
        if select.locking.is_some() || select.counts || select.locks || !select.with.queries.is_empty() {
            return None;
        }
        let plan = Plan::of(work, ready)?;
        // Binding can already have replaced a function such as now() or a subquery with its answer.
        let mut safe = true;
        select.clone().each(&mut |part| {
            safe &= match part {
                Part::Source(source) => matches!(source.from, From::Table(_)),
                Part::Expr(expr) => !matches!(
                    expr.node,
                    Node::Call(_) | Node::Query(_) | Node::Exists(_) | Node::ArrayQuery(_) | Node::InQuery(..)
                ),
                Part::Table(_) => true,
            }
        });
        safe.then(|| Self(Mutex::new(plan)))
    }

    pub fn bind<'q>(&self, work: &mut Work, statement: &'q Statement) -> Result<Ready<'q>, Error> {
        // Binding also takes each table lock that can outlive this statement.
        if work.transaction.locks_as.is_some() || !work.known.temporary.is_empty() {
            return work.bind(statement);
        }
        let Some(defined) = work.transaction.definitions(&work.turn) else { return work.bind(statement) };
        let Some(values) = work.context.values.as_deref() else { return work.bind(statement) };
        let settings = Arc::downgrade(&work.context.settings.borrow());
        let lock = || self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let plan = lock();
            if plan.params != work.context.params {
                drop(plan);
                return work.bind(statement);
            }
            // Each session starts with its own settings. SET replaces the Arc even with a weak reference.
            if plan.defined == defined && plan.settings.ptr_eq(&settings) {
                work.turn.read_definition(work.transaction.view());
                return Ok(plan.fill(values));
            }
        }
        // Bind placeholders again after DDL or SET. A table may now be a view with subqueries of its own.
        let values = work.context.values.take();
        let ready = work.bind(statement);
        work.context.values = values;
        let Some(plan) = Plan::of(work, &ready?) else { return work.bind(statement) };
        let query = plan.fill(work.context.values.as_deref().expect("an execution has values"));
        *lock() = plan;
        Ok(query)
    }
}
