//! Names and types: from what the parser gives to expressions that can run.
//!
//! The rules are PostgreSQL's. A quoted literal, a NULL and a parameter have no type by themselves and take
//! the one that their place wants. What PostgreSQL refuses is refused here, with its code and its text.

use super::ast::{Arm, Binary, Call, Expr, Name, Node, Select};
use super::eval::{Const, Exp, Op, Set};
use super::lex::{LONGEST, clip};
use super::run::{Row, Work};
use super::select::{self, Query};
use super::types::{Type, beyond_float, check_text, day_of, from_float, to_float};
use crate::{Column, Error, Value};
use Type::{
    Bool, Bytea, Date, Float8, Int2, Int4, Int8, Numeric, Text, Timestamp, Timestamptz, Unknown, Uuid, Varchar,
};
use lemmadb_core::lemma_row::copy_value;
use std::sync::Arc;
use std::{mem, slice};

pub const SERVER_VERSION: &str = concat!("18.0 (LemmaDB ", env!("CARGO_PKG_VERSION"), ")");

/// The name of the database and of its user for whoever doesn't give another one
pub const OWN_NAME: &str = "lemmadb";

/// What a client calls the database and itself. Any names will do, and `current_user` gives them back.
pub struct Login {
    pub user: String,
    pub database: String,
}

impl Login {
    /// If nobody names the database, it is called like the user. PostgreSQL cuts long names here without a word.
    pub fn new(user: &str, database: Option<&str>) -> Login {
        let database = database.filter(|name| !name.is_empty()).unwrap_or(user);
        Login { user: clip(user, LONGEST).to_string(), database: clip(database, LONGEST).to_string() }
    }
}

/// What an expression can ask for besides the row.
pub struct Context {
    pub login: Arc<Login>,
    /// When the transaction began, in microseconds since 2000
    pub now: i64,
    /// The types of the parameters. `Unknown` until a place settles one
    pub params: Vec<Type>,
    /// The values of the parameters, once the statement runs
    pub values: Option<Vec<Value>>,
    /// Each parameter that stood without a type where any type is fine, and where that was
    pub untyped: Vec<(usize, usize)>,
    /// How many parts the copies of expressions have so far
    copied: usize,
    /// What the queries around a subquery read. It can't use that.
    around: Vec<Source>,
}

impl Context {
    pub fn new(login: Arc<Login>, now: i64, params: Vec<Type>, values: Option<Vec<Value>>) -> Context {
        Context { login, now, params, values, untyped: Vec::new(), copied: 0, around: Vec::new() }
    }

    /// Every parameter needs a type, and PostgreSQL doesn't let a later place settle one for an earlier place.
    pub fn check_params(&self) -> Result<(), Error> {
        let error = |code, number: usize| {
            Error::new(code, format!("could not determine data type of parameter ${}", number + 1))
        };
        if let Some((number, at)) = self.untyped.iter().find(|(number, _)| self.params[*number] != Unknown) {
            return Err(error("42P08", *number).at(*at));
        }
        let number = self.params.iter().position(|kind| *kind == Unknown);
        number.map_or(Ok(()), |number| Err(error("42P18", number)))
    }
}

/// A table or a function in FROM, as expressions see it.
#[derive(Clone)]
pub struct Source {
    /// The alias, or the table's own name. Empty for a query without an alias, which no name can mean.
    pub name: String,
    /// The table's own name, where an alias hides it, or what messages call a query without an alias
    pub hidden: Option<String>,
    pub columns: Vec<Column>,
    /// Where its columns begin in a row of all sources
    pub first: usize,
}

impl Source {
    /// Its name in a message
    pub fn shown(&self) -> &str {
        self.hidden.as_ref().filter(|_| self.name.is_empty()).unwrap_or(&self.name)
    }
}

/// An expression with its type.
#[derive(Clone)]
pub struct Typed {
    pub exp: Exp,
    pub kind: Type,
    /// Where it begins in the text
    pub at: usize,
    /// A literal with a point or an exponent. PostgreSQL makes a `numeric` of it, which LemmaDB doesn't have.
    /// So it is only good beside a `double precision`, where PostgreSQL makes one of it too.
    pub is_decimal: bool,
}

#[derive(Clone, PartialEq)]
pub struct Aggregate {
    pub what: Total,
    pub args: Vec<Exp>,
    pub distinct: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Total {
    /// `count(*)`
    Rows,
    Count,
    Sum(Type),
    /// The mean of `double precision` numbers
    Average,
    /// Also `bool_and`, since false comes before true
    Least,
    /// Also `bool_or`
    Greatest,
    /// `string_agg`
    Join,
}

type Function = (&'static str, &'static [Type], Type, Op);

/// The functions that give one value for one row: name, types of the arguments, type of the result
///
/// Those that are missing are here too, since a call like `substring(name, '2')` would mean one of them. There the
/// text is a regular expression, and not a number.
const FUNCTIONS: &[Function] = &[
    ("abs", &[Int2], Int2, Op::Abs(Int2)),
    ("abs", &[Int4], Int4, Op::Abs(Int4)),
    ("abs", &[Int8], Int8, Op::Abs(Int8)),
    ("abs", &[Numeric], Numeric, Op::Abs(Numeric)),
    ("abs", &[Float8], Float8, Op::Abs(Float8)),
    ("btrim", &[Text], Text, Op::Trim(true, true)),
    ("btrim", &[Text, Text], Text, Op::Trim(true, true)),
    ("btrim", &[Bytea, Bytea], Bytea, Op::Missing),
    ("ceil", &[Float8], Float8, Op::Ceil),
    ("ceil", &[Numeric], Numeric, Op::Missing),
    ("ceiling", &[Float8], Float8, Op::Ceil),
    ("ceiling", &[Numeric], Numeric, Op::Missing),
    ("char_length", &[Text], Int4, Op::Length),
    ("character_length", &[Text], Int4, Op::Length),
    ("current_catalog", &[], Type::Name, Op::Known),
    ("current_database", &[], Type::Name, Op::Known),
    ("current_date", &[], Date, Op::Known),
    ("current_schema", &[], Type::Name, Op::Known),
    ("current_timestamp", &[], Timestamptz, Op::Known),
    ("current_user", &[], Type::Name, Op::Known),
    ("date_part", &[Text, Timestamp], Float8, Op::Part),
    ("date_part", &[Text, Timestamptz], Float8, Op::Part),
    ("date_trunc", &[Text, Timestamp], Timestamp, Op::Begin(Timestamp)),
    ("date_trunc", &[Text, Timestamptz], Timestamptz, Op::Begin(Timestamptz)),
    ("date_trunc", &[Text, Timestamptz, Text], Timestamptz, Op::Missing),
    ("extract", &[Text, Date], Numeric, Op::Extract(Date)),
    ("extract", &[Text, Timestamp], Numeric, Op::Extract(Timestamp)),
    ("extract", &[Text, Timestamptz], Numeric, Op::Extract(Timestamptz)),
    ("floor", &[Float8], Float8, Op::Floor),
    ("floor", &[Numeric], Numeric, Op::Missing),
    ("gen_random_uuid", &[], Uuid, Op::RandomUuid),
    ("initcap", &[Text], Text, Op::Capitals),
    ("left", &[Text, Int4], Text, Op::Left),
    ("length", &[Text], Int4, Op::Length),
    ("length", &[Bytea], Int4, Op::Size),
    ("length", &[Bytea, Text], Int4, Op::Missing),
    ("lower", &[Text], Text, Op::Lower),
    ("lpad", &[Text, Int4], Text, Op::Pad(true)),
    ("lpad", &[Text, Int4, Text], Text, Op::Pad(true)),
    ("ltrim", &[Text], Text, Op::Trim(true, false)),
    ("ltrim", &[Text, Text], Text, Op::Trim(true, false)),
    ("ltrim", &[Bytea, Bytea], Bytea, Op::Missing),
    ("mod", &[Int2, Int2], Int2, Op::Math(Binary::Modulo, Int2)),
    ("mod", &[Int4, Int4], Int4, Op::Math(Binary::Modulo, Int4)),
    ("mod", &[Int8, Int8], Int8, Op::Math(Binary::Modulo, Int8)),
    ("mod", &[Numeric, Numeric], Numeric, Op::Math(Binary::Modulo, Numeric)),
    ("now", &[], Timestamptz, Op::Known),
    ("octet_length", &[Text], Int4, Op::Size),
    ("octet_length", &[Bytea], Int4, Op::Size),
    ("pg_advisory_unlock_all", &[], Text, Op::Known),
    ("position", &[Text, Text], Int4, Op::Find),
    ("position", &[Bytea, Bytea], Int4, Op::Missing),
    ("pow", &[Float8, Float8], Float8, Op::Power),
    ("pow", &[Numeric, Numeric], Numeric, Op::Missing),
    ("power", &[Float8, Float8], Float8, Op::Power),
    ("power", &[Numeric, Numeric], Numeric, Op::Missing),
    ("repeat", &[Text, Int4], Text, Op::Repeat),
    ("replace", &[Text, Text, Text], Text, Op::Replace),
    ("reverse", &[Text], Text, Op::Reverse),
    ("reverse", &[Bytea], Bytea, Op::Missing),
    ("right", &[Text, Int4], Text, Op::Right),
    ("round", &[Float8], Float8, Op::Round),
    ("round", &[Numeric], Numeric, Op::Missing),
    ("round", &[Numeric, Int4], Numeric, Op::Missing),
    ("rpad", &[Text, Int4], Text, Op::Pad(false)),
    ("rpad", &[Text, Int4, Text], Text, Op::Pad(false)),
    ("rtrim", &[Text], Text, Op::Trim(false, true)),
    ("rtrim", &[Text, Text], Text, Op::Trim(false, true)),
    ("rtrim", &[Bytea, Bytea], Bytea, Op::Missing),
    ("session_user", &[], Type::Name, Op::Known),
    ("sign", &[Float8], Float8, Op::Sign),
    ("sign", &[Numeric], Numeric, Op::Missing),
    ("split_part", &[Text, Text, Int4], Text, Op::Split),
    ("sqrt", &[Float8], Float8, Op::Sqrt),
    ("sqrt", &[Numeric], Numeric, Op::Missing),
    ("starts_with", &[Text, Text], Bool, Op::Starts),
    ("strpos", &[Text, Text], Int4, Op::Find),
    ("substr", &[Text, Int4], Text, Op::Substring),
    ("substr", &[Text, Int4, Int4], Text, Op::Substring),
    ("substr", &[Bytea, Int4], Bytea, Op::Missing),
    ("substr", &[Bytea, Int4, Int4], Bytea, Op::Missing),
    ("substring", &[Text, Int4], Text, Op::Substring),
    ("substring", &[Text, Int4, Int4], Text, Op::Substring),
    ("substring", &[Text, Text], Text, Op::Missing),
    ("substring", &[Text, Text, Text], Text, Op::Missing),
    ("substring", &[Bytea, Int4], Bytea, Op::Missing),
    ("substring", &[Bytea, Int4, Int4], Bytea, Op::Missing),
    ("transaction_timestamp", &[], Timestamptz, Op::Known),
    ("trunc", &[Float8], Float8, Op::Trunc),
    ("trunc", &[Numeric], Numeric, Op::Missing),
    ("trunc", &[Numeric, Int4], Numeric, Op::Missing),
    ("upper", &[Text], Text, Op::Upper),
    ("version", &[], Text, Op::Known),
];

/// Whether each table of PostgreSQL has a column of this name, which `*` doesn't show
pub fn is_system(column: &str) -> bool {
    ["cmax", "cmin", "ctid", "tableoid", "xmax", "xmin"].contains(&column)
}

/// Those for which `function` has a rule of its own
const OTHERS: [&str; 4] = ["concat", "concat_ws", "generate_series", "pg_typeof"];

const AGGREGATES: [&str; 9] = ["avg", "bool_and", "bool_or", "count", "every", "max", "min", "string_agg", "sum"];

/// Whether PostgreSQL has a function of this name and LemmaDB has none. tests/functions.py makes the list.
fn is_missing(name: &str) -> bool {
    let is_here = FUNCTIONS.iter().any(|(own, ..)| *own == name);
    !is_here
        && !OTHERS.contains(&name)
        && !AGGREGATES.contains(&name)
        && include_str!("functions.txt").split_whitespace().any(|other| other == name)
}

/// The only function that can stand in FROM
pub const SERIES: &[Function] = &[
    ("generate_series", &[Int4, Int4], Int4, Op::Series),
    ("generate_series", &[Int4, Int4, Int4], Int4, Op::Series),
    ("generate_series", &[Int8, Int8], Int8, Op::Series),
    ("generate_series", &[Int8, Int8, Int8], Int8, Op::Series),
    // The third one is an interval in PostgreSQL.
    ("generate_series", &[Timestamp, Timestamp, Unknown], Timestamp, Op::Missing),
    ("generate_series", &[Timestamptz, Timestamptz, Unknown], Timestamptz, Op::Missing),
];

fn is_number(kind: Type) -> bool {
    matches!(kind, Int2 | Int4 | Int8 | Numeric | Float8)
}

fn is_time(kind: Type) -> bool {
    matches!(kind, Date | Timestamp | Timestamptz)
}

/// Whether PostgreSQL makes the second type of the first one without being asked
fn widens(from: Type, to: Type) -> bool {
    let goes = |order: &[Type]| {
        let place = |kind| order.iter().position(|it| *it == kind);
        place(from).zip(place(to)).is_some_and(|(from, to)| from <= to)
    };
    let is_same = from == to || from.is_text() && to.is_text();
    is_same || goes(&[Int2, Int4, Int8, Numeric, Float8]) || goes(&[Date, Timestamp, Timestamptz])
}

/// Whether PostgreSQL makes one type of another to store it in a column
fn can_store(from: Type, to: Type) -> bool {
    widens(from, to) || to.is_text() || is_number(from) && is_number(to) || is_time(from) && is_time(to)
}

/// Whether an explicit cast is possible
fn can_cast(from: Type, to: Type) -> bool {
    can_store(from, to) || from.is_text() || matches!((from, to), (Int4, Bool) | (Bool, Int4))
}

/// How many parts all copies of a statement can have together. An operand that is compared with more than one value
/// is copied for each, so if such expressions stand in each other, each level is twice as large as the one in it.
const LARGEST: usize = 1_000_000;

/// How many aggregates a query can have. Each one is compared with all others, to see if it is there already.
const MOST_AGGREGATES: usize = 1664;

impl Typed {
    fn new(exp: Exp, kind: Type, at: usize) -> Typed {
        Typed { exp, kind, at, is_decimal: false }
    }

    fn call(op: Op, args: Vec<Exp>, kind: Type, at: usize) -> Typed {
        Typed::new(Exp::Call(op, args), kind, at)
    }

    /// The same as this column of a query's rows. What has no type yet stays as it is, and gets one from the
    /// column that it goes into.
    pub fn of_query(self, column: usize) -> Typed {
        let is_open = self.kind == Unknown || self.is_decimal;
        if is_open { self } else { Typed { exp: Exp::Column(column), ..self } }
    }

    /// The name of the type in a message
    fn type_name(&self) -> &'static str {
        if self.is_decimal { "numeric" } else { self.kind.name() }
    }

    /// The same as another type, where a cast is known to be possible. `asked` is for a cast in the text.
    fn cast(self, to: Type, asked: bool) -> Typed {
        let has_length = matches!(to, Varchar(Some(_)));
        let is_same = match self.exp {
            Exp::Column(_) => self.kind == to,
            // The length of a varchar(n) is always checked, since not every operation sees to it.
            _ if has_length => false,
            Exp::Const(_) => keeps(self.kind, to),
            // For GROUP BY and DISTINCT, `x::bigint` isn't `x`. `plain` takes such a cast away afterwards.
            _ => self.kind == to,
        };
        let op = Op::Cast(self.kind, to, asked && has_length);
        let exp = if is_same { self.exp } else { Exp::Call(op, vec![self.exp]) };
        Typed { exp, kind: to, ..self }
    }
}

/// Whether a value stays as it is when it becomes one of another type
fn keeps(from: Type, to: Type) -> bool {
    let is_wider_integer = is_number(from) && to != Float8 && widens(from, to);
    from == to || is_wider_integer || from.is_text() && matches!(to, Text | Varchar(None))
}

/// Takes away the casts that change nothing. They only tell expressions from each other, and an index fits without.
pub fn plain(exp: &mut Exp) {
    while let Exp::Call(Op::Cast(from, to, _), args) = exp
        && keeps(*from, *to)
    {
        *exp = args.remove(0);
    }
    if let Exp::Call(_, args) = exp {
        args.iter_mut().for_each(plain);
    }
}

/// An error for each literal with a point that has no `double precision` beside it
fn settle_decimals(args: &mut [Typed]) -> Result<(), Error> {
    let has_float = args.iter().any(|arg| arg.kind == Float8 && !arg.is_decimal);
    for arg in args.iter_mut().filter(|arg| arg.is_decimal) {
        if !has_float {
            return Err(no_numeric(arg.at));
        }
        arg.is_decimal = false;
    }
    Ok(())
}

/// A number with a point. If it is too large for a double precision, that matters only where it has to be one.
fn decimal(text: &str, at: usize) -> Typed {
    let exp = Float8.parse(text).map_or_else(|_| Exp::Failed(Box::new(beyond_float(text, at))), Exp::value);
    Typed { is_decimal: true, ..Typed::new(exp, Float8, at) }
}

fn no_numeric(at: usize) -> Error {
    let hint = "A number with a point or of more than 64 bits is a numeric. Write 1.5::float8 for a double precision.";
    Error::unsupported("the type numeric").hint(hint).at(at)
}

fn names(args: &[Typed]) -> String {
    args.iter().map(Typed::type_name).collect::<Vec<_>>().join(", ")
}

/// PostgreSQL has no such operator, or it has several and nothing says which.
fn no_operator(before: Option<&Typed>, operator: &str, after: &Typed, at: usize) -> Error {
    let left = before.map_or(String::new(), |before| format!("{} ", before.type_name()));
    let what = format!("{left}{operator} {}", after.type_name());
    let types = if before.is_some() { "types" } else { "type" };
    let casts = if before.is_some() { "explicit type casts" } else { "an explicit type cast" };
    let hint = format!("No operator matches the given name and argument {types}. You might need to add {casts}.");
    Error::new("42883", format!("operator does not exist: {what}")).hint(hint).at(at)
}

fn unclear_operator(left: &str, operator: &str, right: &str, at: usize) -> Error {
    Error::new("42725", format!("operator is not unique: {left}{operator} {right}"))
        .hint("Could not choose a best candidate operator. You might need to add explicit type casts.")
        .at(at)
}

fn no_function(name: &str, args: &[Typed], at: usize) -> Error {
    Error::new("42883", format!("function {name}({}) does not exist", names(args)))
        .hint("No function matches the given name and argument types. You might need to add explicit type casts.")
        .at(at)
}

fn unclear_function(name: &str, args: &[Typed], at: usize) -> Error {
    Error::new("42725", format!("function {name}({}) is not unique", names(args)))
        .hint("Could not choose a best candidate function. You might need to add explicit type casts.")
        .at(at)
}

/// The sign of an operator in a message
fn sign(operator: Binary) -> &'static str {
    match operator {
        Binary::Or => "OR",
        Binary::And => "AND",
        Binary::Equal => "=",
        Binary::NotEqual => "<>",
        Binary::Less => "<",
        Binary::LessEqual => "<=",
        Binary::Greater => ">",
        Binary::GreaterEqual => ">=",
        Binary::Concat => "||",
        Binary::Plus => "+",
        Binary::Minus => "-",
        Binary::Times => "*",
        Binary::Divide => "/",
        Binary::Modulo => "%",
    }
}

/// Settles the names and types in expressions over the rows of some sources.
pub struct Binder<'a, 'w> {
    pub sources: &'a [Source],
    /// How many of them stand before a comma, where the ON of a join can't see them
    pub hidden: usize,
    /// For its context, and to run subqueries
    work: &'a mut Work<'w>,
    /// Those found so far
    pub aggregates: Vec<Aggregate>,
    /// Which columns stand where outside of an aggregate, for the error of one that isn't grouped
    pub places: Vec<(usize, usize)>,
    /// What no aggregate can be in, as PostgreSQL's message says it. Empty where one can be.
    pub place: &'static str,
    /// The name of the column of each subquery that is a value, by its place in the text
    names: Vec<(usize, String)>,
}

/// The place inside of an aggregate
const INSIDE: &str = "aggregate functions";

/// The place where no column can be either
pub const DEFAULTS: &str = "DEFAULT expressions";

pub const CHECKS: &str = "check constraints";

impl<'a, 'w> Binder<'a, 'w> {
    pub fn new(sources: &'a [Source], work: &'a mut Work<'w>, place: &'static str) -> Binder<'a, 'w> {
        Binder { sources, hidden: 0, work, aggregates: Vec::new(), places: Vec::new(), place, names: Vec::new() }
    }

    /// The name that PostgreSQL gives to a column of an answer
    pub fn label(&self, expr: &Expr) -> String {
        name_of(expr, &self.names).map_or("?column?", |(name, _)| name).to_string()
    }

    /// An expression whose type is settled, for a place that takes any type
    pub fn value(&mut self, expr: &Expr) -> Result<Typed, Error> {
        let it = self.expr(expr)?;
        self.settled(it)
    }

    /// A literal that nothing gives a type is a text.
    pub fn settled(&mut self, mut it: Typed) -> Result<Typed, Error> {
        settle_decimals(slice::from_mut(&mut it))?;
        self.settle(it, Text)
    }

    /// The same for an operation that takes any type. It leaves a parameter without one, which is an error in the end.
    fn any(&mut self, it: Typed) -> Result<Typed, Error> {
        match it.exp {
            Exp::Param(number) if it.kind == Unknown => {
                self.work.context.untyped.push((number, it.at));
                Ok(it)
            }
            _ => self.settled(it),
        }
    }

    /// A condition, for the place that this word names in a message
    pub fn condition(&mut self, expr: &Expr, what: &str) -> Result<Exp, Error> {
        let it = self.expr(expr)?;
        if it.kind != Unknown && it.kind != Bool {
            let message = format!("argument of {what} must be type boolean, not type {}", it.type_name());
            return Err(Error::new("42804", message).at(it.at));
        }
        Ok(self.settle(it, Bool)?.exp)
    }

    /// The same operand for one more comparison
    fn copy(&mut self, it: &Typed) -> Result<Typed, Error> {
        self.work.context.copied += it.exp.size();
        if self.work.context.copied > LARGEST {
            return Err(Error::new("54001", "expression is too complex").at(it.at));
        }
        Ok(it.clone())
    }

    /// Gives a type to what has none. A text is read at any length here, and a cast sees to that later.
    fn settle(&mut self, it: Typed, kind: Type) -> Result<Typed, Error> {
        if it.kind != Unknown {
            return Ok(it);
        }
        let kind = if let Varchar(_) = kind { Varchar(None) } else { kind };
        let exp = match it.exp {
            Exp::Const(Const(Value::Text(text))) => {
                Exp::value(kind.parse(check_text(&text)?).map_err(|error| error.at(it.at))?)
            }
            Exp::Param(number) => {
                let known = self.work.context.params[number];
                if known != Unknown && known != kind {
                    let message = format!("inconsistent types deduced for parameter ${}", number + 1);
                    let detail = format!("{} versus {}", known.name(), kind.name());
                    return Err(Error::new("42P08", message).detail(detail).at(it.at));
                }
                // PostgreSQL would take a numeric here, and what fits beside ours is a bigint.
                self.work.context.params[number] = if kind == Numeric { Int8 } else { kind };
                it.exp
            }
            other => other,
        };
        Ok(Typed::new(exp, kind, it.at))
    }

    pub fn convert(&mut self, it: Typed, kind: Type) -> Result<Typed, Error> {
        Ok(self.settle(it, kind)?.cast(kind, false))
    }

    /// A value on its way into a column. `what` is "expression", or "default expression" for its definition.
    pub fn assign(&mut self, mut it: Typed, column: &str, kind: Type, what: &str) -> Result<Exp, Error> {
        if it.is_decimal {
            match &it.exp {
                _ if kind == Float8 => it.is_decimal = false,
                // PostgreSQL's numeric would hold it, and then not fit into the column.
                Exp::Const(Const(Value::Int(number))) if is_number(kind) && to_float(*number).abs() >= 9.3e18 => {
                    return Err(kind.out_of_range());
                }
                _ => return Err(no_numeric(it.at)),
            }
        }
        if it.kind != Unknown && !can_store(it.kind, kind) {
            let types = format!("{} but {what} is of type {}", kind.name(), it.kind.name());
            let error = Error::new("42804", format!("column \"{column}\" is of type {types}"))
                .hint("You will need to rewrite or cast the expression.");
            return Err(if what == "expression" { error.at(it.at) } else { error });
        }
        let mut exp = self.convert(it, kind)?.exp;
        plain(&mut exp);
        Ok(exp)
    }

    /// The number in LIMIT or OFFSET, which `what` names. It can't depend on a row.
    pub fn count(&mut self, expr: &Expr, what: &str) -> Result<Exp, Error> {
        let mut it = self.expr(expr)?;
        settle_decimals(slice::from_mut(&mut it))?;
        if it.kind != Unknown && !can_store(it.kind, Int8) {
            let message = format!("argument of {what} must be type bigint, not type {}", it.kind.name());
            return Err(Error::new("42804", message).at(it.at));
        }
        if it.exp.has(&|part| matches!(part, Exp::Column(_))) {
            let at = self.places.last().map_or(it.at, |(_, at)| *at);
            return Err(Error::new("42P10", format!("argument of {what} must not contain variables")).at(at));
        }
        Ok(self.convert(it, Int8)?.exp)
    }

    /// Every expression, with whatever type it has by itself
    pub fn expr(&mut self, expr: &Expr) -> Result<Typed, Error> {
        Ok(Typed { at: start(expr), ..self.typed(expr)? })
    }

    fn typed(&mut self, expr: &Expr) -> Result<Typed, Error> {
        let at = expr.at;
        let truth = |exp| Ok(Typed::new(exp, Bool, at));
        // The word NOT belongs to some operations, and always turns their answer round.
        let unless = |not: bool, exp| truth(if not { Exp::Call(Op::Not, vec![exp]) } else { exp });
        match &expr.node {
            Node::Null => Ok(Typed::new(Exp::value(Value::Null), Unknown, at)),
            Node::Bool(yes) => truth(Exp::value(Value::Flag(*yes))),
            Node::Int(number) => {
                let kind = if i32::try_from(*number).is_ok() { Int4 } else { Int8 };
                Ok(Typed::new(Exp::value(Value::Int(*number)), kind, at))
            }
            Node::Decimal(text) => Ok(decimal(text, at)),
            Node::Text(text) => Ok(Typed::new(Exp::value(Value::Text(text.clone().into())), Unknown, at)),
            Node::Param(number) => self.param(*number, at),
            Node::Column(table, name) => self.column(table.as_ref(), name),
            Node::Not(inner) => unless(true, self.condition(inner, "NOT")?),
            Node::Minus(inner) => self.minus(inner, at),
            Node::Binary(how @ (Binary::And | Binary::Or), left, right) => {
                let (op, what) = if *how == Binary::And { (Op::And, "AND") } else { (Op::Or, "OR") };
                let args = vec![self.condition(left, what)?, self.condition(right, what)?];
                truth(Exp::Call(op, args))
            }
            Node::Binary(how, left, right) => {
                let (left, right) = (self.expr(left)?, self.expr(right)?);
                self.binary(*how, left, right, at)
            }
            Node::IsNull(inner, not) => {
                let inner = self.expr(inner)?;
                unless(*not, Exp::Call(Op::IsNull, vec![self.any(inner)?.exp]))
            }
            Node::IsBool(inner, wanted, not) => {
                let what = match (not, wanted) {
                    (false, true) => "IS TRUE",
                    (false, false) => "IS FALSE",
                    (true, true) => "IS NOT TRUE",
                    (true, false) => "IS NOT FALSE",
                };
                unless(*not, Exp::Call(Op::Is(*wanted), vec![self.condition(inner, what)?]))
            }
            Node::IsDistinct(left, right, not) => {
                let args = vec![self.expr(left)?, self.expr(right)?];
                unless(*not, Exp::Call(Op::Distinct, self.alike(args, "=", at)?.0))
            }
            Node::In(inner, list, not) => {
                let mut args = vec![self.expr(inner)?];
                for item in list {
                    args.push(self.expr(item)?);
                }
                unless(*not, one_of(self.alike(args, if *not { "<>" } else { "=" }, at)?.0))
            }
            Node::InQuery(left, select, not) => unless(*not, self.in_query(left, select, at)?),
            Node::Exists(select) => truth(self.exists(select, at)?),
            Node::Query(select) => self.one_value(select, at),
            Node::Between(inner, low, high, not) => {
                let (mut inner, low, high) = (self.expr(inner)?, self.expr(low)?, self.expr(high)?);
                let (op, first, second) = match not {
                    false => (Op::And, Binary::GreaterEqual, Binary::LessEqual),
                    true => (Op::Or, Binary::Less, Binary::Greater),
                };
                let copy = self.copy(&inner)?;
                let first = self.binary(first, copy, low, at)?;
                // The first bound can have given a parameter its type.
                if let Exp::Param(number) = inner.exp {
                    inner.kind = self.work.context.params[number];
                }
                let second = self.binary(second, inner, high, at)?;
                truth(Exp::Call(op, vec![first.exp, second.exp]))
            }
            Node::Like(inner, pattern, not, any_case) => {
                let args = [self.expr(inner)?, self.expr(pattern)?];
                let operator = [["~~", "~~*"], ["!~~", "!~~*"]][*not as usize][*any_case as usize];
                if args.iter().any(|arg| arg.is_decimal || arg.kind != Unknown && !arg.kind.is_text()) {
                    return Err(no_operator(Some(&args[0]), operator, &args[1], at));
                }
                let [text, pattern] = args;
                let args = vec![self.convert(text, Text)?.exp, self.convert(pattern, Text)?.exp];
                unless(*not, Exp::Call(Op::Like(*any_case), args))
            }
            Node::Case(operand, arms, otherwise) => self.case(operand.as_deref(), arms, otherwise.as_deref(), at),
            Node::Cast(inner, kind) => self.cast(inner, *kind, at),
            Node::Call(call) => self.call(call, at),
        }
    }

    /// Settles the names of a subquery. It can't use the columns around it, so it is run only once, and as soon as
    /// they are settled.
    fn subquery<'q>(&mut self, select: &'q Select, at: usize) -> Result<Query<'q>, Error> {
        if let CHECKS | DEFAULTS = self.place {
            let place = self.place.trim_end_matches('s');
            return Err(Error::new("0A000", format!("cannot use subquery in {place}")).at(at));
        }
        let outside = self.work.context.around.len();
        self.work.context.around.extend_from_slice(&self.sources[self.hidden..]);
        let query = select::bind(self.work, select, false);
        self.work.context.around.truncate(outside);
        Ok(query?.0)
    }

    fn one_value(&mut self, select: &Select, at: usize) -> Result<Typed, Error> {
        let query = self.subquery(select, at)?;
        let [Column { kind, name }] = &query.columns[..] else {
            return Err(Error::new("42601", "subquery must return only one column").at(at));
        };
        self.names.push((at, name.clone()));
        let kind = *kind;
        let exp = or_failed(self.work.subquery(&query, 2).and_then(|mut rows| match rows.len() {
            0 | 1 => Ok(Exp::value(rows.pop().and_then(|mut row| row.pop()).unwrap_or(Value::Null))),
            _ => Err(Error::new("21000", "more than one row returned by a subquery used as an expression")),
        }));
        Ok(Typed::new(exp, kind, at))
    }

    fn exists(&mut self, select: &Select, at: usize) -> Result<Exp, Error> {
        let query = self.subquery(select, at)?.without_items();
        Ok(or_failed(self.work.subquery(&query, 1).map(|rows| Exp::value(Value::Flag(!rows.is_empty())))))
    }

    fn in_query(&mut self, left: &Expr, select: &Select, at: usize) -> Result<Exp, Error> {
        let query = self.subquery(select, at)?;
        let left = self.expr(left)?;
        let kind = match query.columns[..] {
            [Column { kind, .. }] => kind,
            [] => return Err(Error::new("42601", "subquery has too few columns").at(at)),
            _ => return Err(Error::new("42601", "subquery has too many columns").at(at)),
        };
        let mut args = self.alike(vec![left, Typed::new(Exp::Column(0), kind, at)], "=", at)?.0;
        let own = args.pop().expect("there are as many as before");
        let rows = self.work.subquery(&query, usize::MAX);
        let limits = &self.work.limits;
        let values = rows.and_then(|rows| rows.iter().map(|row| own.eval(row, limits)).collect::<Result<Row, _>>());
        args.push(or_failed(values.map(|values| Exp::Set(Arc::new(Set::new(values))))));
        Ok(Exp::Call(Op::In, args))
    }

    fn param(&mut self, number: usize, at: usize) -> Result<Typed, Error> {
        let params = &mut self.work.context.params;
        if number == 0 || number > u16::MAX.into() || self.work.context.values.is_some() && number > params.len() {
            return Err(Error::new("42P02", format!("there is no parameter ${number}")).at(at));
        }
        if number > params.len() {
            params.resize(number, Unknown);
        }
        let value = self.work.context.values.as_ref().and_then(|values| values.get(number - 1));
        let exp = value.map_or(Exp::Param(number - 1), |value| Exp::value(copy_value(value)));
        Ok(Typed::new(exp, params[number - 1], at))
    }

    fn column(&mut self, table: Option<&Name>, name: &Name) -> Result<Typed, Error> {
        let at = table.unwrap_or(name).at;
        if self.place == DEFAULTS {
            return Err(Error::new("0A000", "cannot use column reference in DEFAULT expression").at(at));
        }
        let mut found = None;
        let seen = &self.sources[self.hidden..];
        for source in seen.iter().filter(|source| table.is_none_or(|table| table.text == source.name)) {
            for (place, column) in source.columns.iter().enumerate().filter(|(_, column)| column.name == name.text) {
                if let Some((before, _)) = found.replace((source.first + place, column.kind)) {
                    let (code, what, name) = match table {
                        Some(table) if before < source.first => ("42P09", "table", table),
                        _ => ("42702", "column", name),
                    };
                    return Err(Error::new(code, format!("{what} reference \"{}\" is ambiguous", name.text)).at(at));
                }
            }
        }
        match found {
            Some((place, kind)) => {
                self.places.push((place, at));
                Ok(Typed::new(Exp::Column(place), kind, at))
            }
            None => Err(self.no_column(table, name).at(at)),
        }
    }

    pub fn no_column(&self, table: Option<&Name>, name: &Name) -> Error {
        let (hidden, seen) = self.sources.split_at(self.hidden);
        let has = |sources: &[Source], name: &str| sources.iter().any(|source| source.name == name);
        let elsewhere = "but it cannot be referenced from this part of the query.";
        let first = &table.unwrap_or(name).text[..];
        if self.place == "RETURNING" && matches!(first, "old" | "new") && !has(seen, first) {
            return Error::unsupported(format!("{first} in RETURNING"));
        }
        let has_table = if table.is_some() { has(seen, first) } else { !seen.is_empty() };
        if has_table && is_system(&name.text) {
            return Error::unsupported(format!("the system column {}", name.text));
        }
        let is_around = |source: &Source| match table {
            Some(table) => !has(seen, &table.text) && source.name == table.text,
            None => source.columns.iter().any(|column| column.name == name.text),
        };
        if self.work.context.around.iter().any(is_around) {
            return Error::unsupported("a subquery that uses a column of the query around it");
        }
        let Some(table) = table else {
            // PostgreSQL gives the whole row for the name of a table.
            if has(seen, &name.text) {
                return Error::unsupported("a row as a value");
            }
            let error = Error::new("42703", format!("column \"{}\" does not exist", name.text));
            let is_there = |source: &&Source| source.columns.iter().any(|column| column.name == name.text);
            return match hidden.iter().find(is_there) {
                Some(Source { name: table, .. }) => {
                    error.detail(format!("There is a column named \"{}\" in table \"{table}\", {elsewhere}", name.text))
                }
                None => error,
            };
        };
        if has(seen, &table.text) {
            return Error::new("42703", format!("column {}.{} does not exist", table.text, name.text));
        }
        let is_it = |source: &Source| source.name == table.text || source.hidden.as_ref() == Some(&table.text);
        let Some(place) = self.sources.iter().position(is_it) else {
            return Error::new("42P01", format!("missing FROM-clause entry for table \"{}\"", table.text));
        };
        let (error, name) = ("invalid reference to FROM-clause entry for table", self.sources[place].shown());
        let error = Error::new("42P01", format!("{error} \"{}\"", table.text));
        if place < self.hidden || self.sources[place].name.is_empty() {
            error.detail(format!("There is an entry for table \"{name}\", {elsewhere}"))
        } else {
            error.hint(format!("Perhaps you meant to reference the table alias \"{name}\"."))
        }
    }

    fn minus(&mut self, inner: &Expr, at: usize) -> Result<Typed, Error> {
        if let Node::Decimal(text) = &inner.node {
            return Ok(decimal(&format!("-{text}"), at));
        }
        let inner = self.expr(inner)?;
        if inner.kind == Unknown {
            return Err(unclear_operator("", "-", "unknown", at));
        }
        if !is_number(inner.kind) {
            return Err(no_operator(None, "-", &inner, at));
        }
        let (kind, is_decimal) = (inner.kind, inner.is_decimal);
        Ok(Typed { is_decimal, ..Typed::call(Op::Negate(kind), vec![inner.exp], kind, at) })
    }

    /// Values that are compared with each other, all as one type
    fn alike(&mut self, mut args: Vec<Typed>, operator: &str, at: usize) -> Result<(Vec<Exp>, Type), Error> {
        let mut kind = Unknown;
        for arg in &args {
            kind = match (kind, arg.kind) {
                (_, Unknown) => kind,
                (Unknown, other) => other,
                (one, other) if one != other && one.is_text() && other.is_text() => Text,
                (one, other) if widens(one, other) => other,
                (one, other) if widens(other, one) => one,
                _ => {
                    let first = args.iter().find(|arg| arg.kind != Unknown).unwrap_or(arg);
                    return Err(no_operator(Some(first), operator, arg, at));
                }
            };
        }
        settle_decimals(&mut args)?;
        let kind = if matches!(kind, Unknown | Varchar(_)) { Text } else { kind };
        let exps = args.into_iter().map(|arg| match (arg.kind, kind) {
            // PostgreSQL needs no cast here, so a date that is too late for one still has its place.
            (Date, Timestamp | Timestamptz) => Ok(Exp::Call(Op::Moment, vec![arg.exp])),
            _ => Ok(self.convert(arg, kind)?.exp),
        });
        Ok((exps.collect::<Result<_, Error>>()?, kind))
    }

    fn convert_all(&mut self, args: impl IntoIterator<Item = Typed>, kind: Type) -> Result<Vec<Exp>, Error> {
        args.into_iter().map(|arg| Ok(self.convert(arg, kind)?.exp)).collect()
    }

    fn binary(&mut self, how: Binary, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        match how {
            Binary::Concat => self.join(left, right, at),
            Binary::Plus | Binary::Minus | Binary::Times | Binary::Divide | Binary::Modulo => {
                self.math(how, left, right, at)
            }
            _ => Ok(Typed::call(Op::Compare(how), self.alike(vec![left, right], sign(how), at)?.0, Bool, at)),
        }
    }

    /// `||` takes any type on one side if there is a text on the other.
    fn join(&mut self, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let is_open = |it: &Typed| it.kind == Unknown || it.kind.is_text();
        let kind = match (left.kind, right.kind) {
            (Bytea, Bytea | Unknown) | (Unknown, Bytea) => Bytea,
            _ if is_open(&left) || is_open(&right) => Text,
            _ => return Err(no_operator(Some(&left), "||", &right, at)),
        };
        let mut args = [left, right];
        settle_decimals(&mut args)?;
        Ok(Typed::call(Op::Join, self.convert_all(args, kind)?, kind, at))
    }

    fn math(&mut self, how: Binary, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let missing = || no_operator(Some(&left), sign(how), &right, at);
        // What has no type takes the other's, except that a date has no sum with another date.
        let is_sum = how == Binary::Plus && (is_time(left.kind) || is_time(right.kind));
        let kinds = match (left.kind, right.kind) {
            (Unknown, Unknown) => return Err(unclear_operator("unknown ", sign(how), "unknown", at)),
            (Unknown, Date) | (Date, Unknown) if is_sum => {
                return Err(unclear_operator(&format!("{} ", left.kind.name()), sign(how), right.kind.name(), at));
            }
            // Nothing else can be added to a timestamp.
            (Unknown, _) | (_, Unknown) if is_sum => return Err(Error::unsupported("the type interval").at(at)),
            (Unknown, kind) | (kind, Unknown) => (kind, kind),
            kinds => kinds,
        };
        let (op, kind, wanted) = match (how, kinds.0, kinds.1) {
            // PostgreSQL has this for a numeric, and not for a double precision.
            (Binary::Modulo, Float8, _) | (Binary::Modulo, _, Float8) => {
                let error = missing();
                settle_decimals(&mut [left, right])?;
                return Err(error);
            }
            (_, one, other) if is_number(one) && is_number(other) => {
                let kind = if widens(one, other) { other } else { one };
                (Op::Math(how, kind), kind, kind)
            }
            (Binary::Plus | Binary::Minus, Date, Int2 | Int4) => (Op::Math(how, Date), Date, Unknown),
            (Binary::Plus, Int2 | Int4, Date) => {
                return Ok(Typed::call(Op::Math(how, Date), vec![right.exp, left.exp], Date, at));
            }
            (Binary::Minus, Date, Date) => (Op::Days, Int4, Date),
            (Binary::Minus, one, other) if is_time(one) && is_time(other) => {
                return Err(Error::unsupported("the type interval").at(at));
            }
            _ => return Err(missing()),
        };
        if (how, kind) == (Binary::Divide, Numeric) {
            let hint = "PostgreSQL gives a fraction here. Cast one side to double precision or to bigint.";
            return Err(Error::unsupported("the division of a numeric").hint(hint).at(at));
        }
        let mut args = [left, right];
        settle_decimals(&mut args)?;
        let mut exps = Vec::new();
        for arg in args {
            exps.push(if wanted == Unknown { arg.exp } else { self.convert(arg, wanted)?.exp });
        }
        Ok(Typed::call(op, exps, kind, at))
    }

    /// Values of which one is the answer, all as one type. PostgreSQL stays with the first type if it can.
    pub fn same_type(&mut self, mut args: Vec<Typed>, what: &str) -> Result<(Vec<Exp>, Type), Error> {
        let mut kind = Unknown;
        for arg in &args {
            kind = match (kind, arg.kind) {
                (_, Unknown) => kind,
                (Unknown, other) => other,
                (Varchar(_), Type::Name) => Type::Name,
                (one, other) if widens(other, one) => one,
                (one, other) if widens(one, other) => other,
                (one, _) => {
                    let first = args.iter().find(|arg| arg.kind == one).unwrap_or(arg);
                    let types = format!("{} and {}", first.type_name(), arg.type_name());
                    return Err(Error::new("42804", format!("{what} types {types} cannot be matched")).at(arg.at));
                }
            };
        }
        settle_decimals(&mut args)?;
        let kind = match kind {
            Unknown => Text,
            // The length of a varchar(n) only stays if all of them have it.
            Varchar(_) if args.iter().any(|arg| arg.kind != kind) => Varchar(None),
            _ => kind,
        };
        Ok((self.convert_all(args, kind)?, kind))
    }

    fn case(
        &mut self,
        operand: Option<&Expr>,
        arms: &[Arm],
        otherwise: Option<&Expr>,
        at: usize,
    ) -> Result<Typed, Error> {
        // An operand that has no type is a text, also if it is compared with something else.
        let operand = operand.map(|operand| self.expr(operand).and_then(|it| self.settle(it, Text))).transpose()?;
        let (mut tests, mut values) = (Vec::new(), Vec::new());
        for Arm { test, value, at } in arms {
            tests.push(match &operand {
                None => self.condition(test, "CASE/WHEN")?,
                Some(operand) => {
                    let (test, operand) = (self.expr(test)?, self.copy(operand)?);
                    self.binary(Binary::Equal, operand, test, *at)?.exp
                }
            });
            values.push(self.expr(value)?);
        }
        // PostgreSQL looks at the type of ELSE first.
        let none = Expr { node: Node::Null, at };
        values.insert(0, self.expr(otherwise.unwrap_or(&none))?);
        let (mut values, kind) = self.same_type(values, "CASE")?;
        let last = values.remove(0);
        let mut args: Vec<Exp> = tests.into_iter().zip(values).flat_map(|(test, value)| [test, value]).collect();
        args.push(last);
        Ok(Typed::call(Op::Case, args, kind, at))
    }

    fn cast(&mut self, inner: &Expr, kind: Type, at: usize) -> Result<Typed, Error> {
        let mut inner = self.expr(inner)?;
        if inner.is_decimal && kind == Float8 {
            inner.is_decimal = false;
        }
        settle_decimals(slice::from_mut(&mut inner))?;
        let inner = self.settle(inner, kind)?;
        if !can_cast(inner.kind, kind) {
            if matches!((inner.kind, kind), (Bytea, Int2 | Int4 | Int8) | (Int2 | Int4 | Int8, Bytea)) {
                return Err(Error::unsupported("a cast between bytea and an integer").at(at));
            }
            let message = format!("cannot cast type {} to {}", inner.kind.name(), kind.name());
            return Err(Error::new("42846", message).at(at));
        }
        Ok(Typed { at, ..inner.cast(kind, true) })
    }

    // ---- Functions

    fn call(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let name = &call.name.text[..];
        if AGGREGATES.contains(&name) {
            return self.aggregate(call, at);
        }
        let args = call.args.iter().map(|arg| self.expr(arg)).collect::<Result<Vec<_>, _>>()?;
        let it = self.function(name, args, at).map_err(|error| match is_missing(name) {
            true => Error::unsupported(format!("the function {name}")).at(at),
            false => error,
        })?;
        if call.star || call.distinct {
            let what = if call.star { format!("{name}(*)") } else { "DISTINCT".to_string() };
            let message = format!("{what} specified, but {name} is not an aggregate function");
            return Err(Error::new("42809", message).at(at));
        }
        Ok(it)
    }

    fn function(&mut self, name: &str, mut args: Vec<Typed>, at: usize) -> Result<Typed, Error> {
        match (name, args.len()) {
            ("coalesce" | "greatest" | "least", 1..) => {
                let op = if name == "coalesce" { Op::Coalesce } else { Op::Most(name == "greatest") };
                let (args, kind) = self.same_type(args, &name.to_uppercase())?;
                return Ok(Typed::call(op, args, kind, at));
            }
            ("nullif", 2) => {
                let first = self.copy(&args[0])?;
                let (args, kind) = self.alike(args, "=", at)?;
                // PostgreSQL can compare most types of one sort as they are. Then the first one stays.
                let stays = !matches!(first.kind, Unknown | Varchar(_)) && kind != Float8;
                let (value, kind) = if stays { (first.exp, first.kind) } else { (args[0].clone(), kind) };
                let args = vec![Exp::Call(Op::Compare(Binary::Equal), args), Exp::value(Value::Null), value];
                return Ok(Typed::call(Op::Case, args, kind, at));
            }
            ("concat", 1..) | ("concat_ws", 2..) => {
                let is_listed = name == "concat_ws";
                if is_listed && args[0].kind != Unknown && !args[0].kind.is_text() {
                    return Err(no_function(name, &args, at));
                }
                let mut texts = Vec::new();
                for (place, arg) in args.into_iter().enumerate() {
                    let arg = if is_listed && place == 0 { self.settle(arg, Text)? } else { self.any(arg)? };
                    texts.push(Exp::Call(Op::Show(arg.kind), vec![arg.exp]));
                }
                return Ok(Typed::call(if is_listed { Op::Listed } else { Op::Concat }, texts, Text, at));
            }
            // PostgreSQL has these for its interval too, so a text without a type could be more than one thing.
            ("date_part" | "date_trunc" | "extract", 2..) if args[1].kind == Unknown => {
                return Err(unclear_function(name, &args, at));
            }
            ("generate_series", _) => {
                return Err(Error::unsupported("a function that gives rows, outside of FROM,").at(at));
            }
            _ => {}
        }
        settle_decimals(&mut args)?;
        if let ("pg_typeof", [it]) = (name, &args[..]) {
            return Ok(Typed::new(Exp::value(Value::Text(it.kind.name().into())), Text, at));
        }
        let (args, (_, _, kind, op)) = self.choose(FUNCTIONS, name, args, at)?;
        Ok(match op {
            Op::Known => Typed::new(Exp::value(self.known(name)), kind, at),
            _ => Typed::call(op, args, kind, at),
        })
    }

    /// The value of a function without arguments, which is the same for the whole statement
    fn known(&self, name: &str) -> Value {
        let login = &self.work.context.login;
        match name {
            "now" | "transaction_timestamp" | "current_timestamp" => Value::Int(self.work.context.now),
            "current_date" => Value::Int(day_of(self.work.context.now)),
            "current_schema" => Value::Text("public".into()),
            "version" => Value::Text(format!("PostgreSQL {SERVER_VERSION}").into()),
            // There are no such locks. Pools call this for each connection that comes back to them.
            "pg_advisory_unlock_all" => Value::Text("".into()),
            "current_database" | "current_catalog" => Value::Text(login.database.clone().into()),
            _ => Value::Text(login.user.clone().into()),
        }
    }

    /// Finds the function for these arguments as PostgreSQL does: the most types that are right already, and
    /// then text, double precision and timestamptz before others of their kind.
    pub fn choose(
        &mut self,
        functions: &[Function],
        name: &str,
        mut args: Vec<Typed>,
        at: usize,
    ) -> Result<(Vec<Exp>, Function), Error> {
        settle_decimals(&mut args)?;
        let fits = |wanted: &[Type]| {
            let fits = |(arg, kind): (&Typed, &Type)| arg.kind == Unknown || widens(arg.kind, *kind);
            wanted.len() == args.len() && args.iter().zip(wanted).all(fits)
        };
        let score = |wanted: &[Type]| {
            let exact = args.iter().zip(wanted).filter(|(arg, kind)| arg.kind == **kind).count();
            (exact, wanted.iter().filter(|kind| matches!(kind, Text | Float8 | Timestamptz)).count())
        };
        let found = || functions.iter().filter(|(other, wanted, ..)| *other == name && fits(wanted));
        let best = found().map(|function| score(function.1)).max();
        match found().filter(|function| Some(score(function.1)) == best).collect::<Vec<_>>()[..] {
            [] => Err(no_function(name, &args, at)),
            [(_, kinds, _, Op::Missing)] => {
                let kinds: Vec<&str> = kinds.iter().map(|kind| kind.name()).collect();
                Err(Error::unsupported(format!("the function {name}({})", kinds.join(", "))).at(at))
            }
            [function] => {
                let pairs = args.into_iter().zip(function.1);
                let args = pairs.map(|(arg, kind)| Ok(self.convert(arg, *kind)?.exp));
                Ok((args.collect::<Result<_, Error>>()?, *function))
            }
            _ => Err(unclear_function(name, &args, at)),
        }
    }

    fn aggregate(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let message = match self.place {
            "" => None,
            INSIDE => Some("aggregate function calls cannot be nested".to_string()),
            place => Some(format!("aggregate functions are not allowed in {place}")),
        };
        if let Some(message) = message {
            return Err(Error::new("42803", message).at(at));
        }
        let outside = (mem::replace(&mut self.place, INSIDE), self.places.len());
        let args = call.args.iter().map(|arg| self.expr(arg)).collect::<Result<Vec<_>, _>>();
        self.place = outside.0;
        self.places.truncate(outside.1);
        let (what, args, kind) = self.total(call, args?, at)?;
        let aggregate = Aggregate { what, args, distinct: call.distinct };
        // One that is there twice is only worked out once.
        let place = self.aggregates.iter().position(|other| *other == aggregate).unwrap_or_else(|| {
            self.aggregates.push(aggregate);
            self.aggregates.len() - 1
        });
        if place == MOST_AGGREGATES {
            let what = format!("a query with more than {MOST_AGGREGATES} aggregates");
            return Err(Error::unsupported(what).at(at));
        }
        Ok(Typed::new(Exp::Aggregate(place), kind, at))
    }

    fn total(&mut self, call: &Call, mut args: Vec<Typed>, at: usize) -> Result<(Total, Vec<Exp>, Type), Error> {
        let name = &call.name.text[..];
        if call.star && name == "count" {
            return Ok((Total::Rows, Vec::new(), Int8));
        }
        if name == "count" && args.len() == 1 {
            return Ok((Total::Count, vec![self.any(args.remove(0))?.exp], Int8));
        }
        settle_decimals(&mut args)?;
        let kinds: Vec<Type> = args.iter().map(|arg| if arg.kind.is_text() { Text } else { arg.kind }).collect();
        let (what, wanted, kind) = match (name, &kinds[..]) {
            ("sum", [Int2 | Int4]) => (Total::Sum(Int8), Int8, Int8),
            ("sum", [Int8 | Numeric]) => (Total::Sum(Numeric), Numeric, Numeric),
            ("sum", [Float8]) => (Total::Sum(Float8), Float8, Float8),
            ("avg", [Float8]) => (Total::Average, Float8, Float8),
            ("avg", [kind @ (Int2 | Int4 | Int8 | Numeric)]) => {
                let what = format!("avg({}), which is a numeric in PostgreSQL,", kind.name());
                return Err(Error::unsupported(what).hint("Write avg(x::float8) for a double precision.").at(at));
            }
            ("sum" | "avg", [Unknown]) => return Err(unclear_function(name, &args, at)),
            ("min" | "max", [kind]) if !matches!(kind, Bool | Uuid) => {
                let kind = if *kind == Unknown { Text } else { *kind };
                (if name == "min" { Total::Least } else { Total::Greatest }, kind, kind)
            }
            ("bool_and" | "every", [Bool | Unknown]) => (Total::Least, Bool, Bool),
            ("bool_or", [Bool | Unknown]) => (Total::Greatest, Bool, Bool),
            ("string_agg", [Text | Unknown, Text | Unknown]) => (Total::Join, Text, Text),
            ("string_agg", [Bytea, _]) => return Err(Error::unsupported("string_agg of bytea").at(at)),
            _ => return Err(no_function(name, &args, at)),
        };
        let wanted = if wanted == Unknown { Text } else { wanted };
        Ok((what, self.convert_all(args, wanted)?, kind))
    }
}

/// `x IN (1, 2, 3)`. Values that are known by now become a set.
fn one_of(args: Vec<Exp>) -> Exp {
    let known = |arg: &Exp| if let Exp::Const(Const(value)) = arg { Some(copy_value(value)) } else { None };
    match args[1..].iter().map(known).collect() {
        Some(values) => Exp::Call(Op::In, vec![args[0].clone(), Exp::Set(Arc::new(Set::new(values)))]),
        None => Exp::Call(Op::In, args),
    }
}

/// What a subquery has given, or its error for whoever asks for that
fn or_failed(result: Result<Exp, Error>) -> Exp {
    result.unwrap_or_else(|error| Exp::Failed(Box::new(error)))
}

/// Where an expression begins. Its own `at` is where its operator is.
fn start(expr: &Expr) -> usize {
    match &expr.node {
        Node::Binary(_, left, _)
        | Node::IsNull(left, _)
        | Node::IsBool(left, ..)
        | Node::IsDistinct(left, ..)
        | Node::In(left, ..)
        | Node::InQuery(left, ..)
        | Node::Between(left, ..)
        | Node::Like(left, ..)
        | Node::Cast(left, _) => expr.at.min(start(left)),
        _ => expr.at,
    }
}

/// A name for an expression, and whether it is a good one. A cast and a CASE only have one if nothing in them
/// has a better one.
fn name_of<'e>(expr: &'e Expr, names: &'e [(usize, String)]) -> Option<(&'e str, bool)> {
    let (inner, name) = match &expr.node {
        Node::Column(_, name) => return Some((&name.text, true)),
        Node::Call(call) => return Some((&call.name.text, true)),
        Node::Exists(_) => return Some(("exists", true)),
        // A subquery is called like its column.
        Node::Query(_) => return names.iter().find(|(at, _)| *at == expr.at).map(|(_, name)| (&name[..], true)),
        Node::Cast(inner, kind) => (inner, short_name(*kind)),
        Node::Case(_, _, Some(last)) => (last, "case"),
        Node::Case(..) => return Some(("case", false)),
        _ => return None,
    };
    // Only one look inside: with two, each level of a nest would take twice as long as the one in it.
    name_of(inner, names).filter(|(_, is_good)| *is_good).or(Some((name, false)))
}

/// PostgreSQL's own name for a type, where its messages have SQL's
fn short_name(kind: Type) -> &'static str {
    match kind {
        Bool => "bool",
        Int2 => "int2",
        Int4 => "int4",
        Int8 => "int8",
        Float8 => "float8",
        Varchar(_) => "varchar",
        Timestamp => "timestamp",
        Timestamptz => "timestamptz",
        _ => kind.name(),
    }
}

/// The current time, in microseconds since 2000
pub fn now() -> i64 {
    use super::types::{DAY, EPOCH};
    #[cfg(not(target_os = "unknown"))]
    let since = std::time::UNIX_EPOCH.elapsed().map_or(0, |since| since.as_micros() as i64);
    #[cfg(target_os = "unknown")]
    let since = CLOCK.load(std::sync::atomic::Ordering::Relaxed);
    EPOCH * DAY + since
}

/// What time it is where Rust can't ask, as in a web page
#[cfg(target_os = "unknown")]
pub static CLOCK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// A number of type `double precision` as the engine keeps it
pub fn float(number: f64) -> Value {
    Value::Int(from_float(number))
}
