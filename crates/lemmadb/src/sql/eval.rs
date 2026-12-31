//! Expressions whose names and types are settled, and what they give for a row.
//!
//! `bind` makes them, and sees to it that each operation gets values of the types that it takes. So what is
//! left for here is the work itself, the range of each type, and what NULL does.

use super::arrays::Act;
use super::ast::Binary;
use super::bind::now;
use super::json;
use super::locks::Hold;
use super::print::quoted_name;
use super::run::Work;
use super::sequence::Ask;
use super::settings::plain_encoding;
use super::subquery::Sub;
use super::sums::{hash, md5, sha};
use super::system::Fact;
use super::text::{at_place, encoding, formatted, like_escape, quoted_text, translate};
use super::types::array::Array;
use super::types::interval::Interval;
use super::types::json::{Kept, Node, Part, write};
use super::types::timetz::Clock as ZonedClock;
use super::types::{
    Math, NUMERIC, Style, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, Type, Zone, check_text, float, from_float, hex, moment,
    number_in, numeric, since_epoch, to_float,
};
use crate::store::Limits;
use crate::{Error, Value};
use lemmadb_core::lemma_row::{compare, copy_value};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::rc::Rc;
use std::sync::Arc;
use std::{mem, slice};

/// An expression over the columns of a row.
#[derive(Clone, PartialEq)]
pub enum Exp {
    Const(Const),
    Column(usize),
    /// A parameter, while the statement is only prepared. When it runs, the value is here as a `Const`.
    Param(usize),
    /// What an aggregate gave, by its place among those of the query
    Aggregate(usize),
    Window(usize),
    /// In a subquery, what it got from the queries around it, by its place there
    Outer(usize),
    /// Many values for `Op::In` or `Op::Any`, instead of a long list of arguments
    Set(Arc<Set>),
    /// The error of a subquery. PostgreSQL runs one when a row asks for it, so without such a row there is no error.
    Failed(Box<Error>),
    /// A subquery that needs something of the row, and what that is
    Sub(Rc<Sub>, Vec<Exp>),
    Routine(Rc<super::routines::Program>, Vec<Exp>),
    Domain(Rc<super::domains::Rule>, Box<Exp>),
    Call(Op, Vec<Exp>),
}

/// The values behind an IN or an ANY, in order and each of them once, so that one is found soon
#[derive(PartialEq)]
pub struct Set {
    pub values: Vec<Const>,
    pub has_null: bool,
}

impl Set {
    pub fn new(values: Vec<Value>) -> Set {
        let has_null = values.iter().any(is_null);
        let mut values: Vec<Const> = values.into_iter().filter(|value| !is_null(value)).map(Const).collect();
        values.sort_unstable_by(|one, other| order(&one.0, &other.0));
        values.dedup();
        Set { values, has_null }
    }

    /// Whether the comparison is true of the value and one of them. A NULL could be any value, so with one on either
    /// side only a value that is there gives an answer, or that there are none at all.
    pub fn has(&self, how: Binary, value: &Value) -> Value {
        let is_true = |other: &Const| !is_null(value) && holds(how, compare(value, &other.0));
        let is_found = match how {
            Binary::Equal => self.values.binary_search_by(|it| order(&it.0, value)).is_ok(),
            // If it is true of any of them, it is so of the least or of the greatest.
            _ => [self.values.first(), self.values.last()].into_iter().flatten().any(is_true),
        };
        let is_unclear = !is_found && (self.has_null || is_null(value) && !self.values.is_empty());
        if is_unclear { Value::Null } else { Value::Flag(is_found) }
    }
}

fn order(one: &Value, other: &Value) -> Ordering {
    compare(one, other).cmp(&1)
}

/// A value that can be copied and compared, which the engine's own type leaves to functions.
pub struct Const(pub Value);

impl Clone for Const {
    fn clone(&self) -> Const {
        Const(copy_value(&self.0))
    }
}

impl PartialEq for Const {
    fn eq(&self, other: &Const) -> bool {
        compare(&self.0, &other.0) == 1
    }
}

/// What a call does with its arguments. Those up to `Concat` have their own idea of NULL. All others give NULL
/// if an argument is NULL.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Notify,
    Channels,
    QueueUsage,
    Range(super::types::ranges::Action, Type),
    And,
    Or,
    /// Whether the first argument equals one of the others, or one of a set
    In,
    /// Whether this comparison is true of the first argument and one of a set
    Any(Binary),
    /// The same with an entry of an array
    Entry(Binary),
    /// A condition and its value, as often as there are some, and then the value of ELSE
    Case,
    Coalesce,
    IsNull,
    /// `IS TRUE` or `IS FALSE`
    Is(bool),
    Distinct,
    /// The greatest argument, or the least if the flag isn't set
    Most(bool, Type),
    Format,
    /// `concat_ws`
    Listed,
    /// On arrays with entries of this type
    Array(Act, Type),
    /// On a JSON of this type
    Json(json::Act, Type),
    AssignJson,
    /// A value of this type as JSON
    ToJson(Type),
    /// What stands at a key of a JSON of the first type, as a value of the second one
    OfJson(Type, Type),
    /// What is put together from such texts, for one of the two types
    Made(json::Shape, Type),
    Concat,
    Not,
    Compare(Binary),
    /// `LIKE`, or `ILIKE` if the flag is set
    Like(bool),
    /// From one type to another. If the text asks for it, the flag is set, and then a `varchar(n)` is cut.
    Cast(Type, Type, bool),
    /// The start of a day, for a comparison with a value of this type
    Moment(Type),
    /// What a value of a type with twins is compared by
    Bare(Type),
    /// The value as PostgreSQL prints it
    Show(Type),
    /// On one number or two of this type, on a date and a number of days, or on a time and an interval
    Math(Math, Type),
    /// The days between two dates
    Days,
    /// `date_part`
    Part(Type),
    Extract(Type),
    /// `date_trunc`, in the zone of the session or in the one that a third argument names
    Begin(Type),
    /// `AT TIME ZONE`, for a value of this type
    Zone(Type),
    ZoneInterval,
    /// `age`, since today began or since the second argument
    Age(Type),
    /// `justify_days`, `justify_hours`, or both
    Justify(bool, bool),
    /// `make_date` and the others, which put a value of this type together from numbers
    Make(Type),
    /// `to_timestamp`, for so many seconds since 1970 began
    Since,
    Join,
    Ascii,
    Chr,
    Lower,
    Upper,
    /// `initcap`
    Capitals,
    Reverse,
    Repeat,
    /// `lpad`, or `rpad` if the flag isn't set
    Pad(bool),
    /// `split_part`
    Split,
    /// `starts_with`
    Starts,
    Factorial,
    Length,
    /// How many bytes a text or a `bytea` has, times this number
    Size(i64),
    BitCount,
    BitCountBytes,
    BitOctets,
    BitPlace,
    Send(Type),
    Composite,
    Field(usize, Type),
    RowNull(bool),
    SetField(usize),
    Substring,
    Left,
    Right,
    /// Takes characters away at the start, at the end, or at both
    Trim(bool, bool),
    Replace,
    Find,
    /// `to_hex`
    Hex(Type),
    Translate,
    Overlay,
    /// `quote_ident`
    QuoteName,
    /// `quote_literal`
    QuoteText,
    /// `like_escape`
    Escape,
    Pattern(super::pattern::Action),
    Encode,
    Decode,
    /// `convert_from` and `convert_to`
    Convert,
    /// `get_byte`, or `get_bit` if what has a place is only one bit, and `set_byte` and `set_bit`
    Place(usize),
    /// The same as this one does with a text, where each byte is a character
    Bytes(&'static Op),
    Md5,
    /// `sha256` and the others, by how many bits the sum has
    Sha(usize),
    /// `width_bucket`
    Bucket(Type),
    Random,
    RandomUuid,
    /// `clock_timestamp()`, which goes on while a statement runs
    Clock,
    /// `current_setting`
    Setting,
    /// `set_config`
    Configure,
    /// `current_schema`
    Schema,
    /// A function on a sequence. `sequence` puts the place of that among those of the statement before the arguments.
    Count(Ask),
    /// What the catalog says about something
    System(Fact),
    /// A function on an advisory lock
    Lock(Hold),
    /// `hashtext`
    Hash,
    /// It gives the same for the whole statement, so `bind` puts the value in its place.
    Known,
    /// It gives many rows, so `select` reads them as it reads a table.
    Series,
    /// So does this, with a time of this type in each and an interval between them.
    Steps(Type),
    /// So does this, with a row for each entry of an array.
    Rows,
    /// PostgreSQL has it and LemmaDB doesn't yet. `bind` refuses it.
    Missing,
}

/// For a state that no statement should lead to
pub fn internal(what: &str) -> Error {
    Error::new("XX000", format!("{what}. This is a bug in LemmaDB."))
}

pub fn is_null(value: &Value) -> bool {
    matches!(value, Value::Null)
}

pub fn is_true(value: &Value) -> bool {
    matches!(value, Value::Flag(true))
}

/// Whether a part of an expression comes from outside of a subquery, and so changes with each run of it
pub fn is_outer(part: &Exp) -> bool {
    matches!(part, Exp::Outer(_))
}

/// Whether it gives another value each time, or changes something
pub fn is_random(part: &Exp) -> bool {
    use Op::{Clock, Configure, Count, Lock, Random, RandomUuid};
    matches!(
        part,
        Exp::Call(Random | RandomUuid | Clock | Configure | Op::Notify | Op::QueueUsage | Count(_) | Lock(_), _)
    ) || matches!(part, Exp::Sub(sub, _) if sub.is_random)
}

/// Whether it reads or changes a setting. What it gives depends on what has run before it.
pub fn is_setting(part: &Exp) -> bool {
    matches!(part, Exp::Call(Op::Setting | Op::Configure | Op::Schema, _))
        || matches!(part, Exp::Sub(sub, _) if sub.has_settings)
}

impl Exp {
    pub fn value(value: Value) -> Exp {
        Exp::Const(Const(value))
    }

    /// Whether this or a part of it passes the test
    pub fn has(&self, test: &impl Fn(&Exp) -> bool) -> bool {
        self.find(test).is_some()
    }

    /// The first part that passes the test, which can be the whole
    pub fn find(&self, test: &impl Fn(&Exp) -> bool) -> Option<&Exp> {
        match self {
            _ if test(self) => Some(self),
            Exp::Domain(_, arg) => arg.find(test),
            Exp::Call(_, args) | Exp::Sub(_, args) | Exp::Routine(_, args) => {
                args.iter().find_map(|arg| arg.find(test))
            }
            _ => None,
        }
    }

    /// The first column of its row that it needs beside these parts, and where that stands if it is in a subquery
    pub fn needs(&self, known: &[Exp]) -> Option<(usize, Option<usize>)> {
        match self {
            _ if known.contains(self) => None,
            Exp::Domain(_, arg) => arg.needs(known),
            Exp::Column(at) => Some((*at, None)),
            Exp::Call(_, args) | Exp::Routine(_, args) => args.iter().find_map(|arg| arg.needs(known)),
            Exp::Sub(sub, args) => {
                args.iter().zip(&sub.places).find_map(|(arg, at)| Some((arg.needs(known)?.0, Some(*at))))
            }
            _ => None,
        }
    }

    /// An operation, or its result if all of its values are known by now. An error waits until a row asks for it.
    pub fn known(self) -> Exp {
        let Exp::Call(op, args) = &self else { return self };
        let value = |arg: &Exp| if let Exp::Const(Const(value)) = arg { Some(copy_value(value)) } else { None };
        let Some(values) = args.iter().map(value).collect::<Option<Vec<_>>>() else { return self };
        // What these give goes by the settings that the session has when the statement runs, or by its definitions. Or it
        // can be much larger than the arguments, and then the limits of the statement have to hold.
        let is_moment = |kind: &Type| {
            matches!(kind.each(), Type::Timetz(_) | Type::Timestamptz(_) | Type::Interval | Type::DateRange)
        };
        let has_now = |kind: Type| kind.is_time() || kind.plain() == TIME;
        let has_to_wait = match op {
            // These have their own NULL and short-circuit rules in Op::call. Folding
            // them through apply would return NULL before looking at the other arguments.
            Op::Case
            | Op::Coalesce
            | Op::And
            | Op::Or
            | Op::In
            | Op::Any(_)
            | Op::Most(..)
            | Op::Concat
            | Op::Join
            | Op::Setting
            | Op::Configure
            | Op::Schema
            | Op::AssignJson
            | Op::Notify
            | Op::Channels
            | Op::QueueUsage
            | Op::Count(_)
            | Op::Lock(_) => true,
            Op::Show(_) | Op::Pattern(_) | Op::Zone(TIMETZ) | Op::ZoneInterval => true,
            Op::Cast(_, Type::Enum(_) | Type::Composite(_), _) => true,
            Op::Cast(from, _, _) if matches!(from.each(), Type::Composite(_)) => true,
            Op::Cast(_, to, _) if matches!(to.each(), Type::Bit(Some(_))) => true,
            Op::Cast(from, to, _) if to.is_text() && (from.each().is_time() || from.each() == Type::Bytea) => true,
            Op::Cast(from, to, _) => is_moment(from) || is_moment(to) || from.each().is_text() && has_now(to.each()),
            Op::Moment(kind) => is_moment(kind),
            Op::System(_) | Op::Array(Act::Fill | Act::Replace | Act::Text, _) => true,
            _ => false,
        };
        if has_to_wait {
            return self;
        }
        let result = op.apply(&values, &Limits::default(), Style::default());
        result.and_then(|value| check_size(size(&value)).map(|()| Exp::value(value))).unwrap_or(self)
    }

    /// How many parts it has. A long text counts as several.
    pub fn size(&self) -> usize {
        match self {
            Exp::Call(_, args) | Exp::Sub(_, args) | Exp::Routine(_, args) => {
                1 + args.iter().map(Exp::size).sum::<usize>()
            }
            Exp::Domain(_, arg) => 1 + arg.size(),
            Exp::Const(Const(Value::Text(text))) => 1 + text.len() / 64,
            _ => 1,
        }
    }

    /// Whether it gives the same for each row while a query runs
    pub fn is_fixed(&self) -> bool {
        !self.has(&|part| {
            is_random(part) || matches!(part, Exp::Column(_) | Exp::Param(_) | Exp::Aggregate(_) | Exp::Window(_))
        })
    }

    /// The same with other parts in it. `change` is asked about a part before those inside of it.
    pub fn replace(&self, change: &mut impl FnMut(&Exp) -> Option<Exp>) -> Exp {
        if let Some(other) = change(self) {
            return other;
        }
        let mut all = |args: &[Exp]| args.iter().map(|arg| arg.replace(change)).collect();
        match self {
            Exp::Call(op, args) => Exp::Call(*op, all(args)),
            Exp::Domain(rule, arg) => Exp::Domain(rule.clone(), Box::new(arg.replace(change))),
            Exp::Routine(program, args) => Exp::Routine(program.clone(), all(args)),
            Exp::Sub(sub, args) => Exp::Sub(sub.clone(), all(args)),
            _ => self.clone(),
        }
    }

    /// What it gives for a row
    pub fn eval(&self, row: &[Value], work: &Work) -> Result<Value, Error> {
        self.within(row, Room { work, left: 4 * LARGEST })
    }

    fn within(&self, row: &[Value], room: Room) -> Result<Value, Error> {
        match self {
            Exp::Const(value) => Ok(copy_value(&value.0)),
            Exp::Column(at) => row.get(*at).map(copy_value).ok_or_else(|| internal("a row is too short")),
            Exp::Outer(at) => room.work.outer(*at),
            Exp::Failed(error) => Err(*error.clone()),
            Exp::Domain(rule, arg) => {
                let value = arg.within(row, room)?;
                rule.check(&value, room.work)?;
                Ok(value)
            }
            Exp::Routine(program, args) => {
                let mut space = room;
                let mut values = Vec::new();
                for arg in args {
                    let value = arg.within(row, space)?;
                    space = space.beside(size(&value))?;
                    values.push(value);
                }
                program.evaluate(&values, room.work)
            }
            Exp::Sub(sub, args) => room.work.answer_of(sub, args, row)?.within(row, room),
            Exp::Param(_) | Exp::Aggregate(_) | Exp::Window(_) | Exp::Set(_) => {
                Err(internal("an expression isn't ready to run"))
            }
            Exp::Call(op, args) => op.call(args, row, room),
        }
    }
}

/// What an expression may still take while it is worked out.
#[derive(Clone, Copy)]
struct Room<'a> {
    /// The statement at work, for its limits and its subqueries
    work: &'a Work<'a>,
    /// How many bytes more the texts can have that are there at once
    left: usize,
}

impl Room<'_> {
    /// What is left beside a text with so many bytes. Work on texts can take long, so this also asks the limits.
    fn beside(self, bytes: usize) -> Result<Self, Error> {
        self.work.limits.check()?;
        let full = || Error::new("54000", "an expression can't hold more than 256 MiB of texts at once in LemmaDB");
        Ok(Room { left: self.left.checked_sub(bytes).ok_or_else(full)?, ..self })
    }
}

impl Op {
    /// Some operations stop at the first argument that decides, so a CASE can guard a division.
    fn call(self, args: &[Exp], row: &[Value], mut room: Room) -> Result<Value, Error> {
        match self {
            Op::And | Op::Or => return either(self == Op::Or, args, row, room),
            Op::In => return one_of(Binary::Equal, args, row, room),
            Op::Any(how) => return one_of(how, args, row, room),
            Op::Case => return case(args, row, room),
            Op::Coalesce => return coalesce(args, row, room),
            Op::Concat | Op::Join => return joined(self == Op::Join, args, row, room),
            Op::Most(greatest, kind) => return most(greatest, kind, args, row, room),
            Op::Setting | Op::Configure => return setting(self == Op::Configure, args, row, room),
            Op::Schema => {
                let path = room.work.path_names();
                return Ok(path.first().map_or(Value::Null, |first| Value::Text(first.as_str().into())));
            }
            _ => {}
        }
        // Few of the others have more arguments, and a list on the heap would take longer than most of them.
        let (mut few, mut many) = ([const { Value::Null }; 3], Vec::new());
        let values = if args.len() <= few.len() {
            &mut few[..args.len()]
        } else {
            many.resize_with(args.len(), || Value::Null);
            &mut many[..]
        };
        for (value, arg) in values.iter_mut().zip(args) {
            *value = arg.within(row, room)?;
            if let Value::Text(text) = value {
                room = room.beside(text.len())?;
            }
        }
        let value = match self {
            Op::Notify => room.work.pg_notify(values)?,
            Op::Channels => room.work.channels()?,
            Op::QueueUsage => room.work.queue_usage(),
            Op::Count(ask) => room.work.count(ask, values)?,
            Op::Lock(hold) => room.work.hold(hold, values)?,
            Op::System(fact) => room.work.asked(fact, values)?,
            Op::Cast(from, to, _) if to.each().is_reg() => room.work.looked_up(&values[0], from, to)?,
            // A type can change between Bind and Execute. Resolve the layout again here.
            Op::Cast(Type::Text, Type::Composite(id), _) => match &values[0] {
                Value::Text(bytes) if bytes.first() == Some(&0) => room.work.shape(id)?.receive(bytes)?,
                Value::Text(bytes) => room.work.shape(id)?.parse(check_text(bytes)?, room.work.context.style.get())?,
                _ => Value::Null,
            },
            Op::Cast(from, Type::Enum(id), _) => match from.print(&values[0]) {
                Some(label) => room.work.read_labels(id)?.value(&label, room.work)?,
                None => Value::Null,
            },
            _ => self.apply(values, &room.work.limits, room.work.context.style.get())?,
        };
        // A bytea is twice as long when it is a text.
        check_size(size(&value))?;
        Ok(value)
    }

    fn apply(self, args: &[Value], limits: &Limits, style: Style) -> Result<Value, Error> {
        use Value::{Flag, Int, Null, Text};
        Ok(match (self, args) {
            (Op::Range(action, kind), _) => action.apply(kind, args)?,
            (Op::Composite, _) => super::composite::pack(args)?,
            (Op::SetField(index), [Text(oids), current, new]) => super::composite::replace(oids, current, index, new)?,
            (Op::RowNull(not), [value]) => super::composite::test(value, not)?,
            (Op::Field(index, kind), [Text(bytes)]) => super::composite::field(bytes, index, kind)?,
            (Op::IsNull, [it]) => Flag(is_null(it)),
            (Op::Is(wanted), [it]) => Flag(matches!(it, Flag(found) if *found == wanted)),
            (Op::Distinct, [a, b]) => Flag(compare(a, b) != 1),
            (Op::Listed, [Text(between), texts @ ..]) => listed(
                between,
                texts.iter().filter_map(|text| if let Text(text) = text { Some(&text[..]) } else { None }),
            )?,
            (Op::Format, [Text(format), values @ ..]) => Text(formatted(check_text(format)?, values)?.into()),
            (Op::Entry(how), [it, array]) if !is_null(array) => Set::new(Array::of(array).entries).has(how, it),
            (Op::AssignJson, _) => json::assign(args, limits)?,
            (Op::Array(act, kind), _) => act.call(kind, args, style)?,
            (Op::Made(shape, kind), _) => shape.call(kind, args)?,
            _ if args.iter().any(is_null) => Null,
            (Op::Json(act, kind), _) => act.call(kind, args, limits)?,
            (Op::ToJson(kind), [it]) => Text(write(kind, it, style).into()),
            (Op::OfJson(kind, to), [Text(it), key]) => json::field(Part::of(kind, it)?, key, to, style, limits)?,
            (Op::Factorial, [Int(n)]) => numeric::factorial(*n, limits)?,
            (Op::Not, [Flag(it)]) => Flag(!it),
            (Op::Compare(how), [a, b]) => Flag(holds(how, compare(a, b))),
            // A stored jsonb already passed input validation. Its printed form is valid JSON.
            (Op::Cast(Type::Jsonb, Type::Json | Type::Text, _), [Text(it)]) => {
                Text(Kept::of(it).print_checked(false, Some(limits))?.into())
            }
            (Op::Cast(from, to, asked), [it]) => cast(it, from, to, asked, style)?,
            (Op::Moment(kind), [Int(days)]) => {
                Int(moment(*days, if kind.each() == TIMESTAMP { Zone::default() } else { style.zone }))
            }
            (Op::Moment(_), [days]) => {
                Array::of(days).map(|day| self.apply(slice::from_ref(day), limits, style))?.keep(TIMESTAMP)
            }
            (Op::Show(kind), [it]) => Text(kind.print_in(it, style).unwrap_or_default().into()),
            (Op::Bare(kind), [it]) => kind.bare(it),
            (Op::Math(math, NUMERIC), [a, more @ ..]) => {
                let b = NUMERIC.number(more.first().unwrap_or(&Null));
                numeric::call(math, NUMERIC.number(a), b, limits)?.keep()
            }
            (Op::Math(math, kind @ (Type::Float4 | Type::Float8)), [Int(a), more @ ..]) => {
                let other = if let [Int(b)] = more { to_float(*b) } else { 0.0 };
                kind.fits(Int(from_float(float::call(math, to_float(*a), other)?)))?
            }
            (Op::Math(math, kind @ (Type::Interval | TIME | TIMETZ | TIMESTAMP | TIMESTAMPTZ)), [a, more @ ..]) => {
                kind.on_times(math, a, more.first().unwrap_or(&Null), style.zone)?
            }
            (Op::Age(kind), [Int(from)]) => {
                let today = Type::Date.turn(kind, TIMESTAMPTZ.turn(Type::Date, style.now, style.zone)?, style.zone)?;
                kind.age(today, *from, style.zone)?.keep()
            }
            (Op::Age(kind), [Int(to), Int(from)]) => kind.age(*to, *from, style.zone)?.keep(),
            (Op::Justify(days, hours), [it]) => Interval::of(it).justified(days, hours)?.keep(),
            (Op::Make(kind), _) => {
                let number = |it: &Value| if let Int(number) = it { *number } else { 0 };
                let numbers: Vec<i64> = args.iter().map(number).collect();
                if kind == Type::Interval {
                    Interval::made(&numbers)?.keep()
                } else {
                    kind.fits(Int(kind.made(&numbers, style.zone)?))?
                }
            }
            (Op::Since, [Int(seconds)]) => Int(since_epoch(to_float(*seconds))?),
            (Op::Math(math, kind), [Int(a), more @ ..]) => {
                on_integers(math, kind, *a, if let [Int(b)] = more { *b } else { 0 })?
            }
            (Op::Days, [Int(a), Int(b)]) if Type::Date.is_infinite(*a) || Type::Date.is_infinite(*b) => {
                return Err(Error::new("22008", "cannot subtract infinite dates"));
            }
            (Op::Days, [Int(a), Int(b)]) => on_integers(Math::Minus, Type::Int4, *a, *b)?,
            (Op::Part(kind), [Text(name), Int(value)]) => {
                let name = check_text(name)?.to_ascii_lowercase();
                // For PostgreSQL a date is a timestamp here.
                let (kind, value) = if kind == Type::Date {
                    (TIMESTAMP, kind.turn(TIMESTAMP, *value, style.zone)?)
                } else {
                    (kind, *value)
                };
                kind.date_part(&name, value, style.zone)?.map_or(Null, |number| Int(from_float(number)))
            }
            (Op::Part(_), [Text(name), it]) => {
                let part = Interval::of(it).date_part(&check_text(name)?.to_ascii_lowercase())?;
                part.map_or(Null, |number| Int(from_float(number)))
            }
            (Op::Extract(_), [Text(name), it @ Text(_)]) => {
                let part = Interval::of(it).extract(&check_text(name)?.to_ascii_lowercase())?;
                part.map_or(Null, |number| number.keep())
            }
            (Op::Begin(_), [Text(name), it @ Text(_)]) => {
                Interval::of(it).begin(&check_text(name)?.to_ascii_lowercase())?.keep()
            }
            (Op::Extract(kind), [Text(name), Int(value)]) => {
                let name = check_text(name)?.to_ascii_lowercase();
                kind.extract(&name, *value, style.zone)?.map_or(Null, |number| number.keep())
            }
            (Op::Begin(kind), [Text(name), Int(moment), zone @ ..]) => {
                let zone =
                    if let [Text(zone)] = zone { style.zone.cutting(check_text(zone)?, *moment)? } else { style.zone };
                kind.fits(Int(kind.begin(&check_text(name)?.to_ascii_lowercase(), *moment, zone)?))?
            }
            (Op::Zone(TIMETZ), [Int(number)]) => ZonedClock::of(*number).in_zone(style.zone.ahead(style.now))?,
            (Op::Zone(TIMETZ), [Text(name), Int(number)]) => {
                let zone = style.zone.named(check_text(name)?, style.now)?;
                ZonedClock::of(*number).in_zone(zone.ahead(style.now))?
            }
            (Op::ZoneInterval, [interval, Int(number)]) => ZonedClock::of(*number).in_interval(interval, style)?,
            (Op::Zone(TIMESTAMP), [Text(name), Int(local)]) => {
                let zone = style.zone.named(check_text(name)?, style.zone.moment(*local))?;
                TIMESTAMPTZ.fits(Int(zone.moment(*local)))?
            }
            (Op::Zone(_), [Text(name), Int(moment)]) => {
                TIMESTAMP.fits(Int(style.zone.named(check_text(name)?, *moment)?.local(*moment)))?
            }
            (Op::Random, []) => Int(from_float(chance())),
            (Op::Random, [Int(least), Int(most)]) if least > most => {
                return Err(Error::new("22023", "lower bound must be less than or equal to upper bound"));
            }
            (Op::Random, [Int(least), Int(most)]) => Int(least + (chance() * (most - least + 1) as f64) as i64),
            (Op::RandomUuid, []) => random_uuid()?,
            (Op::Clock, []) => Int(now()),
            (Op::Ascii, [Text(it)]) => Int(check_text(it)?.chars().next().map_or(0, |c| c as i64)),
            (Op::Chr, [Int(code)]) => Text(character(*code)?.to_string().into()),
            (Op::Math(Math::Not, Type::Bit(_)), [Text(bits)]) => Text(bits.iter().map(|x| x ^ 1).collect()),
            (Op::Math(math, Type::Bit(_)), [Text(a), Text(b)]) => super::types::bits::combine(math, a, b)?,
            (Op::Math(math, Type::Bit(_)), [Text(bits), Int(count)]) => {
                super::types::bits::shift(bits, if math == Math::Right { -*count } else { *count })
            }
            (Op::BitCount, [Text(bits)]) => Int(bits.iter().filter(|&&bit| bit == b'1').count() as i64),
            (Op::BitCountBytes, [Text(bytes)]) => Int(bytes.iter().map(|byte| i64::from(byte.count_ones())).sum()),
            (Op::BitOctets, [Text(bits)]) => Int(bits.len().div_ceil(8) as i64),
            (Op::BitPlace, [Text(bits), Int(index), new @ ..]) => super::types::bits::at(bits, *index, new)?,
            (Op::Send(kind), [value]) => Text(kind.send(value).unwrap_or_default()),
            (Op::Size(unit), [Text(it)]) => Int(it.len() as i64 * unit),
            (Op::Bucket(kind), _) => bucket(kind, args)?,
            (Op::Hex(Type::Int4), [Int(it)]) => Text(format!("{:x}", *it as i32).into()),
            (Op::Hex(_), [Int(it)]) => Text(format!("{it:x}").into()),
            (Op::Md5, [Text(bytes)]) => Text(hex(&md5(bytes)).into()),
            (Op::Hash, [Text(bytes)]) => Int(hash(bytes).into()),
            (Op::Sha(bits), [Text(bytes)]) => Text(sha(bits, bytes)),
            (Op::Encode, [Text(bytes), Text(name)]) => Text(encoding(check_text(name)?)?.1(bytes)?.into()),
            (Op::Convert, [Text(bytes), Text(name)]) => {
                let name = check_text(name)?;
                if !matches!(&plain_encoding(name)[..], "utf8" | "unicode") {
                    return Err(Error::unsupported(format!("the encoding \"{name}\"")));
                }
                Text(check_text(bytes)?.into())
            }
            (Op::Place(bits), [Text(bytes), Int(place), new @ ..]) => at_place(bytes, bits, *place, new)?,
            (Op::Bytes(op), _) => op.on_bytes(args, limits, style)?,
            (_, [Text(text), ..]) => self.on_text(check_text(text)?, &args[1..], limits)?,
            _ => return Err(internal("an operation got values that it doesn't take")),
        })
    }

    /// Bytes become a text in which each is the character with its number, and what comes out becomes bytes again. Zero
    /// is the character after all others, since no text has that one.
    fn on_bytes(self, args: &[Value], limits: &Limits, style: Style) -> Result<Value, Error> {
        let letter = |byte: &u8| if *byte == 0 { '\u{100}' } else { char::from(*byte) };
        let texts = args.iter().map(|arg| match arg {
            Value::Text(bytes) => Value::Text(bytes.iter().map(letter).collect::<String>().into()),
            _ => copy_value(arg),
        });
        Ok(match self.apply(&texts.collect::<Vec<_>>(), limits, style)? {
            Value::Text(text) => {
                Value::Text(check_text(&text)?.chars().map(|letter| u32::from(letter) as u8).collect())
            }
            other => other,
        })
    }

    /// Index entries and queries must use the same spelling and count the same characters.
    pub(super) fn text_key(self, text: &str) -> Option<Value> {
        use Value::{Int, Text};
        Some(match self {
            Op::Lower => Text(text.to_ascii_lowercase().into()),
            Op::Upper => Text(text.to_ascii_uppercase().into()),
            Op::Capitals => Text(capitals(text).into()),
            Op::Reverse => Text(text.chars().rev().collect::<String>().into()),
            Op::Trim(start, end) => {
                let text = if start { text.trim_start_matches(' ') } else { text };
                Text(if end { text.trim_end_matches(' ') } else { text }.into())
            }
            Op::Length => Int(text.chars().count() as i64),
            Op::Size(1) => Int(text.len() as i64),
            _ => return None,
        })
    }

    fn on_text(self, text: &str, more: &[Value], limits: &Limits) -> Result<Value, Error> {
        use Value::{Flag, Int, Text};
        if more.is_empty()
            && let Some(result) = self.text_key(text)
        {
            return Ok(result);
        }
        let size = text.chars().count() as i64;
        Ok(match (self, more) {
            (Op::Repeat, [Int(count)]) => {
                let count = usize::try_from(*count).unwrap_or(0);
                check_size(text.len().saturating_mul(count))?;
                Text(text.repeat(count).into())
            }
            (Op::Pad(_), [Int(wanted), ..]) if *wanted <= size => Text(cut(text, 1, 1 + wanted)),
            (Op::Pad(is_left), [Int(wanted), more @ ..]) => {
                let fill = if let [Text(fill)] = more { check_text(fill)? } else { " " };
                let fill = padding(fill, (wanted - size) as usize)?;
                Text(if is_left { fill + text } else { text.to_string() + &fill }.into())
            }
            (Op::Split, [Text(between), Int(place)]) => Text(part_of(text, check_text(between)?, *place)?.into()),
            (Op::Starts, [Text(start)]) => Flag(text.as_bytes().starts_with(start)),
            (Op::Like(any_case), [Text(pattern)]) => {
                let pattern = check_text(pattern)?;
                Flag(if any_case {
                    is_like(&text.to_ascii_lowercase(), &pattern.to_ascii_lowercase(), limits)?
                } else {
                    is_like(text, pattern, limits)?
                })
            }
            (Op::Substring, [Int(start)]) => Text(cut(text, *start, i64::MAX)),
            (Op::Substring, [Int(_), Int(..0)]) => {
                return Err(Error::new("22011", "negative substring length not allowed"));
            }
            (Op::Substring, [Int(start), Int(count)]) => Text(cut(text, *start, start.saturating_add(*count))),
            // A negative number says how many characters to leave out at the other end.
            (Op::Left, [Int(count @ 0..)]) => Text(cut(text, 1, 1 + count)),
            (Op::Left, [Int(count)]) => Text(cut(text, 1, 1 + size + count)),
            (Op::Right, [Int(count @ 0..)]) => Text(cut(text, 1 + size - count, i64::MAX)),
            (Op::Right, [Int(count)]) => Text(cut(text, 1 - count, i64::MAX)),
            (Op::Trim(start, end), _) => {
                let away: HashSet<char> =
                    if let [Text(away)] = more { check_text(away)? } else { " " }.chars().collect();
                let text = if start { text.trim_start_matches(|it| away.contains(&it)) } else { text };
                Text(if end { text.trim_end_matches(|it| away.contains(&it)) } else { text }.into())
            }
            (Op::QuoteName, []) => Text(quoted_name(text).into()),
            (Op::QuoteText, []) => Text(quoted_text(text).into()),
            (Op::Escape, [Text(sign)]) => Text(like_escape(text, check_text(sign)?)?.into()),
            (Op::Pattern(action), [Text(pattern), rest @ ..]) => {
                action.apply(text, check_text(pattern)?, rest, limits)?
            }
            (Op::Decode, [Text(name)]) => Text(encoding(check_text(name)?)?.2(text)?),
            (Op::Translate, [Text(old), Text(new)]) => {
                Text(translate(text, check_text(old)?, check_text(new)?)?.into())
            }
            (Op::Overlay, [_, Int(..1), ..]) => {
                return Err(Error::new("22011", "negative substring length not allowed"));
            }
            (Op::Overlay, [Text(new), Int(start), more @ ..]) => {
                let count = if let [Int(count)] = more { *count } else { check_text(new)?.chars().count() as i64 };
                Type::Int4.fits(Int(start + count))?;
                Text([&cut(text, 1, *start), &new[..], &cut(text, start + count, i64::MAX)].concat())
            }
            (Op::Replace, [Text(old), Text(new)]) => Text(replace(text, check_text(old)?, check_text(new)?)?.into()),
            (Op::Find, [Text(part)]) => {
                Int(text.find(check_text(part)?).map_or(0, |at| text[..at].chars().count() as i64 + 1))
            }
            _ => return Err(internal("an operation got a text")),
        })
    }
}

/// What an operator or a function gives for integers, or for a date and a number of days
pub fn on_integers(math: Math, kind: Type, a: i64, b: i64) -> Result<Value, Error> {
    let result = match math {
        // An infinite date stays as it is.
        _ if kind == Type::Date && kind.is_infinite(a) => return Ok(Value::Int(a)),
        Math::Divide | Math::Modulo if b == 0 => return Err(Error::new("22012", "division by zero")),
        Math::Plus => a.checked_add(b),
        Math::Minus => a.checked_sub(b),
        Math::Times => a.checked_mul(b),
        Math::Divide => a.checked_div(b),
        Math::Modulo => Some(a.wrapping_rem(b)),
        Math::Negate => a.checked_neg(),
        Math::Abs => a.checked_abs(),
        Math::And => Some(a & b),
        Math::Or => Some(a | b),
        Math::Xor => Some(a ^ b),
        Math::Not => Some(!a),
        Math::Left | Math::Right => {
            // PostgreSQL leaves this to the processor, which takes the last 5 bits of the count, or 6 for a bigint.
            let count = b & if kind == Type::Int8 { 63 } else { 31 };
            let moved = if math == Math::Left { a << count } else { a >> count };
            // The bits that have no room are gone.
            Some(match kind {
                Type::Int2 => i64::from(moved as i16),
                Type::Int4 => i64::from(moved as i32),
                _ => moved,
            })
        }
        Math::Gcd | Math::Lcm => {
            let (a, b) = (i128::from(a).abs(), i128::from(b).abs());
            let (mut one, mut other) = (a, b);
            while other != 0 {
                (one, other) = (other, one % other);
            }
            let multiple = (a * b).checked_div(one).unwrap_or(0);
            if math == Math::Gcd { one } else { multiple }.try_into().ok()
        }
        _ => return Err(internal("an operation got integers")),
    };
    // A day so far away that its number stands for `infinity` is out of range too.
    let result = result.filter(|result| kind != Type::Date || !kind.is_infinite(*result));
    kind.fits(Value::Int(result.ok_or_else(|| kind.out_of_range())?))
}

/// OR, which ends at the first argument that is true, or AND, which ends at the first that is false
fn either(decides: bool, args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    let mut result = Value::Flag(!decides);
    for arg in args {
        match arg.within(row, room)? {
            Value::Null => result = Value::Null,
            Value::Flag(it) if it == decides => return Ok(Value::Flag(decides)),
            _ => {}
        }
    }
    Ok(result)
}

/// What `current_setting(name, may be missing)` or `set_config(name, value, only for the transaction)` gives
fn setting(changes: bool, args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    let args = args.iter().map(|arg| arg.within(row, room)).collect::<Result<Vec<_>, _>>()?;
    let text = |at: usize| if let Value::Text(text) = &args[at] { check_text(text).map(Some) } else { Ok(None) };
    let (name, is_set, context) = (text(0)?, args.last().is_some_and(is_true), &room.work.context);
    let found = if changes {
        let name = name.ok_or_else(|| Error::new("22004", "SET requires parameter name"))?;
        context.set_config(name, text(1)?, is_set)?
    } else if args.iter().any(is_null) {
        None
    } else {
        context.setting(name.unwrap_or_default(), is_set)?
    };
    Ok(found.map_or(Value::Null, |found| Value::Text(found.into())))
}

/// Whether the first argument equals one of the others, or whether another comparison is true of it and one of a set
fn one_of(how: Binary, args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    let wanted = args[0].within(row, room)?;
    let mut others = &args[1..];
    let answer;
    if let [Exp::Sub(sub, args)] = others {
        answer = [room.work.answer_of(sub, args, row)?];
        others = &answer;
    }
    if let [Exp::Set(set)] = others {
        return Ok(set.has(how, &wanted));
    }
    let room = room.beside(size(&wanted))?;
    let mut result = if is_null(&wanted) { Value::Null } else { Value::Flag(false) };
    for arg in others {
        match arg.within(row, room)? {
            Value::Null => result = Value::Null,
            it if compare(&wanted, &it) == 1 => return Ok(Value::Flag(true)),
            _ => {}
        }
    }
    Ok(result)
}

fn case(args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    let mut rest = args;
    while let [condition, value, more @ ..] = rest {
        if is_true(&condition.within(row, room)?) {
            return value.within(row, room);
        }
        rest = more;
    }
    rest.first().map_or(Ok(Value::Null), |last| last.within(row, room))
}

fn coalesce(args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    for arg in args {
        let value = arg.within(row, room)?;
        if !is_null(&value) {
            return Ok(value);
        }
    }
    Ok(Value::Null)
}

/// `||`, or `concat`, which leaves out what is NULL
fn joined(is_strict: bool, args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    let (mut all, mut has_null) = (Vec::new(), false);
    for arg in args {
        match arg.within(row, room.beside(all.len())?)? {
            Value::Text(text) if all.is_empty() => all = text,
            Value::Text(text) => {
                check_size(all.len() + text.len())?;
                all.extend(text);
            }
            _ => has_null = true,
        }
    }
    Ok(if has_null && is_strict { Value::Null } else { Value::Text(all) })
}

/// `greatest` or `least`. NULLs don't count here, unless there is nothing else.
fn most(greatest: bool, kind: Type, args: &[Exp], row: &[Value], room: Room) -> Result<Value, Error> {
    let (mut best, wins) = (Value::Null, if greatest { 2 } else { 0 });
    for arg in args {
        let value = arg.within(row, room.beside(size(&best))?)?;
        if is_null(&best) || !is_null(&value) && kind.compare(&value, &best) == wins {
            best = value;
        }
    }
    Ok(best)
}

/// The most bytes of a text that an expression makes. A transaction couldn't write a larger one either.
const LARGEST: usize = 64 << 20;

/// One text of these, with another one between them
pub fn listed<'t>(between: &[u8], texts: impl Iterator<Item = &'t [u8]> + Clone) -> Result<Value, Error> {
    check_size(texts.clone().map(|text| text.len() + between.len()).sum())?;
    Ok(Value::Text(texts.collect::<Vec<_>>().join(between)))
}

/// Refuses a text that gets too large before it takes up the memory.
pub fn check_size(bytes: usize) -> Result<(), Error> {
    match bytes {
        ..=LARGEST => Ok(()),
        _ => Err(Error::new("54000", "an expression can't make a text of more than 64 MiB in LemmaDB")),
    }
}

/// How many bytes a text or a `bytea` has. Other values are small.
pub fn size(value: &Value) -> usize {
    if let Value::Text(text) = value { text.len() } else { 0 }
}

/// Whether the engine's answer to a comparison, which is 0 for less, 1 for equal and 2 for greater, is what was asked
pub(super) fn holds(how: Binary, order: u8) -> bool {
    match how {
        Binary::Equal => order == 1,
        Binary::NotEqual => order != 1,
        Binary::Less => order == 0,
        Binary::LessEqual => order != 2,
        Binary::Greater => order == 2,
        _ => order != 0,
    }
}

/// A value of one type as another. `bind` only asks for what PostgreSQL has a cast for.
pub(super) fn cast(value: &Value, from: Type, to: Type, asked: bool, style: Style) -> Result<Value, Error> {
    use Type::{Bool, Float4, Float8, Int2, Int4, Int8, Numeric, Oid};
    if let Type::Bit(Some(length)) = to {
        check_size(length as usize)?;
    }
    // Without the request for a cast, a text that is too long is an error.
    let text = |text: Value| if asked { Ok(to.cut(text)) } else { to.fits(text) };
    match (value, from, to) {
        _ if to.each().is_reg() => Err(internal("a name wasn't looked up")),
        (_, Type::Array(_), Type::Array(_)) => {
            let (from, to) = (from.each(), to.each());
            let array = Array::of(value);
            if let Type::Bit(Some(length)) = to {
                let count = array.entries.iter().filter(|entry| !matches!(entry, Value::Null)).count();
                check_size(count.saturating_mul(length as usize))?;
            }
            Ok(array.map(|entry| cast(entry, from, to, asked, style))?.keep(to))
        }
        (Value::Text(bits), ..) if from.is_bits() && to.is_bits() => text(Value::Text(bits.clone())),
        (Value::Text(_), ..) if from.is_text() && to.is_bits() => {
            text(super::types::bits::parse(&from.print(value).unwrap_or_default())?)
        }
        (Value::Int(n), Int4 | Int8, Type::Bit(length)) => {
            Ok(super::types::bits::from_integer(*n, length.unwrap_or(1)))
        }
        (Value::Text(bits), Type::Bit(_), Int4 | Int8) => super::types::bits::to_integer(bits, to),
        // Only a name gets the letter that is shown. The others have a cast of their own.
        (Value::Flag(it), ..) if to.is_text() && to != Type::Name => text(Value::Text(it.to_string().into())),
        // The blanks at the end of a char(n) only stay in another one, and where something else is read from it.
        (Value::Text(_), ..) if from.is_text() && to.is_text() && to != Type::Char(None) => text(from.bare(value)),
        _ if to.is_text() => text(Value::Text(from.print_in(value, style).unwrap_or_default().into())),
        (_, Type::Json, _) | (_, _, Type::Json) => to.parse(&from.print(value).unwrap_or_default()),
        (Value::Text(kept), Type::Jsonb, _) => from_json(kept, to, asked, style),
        (Value::Text(_), ..) if from.is_text() => to.parse_in(&from.print(value).unwrap_or_default(), style),
        (Value::Text(kept), ..) if from.is_reg() => cast(&Value::Int(number_in(kept).into()), Oid, to, asked, style),
        // These two have the same bits, so a negative integer is another name of a large oid.
        (Value::Int(it), Int2 | Int4, Oid) => Ok(Value::Int((*it as u32).into())),
        (Value::Int(it), Oid, Int4) => Ok(Value::Int((*it as i32).into())),
        (_, Numeric(_) | Int2 | Int4 | Int8, Numeric(_)) => to.keep(from.number(value)),
        (_, Numeric(_), Int2 | Int4 | Int8) => to.fits(Value::Int(from.number(value).whole(to)?)),
        (_, Numeric(_), _) => to.parse(&from.number(value).to_string()),
        (Value::Flag(it), ..) => Ok(Value::Int((*it).into())),
        (Value::Int(it), _, Bool) => Ok(Value::Flag(*it != 0)),
        // PostgreSQL goes by the 15 digits that any float has, or by the 6 of a real.
        (Value::Int(it), Float4, Numeric(_)) => to.parse(&float::rounded(to_float(*it), 6)),
        (Value::Int(it), Float8, Numeric(_)) => to.parse(&float::rounded(to_float(*it), 15)),
        (Value::Int(it), Float4 | Float8, Float4 | Float8) => to.fits(Value::Int(*it)),
        (Value::Int(it), Float4 | Float8, _) => {
            to.fits(Value::Int(float::whole(to_float(*it)).ok_or_else(|| to.out_of_range())?))
        }
        (Value::Int(it), _, Float4) => Ok(Value::Int(from_float((*it as f32).into()))),
        (Value::Int(it), _, Float8) => Ok(Value::Int(from_float(*it as f64))),
        (Value::Int(local), Type::Time(_), Type::Timetz(places)) => {
            let west = -style.zone.ahead(style.now);
            Ok(Value::Int(ZonedClock { local: *local, west }.keep(places)?))
        }
        _ if from.plain() != to.plain()
            && [from.plain(), to.plain()].into_iter().any(|it| matches!(it, TIME | TIMETZ)) =>
        {
            to.fits(from.turn_clock(to, value, style.zone)?)
        }
        (Value::Int(it), ..) if from.is_time() => to.fits(Value::Int(from.turn(to, *it, style.zone)?)),
        (Value::Int(it), ..) => to.fits(Value::Int(*it)),
        _ => Err(internal("a value can't be cast")),
    }
}

/// A `jsonb` that is a number, true or false as a value of another type. A null in it is a NULL.
fn from_json(kept: &[u8], to: Type, asked: bool, style: Style) -> Result<Value, Error> {
    let sort = match (Kept::of(kept).step(), to) {
        (Some(Node::Null) | None, _) => return Ok(Value::Null),
        (Some(Node::Bool(is)), Type::Bool) => return Ok(Value::Flag(is)),
        (Some(Node::Number(key, places)), _) if to != Type::Bool => {
            return cast(&numeric::read(key, Some(places)).keep(), NUMERIC, to, asked, style);
        }
        (Some(Node::Number(..)), _) => "numeric",
        (Some(node), _) => node.sort(),
    };
    Err(Error::new("22023", format!("cannot cast jsonb {sort} to type {}", to.name())))
}

/// The characters from `start` up to `end`, where the first one has the number 1
fn cut(text: &str, start: i64, end: i64) -> Vec<u8> {
    let start = start.max(1);
    let count = end.saturating_sub(start).max(0);
    text.chars().skip(start as usize - 1).take(count as usize).collect::<String>().into()
}

/// Each word with a large letter first. LemmaDB only knows the letters from A to Z.
fn capitals(text: &str) -> String {
    let mut is_inside = false;
    let letters = text.chars().map(|letter| {
        let was_inside = mem::replace(&mut is_inside, letter.is_ascii_alphanumeric());
        if was_inside { letter.to_ascii_lowercase() } else { letter.to_ascii_uppercase() }
    });
    letters.collect()
}

/// So many characters of a text that is repeated for as long as it takes, or none if it is empty
pub fn padding(fill: &str, count: usize) -> Result<String, Error> {
    check_size((count / fill.chars().count().max(1)).saturating_mul(fill.len()))?;
    Ok(fill.chars().cycle().take(count).collect())
}

fn replace(text: &str, old: &str, new: &str) -> Result<String, Error> {
    if old.is_empty() {
        return Ok(text.to_string());
    }
    let count = text.matches(old).count();
    check_size((text.len() - count * old.len()).saturating_add(new.len().saturating_mul(count)))?;
    Ok(text.replace(old, new))
}

fn character(code: i64) -> Result<char, Error> {
    match code {
        ..0 => Err(Error::new("22023", "character number must be positive")),
        0 => Err(Error::new("54000", "null character not permitted")),
        0x110000.. => Err(Error::new("54000", format!("requested character too large for encoding: {code}"))),
        _ => char::from_u32(code as u32)
            .ok_or_else(|| Error::new("54000", format!("requested character not valid for encoding: {code}"))),
    }
}

/// The part of a text at this place, between separators. A negative place counts from the end.
fn part_of<'a>(text: &'a str, between: &str, place: i64) -> Result<&'a str, Error> {
    let parts = || text.split(between);
    let place = match place {
        0 => return Err(Error::new("22023", "field position must not be zero")),
        1 | -1 if between.is_empty() => return Ok(text),
        _ if between.is_empty() => return Ok(""),
        1.. => place - 1,
        _ => parts().count() as i64 + place,
    };
    Ok(usize::try_from(place).ok().and_then(|place| parts().nth(place)).unwrap_or(""))
}

/// LIKE: `%` stands for any text, `_` for any character, and `\` takes the next one as it is.
///
/// The parts between the `%` are looked for one after the other, each as far to the left as it can stand. Further
/// to the right it would only leave less of the text for the others, so this never has to go back.
fn is_like(text: &str, pattern: &str, limits: &Limits) -> Result<bool, Error> {
    let Some(end) = any_text(pattern) else { return Ok(begins(text, pattern)? == Some(text.len())) };
    let Some(mut at) = begins(text, &pattern[..end])? else { return Ok(false) };
    let mut rest = &pattern[end + 1..];
    while let Some(end) = any_text(rest) {
        let Some(length) = find(&text[at..], &rest[..end], limits)? else { return Ok(false) };
        (at, rest) = (at + length, &rest[end + 1..]);
    }
    ends(&text[at..], rest, limits)
}

/// Where the next `%` of a pattern is that stands for any text
fn any_text(pattern: &str) -> Option<usize> {
    let mut bytes = pattern.bytes().enumerate();
    while let Some((at, byte)) = bytes.next() {
        match byte {
            b'%' => return Some(at),
            b'\\' => _ = bytes.next(),
            _ => {}
        }
    }
    None
}

/// How many bytes of a text a part of a pattern takes, if the text begins with it
fn begins(text: &str, part: &str) -> Result<Option<usize>, Error> {
    let (mut found, mut wanted) = (text.chars(), part.chars());
    while let Some(mut want) = wanted.next() {
        let Some(next) = found.next() else { return Ok(None) };
        let is_any = want == '_';
        if want == '\\' {
            let none = || Error::new("22025", "LIKE pattern must not end with escape character");
            want = wanted.next().ok_or_else(none)?;
        }
        if !is_any && want != next {
            return Ok(None);
        }
    }
    Ok(Some(text.len() - found.as_str().len()))
}

/// The text that a part of a pattern stands for, if it stands for only one
fn literal(part: &str) -> Option<String> {
    let (mut text, mut characters) = (String::with_capacity(part.len()), part.chars());
    while let Some(next) = characters.next() {
        text.push(match next {
            '_' => return None,
            '\\' => characters.next()?,
            _ => next,
        });
    }
    Some(text)
}

/// How many characters a part of a pattern takes of a text
fn count(part: &str) -> usize {
    let (mut count, mut characters) = (0, part.chars());
    while let Some(next) = characters.next() {
        if next == '\\' {
            characters.next();
        }
        count += 1;
    }
    count
}

/// How many bytes a text has up to the end of the place where a part of a pattern first fits
fn find(text: &str, part: &str, limits: &Limits) -> Result<Option<usize>, Error> {
    if let Some(literal) = literal(part) {
        return Ok(text.find(&literal).map(|at| at + literal.len()));
    }
    let places = (text.chars().count() + 1).saturating_sub(count(part));
    for (at, _) in text.char_indices().take(places) {
        limits.check()?;
        if let Some(length) = begins(&text[at..], part)? {
            return Ok(Some(at + length));
        }
    }
    Ok(None)
}

/// Whether a text ends with the last part of a pattern
fn ends(text: &str, part: &str, limits: &Limits) -> Result<bool, Error> {
    let backslashes = part.len() - part.trim_end_matches('\\').len();
    if backslashes % 2 == 1 {
        // Nothing fits the last one, which has nothing behind it. It is an error once the text gets that far. If
        // only `_` stand before it, PostgreSQL finds it even if the text ends there.
        let is_found = part.starts_with('_') && part.trim_start_matches('_') == "\\";
        return Ok(find(&format!("{text}{}", if is_found { "_" } else { "" }), part, limits)?.is_some());
    }
    let start = match count(part) {
        0 => Some(text.len()),
        count => text.char_indices().map(|(at, _)| at).rev().nth(count - 1),
    };
    start.map_or(Ok(false), |start| Ok(begins(&text[start..], part)?.is_some()))
}

/// Which of some equal parts between two bounds a number is in. They count from 1, and what is outside is in one part
/// more at either end.
fn bucket(kind: Type, values: &[Value]) -> Result<Value, Error> {
    let [number, first, last, Value::Int(parts)] = values else { return Ok(Value::Null) };
    let wrong = |message| Err(Error::new("2201G", message));
    let is = |text, values: &[Value]| {
        kind.parse(text).is_ok_and(|other| values.iter().any(|value| kind.compare(value, &other) == 1))
    };
    let order = kind.compare(first, last);
    let place = match (number, first, last) {
        _ if *parts <= 0 => return wrong("count must be greater than zero"),
        _ if is("NaN", &values[1..3]) => return wrong("lower and upper bounds cannot be NaN"),
        _ if is("Infinity", &values[1..3]) || is("-Infinity", &values[1..3]) => {
            return wrong("lower and upper bounds must be finite");
        }
        _ if order == 1 => return wrong("lower bound cannot equal upper bound"),
        _ if kind.compare(number, first) == order => 0,
        _ if kind.compare(number, last) != order => parts + 1,
        (Value::Int(number), Value::Int(first), Value::Int(last)) => {
            float::parts_before(to_float(*number), to_float(*first), to_float(*last), *parts as f64) as i64 + 1
        }
        _ => 1 + numeric::parts_before(kind.number(number), kind.number(first), kind.number(last), *parts)?,
    };
    Type::Int4.fits(Value::Int(place))
}

/// A random number from 0 up to 1, but never 1. The standard library has a new random key for each table that it hashes
/// for, and this is what it makes of nothing.
fn chance() -> f64 {
    (RandomState::new().hash_one(()) >> 11) as f64 / (1_u64 << 53) as f64
}

/// A random uuid of version 4, from the system's source for secrets
fn random_uuid() -> Result<Value, Error> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom").and_then(|mut source| source.read_exact(&mut bytes))?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    Ok(Value::Text(bytes.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::is_like;
    use crate::store::Limits;
    use std::time::{Duration, Instant};

    /// What LIKE means, without a thought for the time it takes
    fn means(text: &[u8], pattern: &[u8]) -> bool {
        match (pattern, text) {
            ([], _) => text.is_empty(),
            ([b'%', rest @ ..], _) => (0..=text.len()).any(|at| means(&text[at..], rest)),
            ([b'_', rest @ ..], [_, after @ ..]) => means(after, rest),
            ([b'\\', wanted, rest @ ..] | [wanted, rest @ ..], [found, after @ ..]) => {
                wanted == found && means(after, rest)
            }
            (_, []) => false,
        }
    }

    /// Every text of these letters that is no longer than `longest`
    fn texts(letters: &str, longest: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        for _ in 0..longest {
            let longer = all.iter().flat_map(|text| letters.chars().map(move |letter| format!("{text}{letter}")));
            all = longer.chain([String::new()]).collect();
        }
        all
    }

    #[test]
    fn like_finds_what_it_means() {
        for pattern in texts("ab%_\\", 5) {
            for text in texts("ab", 4) {
                // A `\` at the end is an error, if the text gets that far.
                if let Ok(found) = is_like(&text, &pattern, &Limits::default()) {
                    assert_eq!(found, means(text.as_bytes(), pattern.as_bytes()), "'{text}' LIKE '{pattern}'");
                }
            }
        }
        let is_wrong = |text, pattern| is_like(text, pattern, &Limits::default()).is_err();
        assert!(is_wrong("ab", "a\\") && is_wrong("a", "%_\\") && is_wrong("a", "%\\"));
        assert!(!is_wrong("a", "a\\") && !is_wrong("a", "%a\\") && !is_wrong("", "%\\"));
    }

    /// A text of a million letters, with patterns that nearly fit it everywhere
    #[test]
    fn like_reads_a_long_text_about_once() {
        let start = Instant::now();
        let (text, part) = ("a".repeat(1_000_000), "a".repeat(50_000));
        let nearly = [format!("%{part}b"), format!("%{part}b%"), format!("%{part}\\_%"), format!("%_{text}%")];
        for pattern in nearly {
            assert_eq!(is_like(&text, &pattern, &Limits::default()), Ok(false));
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }

    /// With a `_` in it, a part is tried at each place.
    #[test]
    fn like_can_be_stopped() {
        let (start, mut limits) = (Instant::now(), Limits::default());
        limits.start(Some(Duration::from_millis(50)), None);
        let (text, part) = ("a".repeat(1_000_000), "a".repeat(50_000));
        let stopped = is_like(&text, &format!("%_{part}b%"), &limits);
        assert!(stopped.is_err_and(|error| error.code == "57014"));
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }
}
