//! Names and types: from what the parser gives to expressions that can run.
//!
//! The rules are PostgreSQL's. A quoted literal, a NULL and a parameter have no type by themselves and take
//! the one that their place wants. What PostgreSQL refuses is refused here, with its code and its text.

use super::Settings;
use super::arrays::Act;
use super::ast::{Arm, Binary, Call, Expr, Isolation, Name, Node, Order, Select, Subscript};
use super::eval::{Const, Exp, Op, Set, is_outer, is_random};
use super::json;
use super::lex::{LONGEST, clip};
use super::locks::Hold;
use super::pattern::Action as Pattern;
use super::print::quoted_name;
use super::run::Work;
use super::select::{self, Query};
use super::sequence::{Ask, Phase};
use super::subquery::{Args, Asks, Scope, failed, from_outside};
use super::system::{self, Fact};
use super::types::array::{Array, DEEPEST, too_deep};
use super::types::ranges::Action as RangeAction;
use super::types::{
    Math, NAMES, NUMERIC, OIDS, Style, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, Type, check_text, from_float, named_number,
};
use super::view::Views;
use super::with::WithQuery;
use crate::databases::Seat;
use crate::{Column, Error, Value};
use Slot::{Entry, List, Of, Whole};
use Type::{
    Bit, Bool, Bytea, Char, Date, Float4, Float8, Int2, Int4, Int8, Interval, Letter, Numeric, Oid, Regclass, Text,
    Timestamp, Timestamptz, Unknown, Uuid, Varbit, Varchar, Void,
};
use lemmadb_core::lemma_row::{compare, copy_value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::f64::consts::PI;
use std::rc::Rc;
use std::sync::Arc;
use std::{iter, mem};

pub mod on_json;
pub mod rows;

pub const SERVER_VERSION: &str = concat!("19.0 (LemmaDB ", env!("CARGO_PKG_VERSION"), ")");

/// The name of the database and of its user for whoever doesn't give another one
pub const OWN_NAME: &str = "lemmadb";

/// What a client calls the database and itself. Any user will do, and `current_user` gives it back.
pub struct Login {
    pub user: String,
    pub database: String,
    pub lookup_only: bool,
    /// If a server has several databases, the place of the session in this one
    pub seat: Option<Arc<Seat>>,
    /// Which session of the database it is
    pub session: u64,
    /// The number of the session in the whole server, by which a client can cancel its statement. The library has no
    /// server, so each session there has the same one.
    pub pid: i32,
}

impl Login {
    /// If nobody names the database, it is called like the user. PostgreSQL cuts long names here without a word.
    pub fn new(user: &str, database: Option<&str>) -> Login {
        let database = database.filter(|name| !name.is_empty()).unwrap_or(user);
        let (user, database) = (clip(user, LONGEST).to_string(), clip(database, LONGEST).to_string());
        Login { user, database, lookup_only: false, seat: None, session: 0, pid: 1 }
    }

    /// Has to come before the session uses a table, or `closes` one for all others. The first use can give the database
    /// its name, and then this says so.
    pub fn settle(&self, closes: bool) -> Result<Option<Error>, Error> {
        self.seat.as_ref().map_or(Ok(None), |seat| seat.settle(closes))
    }

    /// The names of all databases that a client can connect to. The shell and the library know of no other one.
    pub fn databases(&self) -> Result<BTreeSet<String>, Error> {
        self.seat.as_ref().map_or_else(|| Ok([self.database.clone()].into()), |seat| seat.databases())
    }
}

/// What an expression can ask for besides the row.
pub struct Context {
    pub login: Arc<Login>,
    /// Those of the session, which `set_config` can change
    pub settings: RefCell<Arc<Settings>>,
    /// The level of the transaction
    pub isolation: Isolation,
    pub reading_statement: bool,
    pub in_cursor: bool,
    pub work_mem: usize,
    /// How literals are read, which is settled at PREPARE. All else goes by the settings when the statement runs.
    pub literals: Style,
    pub style: Cell<Style>,
    /// While a new definition is read, the times in it that a session with other settings would read in another way:
    /// where each one stands, and how it has to be written instead
    pub rewritten: Option<Vec<(usize, String)>>,
    pub views: Views,
    /// The types of the parameters. `Unknown` until a place settles one
    pub params: Vec<Type>,
    /// The values of the parameters, once the statement runs
    pub values: Option<Vec<Value>>,
    /// Each parameter that stood without a type where any type is fine, and where that was
    pub untyped: Vec<(usize, usize)>,
    /// How many parts the copies of expressions have so far
    copied: usize,
    /// Whether a value has got a type that it doesn't have by itself, other than a wider integer
    pub converts: bool,
    /// The queries around a subquery, the outermost one first
    pub around: Vec<Scope>,
    /// The queries of each WITH that can be seen, the innermost last
    pub with: Vec<WithQuery>,
    /// How many of `around` the WITH query that is being read stands in, and so can't depend on
    pub outside: usize,
    /// So many of `with` can't use themselves here, for this reason.
    pub barred: (usize, &'static str),
}

impl Context {
    pub fn new(
        login: Arc<Login>,
        settings: Arc<Settings>,
        isolation: Isolation,
        style: Style,
        params: Vec<Type>,
        values: Option<Vec<Value>>,
    ) -> Context {
        Context {
            login,
            isolation,
            reading_statement: false,
            in_cursor: false,
            work_mem: settings.work_mem(),
            literals: style,
            style: Cell::new(style),
            rewritten: None,
            views: Views::default(),
            settings: RefCell::new(settings),
            params,
            values,
            untyped: Vec::new(),
            copied: 0,
            converts: false,
            around: Vec::new(),
            with: Vec::new(),
            outside: 0,
            barred: (0, ""),
        }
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

/// What has a name in FROM, as expressions see it.
#[derive(Clone, Default)]
pub struct Source {
    /// The alias, or the table's own name. Empty for what no name can mean, such as a query without an alias.
    pub name: String,
    /// The table's own name, where an alias hides it, or what messages call something that has no name
    pub hidden: Option<String>,
    /// The schema that can stand in front of its name, which is none if it has an alias
    pub schema: String,
    /// Whether an outer join can have no row of it, and then has NULLs
    pub is_filled: bool,
    /// Whether it is a function that gives one value for each row. Then its name is that value, and not a row.
    pub is_value: bool,
    /// The columns of its primary key
    pub key: Vec<usize>,
    pub columns: Vec<Field>,
}

/// A column of a source
#[derive(Clone)]
pub struct Field {
    pub name: String,
    pub kind: Type,
    /// What it is in a row of all sources
    pub exp: Exp,
    /// Whether a join has made one column of it and another. Then only `t.x` means it, and neither `x` nor `*`.
    pub is_merged: bool,
    /// Set once somebody uses it, if that matters
    pub is_used: Option<Rc<Cell<bool>>>,
    pub denied: Option<Rc<str>>,
    /// The table that it comes from and its place there, as in [`Column`]
    pub origin: (u32, u16),
}

impl Field {
    pub fn new(name: String, kind: Type, exp: Exp) -> Field {
        Field { name, kind, exp, is_merged: false, is_used: None, denied: None, origin: (0, 0) }
    }

    /// What it is, for somebody who uses it
    fn using(&self) -> Result<(Exp, Type), Error> {
        if let Some(table) = &self.denied {
            return Err(super::roles::denied(table));
        }
        self.is_used.iter().for_each(|is_used| is_used.set(true));
        Ok((self.exp.clone(), self.kind))
    }

    /// The same as an entry of a select list, for a `*` at this place
    pub fn output(&self, at: usize) -> Result<(String, Typed), Error> {
        let (exp, kind) = self.using()?;
        Ok((self.name.clone(), Typed { exp, kind, at }))
    }
}

/// These columns, of which the first one has this place in a row of all sources
pub fn fields(columns: Vec<Column>, first: usize) -> Vec<Field> {
    let field = |(at, it): (_, Column)| Field { origin: it.origin, ..Field::new(it.name, it.kind, Exp::Column(at)) };
    (first..).zip(columns).map(field).collect()
}

impl Source {
    /// The columns that `*` shows, and that a name without a table can mean
    pub fn seen(&self) -> impl Iterator<Item = &Field> {
        self.columns.iter().filter(|column| !column.is_merged)
    }

    /// Whether this name in front of a column means it
    pub fn is(&self, name: &Name) -> bool {
        self.name == name.text && name.schema.as_ref().is_none_or(|schema| schema == &self.schema)
    }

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
}

#[derive(Clone, PartialEq)]
pub struct Aggregate {
    pub what: Total,
    /// The arguments, and behind them what else ORDER BY needs
    pub args: Vec<Exp>,
    /// The type of the first argument
    pub kind: Type,
    pub distinct: bool,
    /// Which of these decide the order, the first one first, and whether each is descending
    pub order: Vec<(usize, bool)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Total {
    /// `count(*)`
    Rows,
    Count,
    Percentile(Option<i64>),
    Sum,
    Average,
    /// `variance`, or `stddev` if its root is asked for. The first flag says that the values are only a sample of all.
    Spread(bool, bool),
    /// Also `bool_and`, since false comes before true
    Least,
    /// Also `bool_or`
    Greatest,
    /// `bit_and` and its like
    Bits(Math),
    /// `string_agg`
    Join,
    /// `array_agg`. With FILTER each entry stands in an array of its own, and NULL is one that is left out.
    Entries(bool),
    /// `json_agg(DISTINCT ..)`, which compares the values and joins the texts behind them
    Json,
}

/// Index maintenance has no error path. Admit only strict calls that succeed on every text value.
pub(super) fn index_call(name: Name) -> Option<super::ast::IndexCall> {
    let &(_, _, result, op) = FUNCTIONS.iter().find(|(word, args, ..)| *word == name.text && *args == [Text])?;
    match op {
        Op::Lower | Op::Upper | Op::Capitals | Op::Reverse | Op::Trim(..) | Op::Length | Op::Size(1) => {
            Some(super::ast::IndexCall { name, op, result })
        }
        _ => None,
    }
}

type Function = (&'static str, &'static [Type], Type, Op);

/// The types of a function's arguments, the type of its result, and what it does
pub type Way = (Vec<Type>, Type, Op);

/// Name, types of the arguments, type of the result. All but `generate_series` give one value for one row.
///
/// Those that are missing are here too, since a call like `substring(name, '2')` would mean one of them. There the
/// text is a regular expression, and not a number.
const FUNCTIONS: &[Function] = &[
    ("age", &[TIMESTAMP], Interval, Op::Age(TIMESTAMP)),
    ("age", &[TIMESTAMP, TIMESTAMP], Interval, Op::Age(TIMESTAMP)),
    ("age", &[TIMESTAMPTZ], Interval, Op::Age(TIMESTAMPTZ)),
    ("age", &[TIMESTAMPTZ, TIMESTAMPTZ], Interval, Op::Age(TIMESTAMPTZ)),
    ("ascii", &[Text], Int4, Op::Ascii),
    ("bit_count", &[Bit(None)], Int8, Op::BitCount),
    ("bit_count", &[Bytea], Int8, Op::BitCountBytes),
    ("biteq", &[Bit(None), Bit(None)], Bool, Op::Compare(Binary::Equal)),
    ("bitge", &[Bit(None), Bit(None)], Bool, Op::Compare(Binary::GreaterEqual)),
    ("bitgt", &[Bit(None), Bit(None)], Bool, Op::Compare(Binary::Greater)),
    ("bitle", &[Bit(None), Bit(None)], Bool, Op::Compare(Binary::LessEqual)),
    ("bitlt", &[Bit(None), Bit(None)], Bool, Op::Compare(Binary::Less)),
    ("bitne", &[Bit(None), Bit(None)], Bool, Op::Compare(Binary::NotEqual)),
    ("bit_send", &[Bit(None)], Bytea, Op::Send(Bit(None))),
    ("bitand", &[Bit(None), Bit(None)], Bit(None), Op::Math(Math::And, Bit(None))),
    ("bitcat", &[Varbit(None), Varbit(None)], Varbit(None), Op::Join),
    ("bitnot", &[Bit(None)], Bit(None), Op::Math(Math::Not, Bit(None))),
    ("bitor", &[Bit(None), Bit(None)], Bit(None), Op::Math(Math::Or, Bit(None))),
    ("bitshiftleft", &[Bit(None), Int4], Bit(None), Op::Math(Math::Left, Bit(None))),
    ("bitshiftright", &[Bit(None), Int4], Bit(None), Op::Math(Math::Right, Bit(None))),
    ("bitxor", &[Bit(None), Bit(None)], Bit(None), Op::Math(Math::Xor, Bit(None))),
    ("bit_length", &[Bit(None)], Int4, Op::Size(1)),
    ("bit_length", &[Text], Int4, Op::Size(8)),
    ("bit_length", &[Bytea], Int4, Op::Size(8)),
    ("btrim", &[Text], Text, Op::Trim(true, true)),
    ("btrim", &[Text, Text], Text, Op::Trim(true, true)),
    ("btrim", &[Bytea, Bytea], Bytea, Op::Bytes(&Op::Trim(true, true))),
    ("char_length", &[Text], Int4, Op::Length),
    ("character_length", &[Text], Int4, Op::Length),
    ("chr", &[Int4], Text, Op::Chr),
    ("clock_timestamp", &[], TIMESTAMPTZ, Op::Clock),
    ("col_description", &[Oid, Int4], Text, Op::System(Fact::Nothing)),
    ("convert_from", &[Bytea, Type::Name], Text, Op::Convert),
    ("convert_to", &[Text, Type::Name], Bytea, Op::Convert),
    ("current_catalog", &[], Type::Name, Op::Known),
    ("current_database", &[], Type::Name, Op::Known),
    ("current_date", &[], Date, Op::Known),
    ("current_role", &[], Type::Name, Op::Known),
    ("current_schema", &[], Type::Name, Op::Schema),
    ("current_schemas", &[Bool], NAMES, Op::System(Fact::Path)),
    ("current_setting", &[Text], Text, Op::Setting),
    ("current_setting", &[Text, Bool], Text, Op::Setting),
    ("current_time", &[], TIMETZ, Op::Known),
    ("current_timestamp", &[], TIMESTAMPTZ, Op::Known),
    ("current_user", &[], Type::Name, Op::Known),
    ("user", &[], Type::Name, Op::Known),
    ("currval", &[Text], Int8, Op::Count(Ask::Current)),
    ("date_part", &[Text, Date], Float8, Op::Part(Date)),
    ("date_part", &[Text, TIME], Float8, Op::Part(TIME)),
    ("date_part", &[Text, TIMETZ], Float8, Op::Part(TIMETZ)),
    ("date_part", &[Text, TIMESTAMP], Float8, Op::Part(TIMESTAMP)),
    ("date_part", &[Text, TIMESTAMPTZ], Float8, Op::Part(TIMESTAMPTZ)),
    ("date_part", &[Text, Interval], Float8, Op::Part(Interval)),
    ("date_trunc", &[Text, TIMESTAMP], TIMESTAMP, Op::Begin(TIMESTAMP)),
    ("date_trunc", &[Text, TIMESTAMPTZ], TIMESTAMPTZ, Op::Begin(TIMESTAMPTZ)),
    ("date_trunc", &[Text, TIMESTAMPTZ, Text], TIMESTAMPTZ, Op::Begin(TIMESTAMPTZ)),
    ("date_trunc", &[Text, Interval], Interval, Op::Begin(Interval)),
    ("decode", &[Text, Text], Bytea, Op::Decode),
    ("encode", &[Bytea, Text], Text, Op::Encode),
    ("extract", &[Text, Date], NUMERIC, Op::Extract(Date)),
    ("extract", &[Text, TIME], NUMERIC, Op::Extract(TIME)),
    ("extract", &[Text, TIMETZ], NUMERIC, Op::Extract(TIMETZ)),
    ("extract", &[Text, TIMESTAMP], NUMERIC, Op::Extract(TIMESTAMP)),
    ("extract", &[Text, TIMESTAMPTZ], NUMERIC, Op::Extract(TIMESTAMPTZ)),
    ("extract", &[Text, Interval], NUMERIC, Op::Extract(Interval)),
    ("format_type", &[Oid, Int4], Text, Op::System(Fact::Type)),
    ("gen_random_uuid", &[], Uuid, Op::RandomUuid),
    ("generate_series", &[Int4, Int4], Int4, Op::Series),
    ("generate_series", &[Int4, Int4, Int4], Int4, Op::Series),
    ("generate_series", &[Int8, Int8], Int8, Op::Series),
    ("generate_series", &[Int8, Int8, Int8], Int8, Op::Series),
    ("factorial", &[Int8], NUMERIC, Op::Factorial),
    ("generate_series", &[NUMERIC, NUMERIC], NUMERIC, Op::Missing),
    ("generate_series", &[NUMERIC, NUMERIC, NUMERIC], NUMERIC, Op::Missing),
    ("generate_series", &[TIMESTAMP, TIMESTAMP, Interval], TIMESTAMP, Op::Steps(TIMESTAMP)),
    ("generate_series", &[TIMESTAMPTZ, TIMESTAMPTZ, Interval], TIMESTAMPTZ, Op::Steps(TIMESTAMPTZ)),
    ("generate_series", &[TIMESTAMPTZ, TIMESTAMPTZ, Interval, Text], TIMESTAMPTZ, Op::Missing),
    ("get_bit", &[Bit(None), Int4], Int4, Op::BitPlace),
    ("get_bit", &[Bytea, Int8], Int4, Op::Place(1)),
    ("get_byte", &[Bytea, Int4], Int4, Op::Place(8)),
    ("hashtext", &[Text], Int4, Op::Hash),
    ("initcap", &[Text], Text, Op::Capitals),
    ("jsonpath_send", &[Type::Jsonpath], Bytea, Op::Send(Type::Jsonpath)),
    ("jsonb_pretty", &[Type::Jsonb], Text, Op::Json(json::Act::Pretty, Type::Jsonb)),
    ("justify_days", &[Interval], Interval, Op::Justify(true, false)),
    ("justify_hours", &[Interval], Interval, Op::Justify(false, true)),
    ("justify_interval", &[Interval], Interval, Op::Justify(true, true)),
    ("lastval", &[], Int8, Op::Count(Ask::Last)),
    ("left", &[Text, Int4], Text, Op::Left),
    ("length", &[Bit(None)], Int4, Op::Size(1)),
    ("length", &[Text], Int4, Op::Length),
    ("length", &[Bytea], Int4, Op::Size(1)),
    ("length", &[Bytea, Text], Int4, Op::Missing),
    ("like_escape", &[Text, Text], Text, Op::Escape),
    ("like_escape", &[Bytea, Bytea], Bytea, Op::Bytes(&Op::Escape)),
    ("localtime", &[], TIME, Op::Known),
    ("localtimestamp", &[], TIMESTAMP, Op::Known),
    ("lower", &[Text], Text, Op::Lower),
    ("lpad", &[Text, Int4], Text, Op::Pad(true)),
    ("lpad", &[Text, Int4, Text], Text, Op::Pad(true)),
    ("ltrim", &[Text], Text, Op::Trim(true, false)),
    ("ltrim", &[Text, Text], Text, Op::Trim(true, false)),
    ("ltrim", &[Bytea, Bytea], Bytea, Op::Bytes(&Op::Trim(true, false))),
    ("make_date", &[Int4; 3], Date, Op::Make(Date)),
    ("make_interval", &[], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4; 2], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4; 3], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4; 4], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4; 5], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4; 6], Interval, Op::Make(Interval)),
    ("make_interval", &[Int4, Int4, Int4, Int4, Int4, Int4, Float8], Interval, Op::Make(Interval)),
    ("make_time", &[Int4, Int4, Float8], TIME, Op::Make(TIME)),
    ("make_timestamp", &[Int4, Int4, Int4, Int4, Int4, Float8], TIMESTAMP, Op::Make(TIMESTAMP)),
    ("make_timestamptz", &[Int4, Int4, Int4, Int4, Int4, Float8], TIMESTAMPTZ, Op::Make(TIMESTAMPTZ)),
    ("make_timestamptz", &[Int4, Int4, Int4, Int4, Int4, Float8, Text], TIMESTAMPTZ, Op::Missing),
    ("md5", &[Text], Text, Op::Md5),
    ("md5", &[Bytea], Text, Op::Md5),
    ("nextval", &[Text], Int8, Op::Count(Ask::Next)),
    ("now", &[], TIMESTAMPTZ, Op::Known),
    ("obj_description", &[Oid], Text, Op::System(Fact::Nothing)),
    ("obj_description", &[Oid, Type::Name], Text, Op::System(Fact::Nothing)),
    ("octet_length", &[Bit(None)], Int4, Op::BitOctets),
    ("octet_length", &[Text], Int4, Op::Size(1)),
    ("octet_length", &[Char(None)], Int4, Op::Size(1)),
    ("octet_length", &[Bytea], Int4, Op::Size(1)),
    ("overlay", &[Text, Text, Int4], Text, Op::Overlay),
    ("overlay", &[Bit(None), Bit(None), Int4], Bit(None), Op::Overlay),
    ("overlay", &[Text, Text, Int4, Int4], Text, Op::Overlay),
    ("overlay", &[Bit(None), Bit(None), Int4, Int4], Bit(None), Op::Overlay),
    ("overlay", &[Bytea, Bytea, Int4], Bytea, Op::Bytes(&Op::Overlay)),
    ("overlay", &[Bytea, Bytea, Int4, Int4], Bytea, Op::Bytes(&Op::Overlay)),
    ("oidvectortypes", &[OIDS], Text, Op::System(Fact::Types)),
    ("pg_advisory_lock", &[Int8], Void, Op::Lock(Hold::Take(true))),
    ("pg_advisory_lock", &[Int4, Int4], Void, Op::Missing),
    ("pg_advisory_unlock", &[Int8], Bool, Op::Lock(Hold::Leave)),
    ("pg_advisory_unlock", &[Int4, Int4], Bool, Op::Missing),
    ("pg_advisory_unlock_all", &[], Void, Op::Lock(Hold::LeaveAll)),
    ("pg_advisory_xact_lock", &[Int8], Void, Op::Lock(Hold::Take(false))),
    ("pg_advisory_xact_lock", &[Int4, Int4], Void, Op::Missing),
    ("pg_get_constraintdef", &[Oid], Text, Op::System(Fact::Constraint)),
    ("pg_get_constraintdef", &[Oid, Bool], Text, Op::System(Fact::Constraint)),
    ("pg_get_viewdef", &[Oid], Text, Op::System(Fact::View)),
    ("pg_get_viewdef", &[Oid, Bool], Text, Op::System(Fact::View)),
    ("pg_get_viewdef", &[Text], Text, Op::System(Fact::View)),
    ("pg_get_viewdef", &[Text, Bool], Text, Op::System(Fact::View)),
    ("pg_backend_pid", &[], Int4, Op::Known),
    ("pg_collation_is_visible", &[Oid], Bool, Op::System(Fact::Visible("pg_collation"))),
    ("pg_encoding_to_char", &[Int4], Type::Name, Op::System(Fact::Encoding)),
    ("pg_get_expr", &[Text, Oid], Text, Op::System(Fact::Itself)),
    ("pg_get_expr", &[Text, Oid, Bool], Text, Op::System(Fact::Itself)),
    ("pg_function_is_visible", &[Oid], Bool, Op::System(Fact::Visible("pg_proc"))),
    ("pg_get_function_arguments", &[Oid], Text, Op::System(Fact::Function)),
    ("pg_get_function_identity_arguments", &[Oid], Text, Op::System(Fact::Function)),
    ("pg_get_function_result", &[Oid], Text, Op::System(Fact::Function)),
    ("pg_get_functiondef", &[Oid], Text, Op::System(Fact::Function)),
    ("pg_get_indexdef", &[Oid], Text, Op::System(Fact::Index)),
    ("pg_get_indexdef", &[Oid, Int4, Bool], Text, Op::System(Fact::Index)),
    ("pg_get_partition_constraintdef", &[Oid], Text, Op::System(Fact::PartitionConstraint)),
    ("pg_get_partkeydef", &[Oid], Text, Op::System(Fact::PartitionKey)),
    ("pg_get_serial_sequence", &[Text, Text], Text, Op::System(Fact::Sequence)),
    ("pg_get_statisticsobjdef_columns", &[Oid], Text, Op::System(Fact::Nothing)),
    ("pg_get_triggerdef", &[Oid], Text, Op::System(Fact::Trigger)),
    ("pg_get_triggerdef", &[Oid, Bool], Text, Op::System(Fact::Trigger)),
    ("pg_get_userbyid", &[Oid], Type::Name, Op::System(Fact::User)),
    ("pg_is_in_recovery", &[], Bool, Op::Known),
    ("pg_is_other_temp_schema", &[Oid], Bool, Op::System(Fact::Never)),
    ("pg_listening_channels", &[], Text, Op::Channels),
    ("pg_notification_queue_usage", &[], Float8, Op::QueueUsage),
    ("pg_notify", &[Text, Text], Void, Op::Notify),
    ("pg_partition_ancestors", &[Regclass], Regclass, Op::System(Fact::PartitionAncestors)),
    ("pg_partition_tree", &[Regclass], Type::Record, Op::System(Fact::PartitionTree(None))),
    ("pg_partition_root", &[Regclass], Regclass, Op::System(Fact::PartitionRoot)),
    ("pg_relation_is_publishable", &[Regclass], Bool, Op::System(Fact::Published)),
    ("pg_sequence_last_value", &[Oid], Int8, Op::System(Fact::Last)),
    ("pg_table_is_visible", &[Oid], Bool, Op::System(Fact::Visible("pg_class"))),
    ("pg_try_advisory_lock", &[Int8], Bool, Op::Lock(Hold::Try(true))),
    ("pg_try_advisory_lock", &[Int4, Int4], Bool, Op::Missing),
    ("pg_try_advisory_xact_lock", &[Int8], Bool, Op::Lock(Hold::Try(false))),
    ("pg_try_advisory_xact_lock", &[Int4, Int4], Bool, Op::Missing),
    ("pg_type_is_visible", &[Oid], Bool, Op::System(Fact::Visible("pg_type"))),
    ("pi", &[], Float8, Op::Known),
    ("position", &[Text, Text], Int4, Op::Find),
    ("position", &[Bit(None), Bit(None)], Int4, Op::Find),
    ("position", &[Bytea, Bytea], Int4, Op::Bytes(&Op::Find)),
    ("quote_ident", &[Text], Text, Op::QuoteName),
    ("random", &[], Float8, Op::Random),
    ("random", &[Int4, Int4], Int4, Op::Random),
    ("random", &[Int8, Int8], Int8, Op::Missing),
    ("random", &[NUMERIC, NUMERIC], NUMERIC, Op::Missing),
    ("repeat", &[Text, Int4], Text, Op::Repeat),
    ("replace", &[Text, Text, Text], Text, Op::Replace),
    ("reverse", &[Text], Text, Op::Reverse),
    ("reverse", &[Bytea], Bytea, Op::Bytes(&Op::Reverse)),
    ("right", &[Text, Int4], Text, Op::Right),
    ("round", &[NUMERIC, Int4], NUMERIC, Op::Math(Math::Round, NUMERIC)),
    ("rpad", &[Text, Int4], Text, Op::Pad(false)),
    ("row_security_active", &[Oid], Bool, Op::System(Fact::Never)),
    ("rpad", &[Text, Int4, Text], Text, Op::Pad(false)),
    ("rtrim", &[Text], Text, Op::Trim(false, true)),
    ("rtrim", &[Text, Text], Text, Op::Trim(false, true)),
    ("rtrim", &[Bytea, Bytea], Bytea, Op::Bytes(&Op::Trim(false, true))),
    ("session_user", &[], Type::Name, Op::Known),
    ("set_bit", &[Bit(None), Int4, Int4], Bit(None), Op::BitPlace),
    ("set_bit", &[Bytea, Int8, Int4], Bytea, Op::Place(1)),
    ("set_byte", &[Bytea, Int4, Int4], Bytea, Op::Place(8)),
    ("set_config", &[Text, Text, Bool], Text, Op::Configure),
    ("setval", &[Text, Int8], Int8, Op::Count(Ask::Set)),
    ("setval", &[Text, Int8, Bool], Int8, Op::Count(Ask::Set)),
    ("sha224", &[Bytea], Bytea, Op::Sha(224)),
    ("sha256", &[Bytea], Bytea, Op::Sha(256)),
    ("sha384", &[Bytea], Bytea, Op::Sha(384)),
    ("sha512", &[Bytea], Bytea, Op::Sha(512)),
    ("shobj_description", &[Oid, Type::Name], Text, Op::System(Fact::Nothing)),
    ("split_part", &[Text, Text, Int4], Text, Op::Split),
    ("starts_with", &[Text, Text], Bool, Op::Starts),
    ("statement_timestamp", &[], TIMESTAMPTZ, Op::Known),
    ("strpos", &[Text, Text], Int4, Op::Find),
    ("substr", &[Text, Int4], Text, Op::Substring),
    ("substr", &[Text, Int4, Int4], Text, Op::Substring),
    ("substr", &[Bytea, Int4], Bytea, Op::Bytes(&Op::Substring)),
    ("substr", &[Bytea, Int4, Int4], Bytea, Op::Bytes(&Op::Substring)),
    ("substring", &[Text, Int4], Text, Op::Substring),
    ("substring", &[Bit(None), Int4], Bit(None), Op::Substring),
    ("substring", &[Text, Int4, Int4], Text, Op::Substring),
    ("substring", &[Bit(None), Int4, Int4], Bit(None), Op::Substring),
    ("substring", &[Text, Text], Text, Op::Pattern(Pattern::Substring)),
    ("regexp_substr", &[Text, Text], Text, Op::Pattern(Pattern::First)),
    ("regexp_count", &[Text, Text], Int4, Op::Pattern(Pattern::Count)),
    ("regexp_replace", &[Text, Text, Text], Text, Op::Pattern(Pattern::Replace)),
    ("regexp_replace", &[Text, Text, Text, Text], Text, Op::Pattern(Pattern::Replace)),
    ("substring", &[Text, Text, Text], Text, Op::Missing),
    ("substring", &[Bytea, Int4], Bytea, Op::Bytes(&Op::Substring)),
    ("substring", &[Bytea, Int4, Int4], Bytea, Op::Bytes(&Op::Substring)),
    // Without a zone it is that of the session.
    ("timezone", &[TIMESTAMP], TIMESTAMPTZ, Op::Cast(TIMESTAMP, TIMESTAMPTZ, false)),
    ("timezone", &[TIMESTAMPTZ], TIMESTAMP, Op::Cast(TIMESTAMPTZ, TIMESTAMP, false)),
    ("timezone", &[Text, TIMESTAMP], TIMESTAMPTZ, Op::Zone(TIMESTAMP)),
    ("timezone", &[Text, TIMESTAMPTZ], TIMESTAMP, Op::Zone(TIMESTAMPTZ)),
    ("timezone", &[Interval, TIMESTAMP], TIMESTAMPTZ, Op::Missing),
    ("timezone", &[Interval, TIMESTAMPTZ], TIMESTAMP, Op::Missing),
    ("timezone", &[TIMETZ], TIMETZ, Op::Zone(TIMETZ)),
    ("timezone", &[Text, TIMETZ], TIMETZ, Op::Zone(TIMETZ)),
    ("timezone", &[Interval, TIMETZ], TIMETZ, Op::ZoneInterval),
    ("timetz", &[TIMETZ, Int4], TIMETZ, Op::Missing),
    ("timetz_send", &[TIMETZ], Bytea, Op::Send(TIMETZ)),
    ("to_hex", &[Int4], Text, Op::Hex(Int4)),
    ("to_hex", &[Int8], Text, Op::Hex(Int8)),
    ("to_regclass", &[Text], Regclass, Op::System(Fact::Number(Regclass))),
    ("to_regnamespace", &[Text], Type::Regnamespace, Op::System(Fact::Number(Type::Regnamespace))),
    ("to_regproc", &[Text], Type::Regproc, Op::System(Fact::Number(Type::Regproc))),
    ("to_regrole", &[Text], Type::Regrole, Op::System(Fact::Number(Type::Regrole))),
    ("to_regtype", &[Text], Type::Regtype, Op::System(Fact::Number(Type::Regtype))),
    ("to_timestamp", &[Float8], TIMESTAMPTZ, Op::Since),
    ("to_timestamp", &[Text, Text], TIMESTAMPTZ, Op::Missing),
    ("transaction_timestamp", &[], TIMESTAMPTZ, Op::Known),
    ("translate", &[Text, Text, Text], Text, Op::Translate),
    ("trunc", &[NUMERIC, Int4], NUMERIC, Op::Math(Math::Trunc, NUMERIC)),
    ("varbiteq", &[Varbit(None), Varbit(None)], Bool, Op::Compare(Binary::Equal)),
    ("varbitge", &[Varbit(None), Varbit(None)], Bool, Op::Compare(Binary::GreaterEqual)),
    ("varbitgt", &[Varbit(None), Varbit(None)], Bool, Op::Compare(Binary::Greater)),
    ("varbitle", &[Varbit(None), Varbit(None)], Bool, Op::Compare(Binary::LessEqual)),
    ("varbitlt", &[Varbit(None), Varbit(None)], Bool, Op::Compare(Binary::Less)),
    ("varbitne", &[Varbit(None), Varbit(None)], Bool, Op::Compare(Binary::NotEqual)),
    ("varbit", &[Varbit(None), Int4, Bool], Varbit(None), Op::Missing),
    ("varbit_send", &[Varbit(None)], Bytea, Op::Send(Varbit(None))),
    ("upper", &[Text], Text, Op::Upper),
    ("version", &[], Text, Op::Known),
    ("width_bucket", &[Float8, Float8, Float8, Int4], Int4, Op::Bucket(Float8)),
    ("width_bucket", &[NUMERIC, NUMERIC, NUMERIC, Int4], Int4, Op::Bucket(NUMERIC)),
];

/// What a function on arrays takes or gives
enum Slot {
    /// An array. The entries of all arrays of a call and its single entries are of one type.
    Whole,
    Entry,
    /// A value of this type, whatever the entries are
    Of(Type),
    /// An array of this type
    List(Type),
}

/// The functions on arrays. No two of one name have the same number of arguments.
const ON_ARRAYS: &[(&str, &[Slot], Slot, Act)] = &[
    ("array_append", &[Whole, Entry], Whole, Act::Join(false, true)),
    ("array_cat", &[Whole, Whole], Whole, Act::Join(false, false)),
    ("array_dims", &[Whole], Of(Text), Act::Dims),
    ("array_fill", &[Entry, List(Int4)], Whole, Act::Fill),
    ("array_fill", &[Entry, List(Int4), List(Int4)], Whole, Act::Fill),
    ("array_length", &[Whole, Of(Int4)], Of(Int4), Act::Length),
    ("array_lower", &[Whole, Of(Int4)], Of(Int4), Act::Lower),
    ("array_ndims", &[Whole], Of(Int4), Act::Depth),
    ("array_position", &[Whole, Entry], Of(Int4), Act::Position),
    ("array_position", &[Whole, Entry, Of(Int4)], Of(Int4), Act::Position),
    ("array_positions", &[Whole, Entry], List(Int4), Act::Positions),
    ("array_prepend", &[Entry, Whole], Whole, Act::Join(true, false)),
    ("array_remove", &[Whole, Entry], Whole, Act::Remove),
    ("array_replace", &[Whole, Entry, Entry], Whole, Act::Replace),
    ("array_to_string", &[Whole, Of(Text)], Of(Text), Act::Text),
    ("array_to_string", &[Whole, Of(Text), Of(Text)], Of(Text), Act::Text),
    ("array_upper", &[Whole, Of(Int4)], Of(Int4), Act::Upper),
    ("cardinality", &[Whole], Of(Int4), Act::Count),
    ("generate_subscripts", &[Whole, Of(Int4)], Of(Int4), Act::Subscripts),
    ("generate_subscripts", &[Whole, Of(Int4), Of(Bool)], Of(Int4), Act::Subscripts),
    ("string_to_array", &[Of(Text), Of(Text)], List(Text), Act::Split),
    ("string_to_array", &[Of(Text), Of(Text), Of(Text)], List(Text), Act::Split),
    ("unnest", &[Whole], Entry, Act::Same),
];

const INTEGERS: &[Type] = &[Int2, Int4, Int8];
const WHOLE: &[Type] = &[Int4, Int8, NUMERIC];
const EXACT: &[Type] = &[NUMERIC];
const FLOAT: &[Type] = &[Float8];
const BROKEN: &[Type] = &[NUMERIC, Float8];

/// The functions on numbers, how many arguments they have, and the types that they are there for. The arguments and
/// the result are all of one type.
const MATH: &[(&str, Math, usize, &[Type])] = &[
    ("abs", Math::Abs, 1, &[Int2, Int4, Int8, NUMERIC, Float4, Float8]),
    ("acos", Math::Acos, 1, FLOAT),
    ("asin", Math::Asin, 1, FLOAT),
    ("atan", Math::Atan, 1, FLOAT),
    ("atan2", Math::Atan2, 2, FLOAT),
    ("cbrt", Math::Cbrt, 1, FLOAT),
    ("ceil", Math::Ceil, 1, BROKEN),
    ("ceiling", Math::Ceil, 1, BROKEN),
    ("cos", Math::Cos, 1, FLOAT),
    ("cot", Math::Cot, 1, FLOAT),
    ("dcbrt", Math::Cbrt, 1, FLOAT),
    ("degrees", Math::Degrees, 1, FLOAT),
    ("dexp", Math::Exp, 1, FLOAT),
    ("div", Math::Div, 2, EXACT),
    ("dlog1", Math::Ln, 1, FLOAT),
    ("dlog10", Math::Log10, 1, FLOAT),
    ("dpow", Math::Power, 2, FLOAT),
    ("dround", Math::Round, 1, FLOAT),
    ("dsqrt", Math::Sqrt, 1, FLOAT),
    ("dtrunc", Math::Trunc, 1, FLOAT),
    ("exp", Math::Exp, 1, BROKEN),
    ("floor", Math::Floor, 1, BROKEN),
    ("gcd", Math::Gcd, 2, WHOLE),
    ("lcm", Math::Lcm, 2, WHOLE),
    ("ln", Math::Ln, 1, BROKEN),
    ("log", Math::Log10, 1, BROKEN),
    ("log", Math::Log, 2, EXACT),
    ("log10", Math::Log10, 1, BROKEN),
    ("mod", Math::Modulo, 2, &[Int2, Int4, Int8, NUMERIC]),
    ("pow", Math::Power, 2, BROKEN),
    ("power", Math::Power, 2, BROKEN),
    ("radians", Math::Radians, 1, FLOAT),
    ("round", Math::Round, 1, BROKEN),
    ("sign", Math::Sign, 1, BROKEN),
    ("sin", Math::Sin, 1, FLOAT),
    ("sqrt", Math::Sqrt, 1, BROKEN),
    ("tan", Math::Tan, 1, FLOAT),
    ("trunc", Math::Trunc, 1, BROKEN),
];

/// Whether each table of PostgreSQL has a column of this name, which `*` doesn't show
pub fn is_system(column: &str) -> bool {
    ["cmax", "cmin", "ctid", "tableoid", "xmax", "xmin"].contains(&column)
}

/// Those for which `function` has a rule of its own
const OTHERS: [&str; 10] = [
    "satisfies_hash_partition",
    "enum_first",
    "enum_last",
    "enum_range",
    "concat",
    "concat_ws",
    "format",
    "pg_typeof",
    "quote_literal",
    "quote_nullable",
];

const AGGREGATES: [&str; 9] =
    ["percentile_disc", "array_agg", "bool_and", "bool_or", "count", "every", "max", "min", "string_agg"];

/// The aggregates that only numbers have
const SUMS: [(&str, Total); 11] = [
    ("avg", Total::Average),
    ("bit_and", Total::Bits(Math::And)),
    ("bit_or", Total::Bits(Math::Or)),
    ("bit_xor", Total::Bits(Math::Xor)),
    ("stddev", Total::Spread(true, true)),
    ("stddev_pop", Total::Spread(false, true)),
    ("stddev_samp", Total::Spread(true, true)),
    ("sum", Total::Sum),
    ("var_pop", Total::Spread(false, false)),
    ("var_samp", Total::Spread(true, false)),
    ("variance", Total::Spread(true, false)),
];

fn is_on_arrays(name: &str) -> bool {
    ON_ARRAYS.iter().any(|(own, ..)| *own == name)
}

pub fn is_aggregate(name: &str) -> bool {
    AGGREGATES.contains(&name) || on_json::TOTALS.contains(&name) || SUMS.iter().any(|(own, _)| *own == name)
}

/// Whether PostgreSQL has a function of this name and LemmaDB has none. tests/functions.py makes the list.
fn is_missing(name: &str) -> bool {
    let is_here = FUNCTIONS.iter().any(|(own, ..)| *own == name) || MATH.iter().any(|(own, ..)| *own == name);
    !is_here
        && cast_by(name).is_none()
        && !OTHERS.contains(&name)
        && !on_json::is_maker(name)
        && on_json::ways(name, 1).is_empty()
        && system::ways(name, 3).is_empty()
        && !is_on_arrays(name)
        && !is_aggregate(name)
        && is_function(name)
}

/// Whether PostgreSQL has a function of this name
pub fn is_function(name: &str) -> bool {
    argument_counts(name).is_some()
}

fn argument_counts(name: &str) -> Option<&'static str> {
    include_str!("functions.txt").split_whitespace().find_map(|entry| entry.strip_prefix(name)?.strip_prefix(':'))
}

/// The type that a call such as `date(added)` is a cast to. No word of the grammar can be called.
fn cast_by(name: &str) -> Option<Type> {
    Type::named(name).filter(|kind| short_name(*kind) == name && quoted_name(name) == name)
}

/// Two types, or those of the entries if both are arrays. What becomes of an array becomes of each entry.
fn each(from: Type, to: Type) -> (Type, Type) {
    from.element().zip(to.element()).unwrap_or((from, to))
}

/// Whether the values are numbers from the catalog
fn is_key(kind: Type) -> bool {
    kind == Oid || kind.is_reg()
}

/// Whether PostgreSQL makes the second type of the first one without being asked
fn widens(from: Type, to: Type) -> bool {
    let (from, to) = each(from, to);
    let goes = |order: &[Type]| {
        let place = |kind: Type| order.iter().position(|it| *it == kind.plain());
        place(from).zip(place(to)).is_some_and(|(from, to)| from <= to)
    };
    let is_same = from == to || from.is_bits() && to.is_bits() || from.is_text() && to.is_text() && to != Letter;
    let is_for_key = is_key(to) && (INTEGERS.contains(&from) || from == Oid || is_key(from) && to == Oid);
    let orders: [&[Type]; 4] = [
        &[Int2, Int4, Int8, NUMERIC, Float4, Float8],
        &[Date, TIMESTAMP, TIMESTAMPTZ],
        &[TIME, Interval],
        &[TIME, TIMETZ],
    ];
    is_same || is_for_key || orders.into_iter().any(goes)
}

/// The operators on times: the types of both sides, and that of the result
const ON_TIMES: [(Type, Math, Type, Type); 31] = [
    (Date, Math::Plus, TIMETZ, TIMESTAMPTZ),
    (TIMETZ, Math::Plus, Date, TIMESTAMPTZ),
    (TIMETZ, Math::Plus, Interval, TIMETZ),
    (Interval, Math::Plus, TIMETZ, TIMETZ),
    (TIMETZ, Math::Minus, Interval, TIMETZ),
    (Date, Math::Plus, Int4, Date),
    (Int4, Math::Plus, Date, Date),
    (Date, Math::Plus, Interval, TIMESTAMP),
    (Interval, Math::Plus, Date, TIMESTAMP),
    (Date, Math::Plus, TIME, TIMESTAMP),
    (TIME, Math::Plus, Date, TIMESTAMP),
    (TIME, Math::Plus, Interval, TIME),
    (Interval, Math::Plus, TIME, TIME),
    (TIMESTAMP, Math::Plus, Interval, TIMESTAMP),
    (Interval, Math::Plus, TIMESTAMP, TIMESTAMP),
    (TIMESTAMPTZ, Math::Plus, Interval, TIMESTAMPTZ),
    (Interval, Math::Plus, TIMESTAMPTZ, TIMESTAMPTZ),
    (Interval, Math::Plus, Interval, Interval),
    (Date, Math::Minus, Int4, Date),
    (Date, Math::Minus, Date, Int4),
    (Date, Math::Minus, Interval, TIMESTAMP),
    (TIME, Math::Minus, Interval, TIME),
    (TIME, Math::Minus, TIME, Interval),
    (TIMESTAMP, Math::Minus, Interval, TIMESTAMP),
    (TIMESTAMP, Math::Minus, TIMESTAMP, Interval),
    (TIMESTAMPTZ, Math::Minus, Interval, TIMESTAMPTZ),
    (TIMESTAMPTZ, Math::Minus, TIMESTAMPTZ, Interval),
    (Interval, Math::Minus, Interval, Interval),
    (Interval, Math::Times, Float8, Interval),
    (Float8, Math::Times, Interval, Interval),
    (Interval, Math::Divide, Float8, Interval),
];

/// The type that an operator takes two types as, if it has one for them. A real beside another number becomes a double
/// precision.
fn common(one: Type, other: Type) -> Option<Type> {
    match (one.plain(), other.plain()) {
        (one, other) if one == other => Some(one),
        (Type::Array(_), _) | (_, Type::Array(_)) => None,
        (one, other) if is_key(one) || is_key(other) => (widens(one, Oid) && widens(other, Oid)).then_some(Oid),
        (Varchar(_), Char(_)) | (Char(_), Varchar(_)) => Some(Char(None)),
        (one, other) if one.is_text() && other.is_text() => Some(Text),
        (Float4, other) | (other, Float4) if other.is_number() => Some(Float8),
        (one, other) if widens(one, other) => Some(other),
        (one, other) => widens(other, one).then_some(one),
    }
}

/// Whether PostgreSQL makes one type of another to store it in a column
fn can_store(from: Type, to: Type) -> bool {
    let (from, to) = each(from, to);
    let is_json = |kind: Type| matches!(kind, Type::Json | Type::Jsonb);
    let is_alike = from.is_number() && to.is_number() || from.is_time() && to.is_time() || is_json(from) && is_json(to);
    let has_clock = matches!(from, Interval | Timestamp(_) | Timestamptz(_) | Type::Timetz(_)) && to.plain() == TIME
        || matches!(from, Timestamptz(_)) && to.plain() == TIMETZ;
    let is_shown = to.is_text() && (to != Letter || from.is_text() && from != Type::Name);
    widens(from, to) || is_alike || has_clock || is_shown || is_key(from) && matches!(to, Int4 | Int8)
}

/// Whether an explicit cast is possible
fn can_cast(from: Type, to: Type) -> bool {
    if to.is_vector() && from.element().is_some() {
        return from == to;
    }
    let (from, to) = each(from, to);
    let is_scalar = to.is_number() || to == Bool;
    can_store(from, to)
        || from.is_text() && from != Letter
        || matches!((from, to), (Int4, Bool) | (Bool, Int4) | (Int4 | Int8, Bit(_)) | (Bit(_), Int4 | Int8))
        || from == Type::Jsonb && is_scalar
}

/// How many parts all copies of a statement can have together. An operand that is compared with more than one value
/// is copied for each, so if such expressions stand in each other, each level is twice as large as the one in it.
const LARGEST: usize = 1_000_000;

/// How many aggregates a query can have. Each one is compared with all others, to see if it is there already.
const MOST_AGGREGATES: usize = 1664;

impl Typed {
    fn new(exp: Exp, kind: Type, at: usize) -> Typed {
        Typed { exp, kind, at }
    }

    fn call(op: Op, args: Vec<Exp>, kind: Type, at: usize) -> Typed {
        Typed::new(Exp::Call(op, args), kind, at)
    }

    /// What this does with arrays that have entries of a type. If they are known by now, it is done at once.
    fn act(act: Act, element: Type, args: Vec<Exp>, kind: Type, at: usize) -> Typed {
        Typed::new(Exp::Call(Op::Array(act, element), args).known(), kind, at)
    }

    /// The same as this column of a query's rows. What has no type yet stays as it is, and gets one from the
    /// column that it goes into.
    pub fn of_query(&self, column: usize) -> Typed {
        if self.kind == Unknown { self.clone() } else { Typed { exp: Exp::Column(column), ..*self } }
    }

    /// The same as another type, where a cast is known to be possible. `asked` is for a cast in the text.
    fn cast(self, to: Type, asked: bool) -> Typed {
        let has_length = matches!(to.each(), Bit(Some(_)) | Varbit(Some(_)) | Varchar(Some(_)) | Char(Some(_)))
            || to.each().places().is_some();
        let is_same = match self.exp {
            Exp::Column(_) => self.kind == to,
            // A length is always checked, since not every operation sees to it.
            _ if has_length => false,
            Exp::Const(_) => keeps(self.kind, to),
            // For GROUP BY and DISTINCT, `x::bigint` isn't `x`. `plain` takes such a cast away afterwards.
            _ => self.kind == to,
        };
        let op = Op::Cast(self.kind, to, asked && has_length);
        let exp = if is_same { self.exp } else { Exp::Call(op, vec![self.exp]).known() };
        Typed { exp, kind: to, ..self }
    }
}

/// Whether a value stays as it is when it becomes one of another type
fn keeps(from: Type, to: Type) -> bool {
    let (from, to) = each(from, to);
    let is_wider_integer = matches!(to, Int2 | Int4 | Int8) && widens(from, to);
    // A bpchar loses its blanks at the end.
    let is_same_text = from.is_text() && from != Char(None) && matches!(to, Text | Varchar(None));
    let is_same_time = from.places().is_some() && from.plain() == to;
    from == to
        || from.is_bits() && to.is_bits() && to.modifier() == -1
        || is_wider_integer
        || is_same_text
        || is_same_time
        || from.is_float() && to == Float8
}

/// Only consider syntax that can give a constant NULL. The bound types decide whether it does.
fn may_be_null(expr: &Expr) -> bool {
    match &expr.node {
        Node::Null => true,
        Node::Cast(inner, _) | Node::Collate(inner, _) => may_be_null(inner),
        Node::Binary(Binary::Math(_), a, b) => {
            matches!(a.node, Node::Null | Node::Cast(..)) && may_be_null(a)
                || matches!(b.node, Node::Null | Node::Cast(..)) && may_be_null(b)
        }
        Node::Call(call) => call.name.text == "nullif",
        _ => false,
    }
}

/// A separate constant error such as 1/0 still precedes the NULL result.
fn can_wait(exp: &Exp) -> bool {
    match exp {
        Exp::Sub(_, args) => args.is_empty(),
        Exp::Call(Op::Count(_), args) => args.iter().all(|arg| matches!(arg, Exp::Const(_))),
        Exp::Call(Op::Cast(..) | Op::Bare(_) | Op::Math(..) | Op::Compare(_), args) => {
            let mut delayed = false;
            for arg in args {
                if matches!(arg, Exp::Const(_)) {
                    continue;
                }
                if !can_wait(arg) {
                    return false;
                }
                delayed = true;
            }
            delayed
        }
        _ => false,
    }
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

/// The names that the arguments of `make_interval` have
const LENGTHS: [&str; 7] = ["years", "months", "weeks", "days", "hours", "mins", "secs"];

/// Puts each argument with a name in its place, and 0 where none is given. Only `make_interval` can have names. They are
/// refused where PostgreSQL has some too, and that is in few functions.
fn in_order(call: &Call, args: Vec<Typed>, at: usize) -> Result<Vec<Typed>, Error> {
    let (name, first, mut shown) = (&call.name.text[..], args.len() - call.names.len(), Vec::new());
    let is_there = call.name.schema.is_none() || call.name.is_in("pg_catalog");
    let has_names = ["json", "make_", "regexp_"].iter().any(|start| name.starts_with(start));
    let mut is_known = is_there && name == "make_interval";
    if is_there && !is_known && (has_names || ["array_sort", "random", "unnest"].contains(&name)) {
        return Err(Error::unsupported(format!("a name for an argument of {name}")).at(at));
    }
    let mut placed: Vec<Typed> = LENGTHS.iter().map(|_| Typed::new(Exp::value(Value::Int(0)), Int4, at)).collect();
    for (place, arg) in args.into_iter().enumerate() {
        let own = place.checked_sub(first).map(|named| &call.names[named].text[..]);
        shown.push(own.map_or(String::new(), |own| format!("{own} => ")) + arg.kind.name());
        let named = |own| LENGTHS.iter().position(|known| *known == own).filter(|place| *place >= first);
        let place = own.map_or(Some(place), named).unwrap_or(LENGTHS.len());
        is_known &= arg.kind == Unknown || widens(arg.kind, if place == 6 { Float8 } else { Int4 });
        match placed.get_mut(place) {
            Some(slot) => *slot = arg,
            None => is_known = false,
        }
    }
    if is_known {
        return Ok(placed);
    }
    let error = missing_call(&call.name.shown(), &shown.join(", "), at);
    if !is_there {
        return Err(error);
    }
    let position = |name: &Name| LENGTHS.iter().position(|known| *known == name.text);
    if name == "make_interval" && call.names.iter().filter_map(position).any(|i| i < first) {
        return Err(
            error.detail("In the closest available match, an argument was specified both positionally and by name.")
        );
    }
    if name != "make_interval" || call.names.iter().any(|name| position(name).is_none()) {
        return Err(error.detail("No function of that name accepts the given argument names."));
    }
    Err(wrong_types(error))
}

fn names(args: &[Typed]) -> String {
    args.iter().map(|arg| arg.kind.name()).collect::<Vec<_>>().join(", ")
}

/// PostgreSQL has no such operator, or it has several and nothing says which.
fn no_operator(before: Option<&Typed>, operator: &str, after: &Typed, at: usize) -> Error {
    let left = before.map_or(String::new(), |before| format!("{} ", before.kind.name()));
    let what = format!("{left}{operator} {}", after.kind.name());
    missing_operator(&what, before.is_some(), at)
}

fn missing_operator(what: &str, binary: bool, at: usize) -> Error {
    let types = if binary { "types" } else { "type" };
    let casts = if binary { "explicit type casts" } else { "an explicit type cast" };
    let hint = format!("You might need to add {casts}.");
    Error::new("42883", format!("operator does not exist: {what}"))
        .detail(format!("No operator of that name accepts the given argument {types}."))
        .hint(hint)
        .at(at)
}

fn unclear_operator(left: &str, operator: &str, right: &str, at: usize) -> Error {
    Error::new("42725", format!("operator is not unique: {left}{operator} {right}"))
        .detail("Could not choose a best candidate operator.")
        .hint("You might need to add explicit type casts.")
        .at(at)
}

/// Whether this is an operator, and not a function
fn is_sign(name: &str) -> bool {
    name.starts_with(|first| "&|#<>^~!?@-".contains(first))
}

pub(super) fn no_function(name: &str, args: &[Typed], at: usize) -> Error {
    if let (true, [before, after]) = (is_sign(name), args) {
        return no_operator(Some(before), name, after, at);
    }
    let error = missing_call(name, &names(args), at);
    let bare = name.strip_prefix("pg_catalog.").unwrap_or(name);
    let counts =
        if name.strip_prefix("information_schema.") == Some(rows::EXPAND) { Some("1") } else { argument_counts(bare) };
    let Some(counts) = counts else {
        return if name.contains('.') {
            error
        } else if name == rows::EXPAND {
            error.detail("A function of that name exists, but it is not in the search_path.")
        } else {
            error.detail("There is no function of that name.")
        };
    };
    let fits = |count: &str| {
        count
            .trim_end_matches('+')
            .parse::<usize>()
            .is_ok_and(|n| n == args.len() || count.ends_with('+') && n < args.len())
    };
    if counts.split(',').any(fits) {
        wrong_types(error)
    } else {
        error.detail("No function of that name accepts the given number of arguments.")
    }
}

fn missing_call(name: &str, args: &str, at: usize) -> Error {
    Error::new("42883", format!("function {name}({args}) does not exist")).at(at)
}

fn wrong_types(error: Error) -> Error {
    error
        .detail("No function of that name accepts the given argument types.")
        .hint("You might need to add explicit type casts.")
}

/// An array of arrays has no type of its own.
fn no_array(kind: Type) -> Error {
    Error::new("42704", format!("could not find array type for data type {}", kind.name()))
}

fn unclear_function(name: &str, args: &[Typed], at: usize) -> Error {
    if let (true, [before, after]) = (is_sign(name), args) {
        return unclear_operator(&format!("{} ", before.kind.name()), name, after.kind.name(), at);
    }
    Error::new("42725", format!("function {name}({}) is not unique", names(args)))
        .detail("Could not choose a best candidate function.")
        .hint("You might need to add explicit type casts.")
        .at(at)
}

/// How many letters have to be changed, added or left out to make one name of the other
fn distance(one: &str, other: &str) -> usize {
    let mut least: Vec<usize> = (0..=other.chars().count()).collect();
    for (at, letter) in one.chars().enumerate() {
        let mut before = mem::replace(&mut least[0], at + 1);
        for (place, wanted) in other.chars().enumerate() {
            let changed = before + usize::from(letter != wanted);
            before = least[place + 1];
            least[place + 1] = changed.min(before + 1).min(least[place] + 1);
        }
    }
    least[least.len() - 1]
}

/// PostgreSQL's hint for a column that isn't there, if one or two are more like it than all others. No more than three
/// letters may differ, also those in the name of its table, and no more than half of its own.
fn similar(sources: &[&Source], table: Option<&Name>, name: &str) -> Option<Box<str>> {
    let (mut least, mut found) = (3, Vec::new());
    for source in sources.iter().filter(|source| !source.shown().is_empty()) {
        let before = table.map_or(0, |table| distance(&table.text, &source.name));
        for column in &source.columns {
            let own = distance(name, &column.name);
            if own > name.len() / 2 || before + own > least {
                continue;
            }
            if before + own < least {
                (least, found) = (before + own, Vec::new());
            }
            found.push(format!("\"{}.{}\"", source.shown(), column.name));
        }
    }
    let is_clear = matches!(found.len(), 1 | 2);
    let hint = || format!("Perhaps you meant to reference the column {}.", found.join(" or the column "));
    is_clear.then(|| hint().into())
}

/// The comparison that is true where this one is false
fn opposite(how: Binary) -> Binary {
    match how {
        Binary::Equal => Binary::NotEqual,
        Binary::NotEqual => Binary::Equal,
        Binary::Less => Binary::GreaterEqual,
        Binary::LessEqual => Binary::Greater,
        Binary::Greater => Binary::LessEqual,
        _ => Binary::Less,
    }
}

/// Settles the names and types in expressions over the rows of some sources.
pub struct Binder<'a, 'w> {
    pub sources: &'a [Source],
    /// How many of them stand before a comma, where the ON of a join can't see them
    pub hidden: usize,
    /// For its context, and to run subqueries
    pub(super) work: &'a mut Work<'w>,
    /// Those found so far
    pub aggregates: Vec<Aggregate>,
    pub windows: Vec<super::window::Function>,
    pub named_windows: Vec<(String, super::window::Definition)>,
    /// Which columns stand where outside of an aggregate, for the error of one that isn't grouped
    pub places: Vec<(usize, usize)>,
    /// What no aggregate can be in, as PostgreSQL's message says it. Empty where one can be.
    pub place: &'static str,
    /// The functions found so far that give rows, or the place where none can be
    pub calls: Result<rows::Calls, &'static str>,
    /// When this is worked out, which decides whether a sequence can count there
    pub phase: Phase,
    /// The name of the column of each subquery that is a value, by its place in the text
    names: Vec<(usize, String)>,
    /// A strict operator may discard this subquery after checking both operand types.
    pub(super) defer_subquery: bool,
}

/// The place inside of an aggregate
const INSIDE: &str = "aggregate functions";

/// The place inside of a function in FROM
pub const FROM: &str = "functions in FROM";

/// The place where no column can be either
pub const DEFAULTS: &str = "DEFAULT expressions";

pub const CHECKS: &str = "check constraints";

pub const ARGUMENTS: &str = "EXECUTE parameters";

/// The place of a value for a column that gets another type
pub const CASTS: &str = "transform expressions";

pub const RECURSION: &str = "a recursive query's recursive term";

impl<'a, 'w> Binder<'a, 'w> {
    pub fn new(sources: &'a [Source], work: &'a mut Work<'w>, place: &'static str) -> Binder<'a, 'w> {
        let (aggregates, places, names) = (Vec::new(), Vec::new(), Vec::new());
        let phase = if place == DEFAULTS { Phase::Writes } else { Phase::Before };
        Binder {
            windows: Vec::new(),
            named_windows: Vec::new(),
            sources,
            hidden: 0,
            defer_subquery: false,
            work,
            aggregates,
            places,
            place,
            calls: Err(place),
            phase,
            names,
        }
    }

    /// A condition as EXPLAIN shows it, which nobody needs otherwise
    pub fn shown(&self, expr: &Expr) -> String {
        if self.work.plan.borrow().is_some() { expr.to_string() } else { String::new() }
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
    pub fn settled(&mut self, it: Typed) -> Result<Typed, Error> {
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
            let message = format!("argument of {what} must be type boolean, not type {}", it.kind.name());
            return Err(Error::new("42804", message).at(it.at));
        }
        self.check_one(&it, what)?;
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

    /// The same where PostgreSQL works the operand out only once. A random one would be another one each time.
    fn same(&mut self, it: &Typed) -> Result<Typed, Error> {
        if it.exp.has(&is_random) {
            let hint = "Give it a name in a subquery in FROM, and compare that.";
            return Err(Error::unsupported("a random value that CASE or NULLIF compares").hint(hint).at(it.at));
        }
        self.copy(it)
    }

    /// Gives a type to what has none. A text is read at any length here, and a cast sees to that later.
    fn settle(&mut self, it: Typed, kind: Type) -> Result<Typed, Error> {
        if it.kind != Unknown {
            return Ok(it);
        }
        let kind = kind.plain();
        if let Type::Composite(id) = kind
            && let Exp::Const(Const(value)) = &it.exp
        {
            let value = match value {
                Value::Text(text) => self
                    .work
                    .shape(id)?
                    .parse(check_text(text)?, self.work.context.literals)
                    .map_err(|error| error.at(it.at))?,
                Value::Null => Value::Null,
                _ => return Err(Error::unsupported("a non-text composite value").at(it.at)),
            };
            return Ok(Typed { kind, exp: Exp::value(value), at: it.at });
        }
        if let Type::Enum(id) = kind
            && !matches!(it.exp, Exp::Param(_))
        {
            let value = match &it.exp {
                Exp::Const(Const(Value::Text(text))) => {
                    self.work.labels(id)?.value(check_text(text)?, self.work).map_err(|error| error.at(it.at))?
                }
                Exp::Const(Const(Value::Null)) => Value::Null,
                _ => return Err(Error::unsupported("an enum parameter").at(it.at)),
            };
            return Ok(Typed { kind, exp: Exp::value(value), at: it.at });
        }
        let exp = match it.exp {
            Exp::Const(Const(Value::Text(text))) => {
                let (text, context) = (check_text(&text)?, &mut self.work.context);
                // Every session reads a definition that is kept, and so all of them read it in the same way.
                let is_kept = matches!(self.place, DEFAULTS | CHECKS) || context.views.is_reading();
                let is_kept = is_kept && context.rewritten.is_none();
                let style = if is_kept { Style::default() } else { context.literals };
                let value = kind.parse_in(text, style).map_err(|error| error.at(it.at))?;
                if let Some(rewritten) = &mut context.rewritten
                    && !kind.parse(text).is_ok_and(|other| compare(&other, &value) == 1)
                {
                    rewritten.push((it.at, kind.print(&value).unwrap_or_default()));
                }
                Exp::value(value)
            }
            Exp::Param(number) => {
                let known = self.work.context.params[number];
                if known != Unknown && known != kind {
                    let message = format!("inconsistent types deduced for parameter ${}", number + 1);
                    let detail = format!("{} versus {}", known.name(), kind.name());
                    return Err(Error::new("42P08", message).detail(detail).at(it.at));
                }
                self.work.context.params[number] = kind;
                it.exp
            }
            other => other,
        };
        self.looked_up(Typed::new(exp, kind, it.at))
    }

    /// A value of a type such as `regclass` comes as a text, and here it gets the number that the catalog has for it.
    fn looked_up(&mut self, it: Typed) -> Result<Typed, Error> {
        let (kind, from, at) = (it.kind, it.kind.outside(), it.at);
        if from == kind {
            return Ok(it);
        }
        if let Type::Enum(id) = kind {
            let labels = self.work.labels(id)?;
            if let Exp::Const(Const(value)) = &it.exp {
                let value = match value {
                    Value::Null => Value::Null,
                    Value::Text(bytes) => labels.value(check_text(bytes)?, self.work)?,
                    _ => return Err(Error::unsupported("an enum parameter without a label")),
                };
                return Ok(Typed::new(Exp::value(value), kind, at));
            }
        }
        self.recast(Typed { kind: from, ..it }, kind, true).map_err(|error| error.at(at))
    }

    /// A cast that is known to be possible. One that asks the catalog is done at once if it can be.
    fn recast(&mut self, it: Typed, kind: Type, asked: bool) -> Result<Typed, Error> {
        let (is_known, at) = (matches!(it.exp, Exp::Const(_)), it.at);
        if !kind.each().is_reg() || it.kind == kind {
            return Ok(it.cast(kind, asked));
        }
        if is_known && kind.each() == Regclass && self.work.context.views.is_making() {
            // After a RENAME it would be the number of nothing.
            return Err(Error::unsupported("the regclass of a table in a view").at(at));
        }
        self.work.list();
        let it = it.cast(kind, asked);
        let exp = if is_known { Exp::value(it.exp.eval(&[], self.work)?) } else { it.exp };
        Ok(Typed { exp, ..it })
    }

    pub fn convert(&mut self, it: Typed, kind: Type) -> Result<Typed, Error> {
        self.work.context.converts |= it.kind != kind && !matches!((it.kind, kind), (Int2 | Int4, Int4 | Int8));
        let it = self.settle(it, kind)?;
        self.recast(it, kind, false)
    }

    /// A value on its way into a column. `what` is "expression", or "default expression" for its definition.
    pub fn assign(&mut self, it: Typed, column: &str, kind: Type, what: &str) -> Result<Exp, Error> {
        if it.kind != Unknown && !can_store(it.kind, kind) {
            let types =
                format!("{} but {what} is of type {}", self.work.type_label(kind), self.work.type_label(it.kind));
            let error = Error::new("42804", format!("column \"{column}\" is of type {types}"))
                .hint("You will need to rewrite or cast the expression.");
            return Err(if what == "expression" { error.at(it.at) } else { error });
        }
        let mut exp = self.convert(it, kind)?.exp;
        plain(&mut exp);
        Ok(exp)
    }

    /// What EXECUTE has for the parameter with this number, which is of this type
    pub fn argument(&mut self, expr: &Expr, number: usize, kind: Type) -> Result<Exp, Error> {
        let it = self.expr(expr)?;
        if it.kind != Unknown && !can_store(it.kind, kind) {
            let types = format!("{} cannot be coerced to the expected type {}", it.kind.name(), kind.name());
            let error = Error::new("42804", format!("parameter ${number} of type {types}"));
            return Err(error.hint("You will need to rewrite or cast the expression.").at(it.at));
        }
        // A name is looked up once the statement runs, as if a client had sent it.
        Ok(self.convert(it, kind.outside())?.exp)
    }

    /// The number in LIMIT or OFFSET, which `what` names. It can't depend on a row.
    pub fn count(&mut self, expr: &Expr, what: &str) -> Result<Exp, Error> {
        let it = self.expr(expr)?;
        if it.kind != Unknown && !can_store(it.kind, Int8) {
            let message = format!("argument of {what} must be type bigint, not type {}", it.kind.name());
            return Err(Error::new("42804", message).at(it.at));
        }
        if let Some((_, inside)) = it.exp.needs(&[]) {
            let at = inside.or(self.places.last().map(|(_, at)| *at)).unwrap_or(it.at);
            return Err(Error::new("42P10", format!("argument of {what} must not contain variables")).at(at));
        }
        Ok(self.convert(it, Int8)?.exp)
    }

    /// Every expression, with whatever type it has by itself
    pub fn expr(&mut self, expr: &Expr) -> Result<Typed, Error> {
        Ok(Typed { at: start(expr), ..self.typed(expr)? })
    }

    /// The values for some columns, or `None` for DEFAULT. As in PostgreSQL, all of them are read before the first one
    /// gets the type of its column. So a parameter for columns of two types is an error, and no value is rounded.
    pub fn all<'e>(
        &mut self,
        exprs: impl Iterator<Item = (Option<&'e Expr>, Option<Type>)>,
    ) -> Result<Vec<Option<Typed>>, Error> {
        exprs
            .map(|(expr, target)| {
                expr.map(|expr| {
                    if let (Node::Row(_), Some(Type::Composite(id))) = (&expr.node, target) {
                        self.composite(expr, id, expr.at, false)
                    } else {
                        self.expr(expr)
                    }
                })
                .transpose()
            })
            .collect()
    }

    fn typed(&mut self, expr: &Expr) -> Result<Typed, Error> {
        let at = expr.at;
        match &expr.node {
            Node::Null => Ok(Typed::new(Exp::value(Value::Null), Unknown, at)),
            Node::Bool(yes) => Ok(Typed::new(Exp::value(Value::Flag(*yes)), Bool, at)),
            Node::Int(number) => {
                let kind = if i32::try_from(*number).is_ok() { Int4 } else { Int8 };
                Ok(Typed::new(Exp::value(Value::Int(*number)), kind, at))
            }
            Node::Decimal(text) => {
                Ok(Typed::new(Exp::value(NUMERIC.parse(text).map_err(|error| error.at(at))?), NUMERIC, at))
            }
            Node::Bits(text) => {
                let kind = Bit(None);
                let value = kind.parse(text).map_err(|error| error.at(at))?;
                Ok(Typed::new(Exp::value(value), kind, at))
            }
            Node::Text(text) => Ok(Typed::new(Exp::value(Value::Text(text.clone().into())), Unknown, at)),
            Node::Param(number) => self.param(*number, at),
            Node::Column(table, name) => self.column(table.as_deref(), name),
            Node::Prefix(math, inner) => self.prefix(*math, inner, at, false),
            Node::QualifiedPrefix(math, inner) => self.prefix(*math, inner, at, true),
            Node::Binary(how, left, right) if !matches!(how, Binary::And | Binary::Or) => {
                self.binary_expr(*how, left, right, at)
            }
            Node::Query(select) => self.one_value(select, at),
            Node::Array(items) => self.array(items, None, at),
            Node::ArrayQuery(select) => self.all_values(select, at),
            Node::At(array, all) => self.part(array, all, at),
            Node::Case(operand, arms, otherwise) => {
                self.without_rows("CASE", |binder| binder.case(operand.as_deref(), arms, otherwise.as_deref(), at))
            }
            Node::Row(_) => Err(Error::unsupported("a row without a composite type").at(at)),
            Node::NamedCast(inner, name) => {
                if let Some((id, row)) = self.work.type_entry(name)?
                    && super::catalog::text_at(&row, 0) == "composite"
                {
                    if matches!(self.place, DEFAULTS | CHECKS) || self.work.context.views.is_making() {
                        return Err(Error::unsupported("a composite type in a stored expression").at(at));
                    }
                    if id > 1_000_000_000 {
                        return Err(Error::unsupported("more composite type identifiers"));
                    }
                    return self.composite(inner, id as u32, at, true);
                }
                if let Some((_, resolved, domain)) = self.work.domain(name)? {
                    if matches!(self.place, DEFAULTS | CHECKS) || self.work.context.views.is_making() {
                        return Err(Error::unsupported("a domain cast in a stored expression").at(at));
                    }
                    let rule = domain.compile(&resolved, self.work)?;
                    let arg = self.cast(inner, domain.base, at)?;
                    let exp = Exp::Domain(std::rc::Rc::new(rule), Box::new(arg.exp));
                    return Ok(Typed::new(exp, domain.base, at));
                }
                let kind = self.work.enum_type(name)?;
                if matches!(self.place, DEFAULTS | CHECKS) || self.work.context.views.is_making() {
                    return Err(Error::unsupported("an enum in a stored expression").at(at));
                }
                let arg = self.expr(inner)?;
                self.cast_to(arg, kind, at)
            }
            Node::Cast(inner, kind) => self.cast(inner, *kind, at),
            Node::Collate(inner, _) => self.collate(inner, at),
            Node::Call(call) => self.single(call, at),
            Node::Field(inner, name) => self.field(inner, name),
            _ => self.test(expr),
        }
    }

    /// The rest of them, which are true or false. One function for all would take a lot of the stack for each level.
    fn test(&mut self, expr: &Expr) -> Result<Typed, Error> {
        let at = expr.at;
        let truth = |exp| Ok(Typed::new(exp, Bool, at));
        // The word NOT belongs to some operations, and always turns their answer round.
        let unless = |not: bool, exp| truth(if not { Exp::Call(Op::Not, vec![exp]) } else { exp });
        match &expr.node {
            Node::Not(inner) => unless(true, self.condition(inner, "NOT")?),
            Node::Binary(how @ (Binary::And | Binary::Or), left, right) => {
                let (op, what) = if *how == Binary::And { (Op::And, "AND") } else { (Op::Or, "OR") };
                let args = vec![self.condition(left, what)?, self.condition(right, what)?];
                truth(Exp::Call(op, args))
            }
            Node::IsNull(inner, not) => {
                let inner = self.expr(inner)?;
                if matches!(inner.kind, Type::Composite(_)) {
                    return truth(Exp::Call(Op::RowNull(*not), vec![inner.exp]));
                }
                check_row(inner.kind).map_err(|error| error.at(inner.at))?;
                unless(*not, Exp::Call(Op::IsNull, vec![self.any(inner)?.exp]))
            }
            Node::IsBool(inner, None, not) => {
                let what = if *not { "IS NOT UNKNOWN" } else { "IS UNKNOWN" };
                unless(*not, Exp::Call(Op::IsNull, vec![self.condition(inner, what)?]))
            }
            Node::IsBool(inner, Some(wanted), not) => {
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
                unless(*not, self.one_of(args, if *not { "<>" } else { "=" }, at)?)
            }
            Node::InQuery(left, select, not) => unless(*not, self.any_query(Binary::Equal, "=", left, select, at)?),
            Node::Any(how, left, all, is_all) => {
                // It is true of all if the opposite isn't true of any.
                let (asked, sign) = (if *is_all { opposite(*how) } else { *how }, how.written().0);
                let any = match &all.node {
                    Node::Query(select) => self.any_query(asked, sign, left, select, at)?,
                    _ => self.any_entry(asked, sign, left, all, at)?,
                };
                unless(*is_all, any)
            }
            Node::Exists(select) => {
                let (query, args) = self.subquery(select, at)?;
                truth(self.work.subquery(query.without_items(), args, Asks::Exists, select, false))
            }
            Node::Between(inner, low, high, not) => truth(self.between([inner, low, high], *not, at)?),
            _ => unreachable!(),
        }
    }

    fn between(&mut self, parts: [&Expr; 3], not: bool, at: usize) -> Result<Exp, Error> {
        let [inner, low, high] = parts;
        let (mut inner, low) = (self.expr(inner)?, self.expr(low)?);
        let (op, first, second) = match not {
            false => (Op::And, Binary::GreaterEqual, Binary::LessEqual),
            true => (Op::Or, Binary::Less, Binary::Greater),
        };
        let copy = self.copy(&inner)?;
        let first = self.binary(first, copy, low, at)?;
        // The first bound can have given a parameter its type, for this value or for the second bound.
        if let Exp::Param(number) = inner.exp {
            inner.kind = self.work.context.params[number];
        }
        let high = self.expr(high)?;
        let second = self.binary(second, inner, high, at)?;
        Ok(Exp::Call(op, vec![first.exp, second.exp]))
    }

    /// It changes nothing about a text, and nothing else can have it.
    fn collate(&mut self, inner: &Expr, at: usize) -> Result<Typed, Error> {
        let it = self.expr(inner)?;
        if it.kind != Unknown && !it.kind.each().is_text() {
            let message = format!("collations are not supported by type {}", it.kind.name());
            return Err(Error::new("42804", message).at(at));
        }
        self.settled(it)
    }

    /// Settles the names of a subquery, and says what it gets from the rows here.
    fn subquery(&mut self, select: &Select, at: usize) -> Result<(Query, Args), Error> {
        if let ARGUMENTS | CHECKS | DEFAULTS | CASTS = self.place {
            let place = self.place.trim_end_matches('s');
            return Err(Error::new("0A000", format!("cannot use subquery in {place}")).at(at));
        }
        let scope = Scope { sources: self.sources[self.hidden..].to_vec(), place: self.place, ..Scope::default() };
        let read = |work: &mut Work| work.within(Some("within a subquery"), |work| select::bind(work, select, false));
        let ((query, _), scope) = self.work.scoped(scope, read)?;
        Ok((query, scope.args))
    }

    /// `ARRAY(SELECT ..)`
    fn all_values(&mut self, select: &Select, at: usize) -> Result<Typed, Error> {
        let (query, args) = self.subquery(select, at)?;
        let kind = only_column(&query, at)?.kind;
        Ok(Typed::new(
            self.work.subquery(query, args, Asks::Array(kind), select, self.defer_subquery),
            kind.array(),
            at,
        ))
    }

    fn one_value(&mut self, select: &Select, at: usize) -> Result<Typed, Error> {
        let (query, args) = self.subquery(select, at)?;
        let Column { kind, name, .. } = only_column(&query, at)?;
        self.names.push((at, name));
        Ok(Typed::new(self.work.subquery(query, args, Asks::Value, select, self.defer_subquery), kind, at))
    }

    /// `left = ANY (SELECT ...)`, which is the same as IN, or another comparison. `sign` is for the error if the types
    /// don't fit.
    fn any_query(&mut self, how: Binary, sign: &str, left: &Expr, select: &Select, at: usize) -> Result<Exp, Error> {
        let (query, args) = self.subquery(select, at)?;
        let left = self.expr(left)?;
        let kind = match query.columns[..] {
            [Column { kind, .. }] => kind,
            [] => return Err(Error::new("42601", "subquery has too few columns").at(at)),
            _ => return Err(Error::new("42601", "subquery has too many columns").at(at)),
        };
        let mut both = self.alike(vec![left, Typed::new(Exp::Column(0), kind, at)], sign, at)?.0;
        let own = both.pop().expect("there are as many as before");
        both.push(self.work.subquery(query, args, Asks::Set(own), select, false));
        Ok(Exp::Call(any(how), both))
    }

    /// `left = ANY (array)`, or another comparison with each entry. An array that is known by now is a list as behind IN.
    fn any_entry(&mut self, how: Binary, sign: &str, left: &Expr, array: &Expr, at: usize) -> Result<Exp, Error> {
        let (left, array) = (self.expr(left)?, self.expr(array)?);
        if array.kind != Unknown && array.kind.element().is_none() {
            return Err(Error::new("42809", "op ANY/ALL (array) requires array on right side").at(at));
        }
        let both = [left, Typed::new(Exp::Column(0), array.kind.each(), at)];
        let kind = common_type(&both, sign, at, self.work)?;
        if matches!(kind, Type::Composite(_)) {
            return Err(Error::unsupported("comparing elements of a composite array").at(at));
        }
        if kind.element().is_some() {
            return Err(no_array(kind).at(at));
        }
        let [left, _] = both;
        let (left, array) = (self.comparable(left, kind)?, self.comparable(array, kind.array())?);
        Ok(match array {
            Exp::Const(Const(Value::Null)) => array,
            Exp::Const(Const(array)) => {
                Exp::Call(any(how), vec![left, Exp::Set(Arc::new(Set::new(Array::of(&array).entries)))])
            }
            _ => Exp::Call(Op::Entry(how), vec![left, array]),
        })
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
        let it = Typed::new(exp, params[number - 1], at);
        self.looked_up(it)
    }

    fn column(&mut self, table: Option<&Name>, name: &Name) -> Result<Typed, Error> {
        let at = table.unwrap_or(name).at;
        if self.place == DEFAULTS {
            return Err(Error::new("0A000", "cannot use column reference in DEFAULT expression").at(at));
        }
        if let Some((exp, kind)) = find(&self.sources[self.hidden..], table, name, at)? {
            if let Exp::Column(place) = exp {
                self.places.push((place, at));
            }
            return Ok(Typed::new(exp, kind, at));
        }
        // The nearest query around it that has such a column counts, or the nearest one that has the table.
        let has_table = |sources: &[Source]| table.is_some_and(|table| sources.iter().any(|it| it.is(table)));
        let mut is_there = has_table(&self.sources[self.hidden..]);
        let around = &mut self.work.context.around;
        let mut level = around.len();
        while level > 0 && !is_there {
            level -= 1;
            if let Some((exp, kind)) = find(&around[level].sources, table, name, at)? {
                if level < self.work.context.outside {
                    return Err(Error::unsupported("a WITH query that uses a column of the query around it").at(at));
                }
                return Ok(Typed::new(from_outside(&mut around[level..], exp, at), kind, at));
            }
            is_there = has_table(&around[level].sources);
        }
        match self.value_of(name).filter(|_| table.is_none()) {
            Some(column) => self.column(Some(name), &column),
            None => Err(self.no_column(table, name).at(at)),
        }
    }

    /// The one column of a function in FROM that has this name, if it gives one value for each row
    fn value_of(&self, name: &Name) -> Option<Name> {
        let around = self.work.context.around.iter().rev().flat_map(|scope| &scope.sources);
        let source = self.sources[self.hidden..].iter().chain(around).find(|source| source.is(name))?;
        let column = source.columns.first().filter(|_| source.is_value)?;
        Some(Name::new(&column.name[..], name.at))
    }

    /// Whether a query around it has a table with this name
    pub fn is_around(&self, name: &Name) -> bool {
        self.work.context.around.iter().any(|scope| scope.sources.iter().any(|source| source.is(name)))
    }

    pub fn no_column(&self, table: Option<&Name>, name: &Name) -> Error {
        let (hidden, own) = self.sources.split_at(self.hidden);
        let around = || self.work.context.around.iter().rev();
        let seen: Vec<&Source> = own.iter().chain(around().flat_map(|scope| &scope.sources)).collect();
        let hidden: Vec<&Source> = hidden.iter().chain(around().flat_map(|scope| &scope.barred)).collect();
        let all: Vec<&Source> = hidden.iter().chain(&seen).copied().collect();
        // Those behind the first ones stand before a query in FROM.
        let hinted = |error: Error, place: usize, what: &str| match place {
            _ if (self.hidden..hidden.len()).contains(&place) => {
                error.hint(format!("To reference that {what}, you must mark this subquery with LATERAL."))
            }
            _ => error,
        };
        let has = |name: &Name| seen.iter().any(|source| source.is(name));
        let elsewhere = "but it cannot be referenced from this part of the query.";
        let first = table.unwrap_or(name);
        let mut places = self.work.context.around.iter().map(|scope| scope.place).chain([self.place]);
        if places.any(|place| place == "RETURNING") && matches!(&first.text[..], "old" | "new") && !has(first) {
            return Error::unsupported(format!("{} in RETURNING", first.text));
        }
        let has_table = if table.is_some() { has(first) } else { !seen.is_empty() };
        if has_table && is_system(&name.text) {
            return Error::unsupported(format!("the system column {}", name.text));
        }
        let Some(table) = table else {
            // PostgreSQL gives the whole row for the name of a table.
            if has(name) {
                return Error::unsupported("a row as a value");
            }
            let error = Error::new("42703", format!("column \"{}\" does not exist", name.text));
            let is_there = |source: &&Source| source.columns.iter().any(|column| column.name == name.text);
            let Some(place) = hidden.iter().position(is_there) else {
                return Error { hint: similar(&all, None, &name.text), ..error };
            };
            let what = format!("column named \"{}\" in table \"{}\"", name.text, hidden[place].shown());
            return hinted(error.detail(format!("There is a {what}, {elsewhere}")), place, "column");
        };
        if has(table) {
            let error = Error::new("42703", format!("column {}.{} does not exist", table.text, name.text));
            return Error { hint: similar(&all, Some(table), &name.text), ..error };
        }
        let is_own = table.schema.is_none() || table.is_in("public");
        let is_it =
            |source: &&Source| source.name == table.text || is_own && source.hidden.as_ref() == Some(&table.text);
        let Some(place) = all.iter().position(is_it) else {
            return Error::new("42P01", format!("missing FROM-clause entry for table \"{}\"", table.text));
        };
        let (error, name) = ("invalid reference to FROM-clause entry for table", all[place].shown());
        let error = Error::new("42P01", format!("{error} \"{}\"", table.text));
        if place < hidden.len() || all[place].name.is_empty() || all[place].name == table.text {
            hinted(error.detail(format!("There is an entry for table \"{name}\", {elsewhere}")), place, "table")
        } else {
            error.hint(format!("Perhaps you meant to reference the table alias \"{name}\"."))
        }
    }

    fn prefix(&mut self, math: Math, inner: &Expr, at: usize, qualified: bool) -> Result<Typed, Error> {
        let inner = self.expr(inner)?;
        let kind = if inner.kind.plain() == TIME { Interval } else { inner.kind.plain() };
        let sign = || {
            let sign = math.prefix_sign();
            if qualified { format!("pg_catalog.{sign}") } else { sign.to_string() }
        };
        if matches!(math, Math::Sqrt | Math::Cbrt) || math == Math::Abs && kind == Unknown {
            if kind != Unknown && !widens(kind, Float8) {
                return Err(no_operator(None, &sign(), &inner, at));
            }
            let value = self.convert(inner, Float8)?.exp;
            return Ok(Typed::call(Op::Math(math, Float8), vec![value], Float8, at));
        }
        let is_there = match math {
            Math::Abs => kind.is_number(),
            Math::Not if kind.is_bits() => {
                let bits = Bit(None);
                return Ok(Typed::call(Op::Math(math, bits), vec![inner.cast(bits, false).exp], bits, at));
            }
            Math::Not => INTEGERS.contains(&kind),
            _ => kind.is_number() || kind == Interval,
        };
        if inner.kind == Unknown {
            return Err(unclear_operator("", &sign(), "unknown", at));
        }
        if !is_there {
            return Err(no_operator(None, &sign(), &inner, at));
        }
        Ok(Typed::call(Op::Math(math, kind), vec![inner.cast(kind, false).exp], kind, at))
    }

    /// Values that are compared with each other, all as one type
    fn alike(&mut self, args: Vec<Typed>, operator: &str, at: usize) -> Result<(Vec<Exp>, Type), Error> {
        let kind = common_type(&args, operator, at, self.work)?;
        let exps = args.into_iter().map(|arg| self.comparable(arg, kind));
        Ok((exps.collect::<Result<_, Error>>()?, kind))
    }

    /// What a value is compared by, or each entry of an array, if this is the type that it has in common with others
    fn comparable(&mut self, it: Typed, kind: Type) -> Result<Exp, Error> {
        match each(it.kind, kind) {
            // Different named records with compatible fields share the same comparison key.
            (Type::Composite(_), Type::Composite(_)) => Ok(Exp::Call(Op::Bare(it.kind), vec![it.exp]).known()),
            // What a numeric with a scale or a char(n) is kept as is all that counts here, and so an index on it is of use.
            (Numeric(Some(_)), NUMERIC) | (Char(Some(_)), Char(None)) => Ok(it.exp),
            _ if kind.needs_key() => Ok(Exp::Call(Op::Bare(kind), vec![self.convert(it, kind)?.exp]).known()),
            // PostgreSQL needs no cast here, so a date that is too late for one still has its place.
            (Date, TIMESTAMP | TIMESTAMPTZ) => Ok(Exp::Call(Op::Moment(kind), vec![it.exp]).known()),
            _ => Ok(self.convert(it, kind)?.exp),
        }
    }

    /// `x IN (a, b)`. As in PostgreSQL, two or more values without a column get one type and come first, and each of the
    /// others is compared on its own. So if n is 2, `'01' IN (n, '1')` is false, since what has no type is a text there.
    fn one_of(&mut self, mut args: Vec<Typed>, operator: &str, at: usize) -> Result<Exp, Error> {
        let mut first = args.remove(0);
        // A function in FROM gets the columns on its left from outside, though they are of the same query.
        let beside = if self.place == FROM { self.work.context.around.last() } else { None };
        let is_column = |part: &Exp| match part {
            Exp::Outer(at) => beside.is_some_and(|scope| !matches!(scope.args[*at].0, Exp::Outer(_))),
            _ => matches!(part, Exp::Column(_)),
        };
        let is_in_it = |part: &Exp| match part {
            Exp::Window(_) => true,
            Exp::Aggregate(place) => self.aggregates[*place].args.iter().any(|arg| arg.has(&is_column)),
            _ => is_column(part),
        };
        let has_column = |arg: &Typed| arg.exp.has(&is_in_it);
        let values: Vec<_> = iter::once(&first).chain(args.iter().filter(|arg| !has_column(arg))).collect();
        // PostgreSQL makes an array of the values, and it has none of arrays.
        let is_array = |kind: &Type| values.len() > 2 && kind.element().is_none();
        let mut tests = vec![];
        if let Some(kind) = same_kind(values.iter().copied(), "IN").ok().filter(is_array) {
            let (columns, values): (Vec<_>, Vec<_>) = args.into_iter().partition(has_column);
            let mut group = vec![self.copy(&first)?];
            for value in values {
                group.push(self.convert(value, kind)?);
            }
            tests.push(one_of(self.alike(group, operator, at)?.0));
            // A parameter goes on with the type that it has got here.
            if let Exp::Param(number) = first.exp {
                first.kind = self.work.context.params[number];
            }
            args = columns;
        }
        for arg in args {
            let pair = vec![self.copy(&first)?, arg];
            tests.push(one_of(self.alike(pair, operator, at)?.0));
        }
        Ok(if tests.len() == 1 { tests.remove(0) } else { Exp::Call(Op::Or, tests) })
    }

    fn convert_all(&mut self, args: impl IntoIterator<Item = Typed>, kind: Type) -> Result<Vec<Exp>, Error> {
        args.into_iter().map(|arg| Ok(self.convert(arg, kind)?.exp)).collect()
    }

    /// A literal NULL can decide a strict operation before a scalar subquery or a sequence runs.
    /// Bind both sides first so a bad name, a wrong type or a missing grant still fails.
    fn binary_expr(&mut self, how: Binary, left: &Expr, right: &Expr, at: usize) -> Result<Typed, Error> {
        let i = if may_be_null(right) {
            1
        } else if may_be_null(left) {
            0
        } else {
            let (a, b) = (self.expr(left)?, self.expr(right)?);
            return self.binary(how, a, b, at);
        };
        let saved = self.defer_subquery;
        self.defer_subquery = true;
        let args = self.expr(left).and_then(|a| self.expr(right).map(|b| (a, b)));
        self.defer_subquery = saved;
        let (a, b) = args?;
        let mut result = self.binary(how, a, b, at)?;
        if let Exp::Call(Op::Compare(_) | Op::Math(..), args) = &result.exp
            && args.len() == 2
            && can_wait(&args[1 - i])
            && !args[i].has(&|part| {
                !matches!(part, Exp::Const(_) | Exp::Call(Op::Compare(_) | Op::Math(..) | Op::Case | Op::Bare(_), _))
            })
            && matches!(args[i].eval(&[], self.work), Ok(Value::Null))
        {
            result.exp = Exp::value(Value::Null);
        }
        Ok(result)
    }

    pub fn binary(&mut self, how: Binary, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let sign = how.written().0;
        if matches!(sign, "@>" | "<@" | "&&" | "-|-" | "+" | "-" | "*")
            && (left.kind.bound().is_some() || right.kind.bound().is_some())
        {
            return self.range_operator(how, left, right, at);
        }
        match how {
            Binary::Adjacent => Err(no_operator(Some(&left), sign, &right, at)),
            Binary::Concat => self.join(left, right, at),
            Binary::Like(not, _) | Binary::Match(not, _) | Binary::Similar(not) => {
                let any_case = matches!(how, Binary::Like(_, true) | Binary::Match(_, true));
                // The blanks at the end of a char(n) count here, but not those of a pattern.
                let mut ways = [Text, Char(None)].map(|kind| (vec![kind, Text], Bool, Op::Like(any_case))).to_vec();
                if how == Binary::Like(not, false) {
                    ways.push((vec![Bytea; 2], Bool, Op::Bytes(&Op::Like(false))));
                }
                let (args, (.., op)) = self.choose(ways, sign, vec![left, right], at)?;
                let op = match how {
                    Binary::Match(..) => Op::Pattern(Pattern::Match(any_case)),
                    Binary::Similar(_) => Op::Pattern(Pattern::Similar),
                    _ => op,
                };
                let exp = Exp::Call(op, args);
                Ok(Typed::new(if not { Exp::Call(Op::Not, vec![exp]) } else { exp }, Bool, at))
            }
            Binary::Contains | Binary::Within | Binary::Overlaps => self.contains(how, left, right, at),
            Binary::Json(act) => self.on_json(act, sign, left, right, at),
            Binary::Math(Math::Minus) if left.kind == Type::Jsonb => {
                self.on_json(json::Act::Remove, sign, left, right, at)
            }
            Binary::Math(math) if sign != "-" && is_sign(sign) => self.bits(math, sign, left, right, at),
            Binary::Math(math) => self.math(math, sign, left, right, at),
            _ => Ok(Typed::call(Op::Compare(how), self.alike(vec![left, right], sign, at)?.0, Bool, at)),
        }
    }

    fn range_operator(&mut self, how: Binary, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let sign = how.written().0;
        let kind = if left.kind.bound().is_some() { left.kind } else { right.kind };
        if kind == Type::Int4MultiRange {
            return Err(Error::unsupported("multirange operators").at(at));
        }
        let bound = kind.bound().expect("range");
        let element = match how {
            Binary::Contains => right.kind.plain() == bound,
            Binary::Within => left.kind.plain() == bound,
            _ => false,
        };
        let (a, b) = if element && how == Binary::Within {
            (bound, kind)
        } else if element {
            (kind, bound)
        } else {
            (kind, kind)
        };
        if ![a, Unknown].contains(&left.kind.plain()) || ![b, Unknown].contains(&right.kind.plain()) {
            return Err(no_operator(Some(&left), sign, &right, at));
        }
        let mut args = vec![self.convert(left, a)?.exp, self.convert(right, b)?.exp];
        if how == Binary::Within {
            args.reverse();
        }
        let action = match sign {
            "@>" | "<@" if element => RangeAction::Member,
            "@>" | "<@" => RangeAction::Contains,
            "&&" => RangeAction::Overlaps,
            "-|-" => RangeAction::Adjacent,
            "+" => RangeAction::Union,
            "-" => RangeAction::Difference,
            _ => RangeAction::Intersection,
        };
        let result = if matches!(how, Binary::Math(_)) { kind } else { Bool };
        Ok(Typed::call(Op::Range(action, kind), args, result, at))
    }

    /// `^`, and what goes by the bits of integers. PostgreSQL looks for such an operator as it does for a function.
    fn bits(&mut self, math: Math, sign: &str, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let is_shift = matches!(math, Math::Left | Math::Right);
        let kinds = match (left.kind, right.kind) {
            _ if math == Math::Power => BROKEN,
            // An operator is first tried with one type on both sides.
            (Unknown, Int4) if is_shift => &[Int4],
            (a, b) if a.is_bits() || !is_shift && b.is_bits() => &[Bit(None)],
            _ => INTEGERS,
        };
        let ways = kinds.iter().map(|kind| {
            let count = if is_shift { Int4 } else { *kind };
            (vec![*kind, count], *kind, Op::Math(math, *kind))
        });
        let (args, (_, kind, op)) = self.choose(ways.collect(), sign, vec![left, right], at)?;
        Ok(Typed::call(op, args, kind, at))
    }

    /// `||` takes any type on one side if there is a text on the other.
    fn join(&mut self, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        if let (Type::Array(_), _) | (_, Type::Array(_)) = (left.kind, right.kind) {
            let is_entry = |it: &Typed| it.kind != Unknown && it.kind.element().is_none();
            let name = match (is_entry(&left), is_entry(&right)) {
                (true, _) => "array_prepend",
                (_, true) => "array_append",
                _ => "array_cat",
            };
            return self.on_arrays(name, "||", vec![left, right], at);
        }
        let is_open = |it: &Typed| it.kind == Unknown || it.kind.is_text();
        let kind = match (left.kind, right.kind) {
            // PostgreSQL has no `||` for this one, and two others that would do.
            (Letter, _) | (_, Letter) if is_open(&left) && is_open(&right) => {
                return Err(unclear_operator(&format!("{} ", left.kind.name()), "||", right.kind.name(), at));
            }
            (Type::Jsonb, Type::Jsonb | Unknown) | (Unknown, Type::Jsonb) => {
                let both = self.convert_all([left, right], Type::Jsonb)?;
                return Ok(Typed::call(Op::Json(json::Act::Join, Type::Jsonb), both, Type::Jsonb, at));
            }
            (a, b) if a.is_bits() && (b.is_bits() || b == Unknown) || a == Unknown && b.is_bits() => Varbit(None),
            (Bytea, Bytea | Unknown) | (Unknown, Bytea) => Bytea,
            _ if is_open(&left) || is_open(&right) => Text,
            _ => return Err(no_operator(Some(&left), "||", &right, at)),
        };
        Ok(Typed::call(Op::Join, self.convert_all([left, right], kind)?, kind, at))
    }

    /// An operator that only JSON has. PostgreSQL looks for it as it does for a function.
    fn on_json(&mut self, act: json::Act, sign: &str, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        use json::Act::{Follow, Get, Has, HasSome, Remove, RemoveAt, RemoveSome};
        let ways = [Type::Json, Type::Jsonb].into_iter().flat_map(|kind| {
            let gives = |as_text| if as_text { Text } else { kind };
            let ways = match act {
                Get(as_text) => vec![(Text, act, gives(as_text)), (Int4, act, gives(as_text))],
                Follow(as_text) => vec![(Text.array(), act, gives(as_text))],
                _ if kind == Type::Json => Vec::new(),
                json::Act::Path(_) => vec![(Type::Jsonpath, act, Bool)],
                Has => vec![(Text, act, Bool)],
                HasSome(_) => vec![(Text.array(), act, Bool)],
                RemoveAt => vec![(Text.array(), act, kind)],
                _ => vec![(Text, Remove, kind), (Int4, Remove, kind), (Text.array(), RemoveSome, kind)],
            };
            ways.into_iter().map(move |(other, act, gives)| (vec![kind, other], gives, Op::Json(act, kind)))
        });
        let (args, (_, kind, op)) = self.choose(ways.collect(), sign, vec![left, right], at)?;
        Ok(Typed::call(op, args, kind, at))
    }

    /// `@>`, `<@` or `&&`, between two arrays of one type, or the first two between two values of type `jsonb`
    fn contains(&mut self, how: Binary, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let sign = how.written().0;
        let kind = match (left.kind.plain(), right.kind.plain()) {
            (Unknown, Unknown) => return Err(unclear_operator("unknown ", sign, "unknown", at)),
            (Type::Jsonb, Type::Jsonb | Unknown) | (Unknown, Type::Jsonb) if how != Binary::Overlaps => Type::Jsonb,
            (kind, other) | (other, kind) if kind.element().is_some() && [kind, Unknown].contains(&other) => kind,
            // A range and a multirange can both contain a single value.
            (a, b) if (how == Binary::Contains && a == Unknown) || (how == Binary::Within && b == Unknown) => {
                return Err(unclear_function(sign, &[left, right], at));
            }
            _ => return Err(no_operator(Some(&left), sign, &right, at)),
        };
        let (left, right) = if how == Binary::Within { (right, left) } else { (left, right) };
        if kind == Type::Jsonb {
            let both = self.convert_all([left, right], kind)?;
            return Ok(Typed::call(Op::Json(json::Act::Contains, kind), both, Bool, at));
        }
        check_row(kind)?;
        check_compared(kind.each(), EQUALITY, self.work)?;
        let both = vec![self.comparable(left, kind)?, self.comparable(right, kind)?];
        let act = if how == Binary::Overlaps { Act::Overlaps } else { Act::Contains };
        Ok(Typed::act(act, kind.each(), both, Bool, at))
    }

    fn math(&mut self, math: Math, sign: &str, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        if [left.kind, right.kind].iter().any(|kind| kind.is_time() || [TIME, TIMETZ, Interval].contains(&kind.plain()))
        {
            return self.on_times(math, sign, left, right, at);
        }
        let missing = || no_operator(Some(&left), sign, &right, at);
        // What has no type takes the other's.
        let kind = match (left.kind, right.kind) {
            (Unknown, Unknown) => return Err(unclear_operator("unknown ", sign, "unknown", at)),
            (Unknown, kind) | (kind, Unknown) => kind,
            // PostgreSQL has this for a numeric, and not for a float.
            (one, other) if math == Math::Modulo && (one.is_float() || other.is_float()) => return Err(missing()),
            (one, other) => common(one, other).ok_or_else(missing)?,
        };
        if !kind.is_number() || math == Math::Modulo && kind.is_float() {
            return Err(missing());
        }
        let kind = kind.plain();
        Ok(Typed::call(Op::Math(math, kind), self.convert_all([left, right], kind)?, kind, at))
    }

    /// An operator with a time or an interval on one side. PostgreSQL takes what has no type for the same as the other
    /// side, if there is such an operator, and otherwise the one operator that fits best.
    fn on_times(&mut self, math: Math, sign: &str, left: Typed, right: Typed, at: usize) -> Result<Typed, Error> {
        let is_there = |kind| ON_TIMES.iter().any(|way| (way.0, way.1, way.2) == (kind, math, kind));
        let (one, other) = match (left.kind.plain(), right.kind.plain()) {
            (Unknown, kind) | (kind, Unknown) if is_there(kind) => (kind, kind),
            kinds => kinds,
        };
        let fits = |kind, wanted| kind == Unknown || widens(kind, wanted);
        let exact = |way: &&(Type, Math, Type, Type)| u8::from(way.0 == one) + u8::from(way.2 == other);
        let ways = ON_TIMES.iter().filter(|way| way.1 == math && fits(one, way.0) && fits(other, way.2));
        let best = ways.clone().map(|way| exact(&way)).max();
        let mut ways: Vec<_> = ways.filter(|way| Some(exact(way)) == best).collect();
        // If more than one does, it is the one that would take the type of the other side for both.
        let known = if one == Unknown { other } else { one };
        let alike: Vec<_> = ways.iter().copied().filter(|way| fits(known, way.0) && fits(known, way.2)).collect();
        if [one, other].contains(&Unknown) && alike.len() == 1 {
            ways = alike;
        }
        let [(one, _, other, kind)] = ways[..] else {
            return Err(match ways[..] {
                [] => no_operator(Some(&left), sign, &right, at),
                _ => unclear_operator(&format!("{} ", left.kind.name()), sign, right.kind.name(), at),
            });
        };
        // A day is the time when it begins, if an interval comes to it or a time of day, which is as good as one.
        let wanted = |own: Type| match (own, *kind) {
            (Date, TIMESTAMP) => TIMESTAMP,
            (TIME, TIMESTAMP) => Interval,
            _ => own,
        };
        let (one, other) = (wanted(*one), wanted(*other));
        let mut args = vec![self.convert(left, one)?.exp, self.convert(right, other)?.exp];
        // The interval stands on the right, except beside a number.
        let is_behind = one == Date && other == TIMETZ
            || one == Interval && ![Interval, Float8].contains(&other)
            || [Int4, Float8].contains(&one);
        let of = if is_behind { other } else { one };
        if is_behind {
            args.swap(0, 1);
        }
        let op = if (one, other) == (Date, Date) { Op::Days } else { Op::Math(math, of) };
        Ok(Typed::call(op, args, *kind, at))
    }

    /// Values of which one is the answer, all as one type
    pub fn same_type(&mut self, args: Vec<Typed>, what: &str) -> Result<(Vec<Exp>, Type), Error> {
        let kind = match (same_kind(args.iter(), what)?, args.first()) {
            // A length and the digits of a numeric only stay if all of them have the same.
            (_, Some(first)) if first.kind != Unknown && args.iter().all(|arg| arg.kind == first.kind) => first.kind,
            (kind, _) => kind,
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
                    let (test, operand) = (self.expr(test)?, self.same(operand)?);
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
        if let (Node::Array(items), Some(element)) = (&inner.node, kind.element()) {
            return self.array(items, Some(element), at);
        }
        let inner = self.expr(inner)?;
        self.cast_to(inner, kind, at)
    }

    fn cast_to(&mut self, inner: Typed, kind: Type, at: usize) -> Result<Typed, Error> {
        let inner = self.settle(inner, kind)?;
        if !can_cast(inner.kind, kind) {
            if let (it @ (Bytea | Letter), Int2 | Int4 | Int8) | (Int2 | Int4 | Int8, it @ (Bytea | Letter)) =
                (inner.kind, kind)
            {
                return Err(Error::unsupported(format!("a cast between {} and an integer", it.name())).at(at));
            }
            let message =
                format!("cannot cast type {} to {}", self.work.type_label(inner.kind), self.work.type_label(kind));
            return Err(Error::new("42846", message).at(at));
        }
        Ok(Typed { at, ..self.recast(inner, kind, true)? })
    }

    /// `ARRAY[1, 2]`. A cast of it is a cast of each entry to this type, and an empty one needs that.
    fn array(&mut self, items: &[Expr], wanted: Option<Type>, at: usize) -> Result<Typed, Error> {
        let mut args = Vec::new();
        for item in items {
            args.push(match &item.node {
                Node::Array(items) => self.array(items, wanted, item.at)?,
                _ => self.expr(item)?,
            });
        }
        let is_stack = args.iter().any(|arg| arg.kind.element().is_some());
        let (args, kind) = match wanted {
            Some(kind) => {
                let kind = if is_stack { kind.array() } else { kind };
                let places: Vec<usize> = args.iter().map(|arg| arg.at).collect();
                let cast = |(arg, at)| Ok(self.cast_to(arg, kind, at)?.exp);
                (args.into_iter().zip(places).map(cast).collect::<Result<_, Error>>()?, kind)
            }
            None if args.is_empty() => {
                let hint = "Explicitly cast to the desired type, for example ARRAY[]::integer[].";
                return Err(Error::new("42P18", "cannot determine type of empty array").hint(hint).at(at));
            }
            None => self.same_type(args, "ARRAY")?,
        };
        if kind == Void {
            return Err(no_array(kind).at(at));
        }
        Ok(Typed::act(if is_stack { Act::Stack } else { Act::Make }, kind.each(), args, kind.array(), at))
    }

    /// `a[1]`, or `a[1:2]`. Beside a part with a colon, a number without one is the upper bound of another.
    fn part(&mut self, array: &Expr, all: &[Subscript], at: usize) -> Result<Typed, Error> {
        let array = self.expr(array)?;
        if array.kind == Type::Jsonb {
            return self.json_part(array, all, at);
        }
        let Some(element) = array.kind.element() else {
            let what = format!("cannot subscript type {} because it does not support subscripting", array.kind.name());
            return Err(Error::new("42804", what).at(array.at));
        };
        let mut args = vec![array.exp];
        let is_part = self.array_steps(all, &mut args)?;
        let kind = if is_part { array.kind } else { element };
        Ok(Typed::act(if is_part { Act::Part } else { Act::Entry }, element, args, kind, at))
    }

    fn array_steps(&mut self, all: &[Subscript], args: &mut Vec<Exp>) -> Result<bool, Error> {
        let is_part = all.iter().any(|it| matches!(it, Subscript::Part(..)));
        for it in all {
            match it {
                Subscript::Entry(at) => {
                    args.extend(is_part.then_some(Exp::value(Value::Int(1))));
                    args.push(self.subscript(at)?);
                }
                Subscript::Part(first, last) => {
                    for bound in [first, last] {
                        let open = Exp::value(Value::Flag(true));
                        args.push(bound.as_ref().map_or(Ok(open), |bound| self.subscript(bound))?);
                    }
                }
            }
        }
        if all.len() > DEEPEST {
            return Err(Error::new("54000", too_deep(all.len())));
        }
        Ok(is_part)
    }

    /// `j['a'][0]`, which gives the same as `j #> '{a,0}'`
    fn json_part(&mut self, it: Typed, all: &[Subscript], at: usize) -> Result<Typed, Error> {
        let mut args = vec![it.exp];
        args.extend(self.json_steps(all)?.1);
        Ok(Typed::call(Op::Json(json::Act::Subscript(false), Type::Jsonb), args, Type::Jsonb, at))
    }

    fn json_steps(&mut self, all: &[Subscript]) -> Result<(bool, Vec<Exp>), Error> {
        let mut args = Vec::new();
        let mut array = false;
        for step in all {
            let step = match step {
                Subscript::Entry(step) => self.expr(step)?,
                Subscript::Part(first, last) => {
                    let error = Error::new("42804", "jsonb subscript does not support slices");
                    return Err(Error { at: last.as_ref().or(first.as_ref()).map(start), ..error });
                }
            };
            if !(step.kind == Unknown || step.kind.is_text() || widens(step.kind, Int4)) {
                let error = Error::new("42804", format!("subscript type {} is not supported", step.kind.name()));
                return Err(error.hint("jsonb subscript must be coercible to either integer or text.").at(step.at));
            }
            if args.is_empty() {
                array = step.kind != Unknown && widens(step.kind, Int4);
            }
            args.push(self.convert(step, Text)?.exp);
        }
        Ok((array, args))
    }

    pub fn subscript_assignment(
        &mut self,
        name: &Name,
        kind: Type,
        path: &[Subscript],
        it: Typed,
    ) -> Result<(Op, Vec<Exp>), Error> {
        let (op, mut args, wanted) = if kind == Type::Jsonb {
            let (array, steps) = self.json_steps(path)?;
            let args = vec![Exp::value(Value::Flag(array)), Exp::Call(Op::Array(Act::Make, Text), steps)];
            (Op::AssignJson, args, kind)
        } else {
            let mut args = vec![Exp::value(Value::Int(path.len() as i64))];
            let slice = self.array_steps(path, &mut args)?;
            args.insert(1, Exp::value(Value::Flag(slice)));
            (Op::Array(Act::Assign, kind.each()), args, if slice { kind } else { kind.each() })
        };
        if it.kind != Unknown && !can_store(it.kind, wanted) {
            let message = format!(
                "subscripted assignment to \"{}\" requires type {} but expression is of type {}",
                name.text,
                self.work.type_label(wanted),
                self.work.type_label(it.kind)
            );
            return Err(Error::new("42804", message)
                .hint("You will need to rewrite or cast the expression.")
                .at(name.at));
        }
        args.push(self.assign(it, &name.text, wanted, "expression")?);
        Ok((op, args))
    }

    fn subscript(&mut self, expr: &Expr) -> Result<Exp, Error> {
        let it = self.expr(expr)?;
        if it.kind != Unknown && !can_store(it.kind, Int4) {
            return Err(Error::new("42804", "array subscript must have type integer").at(it.at));
        }
        Ok(self.convert(it, Int4)?.exp)
    }

    // ---- Functions

    /// A call in FROM. `unnest(a, b)` is one for each array, with a schema in PostgreSQL's messages.
    pub fn calls(&mut self, call: &Call) -> Result<Vec<Typed>, Error> {
        let (Call { name, args, .. }, at) = (call, call.name.at);
        if call.name.is_in("information_schema") {
            return Ok(self.expanded(call, at)?.into());
        }
        if !call.is_plain() || args.len() < 2 || name.shown() != "unnest" {
            let it = self.call(call, at)?;
            return Ok(self.json_columns(it));
        }
        let one = |arg: &Expr| Call::new(Name::special("unnest", at), vec![arg.clone()]);
        args.iter().map(|arg| self.call(&one(arg), at)).collect()
    }

    /// A call, which can give many rows. Only in FROM they have a place.
    pub fn call(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let name = &call.name.text[..];
        let is_there = call.name.schema.is_none() || call.name.is_in("pg_catalog");
        let is_named = !call.names.is_empty();
        if is_there && (call.over.is_some() || call.ignore_nulls.is_some() || super::window::known(name)) {
            return self.window(call, at);
        }
        if is_there && !is_named && is_aggregate(name) {
            return self.aggregate(call, at);
        }
        let it = if is_there && !is_named && on_json::is_maker(name) {
            self.json_maker(call, at)?
        } else {
            let mut args = match name {
                "coalesce" => self.without_rows("COALESCE", |binder| binder.arguments(call))?,
                _ => self.arguments(call)?,
            };
            if is_named {
                args = in_order(call, args, at)?;
            }
            if (!is_there || !is_function(name))
                && !matches!(name, "nullif" | "greatest" | "least" | "coalesce")
                && self.place != "a function body"
            {
                let routines = self.work.routines(&call.name)?;
                if !routines.is_empty() {
                    return self.user_function(call, args, at, routines);
                }
                if call.name.schema.is_none() && self.work.listed()?.functions.iter().any(|(_, r)| r.name.text == name)
                {
                    return Err(missing_call(name, &names(&args), at)
                        .detail("A function of that name exists, but it is not in the search_path."));
                }
            }
            if !is_there {
                return Err(no_function(&call.name.shown(), &args, at));
            }
            self.function(&call.name, args, at).map_err(|error| match is_missing(name) {
                true => Error::unsupported(format!("the function {name}")).at(at),
                false => error,
            })?
        };
        let clauses = [
            (call.star, &format!("{name}(*)")[..]),
            (call.distinct, "DISTINCT"),
            (!call.order.is_empty(), "ORDER BY"),
            (call.filter.is_some(), "FILTER"),
        ];
        if let Some((_, what)) = clauses.iter().find(|(is_there, _)| *is_there) {
            let message = format!("{what} specified, but {name} is not an aggregate function");
            return Err(Error::new("42809", message).at(at));
        }
        Ok(it)
    }

    fn user_function(
        &mut self,
        call: &Call,
        args: Vec<Typed>,
        at: usize,
        functions: Vec<(u64, super::routines::Routine)>,
    ) -> Result<Typed, Error> {
        if !call.names.is_empty() || call.distinct || call.star || !call.order.is_empty() || call.filter.is_some() {
            return Err(Error::unsupported("this function call syntax").at(at));
        }
        if matches!(self.place, DEFAULTS | CHECKS) || self.work.context.views.is_making() {
            return Err(Error::unsupported("a user function in a stored expression").at(at));
        }
        let name = call.name.shown();
        let ways = functions.into_iter().map(|(_, r)| (r.types(), r)).collect::<Vec<_>>();
        let same_count = ways.iter().any(|(types, _)| types.len() == args.len());
        let mut ways = Self::candidates(ways, &args, |way| &way.0);
        let Some((types, routine)) = ways.pop() else {
            let error = missing_call(&name, &names(&args), at);
            return Err(if same_count {
                wrong_types(error)
            } else {
                error.detail("No function of that name accepts the given number of arguments.")
            });
        };
        if !ways.is_empty() {
            return Err(unclear_function(&name, &args, at));
        }
        if routine.trigger {
            return Err(Error::new("0A000", "trigger functions can only be called as triggers"));
        }
        let args = args
            .into_iter()
            .zip(types)
            .map(|(arg, kind)| self.convert(arg, kind).map(|it| it.exp))
            .collect::<Result<_, _>>()?;
        if routine.reads && !self.work.context.reading_statement {
            return Err(Error::unsupported("a table-reading function outside a SELECT").at(at));
        }
        let program = routine.compile(self.work)?;
        Ok(Typed::new(Exp::Routine(std::rc::Rc::new(program), args), routine.result, at))
    }

    fn function(&mut self, name: &Name, args: Vec<Typed>, at: usize) -> Result<Typed, Error> {
        let (name, shown) = (&name.text[..], &name.shown()[..]);
        if let [arg] = args.as_slice()
            && let Type::Enum(id) = arg.kind
            && matches!(name, "enum_first" | "enum_last" | "enum_range")
        {
            if !matches!(arg.exp, Exp::Const(_) | Exp::Column(_)) {
                return Err(Error::unsupported("a computed enum function argument").at(at));
            }
            let def = self.work.labels(id)?;
            let value = |label: &String| def.value(label, self.work);
            let (kind, answer) = if name == "enum_range" {
                let values = (0..def.labels.len()).map(|i| def.at(i, self.work)).collect::<Result<Vec<_>, _>>()?;
                (arg.kind.array(), Array::list(values)?.keep(arg.kind))
            } else {
                let label = if name == "enum_first" { def.labels.first() } else { def.labels.last() };
                let label = label.ok_or_else(|| Error::new("22000", "enum contains no values"))?;
                (arg.kind, value(label)?)
            };
            return Ok(Typed { kind, at, exp: Exp::value(answer) });
        }
        if let [arg] = args.as_slice()
            && let Some(bound) = arg.kind.bound()
        {
            let action = match name {
                "lower" => Some((RangeAction::Lower, bound)),
                "upper" => Some((RangeAction::Upper, bound)),
                "isempty" => Some((RangeAction::Empty, Bool)),
                "lower_inc" => Some((RangeAction::LowerInc, Bool)),
                "upper_inc" => Some((RangeAction::UpperInc, Bool)),
                "lower_inf" => Some((RangeAction::LowerInf, Bool)),
                "upper_inf" => Some((RangeAction::UpperInf, Bool)),
                _ => None,
            };
            if let Some((action, kind)) = action {
                let own = arg.kind;
                return Ok(Typed::call(Op::Range(action, own), args.into_iter().map(|a| a.exp).collect(), kind, at));
            }
        }
        match (name, args.len()) {
            // These are words of the grammar, and no schema has them.
            ("coalesce" | "greatest" | "least", 1..) if shown == name => {
                let (args, kind) = self.same_type(args, &name.to_uppercase())?;
                if name != "coalesce" {
                    check_compared(kind, "a comparison function", self.work)?;
                }
                let op = if name == "coalesce" { Op::Coalesce } else { Op::Most(name == "greatest", kind) };
                return Ok(Typed::call(op, args, kind, at));
            }
            ("nullif", 2) if shown == name => {
                let first = self.same(&args[0])?;
                let (args, kind) = self.alike(args, "=", at)?;
                // PostgreSQL can compare most types of one sort as they are. Then the first one stays.
                let stays = match first.kind {
                    Unknown | Varchar(_) => false,
                    Float4 => true,
                    Numeric(_) | Char(_) => kind == first.kind.plain(),
                    _ => !matches!(kind, NUMERIC | Float8),
                };
                let value = if stays { first } else { self.settle(first, kind)?.cast(kind, false) };
                let args = vec![Exp::Call(Op::Compare(Binary::Equal), args), Exp::value(Value::Null), value.exp];
                return Ok(Typed::call(Op::Case, args, value.kind, at));
            }
            ("concat" | "format", 1..) | ("concat_ws", 2..) => {
                let (op, has_text) = match name {
                    "concat" => (Op::Concat, false),
                    "concat_ws" => (Op::Listed, true),
                    _ => (Op::Format, true),
                };
                if has_text && args[0].kind != Unknown && !args[0].kind.is_text() {
                    return Err(no_function(shown, &args, at));
                }
                let mut texts = Vec::new();
                for arg in args {
                    texts.push(if has_text && texts.is_empty() {
                        self.convert(arg, Text)?.exp
                    } else {
                        let arg = self.any(arg)?;
                        Exp::Call(Op::Show(arg.kind), vec![arg.exp])
                    });
                }
                return Ok(Typed::call(op, texts, Text, at));
            }
            ("quote_literal" | "quote_nullable", 1) => {
                let mut args = vec![Exp::Call(Op::QuoteText, self.convert_all(args, Text)?)];
                if name == "quote_nullable" {
                    args.push(Exp::value(Value::Text("NULL".into())));
                }
                return Ok(Typed::call(Op::Coalesce, args, Text, at));
            }
            ("width_bucket", 2) if matches!(args[1].kind, Unknown | Type::Array(_)) => {
                return Err(Error::unsupported("width_bucket with an array").at(at));
            }
            // PostgreSQL has these for an interval, xid or macaddr too, so without a type it could be more than one thing.
            ("date_part" | "date_trunc" | "extract", 2) | ("age" | "trunc", 1)
                if args[args.len() - 1].kind == Unknown =>
            {
                return Err(unclear_function(shown, &args, at));
            }
            ("generate_series", 3) if args.iter().all(|arg| arg.kind == Unknown) => {
                return Err(unclear_function(shown, &args, at));
            }
            _ => {}
        }
        if is_on_arrays(name) {
            return self.on_arrays(name, shown, args, at);
        }
        if let ([arg], Some(kind)) = (&args[..], cast_by(name))
            && (arg.kind == Unknown || can_cast(arg.kind, kind))
        {
            return self.cast_to(args.into_iter().next().expect("one argument"), kind, at);
        }
        if let ("pg_typeof", [it]) = (name, &args[..]) {
            if it.exp.has(&|part| matches!(part, Exp::Call(Op::Lock(_), _))) {
                return Err(Error::unsupported("pg_typeof of an advisory lock").at(at));
            }
            let domain = match &it.exp {
                Exp::Domain(rule, _) => self.work.domain_value(Some(&rule.name), (0, 0)),
                Exp::Column(_) => self
                    .sources
                    .iter()
                    .flat_map(|source| &source.columns)
                    .find(|field| field.exp == it.exp && field.origin.0 != 0)
                    .and_then(|field| self.work.domain_value(None, field.origin)),
                _ => None,
            };
            if let Some(value) = domain {
                return Ok(Typed::new(Exp::value(value), Type::Regtype, at));
            }
            if matches!(it.kind.each(), Type::Composite(_)) {
                let name = self.work.type_label(it.kind);
                return Ok(Typed::new(Exp::value(named_number(it.kind.oid(), &name)), Type::Regtype, at));
            }
            if let Type::Enum(id) = it.kind.each() {
                let enum_name = self.work.labels(id)?.name;
                let mut name = self.work.type_display(&enum_name);
                if it.kind.element().is_some() {
                    name.push_str("[]");
                }
                return Ok(Typed::new(Exp::value(named_number(it.kind.oid(), &name)), Type::Regtype, at));
            }
            return Ok(Typed::new(Exp::value(named_number(it.kind.oid(), it.kind.name())), Type::Regtype, at));
        }
        let on = |(_, math, count, kinds): &'static (_, Math, usize, &[Type])| {
            kinds.iter().map(|kind| (vec![*kind; *count], *kind, Op::Math(*math, *kind)))
        };
        let numbers = MATH.iter().filter(|function| function.0 == name).flat_map(on);
        let first = args.first().map_or(at, |first| first.at);
        let own = FUNCTIONS.iter().filter(|function| function.0 == name);
        let own = own.map(|(_, wanted, kind, op)| (wanted.to_vec(), *kind, *op));
        let constructors = Type::named(name)
            .into_iter()
            .filter(|kind| kind.bound().is_some() && *kind != Type::Int4MultiRange)
            .flat_map(|kind| {
                let bound = kind.bound().expect("range");
                let op = Op::Range(RangeAction::Make, kind);
                [(vec![bound, bound], kind, op), (vec![bound, bound, Text], kind, op)]
            });
        // This variadic function checks the supplied key type against a table at execution time.
        let hash = (name == "satisfies_hash_partition" && args.len() >= 4).then(|| {
            let mut signature = vec![Oid, Int4, Int4];
            signature.extend(args[3..].iter().map(|arg| arg.kind));
            (signature, Bool, Op::System(Fact::HashPartition(args[3].kind)))
        });
        let ways = constructors
            .chain(hash)
            .chain(own)
            .chain(numbers)
            .chain(on_json::ways(name, args.len()))
            .chain(system::ways(name, args.len()))
            .collect();
        let (args, (_, kind, op)) = self.choose(ways, shown, args, at)?;
        if self.work.context.in_cursor
            && matches!(
                op,
                Op::Clock
                    | Op::Configure
                    | Op::Count(_)
                    | Op::Lock(_)
                    | Op::Notify
                    | Op::Random
                    | Op::RandomUuid
                    | Op::QueueUsage
            )
        {
            return Err(Error::unsupported("a volatile function in a cursor query").at(at));
        }
        if let Op::System(_) = op {
            self.work.list();
        }
        Ok(match op {
            // The day and the time are those of the session's zone.
            Op::Known if kind.is_time() || matches!(kind, TIME | TIMETZ) => {
                Typed::new(Exp::value(self.known(name)), TIMESTAMPTZ, at).cast(kind, false)
            }
            Op::Known => Typed::new(Exp::value(self.known(name)), kind, at),
            Op::Notify if self.place == ARGUMENTS => {
                return Err(Error::unsupported("pg_notify in the arguments of EXECUTE").at(at));
            }
            Op::Count(_) if self.place == ARGUMENTS => {
                return Err(Error::unsupported("a number of a sequence in the arguments of EXECUTE,").at(at));
            }
            Op::Count(ask) => {
                let exp = self.work.ask_sequence(ask, args, self.phase, first);
                Typed::new(exp.map_err(|error| if error.code == "0A000" { error.at(at) } else { error })?, kind, at)
            }
            // It can be the name for `setval`, which has to be known by now.
            Op::System(Fact::Sequence) if args.iter().all(|arg| matches!(arg, Exp::Const(_))) => {
                let name = Exp::Call(op, args).eval(&[], self.work);
                Typed::new(name.map_or_else(failed, Exp::value), kind, at)
            }
            Op::Channels => Typed::call(Op::Rows, vec![Exp::Call(op, args)], kind, at),
            Op::Json(act, _) if act.has_rows() => Typed::call(Op::Rows, vec![Exp::Call(op, args)], kind, at),
            Op::System(Fact::PartitionAncestors | Fact::PartitionTree(_)) => {
                Typed::call(Op::Rows, vec![Exp::Call(op, args)], kind, at)
            }
            Op::Lock(_) => {
                self.work.check_hold(self.phase, at)?;
                Typed::call(op, args, kind, at)
            }
            _ => Typed::call(op, args, kind, at),
        })
    }

    /// A function on arrays. Its arrays and single entries get the type of the entries that they have in common.
    fn on_arrays(&mut self, name: &str, shown: &str, args: Vec<Typed>, at: usize) -> Result<Typed, Error> {
        let kind_of = |slot: &Slot, entry: Type| match slot {
            Whole => entry.array(),
            Entry => entry,
            Of(kind) => *kind,
            List(kind) => kind.array(),
        };
        let fits = |(arg, slot): (&Typed, &Slot)| match slot {
            Entry => true,
            _ if arg.kind == Unknown => true,
            Whole => arg.kind.element().is_some(),
            _ => widens(arg.kind, kind_of(slot, Unknown)),
        };
        let mut ways = ON_ARRAYS.iter().filter(|way| way.0 == name && way.1.len() == args.len());
        let way = ways.find(|way| args.iter().zip(way.1).all(fits));
        let (_, wanted, result, act) = way.ok_or_else(|| no_function(shown, &args, at))?;
        let entry = |(arg, slot): (&Typed, &Slot)| match slot {
            Whole => Some(Typed::new(Exp::Column(0), arg.kind.each(), at)),
            Entry => Some(Typed::new(Exp::Column(0), arg.kind, at)),
            _ => None,
        };
        let entries: Vec<Typed> = args.iter().zip(*wanted).filter_map(entry).collect();
        if let [Typed { kind: Unknown, .. }] = entries[..] {
            // PostgreSQL has another one for a tsvector.
            return Err(if name == "unnest" {
                unclear_function(shown, &args, at)
            } else {
                Error::new("42804", "could not determine polymorphic type because input has type unknown")
            });
        }
        let entry = self.same_type(entries, name).map_err(|_| no_function(shown, &args, at))?.1.plain();
        if entry.element().is_some() {
            return Err(no_array(entry));
        }
        if matches!(act, Act::Position | Act::Positions | Act::Remove | Act::Replace) {
            check_row(entry)?;
            check_compared(entry, EQUALITY, self.work)?;
        }
        let args = args.into_iter().zip(*wanted).map(|(arg, slot)| Ok(self.convert(arg, kind_of(slot, entry))?.exp));
        let made = Typed::act(*act, entry, args.collect::<Result<_, Error>>()?, kind_of(result, entry), at);
        // These give an array, whose entries are the rows.
        let has_rows = matches!(act, Act::Same | Act::Subscripts);
        Ok(if has_rows { Typed::call(Op::Rows, vec![made.exp], made.kind, at) } else { made })
    }

    /// The value of a function without arguments, which is the same for the whole statement
    fn known(&self, name: &str) -> Value {
        let login = &self.work.context.login;
        match name {
            "now"
            | "transaction_timestamp"
            | "current_time"
            | "current_timestamp"
            | "localtimestamp"
            | "localtime"
            | "current_date" => Value::Int(self.work.context.style.get().now),
            "statement_timestamp" => Value::Int(self.work.context.style.get().came),
            "pi" => Value::Int(from_float(PI)),
            "version" => Value::Text(format!("PostgreSQL {SERVER_VERSION}").into()),
            "pg_is_in_recovery" => Value::Flag(false),
            "pg_backend_pid" => Value::Int(login.pid.into()),
            "current_database" | "current_catalog" => Value::Text(login.database.clone().into()),
            "current_role" | "current_user" | "user" => {
                let settings = self.work.context.settings.borrow();
                Value::Text(settings.selected_role().unwrap_or(&login.user).into())
            }
            _ => Value::Text(login.user.clone().into()),
        }
    }

    /// Finds the function for these arguments as PostgreSQL does: the most types that are right already, and
    /// then text, double precision and timestamptz before others of their kind.
    fn candidates<T>(mut ways: Vec<T>, args: &[Typed], types: impl Fn(&T) -> &[Type]) -> Vec<T> {
        let score = |wanted: &[Type]| {
            let exact = args.iter().zip(wanted).filter(|(arg, kind)| arg.kind.plain() == **kind).count();
            (exact, wanted.iter().filter(|kind| matches!(**kind, Text | Float8 | TIMESTAMPTZ)).count())
        };
        // A text can be the name of a table, for a function that wants one.
        let names = |from: Type, to| from.is_text() && to == Regclass;
        let fits = |(arg, to): (&Typed, &Type)| arg.kind == Unknown || widens(arg.kind, *to) || names(arg.kind, *to);
        ways.retain(|way| types(way).len() == args.len() && args.iter().zip(types(way)).all(fits));
        let best = ways.iter().map(|way| score(types(way))).max();
        ways.retain(|way| Some(score(types(way))) == best);
        ways
    }

    fn choose(&mut self, ways: Vec<Way>, name: &str, args: Vec<Typed>, at: usize) -> Result<(Vec<Exp>, Way), Error> {
        let mut ways = Self::candidates(ways, &args, |way| &way.0);
        let Some(way) = ways.pop() else { return Err(no_function(name, &args, at)) };
        if !ways.is_empty() {
            return Err(unclear_function(name, &args, at));
        }
        if way.2 == Op::Missing {
            let kinds: Vec<&str> = way.0.iter().map(|kind| kind.name()).collect();
            return Err(Error::unsupported(format!("the function {name}({})", kinds.join(", "))).at(at));
        }
        let args = args.into_iter().zip(&way.0).map(|(arg, kind)| Ok(self.convert(arg, *kind)?.exp));
        Ok((args.collect::<Result<_, Error>>()?, way))
    }

    fn aggregate(&mut self, call: &Call, at: usize) -> Result<Typed, Error> {
        let outside = (mem::replace(&mut self.place, INSIDE), mem::take(&mut self.phase), self.places.len());
        let inside = self.without_rows(INSIDE, |binder| binder.inside(call, at));
        (self.place, self.phase) = (outside.0, outside.1);
        self.places.truncate(outside.2);
        let (aggregate, kind) = inside?;
        let args = &aggregate.args;
        let is_own = |part: &Exp| matches!(part, Exp::Column(_));
        if args.iter().any(|arg| arg.has(&is_outer)) && !args.iter().any(|arg| arg.has(&is_own)) {
            return Err(Error::unsupported("a subquery with an aggregate of the query around it").at(at));
        }
        let message = match self.place {
            "" | "HAVING" => None,
            INSIDE => Some("aggregate function calls cannot be nested".to_string()),
            place => Some(format!("aggregate functions are not allowed in {place}")),
        };
        if let Some(message) = message {
            return Err(Error::new(if self.place == RECURSION { "42P19" } else { "42803" }, message).at(at));
        }
        // One that is there twice is only worked out once.
        let is_same = |other: &Aggregate| *other == aggregate && !other.args.iter().any(|arg| arg.has(&is_random));
        let place = self.aggregates.iter().position(is_same).unwrap_or_else(|| {
            self.aggregates.push(aggregate);
            self.aggregates.len() - 1
        });
        if place == MOST_AGGREGATES {
            let what = format!("a query with more than {MOST_AGGREGATES} aggregates");
            return Err(Error::unsupported(what).at(at));
        }
        // The least value of a numeric(p, s) is one of them, but its type has no digits any more.
        let it = Typed::new(Exp::Aggregate(place), kind, at).cast(kind.plain(), false);
        let name = &call.name.text[..];
        Ok(if on_json::TOTALS.contains(&name) { on_json::enclosed(name, it) } else { it })
    }

    /// An aggregate with all that stands in its parentheses and in those of FILTER, and the type of its result
    fn inside(&mut self, call: &Call, at: usize) -> Result<(Aggregate, Type), Error> {
        let given = self.arguments(call)?;
        self.place = "FILTER";
        let filter = call.filter.as_ref();
        let filter = filter.map(|filter| self.without_rows("FILTER", |binder| binder.condition(filter, "FILTER")));
        let filter = filter.transpose()?;
        self.place = INSIDE;
        for arg in given.iter().filter(|_| call.distinct) {
            check_compared(arg.kind, EQUALITY, self.work).map_err(|error| error.at(arg.at))?;
        }
        if call.name.text == "percentile_disc" {
            let ([fraction], [order]) = (&call.args[..], &call.order[..]) else {
                return Err(Error::unsupported("percentile_disc with more or fewer than one fraction and key"));
            };
            let fraction = match &fraction.node {
                Node::Null => None,
                Node::Int(n) => Some(*n as f64),
                Node::Decimal(text) => {
                    Some(text.parse::<f64>().map_err(|_| Error::unsupported("percentile fraction"))?)
                }
                _ => return Err(Error::unsupported("nonliteral percentile fraction")),
            };
            let it = self.expr(&order.expr)?;
            let it = self.settled(it)?;
            let kind = it.kind;
            check_compared(kind, ORDERING, self.work)?;
            let key = if let Some(filter) = filter { Exp::Call(Op::Case, vec![filter, it.exp]) } else { it.exp };
            let args = vec![key];
            let what = Total::Percentile(fraction.map(from_float));
            return Ok((Aggregate { what, args, kind, distinct: false, order: vec![(0, order.descending)] }, kind));
        }
        let (mut what, mut args, of, kind) = self.total(call, given.clone(), at)?;
        let order = self.order_inside(call, &given, &mut args)?;
        if let Some(filter) = filter {
            match what {
                Total::Rows => (what, args) = (Total::Count, vec![Exp::value(Value::Flag(true))]),
                Total::Entries(_) => {
                    what = Total::Entries(true);
                    args[0] = Exp::Call(Op::Array(Act::Make, Text), vec![args[0].clone()]);
                }
                _ => {}
            }
            // Every aggregate leaves out NULL. What the condition keeps out isn't worked out at all, since that could be
            // an error. A random one is only asked once.
            let most = if filter.has(&is_random) { 1 } else { args.len() };
            let filter = Typed::new(filter, Bool, at);
            for arg in &mut args[..most] {
                *arg = Exp::Call(Op::Case, vec![self.copy(&filter)?.exp, arg.clone()]);
            }
        }
        Ok((Aggregate { what, args, kind: of, distinct: call.distinct, order }, kind))
    }

    /// Which arguments decide the order of an aggregate. What isn't `given` as one comes behind them.
    fn order_inside(&mut self, call: &Call, given: &[Typed], args: &mut Vec<Exp>) -> Result<Vec<(usize, bool)>, Error> {
        let mut order = Vec::new();
        for entry in &call.order {
            let it = self.expr(&entry.expr)?;
            let is_same = |arg: &Typed| arg.exp == it.exp && (arg.kind == it.kind || arg.kind == Unknown);
            if call.distinct && (it.kind == Unknown || !given.iter().any(is_same)) {
                let message = "in an aggregate with DISTINCT, ORDER BY expressions must appear in argument list";
                return Err(Error::new("42P10", message).at(it.at));
            }
            for (key, descending) in sort_keys(entry, &self.settled(it)?, self.work)? {
                let place = args.iter().position(|arg| *arg == key);
                order.push((place.unwrap_or(args.len()), descending));
                args.extend(place.is_none().then_some(key));
            }
        }
        Ok(order)
    }

    /// What to work out of which values, their type, and the type of the result
    pub(super) fn total(
        &mut self,
        call: &Call,
        mut args: Vec<Typed>,
        at: usize,
    ) -> Result<(Total, Vec<Exp>, Type, Type), Error> {
        let (name, shown) = (&call.name.text[..], &call.name.shown()[..]);
        if on_json::TOTALS.contains(&name) {
            return self.json_total(call, args, at);
        }
        if call.star && name == "count" {
            return Ok((Total::Rows, Vec::new(), Unknown, Int8));
        }
        if name == "count" && args.len() == 1 {
            let arg = self.any(args.remove(0))?;
            return Ok((Total::Count, vec![arg.exp], arg.kind, Int8));
        }
        if name == "array_agg" && args.len() == 1 {
            if args[0].kind == Unknown {
                return Err(unclear_function(shown, &args, at));
            }
            let arg = args.remove(0);
            return Ok((Total::Entries(false), vec![arg.exp], arg.kind, arg.kind.array()));
        }
        let kinds: Vec<Type> = args.iter().map(|arg| if arg.kind.is_text() { Text } else { arg.kind }).collect();
        if let (Some((_, what)), [kind]) = (SUMS.iter().find(|(own, _)| *own == name), &kinds[..]) {
            let (wanted, kind) = match (what, *kind) {
                (Total::Bits(_), kind) if kind.is_bits() => (Bit(None), Bit(None)),
                (Total::Bits(_), kind) if INTEGERS.contains(&kind) => (kind, kind),
                (Total::Bits(_), kind) if kind != Unknown => return Err(no_function(shown, &args, at)),
                (Total::Sum, kind @ (Int2 | Int4)) => (kind, Int8),
                (Total::Sum, Float4) => (Float4, Float4),
                (Total::Sum | Total::Average, Interval | Type::Time(_)) => (Interval, Interval),
                (_, kind @ (Int2 | Int4 | Int8 | Numeric(_))) => (kind, NUMERIC),
                (_, Float4 | Float8) | (Total::Spread(..), Unknown) => (Float8, Float8),
                (_, Unknown) => return Err(unclear_function(shown, &args, at)),
                _ => return Err(no_function(shown, &args, at)),
            };
            return Ok((*what, self.convert_all(args, wanted)?, wanted, kind));
        }
        if matches!(name, "min" | "max") && kinds.iter().any(|kind| matches!(kind.each(), Type::Composite(_))) {
            return Err(no_function(shown, &args, at));
        }
        let (what, wanted, kind) = match (name, &kinds[..]) {
            ("min" | "max", [kind])
                if kind.bound().is_none()
                    && !matches!(
                        kind,
                        Bool | Uuid | Bit(_) | Varbit(_) | Type::Json | Type::Jsonb | Type::Jsonpath
                    ) =>
            {
                let kind = match args[0].kind {
                    Unknown => Text,
                    Char(length) => Char(length),
                    _ if kind.is_reg() => Oid,
                    _ => *kind,
                };
                (if name == "min" { Total::Least } else { Total::Greatest }, kind, kind)
            }
            ("bool_and" | "every", [Bool | Unknown]) => (Total::Least, Bool, Bool),
            ("bool_or", [Bool | Unknown]) => (Total::Greatest, Bool, Bool),
            ("string_agg", [Text | Unknown, Text | Unknown]) => (Total::Join, Text, Text),
            ("string_agg", [Bytea | Unknown, Bytea | Unknown]) => (Total::Join, Bytea, Bytea),
            ("count", []) => {
                let message = format!("{shown}(*) must be used to call a parameterless aggregate function");
                return Err(Error::new("42809", message).at(at));
            }
            _ => return Err(no_function(shown, &args, at)),
        };
        let wanted = if wanted == Unknown { Text } else { wanted };
        Ok((what, self.convert_all(args, wanted)?, wanted, kind))
    }
}

/// The column of a subquery that stands for a value or for an array
fn only_column(query: &Query, at: usize) -> Result<Column, Error> {
    match &query.columns[..] {
        [column] => Ok(column.clone()),
        _ => Err(Error::new("42601", "subquery must return only one column").at(at)),
    }
}

/// The type as which values are compared with each other
fn common_type(args: &[Typed], operator: &str, at: usize, work: &Work) -> Result<Type, Error> {
    let mut kind = Unknown;
    for arg in args {
        kind = match (kind, arg.kind) {
            (_, Unknown) => kind,
            (Unknown, other) => other.plain(),
            (Type::Composite(a), Type::Composite(b)) if a != b => {
                let left = work.shape(a)?;
                let right = work.shape(b)?;
                let field_type = |(_, kind): &(Name, Type)| kind.plain();
                if !left.fields.iter().map(field_type).eq(right.fields.iter().map(field_type)) {
                    return Err(Error::unsupported("comparing composite types with different field types").at(at));
                }
                kind
            }
            (one, other) => common(one, other).ok_or_else(|| {
                let first = args.iter().find(|arg| arg.kind != Unknown).unwrap_or(arg);
                let left = work.type_label(first.kind);
                let right = work.type_label(arg.kind);
                missing_operator(&format!("{left} {operator} {right}"), true, at)
            })?,
        };
    }
    if matches!(kind, Type::Composite(_)) {
        // A binary operator expects record, whose input needs a named type. An IN list with
        // several values resolves its entries to the named type before looking up the operator.
        if args.len() == 2
            && let Some(arg) =
                args.iter().find(|it| it.kind == Unknown && !matches!(it.exp, Exp::Const(Const(Value::Null))))
        {
            return Err(Error::new("0A000", "input of anonymous composite types is not implemented").at(arg.at));
        }
    } else {
        check_row(kind).map_err(|error| error.at(at))?;
    }
    if matches!(kind, Type::Json | Type::Jsonpath | Void) {
        // PostgreSQL makes an array of what stands in a longer list.
        let other = if args.len() > 2 { &Typed::new(Exp::Column(0), kind, at) } else { &args[1] };
        return Err(no_operator(args.first(), operator, other, at));
    }
    check_compared(kind.each(), EQUALITY, work)?;
    Ok(match kind {
        Unknown | Varchar(_) => Text,
        // Of these, only the number counts.
        _ if kind.is_reg() => Oid,
        _ => kind,
    })
}

/// Refuse operations that cannot interpret records or arrays of records.
fn check_row(kind: Type) -> Result<(), Error> {
    if matches!(kind.each(), Type::Record | Type::Composite(_)) {
        Err(Error::unsupported("a row as a value"))
    } else {
        Ok(())
    }
}

/// PostgreSQL can't compare values of type `json` or `void`, and so neither sort them nor find equal ones. `what` is an
/// operator that it looks for.
pub fn check_compared(kind: Type, what: &str, work: &Work) -> Result<(), Error> {
    if let Type::Composite(id) = kind {
        if work.shape(id)?.fields.iter().any(|(_, field)| matches!(field.each(), Type::Json | Void)) {
            return Err(Error::unsupported("comparing records with fields that have no comparison operator"));
        }
        return Ok(());
    }
    check_row(kind)?;
    if !matches!(kind.each(), Type::Json | Type::Jsonpath | Void) {
        return Ok(());
    }
    let error = Error::new("42883", format!("could not identify {what} for type {}", kind.name()));
    Err(if what == ORDERING { error.hint("Use an explicit ordering operator or modify the query.") } else { error })
}

/// The operators that `check_compared` can ask for
pub const EQUALITY: &str = "an equality operator";
pub const ORDERING: &str = "an ordering operator";

/// The operation that compares with each value of a set
fn any(how: Binary) -> Op {
    if how == Binary::Equal { Op::In } else { Op::Any(how) }
}

/// The one type that all of these values can have. PostgreSQL stays with the first type if it can.
fn same_kind<'t>(args: impl Iterator<Item = &'t Typed>, what: &str) -> Result<Type, Error> {
    let mut kind = Unknown;
    for arg in args {
        kind = match (kind, arg.kind.plain()) {
            (_, Unknown) => kind,
            (Unknown, other) => other,
            (Varchar(_) | Char(_), Type::Name) => Type::Name,
            // To PostgreSQL, one is a kind of date and the other a length.
            (one @ TIME, other @ Interval) | (one @ Interval, other @ TIME) => {
                return Err(no_common_type(one, other, what).at(arg.at));
            }
            // A "char" is no kind of text to PostgreSQL.
            (one, other) if (one == Letter) != (other == Letter) => {
                return Err(no_common_type(one, other, what).at(arg.at));
            }
            (one, other) if widens(other, one) => one,
            (one, other) if widens(one, other) => other,
            (one, other) => return Err(no_common_type(one, other, what).at(arg.at)),
        };
    }
    Ok(if kind == Unknown { Text } else { kind })
}

/// PostgreSQL sorts its types into groups, and names the missing cast if both are in the same one.
fn no_common_type(one: Type, other: Type, what: &str) -> Error {
    let is_array = |kind: Type| kind.element().is_some();
    let is_pair = [(Bytea, Uuid), (Uuid, Bytea), (Type::Json, Type::Jsonb), (Type::Jsonb, Type::Json)];
    if is_array(one) && is_array(other) || is_pair.contains(&(one, other)) {
        let what = if what == "CASE" { "CASE/WHEN" } else { what };
        return Error::new("42846", format!("{what} could not convert type {} to {}", other.name(), one.name()));
    }
    Error::new("42804", format!("{what} types {} and {} cannot be matched", one.name(), other.name()))
}

/// What the engine sorts by for an entry of ORDER BY, the first one first, and whether each is descending
pub fn sort_keys(entry: &Order, it: &Typed, work: &Work) -> Result<Vec<(Exp, bool)>, Error> {
    check_compared(it.kind, ORDERING, work).map_err(|error| error.at(start(&entry.expr)))?;
    let of = |op| Exp::Call(op, vec![it.exp.clone()]);
    // The engine puts NULLs last, or first if descending. For the other way round they are a key too.
    let nulls = entry.nulls_first.filter(|first| *first != entry.descending).map(|first| (of(Op::IsNull), first));
    // 1.0 and 1.00 tie, so that the next key decides.
    let key = if it.kind.needs_key() { of(Op::Bare(it.kind)) } else { it.exp.clone() };
    Ok(nulls.into_iter().chain([(key, entry.descending)]).collect())
}

/// `x IN (1, 2, 3)`. Values that are known by now become a set.
fn one_of(args: Vec<Exp>) -> Exp {
    let known = |arg: &Exp| if let Exp::Const(Const(value)) = arg { Some(copy_value(value)) } else { None };
    match args[1..].iter().map(known).collect() {
        Some(values) => Exp::Call(Op::In, vec![args[0].clone(), Exp::Set(Arc::new(Set::new(values)))]),
        None => Exp::Call(Op::In, args),
    }
}

/// The column that a name means among the tables of one query, and its type
fn find(sources: &[Source], table: Option<&Name>, name: &Name, at: usize) -> Result<Option<(Exp, Type)>, Error> {
    let mut found = None;
    let is_it = |column: &&Field| column.name == name.text && (table.is_some() || !column.is_merged);
    for source in sources.iter().filter(|source| table.is_none_or(|table| source.is(table))) {
        let is_other = found.is_some();
        for column in source.columns.iter().filter(is_it) {
            if found.replace(column.using()?).is_some() {
                let (code, what, name) = match table {
                    Some(table) if is_other => ("42P09", "table", table),
                    _ => ("42702", "column", name),
                };
                return Err(Error::new(code, format!("{what} reference \"{}\" is ambiguous", name.text)).at(at));
            }
        }
    }
    Ok(found)
}

/// Where an expression begins. Its own `at` is where its operator is. An error about `date '2026-12-23'` points to
/// the literal, as in PostgreSQL.
pub fn start(expr: &Expr) -> usize {
    match &expr.node {
        Node::Cast(literal, _) if matches!(literal.node, Node::Text(_) | Node::Null) => literal.at,
        Node::Binary(_, left, _)
        | Node::IsNull(left, _)
        | Node::IsBool(left, ..)
        | Node::IsDistinct(left, ..)
        | Node::In(left, ..)
        | Node::InQuery(left, ..)
        | Node::Any(_, left, ..)
        | Node::Between(left, ..)
        | Node::At(left, _)
        | Node::Field(left, _)
        | Node::Collate(left, _)
        | Node::NamedCast(left, _)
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
        Node::Row(_) => return Some(("row", true)),
        Node::Array(_) | Node::ArrayQuery(_) => return Some(("array", true)),
        Node::At(array, _) => return name_of(array, names),
        Node::Field(_, name) => return Some((&name.text, true)),
        // A subquery is called like its column.
        Node::Query(_) => return names.iter().find(|(at, _)| *at == expr.at).map(|(_, name)| (&name[..], true)),
        Node::NamedCast(inner, name) => (inner, name.text.as_str()),
        Node::Cast(inner, kind) => (inner, short_name(*kind)),
        Node::Collate(inner, _) => return name_of(inner, names),
        Node::Case(_, _, Some(last)) => (last, "case"),
        Node::Case(..) => return Some(("case", false)),
        _ => return None,
    };
    // Only one look inside: with two, each level of a nest would take twice as long as the one in it.
    name_of(inner, names).filter(|(_, is_good)| *is_good).or(Some((name, false)))
}

/// PostgreSQL's own name for a type, where its messages have SQL's
pub fn short_name(kind: Type) -> &'static str {
    match kind {
        Bool => "bool",
        Int2 => "int2",
        Int4 => "int4",
        Int8 => "int8",
        Float4 => "float4",
        Float8 => "float8",
        Varbit(_) => "varbit",
        Varchar(_) => "varchar",
        Char(_) => "bpchar",
        Letter => "char",
        Type::Time(_) => "time",
        Type::Timetz(_) => "timetz",
        Timestamp(_) => "timestamp",
        Timestamptz(_) => "timestamptz",
        Type::Array(_) if !kind.is_vector() => short_name(kind.each()),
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
