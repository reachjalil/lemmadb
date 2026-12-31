//! PostgreSQL's catalog, which tools ask what tables there are before they do anything else.
//!
//! None of it is stored. `system.txt` has its tables with their columns, and a query gets their rows from the definitions
//! that its transaction sees.
//!
//! Relation OIDs follow names. A permanent row type follows its engine table number, so it survives a rename but
//! can change when the table is rebuilt. Built-in types and catalog tables have PostgreSQL's numbers.

use super::ast::{Call, ColumnDef, Expr, Identity, IndexFunction, IndexKey, Item, Name, Node, Select, Statement};
use super::bind::{Context, Login, Way, is_function};
use super::catalog::Table;
use super::define::{free_name, no_relation, unplaced};
use super::eval::{Op, internal, is_null};
use super::parse::{BARE, asks_sequence, kind_of, names_in, parse};
use super::print::quoted_name;
use super::routines::Routine;
use super::run::{Row, Work, column_of};
use super::select::{self, Query, bind};
use super::sequence::next_of;
use super::types::array::Array;
use super::types::{NUMERIC, TIMESTAMPTZ, Type, check_text, named_number, number_in};
use crate::databases::ALWAYS;
use crate::{Column, Error, Value};
use lemmadb_core::lemma_exec::Pred;
use lemmadb_core::lemma_row::copy_value;
use std::collections::{HashMap, HashSet};
use std::mem;
use std::sync::{Arc, LazyLock};

/// A table of the catalog
pub struct System {
    name: &'static str,
    number: u32,
    pub columns: Vec<Column>,
    /// Original catalog types for fields represented by text in the SQL evaluator
    originals: Vec<Option<(u32, i16)>>,
    /// The value of each column that has the same one in all rows
    same: Vec<Option<Value>>,
    /// The rows that every database has
    rows: Vec<Row>,
    /// The query of a view
    view: Option<Select>,
}

/// The tables of the catalog, and the names of those that only PostgreSQL has. Between them are functions without arguments
/// whose rows are those of a query, as the rows of a view are.
static SYSTEMS: LazyLock<(Vec<System>, Vec<System>, Vec<&str>)> = LazyLock::new(|| {
    let (mut systems, mut functions, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for part in include_str!("system.txt").trim_end().split("\n\n") {
        let (first, lines) = part.split_once('\n').unwrap_or((part, ""));
        match first.split_once(' ') {
            Some((name, number)) => {
                // The numbers of information_schema aren't the same everywhere, so the file has none.
                let own = INFORMATION + 1 + systems.len() as u32;
                let number = number.parse().ok().filter(|number| *number > 0).unwrap_or(own);
                let list = if name.ends_with("()") { &mut functions } else { &mut systems };
                list.push(System::read(name, number, lines));
            }
            None => missing = lines.split_whitespace().collect(),
        }
    }
    (systems, functions, missing)
});

/// What pg_attribute and pg_index repeat of each type: whether it is kept by value, its alignment, how it is stored, and
/// its collation
static TRAITS: LazyLock<HashMap<i64, [Value; 4]>> = LazyLock::new(|| {
    let types = system(&Name::new("pg_type", 0)).expect("the file has it");
    let place = |name| types.columns.iter().position(|column| column.name == name).expect("the file has it");
    let places = ["typbyval", "typalign", "typstorage", "typcollation"].map(place);
    types.rows.iter().map(|row| (number(&row[0]), places.map(|at| copy_value(&row[at])))).collect()
});

/// Catalog relation OIDs and their fixed composite type OIDs, as recorded by tests/system.py.
static ROW_TYPES: LazyLock<HashMap<u32, u32>> = LazyLock::new(|| {
    let types = system(&Name::new("pg_type", 0)).expect("the file has it");
    let relation = types.columns.iter().position(|c| c.name == "typrelid").expect("typrelid");
    types
        .rows
        .iter()
        .filter_map(|row| {
            let oid = number(&row[relation]) as u32;
            (oid != 0).then(|| (oid, number(&row[0]) as u32))
        })
        .collect()
});

/// Names of the built-in types and their arrays, including the catalog's own row types.
static CATALOG_TYPES: LazyLock<HashMap<&str, (u32, u32)>> = LazyLock::new(|| {
    let types = system(&Name::new("pg_type", 0)).expect("the file has it");
    let array = types.columns.iter().position(|c| c.name == "typarray").expect("typarray");
    types
        .rows
        .iter()
        .map(|row| {
            let name = word(&row[1]).expect("a name").expect("a type has a name");
            (name, (number(&row[0]) as u32, number(&row[array]) as u32))
        })
        .collect()
});

/// The number and the name of each schema, and the number of the role that it belongs to
const SCHEMAS: [(u32, &str, u32); 4] = [
    (11, "pg_catalog", OWNER),
    (99, "pg_toast", OWNER),
    (2200, "public", PUBLIC_OWNER),
    (INFORMATION, "information_schema", OWNER),
];
const INFORMATION: u32 = 13000;
const TEMP_SCHEMA: u32 = 15999;
/// System schemas keep the bootstrap owner's identity when another user connects.
const OWNER: u32 = 10;
const PUBLIC_OWNER: u32 = 6171;
/// The numbers of the views in the catalog begin here.
const VIEWS: u32 = 12000;
/// The first number that isn't one of PostgreSQL's own
const FIRST: u32 = 16384;

/// What a function says about the catalog
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fact {
    /// `pg_get_constraintdef`
    Constraint,
    /// `pg_encoding_to_char`
    Encoding,
    /// `pg_get_functiondef`
    Function,
    /// `pg_get_indexdef`
    Index,
    /// Its first argument, which is a text already: `pg_get_expr`
    Itself,
    /// `pg_sequence_last_value`
    Last,
    /// `has_table_privilege` and its kind
    May(&'static Right),
    /// None at all. There are no comments, for example.
    Nothing,
    /// False for everything, such as `row_security_active`
    Never,
    /// `to_regclass` and its kind, which give a value of this type or NULL
    Number(Type),
    /// `current_schemas`
    Path,
    /// `pg_relation_is_publishable`
    Published,
    /// `pg_get_serial_sequence`
    Sequence,
    PartitionConstraint,
    /// satisfies_hash_partition checks the type before hashing the key.
    HashPartition(Type),
    PartitionKey,
    PartitionRoot,
    PartitionAncestors,
    PartitionTree(Option<usize>),
    /// `pg_get_triggerdef`
    Trigger,
    /// `format_type`
    Type,
    /// `oidvectortypes`
    Types,
    /// `pg_get_userbyid`
    User,
    /// Whether a query finds something by its name alone, if this table of the catalog has it
    Visible(&'static str),
    /// `pg_get_viewdef`
    View,
}

/// The name of a function such as `has_table_privilege`, the type that its objects have as numbers, and what can be allowed.
/// If the flag is set, a column stands behind the object.
type Right = (&'static str, Type, &'static str, bool);

const RIGHTS: [Right; 6] = [
    ("pg_has_role", Type::Regrole, "MEMBER USAGE SET", false),
    ("has_any_column_privilege", Type::Regclass, "SELECT INSERT UPDATE REFERENCES", false),
    ("has_column_privilege", Type::Regclass, "SELECT INSERT UPDATE REFERENCES", true),
    ("has_schema_privilege", Type::Regnamespace, "CREATE USAGE", false),
    ("has_sequence_privilege", Type::Regclass, "USAGE SELECT UPDATE", false),
    ("has_table_privilege", Type::Regclass, "SELECT INSERT UPDATE DELETE TRUNCATE REFERENCES TRIGGER MAINTAIN", false),
];

/// The ways to call such a function. A user can stand in front, and everything else has a name or a number.
pub fn ways(name: &str, count: usize) -> Vec<Way> {
    let found = RIGHTS
        .iter()
        .find(|right| right.0 == name)
        .filter(|right| (2..=3).contains(&count.saturating_sub(usize::from(right.3))));
    let way = |right: &'static Right, object: Type, column: Type| {
        let mut kinds = vec![Type::Text; count - 2 - usize::from(right.3)];
        kinds.push(object);
        kinds.extend(right.3.then_some(column));
        kinds.push(Type::Text);
        (kinds, Type::Bool, Op::System(Fact::May(right)))
    };
    let columns = |right: &Right| if right.3 { &[Type::Text, Type::Int2][..] } else { &[Type::Text] };
    let both = |right| {
        [Type::Text, Type::Oid].map(|object| columns(right).iter().map(move |column| way(right, object, *column)))
    };
    let mut ways: Vec<_> = found.into_iter().flat_map(both).flatten().collect();
    if found.is_some_and(|right| count == 3 + usize::from(right.3)) {
        for i in 0..ways.len() {
            let (mut args, kind, op) = ways[i].clone();
            args[0] = Type::Oid;
            ways.push((args, kind, op));
        }
    }
    ways
}

/// The names of PostgreSQL's encodings, of which the first has the number 0. A database here always has UTF8.
const ENCODINGS: &str = "SQL_ASCII EUC_JP EUC_CN EUC_KR EUC_TW EUC_JIS_2004 UTF8 MULE_INTERNAL LATIN1 LATIN2 LATIN3 \
    LATIN4 LATIN5 LATIN6 LATIN7 LATIN8 LATIN9 LATIN10 WIN1256 WIN1258 WIN866 WIN874 KOI8R WIN1251 WIN1252 ISO_8859_5 \
    ISO_8859_6 ISO_8859_7 ISO_8859_8 WIN1250 WIN1253 WIN1254 WIN1255 WIN1257 KOI8U SJIS BIG5 GBK UHC GB18030 JOHAB \
    SHIFT_JIS_2004";

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// The composite form returned by SELECT pg_partition_tree(...).
fn tree_record(row: &Row) -> Value {
    let fields = TREE_FIELDS
        .iter()
        .zip(row)
        .map(|((_, kind), value)| {
            let Some(field) = kind.print(value) else { return String::new() };
            if field.contains(['"', '\\', ',', '(', ')']) || field.contains(char::is_whitespace) {
                format!("\"{}\"", field.replace('"', "\"\"").replace('\\', "\\\\"))
            } else {
                field
            }
        })
        .collect::<Vec<_>>();
    text(&format!("({})", fields.join(",")))
}

fn int(number: impl TryInto<i64>) -> Value {
    Value::Int(number.try_into().unwrap_or(0))
}

fn number(value: &Value) -> i64 {
    if let Value::Int(number) = value { *number } else { 0 }
}

fn word(value: &Value) -> Result<Option<&str>, Error> {
    if let Value::Text(word) = value { check_text(word).map(Some) } else { Ok(None) }
}

/// What a question gives whose answer is always yes, if it is about something that there is
fn if_there(is_there: bool) -> Value {
    if is_there { Value::Flag(true) } else { Value::Null }
}

// ---- The file

/// The type of a column. What LemmaDB doesn't have is shown as a text.
fn kind(name: &str) -> Type {
    match name {
        "sql_identifier" => Type::Name,
        "character_data" => Type::Varchar(None),
        "yes_or_no" => Type::Varchar(Some(3)),
        "cardinal_number" => Type::Int4,
        "time_stamp" => TIMESTAMPTZ.keeping(2),
        _ => Type::named(name).unwrap_or(if name.ends_with("[]") { Type::Text.array() } else { Type::Text }),
    }
}

/// A value in a row, or behind the type of a column
fn value(word: &str, kind: Type) -> Value {
    let word = word.strip_prefix('\'').and_then(|word| word.strip_suffix('\'')).unwrap_or(word);
    if word == "NULL" {
        return Value::Null;
    }
    if kind == Type::Regproc {
        let number = word.parse().expect("a function has a number");
        return named_number(number, PROCEDURES.get(&number).unwrap_or(&"-"));
    }
    let word = if kind.is_vector() { word.replace(',', " ") } else { word.to_string() };
    kind.parse(&word).expect("a value has the type of its column")
}

impl System {
    /// Reads a paragraph, whose parts `tests/system.py` explains.
    fn read(name: &'static str, number: u32, lines: &str) -> System {
        let of = |sign| lines.lines().filter_map(move |line| line.strip_prefix(sign));
        let list = of(' ').map(str::trim_start).collect::<Vec<_>>().join(" ");
        let (mut columns, mut same, mut kinds) = (Vec::new(), Vec::new(), Vec::new());
        let mut originals = Vec::new();
        for column in list.split(", ") {
            let (name, rest) = column.split_once(' ').expect("a column has a type");
            let (word, fixed) = rest.split_once('=').map_or((rest, None), |(word, fixed)| (word, Some(fixed)));
            originals.push(match word {
                "xid" => Some((28, 4)),
                "pg_node_tree" => Some((194, -1)),
                "aclitem[]" => Some((1034, -1)),
                _ => None,
            });
            let kind = kind(word);
            columns.push(Column { origin: (number, columns.len() as u16 + 1), ..select::column(name, kind) });
            same.push(fixed.map(|fixed| value(fixed, kind)));
            kinds.extend(fixed.is_none().then_some(kind));
        }
        let mut system = System { name, number, columns, originals, same, rows: Vec::new(), view: None };
        let row = |line: &str| system.row(line.split_whitespace().zip(&kinds).map(|(word, kind)| value(word, *kind)));
        system.rows = of('|').map(row).collect();
        system.view = system.view(&of('>').map(str::trim_start).collect::<Vec<_>>().join(" "));
        system
    }

    /// The query of a view, which gives each column its name and its type
    fn view(&self, text: &str) -> Option<Select> {
        let (_, statement) = parse(text).expect("the file has SQL").pop()?;
        let Statement::Select(mut select) = statement else { return None };
        let mut items = select.items.into_iter();
        let mut next = || match items.next() {
            Some(Item::Expr(expr, _)) => expr,
            _ => panic!("the query of {} has an item for each column", self.name),
        };
        let item = |(column, same): (&Column, &Option<Value>)| {
            let fixed = |value| column.kind.print(value).map_or(Node::Null, Node::Text);
            let expr = same.as_ref().map_or_else(&mut next, |value| Expr { at: 0, node: fixed(value) });
            let node = Node::Cast(Box::new(expr), column.kind);
            Item::Expr(Expr { at: 0, node }, Some(Name::new(&column.name, 0)))
        };
        select.items = self.columns.iter().zip(&self.same).map(item).collect();
        Some(*select)
    }

    /// The names of its schema and of itself
    pub fn names(&self) -> (&'static str, &'static str) {
        both(self.name)
    }

    /// Whether a column has the number or the name of a table that its row is about, or of a part of that table
    pub fn is_about_table(&self, column: usize) -> bool {
        const ABOUT: &str =
            "oid attrelid adrelid conrelid indrelid indexrelid seqrelid objid relname tablename viewname indexname";
        ABOUT.split(' ').any(|about| about == self.columns[column].name)
    }

    /// A row with these values in the columns that don't have the same one in all rows
    fn row(&self, values: impl IntoIterator<Item = Value>) -> Row {
        let mut values = values.into_iter();
        let mut next = || values.next().unwrap_or(Value::Null);
        self.same.iter().map(|same| same.as_ref().map_or_else(&mut next, copy_value)).collect()
    }
}

/// The names of the schema and of the table that a name in the file or in a query stands for. Without a schema, the
/// catalog comes before the tables of the user.
fn both(name: &str) -> (&str, &str) {
    name.split_once('.').unwrap_or(("pg_catalog", name))
}

fn is_same(name: &Name, own: &str) -> bool {
    both(own) == (name.schema.as_deref().unwrap_or("pg_catalog"), &name.text)
}

/// The table of the catalog that a query means
pub fn system(name: &Name) -> Option<&'static System> {
    // Every run of a query asks this about each of its tables, and nearly all of them belong to the user.
    let is_possible = match name.schema.as_deref() {
        None | Some("pg_catalog") => name.text.starts_with("pg_"),
        Some(schema) => schema == "information_schema",
    };
    SYSTEMS.0.iter().find(|system| is_possible && is_same(name, system.name))
}

/// The function of the catalog that a call in FROM means, if it is one with a query
pub fn function(call: &Call) -> Option<&'static System> {
    let is_it = |it: &&System| it.name.strip_suffix("()").is_some_and(|own| is_same(&call.name, own));
    SYSTEMS.1.iter().find(is_it).filter(|_| call.args.is_empty() && call.is_plain())
}

/// Whether PostgreSQL has this one in its catalog and LemmaDB doesn't
pub fn is_missing(name: &Name) -> bool {
    SYSTEMS.2.iter().any(|own| is_same(name, own))
}

/// The names of the functions in pg_proc, by their numbers. The rows of the other tables only have the numbers.
static PROCEDURES: LazyLock<HashMap<u32, &str>> = LazyLock::new(|| {
    let lines = include_str!("system.txt").lines().skip_while(|line| !line.starts_with("pg_proc "));
    let rows = lines.take_while(|line| !line.is_empty()).filter_map(|line| line.strip_prefix("| "));
    let words =
        |row: &'static str| row.split_once(' ').and_then(|(number, rest)| Some((number, rest.split_once(' ')?.0)));
    rows.filter_map(words).map(|(number, name)| (number.parse().expect("a function has a number"), name)).collect()
});

// ---- What has a number

/// What a part of a table is
#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    /// The table itself
    Table,
    Composite,
    /// One with a query in the place of a table
    View,
    Index,
    /// One with an entry of its own in the place of a table, or the one behind a column
    Sequence,
    Check,
    NotNull,
    /// A primary key or a unique constraint
    Key,
    Foreign,
    Default,
}

pub(super) const TREE_FIELDS: [(&str, Type); 4] =
    [("relid", Type::Regclass), ("parentrelid", Type::Regclass), ("isleaf", Type::Bool), ("level", Type::Int4)];

const RELATIONS: &[What] = &[What::Composite, What::Table, What::View, What::Index, What::Sequence];
const CONSTRAINTS: &[What] = &[What::Check, What::NotNull, What::Key, What::Foreign];

#[derive(Clone)]
struct Part {
    what: What,
    /// Which of the columns, the checks or the indexes of the table it is
    at: usize,
    name: String,
    number: u32,
}

/// A table, which is the first of its own parts
#[derive(Clone)]
struct Listed {
    schema: &'static str,
    table: Arc<Table>,
    parts: Vec<Part>,
}

/// The tables of the catalog, which it lists too
static OWN: LazyLock<Vec<Listed>> = LazyLock::new(|| {
    let listed = |system: &System| {
        let (schema, name) = system.names();
        let column = |column: &Column| ColumnDef::new(Name::new(&column.name, 0), column.kind);
        let columns = system.columns.iter().map(column).collect();
        let (name, number) = (name.to_string(), system.number);
        let what = if number < VIEWS { What::Table } else { What::View };
        let table = Arc::new(Table { name: name.clone(), columns, ..Table::default() });
        Listed { schema, table, parts: vec![Part { what, at: 0, name, number }] }
    };
    SYSTEMS.0.iter().map(listed).collect()
});

pub(super) enum TypeEntry {
    Enum(super::enums::Labels),
    Domain(u64, Name, Box<super::domains::Domain>),
    Relation(String),
    Standalone(u64, Arc<Table>),
}

/// Each user type has two consecutive numbers, the type first and its array second.
#[derive(Clone)]
struct UserType {
    oid: u32,
    schema: String,
    name: String,
    array: String,
    relation: Option<u32>,
    owner: Option<String>,
    labels: Vec<(u32, String, f32)>,
    domain: Option<Box<super::domains::Domain>>,
}

impl UserType {
    fn composite(it: &Listed, oid: u32) -> Self {
        Self {
            oid,
            schema: it.namespace().into(),
            name: super::schema::bare(&it.table.name).into(),
            array: String::new(),
            relation: Some(it.parts[0].number),
            owner: it.table.owner.clone(),
            labels: Vec::new(),
            domain: None,
        }
    }

    fn rows(&self, system: &System, login: &Login) -> [Row; 2] {
        let is_row = self.relation.is_some();
        let (align, routines) = if is_row { ("d", [2290, 2291, 2402, 2403]) } else { ("i", [3506, 3507, 3532, 3533]) };
        let owner = if is_row { self.owner.as_deref().map_or_else(|| login_oid(login), role_oid) } else { OWNER };
        let procedure = |id| named_number(id, PROCEDURES.get(&id).unwrap_or(&"-"));
        let make = |list| {
            let (name, length, kind, category) = match (list, is_row) {
                (true, _) => (&self.array, -1, "b", "A"),
                (_, true) => (&self.name, -1, "c", "C"),
                _ => (&self.name, 4, "e", "E"),
            };
            let io = if list { [750, 751, 2400, 2401] } else { routines };
            let mut row = system.row([
                int(self.oid + u32::from(list)),
                text(name),
                int(length),
                Value::Flag(!list && !is_row),
                text(kind),
                text(category),
                Value::Flag(false),
                int(if list { 0 } else { self.relation.unwrap_or(0) }),
                procedure(if list { 6179 } else { 0 }),
                int(if list { self.oid } else { 0 }),
                int(if list { 0 } else { self.oid + 1 }),
                procedure(io[0]),
                procedure(io[1]),
                procedure(io[2]),
                procedure(io[3]),
                procedure(0),
                procedure(0),
                procedure(if list { 3816 } else { 0 }),
                text(align),
                text(if list || is_row { "x" } else { "p" }),
                int(0),
            ]);
            // The file supplies the namespace and owner only for built-in types.
            row[2] = int(namespace_oid(&self.schema));
            row[3] = int(owner);
            if let Some(domain) = &self.domain {
                domain_type(&mut row, domain, list, system);
            }
            row
        };
        [make(false), make(true)]
    }

    fn links(&self, listing: &Listing) -> Vec<Row> {
        let link =
            |id, class, parent, how| vec![int(1247), int(id), int(0), int(class), int(parent), int(0), text(how)];
        let mut rows = vec![link(self.oid + 1, 1247, self.oid, "i")];
        if let Some(table) = self.relation {
            if listing.part(table).is_some_and(|(_, part)| part.what == What::Composite) {
                rows.push(vec![int(1259), int(table), int(0), int(1247), int(self.oid), int(0), text("i")]);
            } else {
                rows.insert(0, link(self.oid, 1259, table, "i"));
                return rows;
            }
        }
        rows.insert(0, link(self.oid, 2615, namespace_oid(&self.schema), "n"));
        rows
    }

    fn has(&self, oid: u32) -> bool {
        self.oid == oid || self.oid + 1 == oid
    }
}

/// A domain uses the storage and output routines of its base, with separate input checks.
fn domain_type(row: &mut Row, domain: &super::domains::Domain, array: bool, system: &System) {
    let oid = domain.base.oid();
    let Some(base) = system.rows.iter().find(|row| number(&row[0]) == i64::from(oid)) else { return };
    if array {
        if matches!(&base[22], Value::Text(align) if align == b"d") {
            row[22] = text("d");
        }
        row[28] = copy_value(&base[28]);
        return;
    }
    for at in [4, 5, 7, 10, 16, 18, 22, 23, 28] {
        row[at] = copy_value(&base[at]);
    }
    row[6] = text("d");
    row[15] = named_number(2597, "domain_in");
    row[17] = named_number(2598, "domain_recv");
    row[24] = Value::Flag(domain.required.is_some());
    row[25] = int(oid);
    row[26] = int(domain.base.modifier());
    row[27] = int(u8::from(domain.base.element().is_some()));
    row[30] = domain.default.as_ref().map_or(Value::Null, |expr| text(&written(expr, domain.base)));
}

/// An explicit type can take the name of a previous type's implicit array.
fn name_arrays(types: &mut [UserType]) {
    let mut names = HashSet::new();
    let mut arrays = HashMap::<String, usize>::new();
    for at in 0..types.len() {
        let (before, now) = types.split_at_mut(at);
        let item = &mut now[0];
        let qualified = |name: &str| super::schema::join(&item.schema, name);
        let name = qualified(&item.name);
        names.insert(name.clone());
        let mut array_name = || {
            let mut array = format!("_{}", super::lex::clip(&item.name, 62));
            let mut suffix = 0;
            while !names.insert(qualified(&array)) {
                suffix += 1;
                let ending = format!("_{suffix}");
                array = format!("_{}{ending}", super::lex::clip(&item.name, 62 - ending.len()));
            }
            array
        };
        if let Some(earlier) = arrays.remove(&name) {
            before[earlier].array = array_name();
            arrays.insert(qualified(&before[earlier].array), earlier);
        }
        item.array = array_name();
        arrays.insert(qualified(&item.array), at);
    }
}

fn routine_oid(id: u64) -> u32 {
    FIRST + id as u32
}

impl Routine {
    fn procedure(&self, id: u64, system: &System) -> Row {
        let args = self.types().iter().map(|kind| int(kind.oid())).collect();
        let mut row = system.row([
            int(routine_oid(id)),
            text(&self.name.text),
            named_number(0, "-"),
            text(if self.immutable { "i" } else { "v" }),
            int(self.params.len()),
            int(if self.trigger { 2279 } else { self.result.oid() }),
            vector(args),
            text(&self.body),
        ]);
        // system.txt takes these values from the built-in procedures.
        row[2] = int(namespace_oid(self.schema()));
        row[3] = int(self.owner.as_deref().map_or(OWNER, role_oid));
        row[4] = int(if self.pl { 14053 } else { 14 });
        row[5] = int(super::types::from_float(100.0));
        row[12] = Value::Flag(false);
        row[15] = text("u");
        if self.params.iter().any(|(name, _)| name.is_some()) {
            let names =
                self.params.iter().map(|(name, _)| name.as_ref().map_or_else(|| text(""), |name| text(&name.text)));
            row[22] = Array::list(names).map_or(Value::Null, |a| a.keep(Type::Text));
        }
        row
    }

    fn information(&self, id: u64, login: &Login, system: &System, owner: bool) -> Row {
        let kind = self.result;
        let short = super::bind::short_name(kind);
        system
            .columns
            .iter()
            .map(|column| match column.name.as_str() {
                "specific_catalog" | "routine_catalog" | "type_udt_catalog" => text(&login.database),
                "specific_schema" | "routine_schema" => text(self.schema()),
                "specific_name" => text(&format!("{}_{}", self.name.text, routine_oid(id))),
                "routine_name" => text(&self.name.text),
                "routine_type" => text("FUNCTION"),
                "data_type" if kind.element().is_some() => text("ARRAY"),
                "data_type" => text(if self.trigger { "trigger" } else { kind.name() }),
                "type_udt_schema" => text("pg_catalog"),
                "type_udt_name" if kind.element().is_some() => text(&format!("_{short}")),
                "type_udt_name" => text(if self.trigger { "trigger" } else { short }),
                "dtd_identifier" => text("0"),
                "routine_body" => text(if self.pl { "EXTERNAL" } else { "SQL" }),
                "routine_definition" if owner => text(&self.body),
                "external_language" => text(if self.pl { "PLPGSQL" } else { "SQL" }),
                "parameter_style" => text("GENERAL"),
                "is_deterministic" => text(if self.immutable { "YES" } else { "NO" }),
                "sql_data_access" => text("MODIFIES"),
                "is_null_call" | "is_udt_dependent" | "as_locator" => text("NO"),
                "schema_level_routine" => text("YES"),
                "max_dynamic_result_sets" => int(0),
                "security_type" => text("INVOKER"),
                _ => Value::Null,
            })
            .collect()
    }
}

/// All tables that a transaction sees, and the numbers of all that they consist of
#[derive(Clone)]
pub struct Listing {
    pub(super) functions: Vec<(u64, Routine)>,
    types: Vec<UserType>,
    row_types: HashMap<u32, u32>,
    namespaces: Vec<String>,
    schema_owners: HashMap<String, String>,
    roles: Vec<(String, bool, bool)>,
    memberships: Vec<super::roles::Membership>,
    tables: Vec<Listed>,
    /// The place of a table and of one of its parts, by the number of that
    places: HashMap<u32, (usize, usize)>,
    /// Why one of the tables isn't among them, if this version can't read its definition
    unread: Option<Error>,
    /// Whether the columns of views have their types, which only their queries know
    is_settled: bool,
}

/// The number that something gets if nothing else has it. Clients may keep numbers for as long as they like, so this has
/// to stay as it is.
fn wanted(what: What, table: &str, name: &str) -> u32 {
    let key = match what {
        // No two relations have the same name.
        What::Composite | What::Table | What::View | What::Index | What::Sequence => name.to_string(),
        What::Default => format!("{table}\0{name}\0default"),
        _ => format!("{table}\0{name}"),
    };
    // This hash is known as FNV-1a.
    let hash = key.bytes().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193));
    FIRST + hash % (i32::MAX as u32 - FIRST)
}

/// What a table consists of, in the order in which PostgreSQL makes that
fn parts(table: &Table) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut add = |what, at, name: &str| {
        let number = if table.temporary() {
            wanted(what, &table.name, &format!("pg_temp\0{name}"))
        } else {
            wanted(what, &table.name, name)
        };
        parts.push(Part { what, at, name: name.to_string(), number });
    };
    let what = match (&table.sequence, &table.view) {
        (None, None) if table.standalone => What::Composite,
        (None, None) => What::Table,
        (None, _) => What::View,
        _ => What::Sequence,
    };
    add(what, 0, &table.name);
    table.indexes.iter().enumerate().for_each(|(at, index)| add(What::Index, at, &index.name));
    table.checks.iter().enumerate().for_each(|(at, check)| add(What::Check, at, &check.name.text));
    table.foreign.iter().enumerate().for_each(|(at, key)| add(What::Foreign, at, &key.name.text));
    let mut names = Vec::new();
    for (at, column) in table.columns.iter().enumerate().filter(|(_, column)| column.not_null) {
        let is_taken = |name: &str| table.has_constraint(name) || names.iter().any(|it| it == name);
        let name = free_name(&table.name, &column.name.text, "not_null", is_taken);
        add(What::NotNull, at, &name);
        names.push(name);
    }
    let keys = table.indexes.iter().enumerate().filter(|(_, index)| index.is_key);
    keys.for_each(|(at, index)| add(What::Key, at, &index.name));
    for (at, column) in table.columns.iter().enumerate() {
        if let Some(sequence) = table.counting(at) {
            add(What::Sequence, at, &sequence.name);
        }
        if is_filled(column) {
            add(What::Default, at, &column.name.text);
        }
    }
    parts
}

pub fn not_null_constraint(table: &Table, name: &str) -> bool {
    parts(table).iter().any(|part| part.what == What::NotNull && part.name == name)
}

/// All values that a column can have if a condition is true. `None` if that doesn't say it
fn values(pred: &Pred, column: usize) -> Option<Vec<Value>> {
    match pred {
        Pred::Compare(at, 0, value) if *at == column => Some(vec![copy_value(value)]),
        Pred::Or(one, other) => Some(values(one, column)?.into_iter().chain(values(other, column)?).collect()),
        Pred::And(one, other) => values(one, column).or_else(|| values(other, column)),
        _ => None,
    }
}

/// The parts of these tables that are one of these
fn parts_of<'l>(tables: Vec<&'l Listed>, what: &'static [What]) -> impl Iterator<Item = (&'l Listed, &'l Part)> {
    let all = tables.into_iter().flat_map(|it| it.parts.iter().map(move |part| (it, part)));
    all.filter(|(_, part)| what.contains(&part.what))
}

/// Gives each of them the number that it wants, or the next free one. Where two want the same number, their names say who
/// gets it, and not which of them was there first.
fn numbered<T: Ord>(mut all: Vec<(u32, T)>) -> HashMap<u32, T> {
    all.sort_unstable();
    let mut numbered = HashMap::with_capacity(all.len());
    for (mut number, it) in all {
        while numbered.contains_key(&number) {
            number += 1;
        }
        numbered.insert(number, it);
    }
    numbered
}

fn role_oid(name: &str) -> u32 {
    wanted(What::Table, name, name)
}

fn login_oid(login: &Login) -> u32 {
    match login.user.as_str() {
        "postgres" => OWNER,
        "pg_database_owner" => PUBLIC_OWNER,
        name => role_oid(name),
    }
}

/// These are catalog identities. The server still authenticates the login.
fn roles(login: &Login) -> impl Iterator<Item = (u32, &str)> {
    let id = login_oid(login);
    [(OWNER, "postgres"), (PUBLIC_OWNER, "pg_database_owner")]
        .into_iter()
        .chain((id != OWNER && id != PUBLIC_OWNER).then_some((id, login.user.as_str())))
}

/// The rows of `pg_database`. Nobody can connect to a template here.
fn databases(login: &Login) -> Result<Vec<Row>, Error> {
    let mut all = vec![(1, "template1".to_string()), (4, "template0".to_string())];
    for name in login.databases()? {
        all.push((if name == ALWAYS { 5 } else { wanted(What::Table, &name, &name) }, name));
    }
    let mut all: Vec<_> = numbered(all).into_iter().map(|(number, name)| (name, number)).collect();
    all.sort_unstable();
    let row = |(name, number): (String, u32)| {
        let is_template = number < 5;
        let owner = if is_template { OWNER } else { login_oid(login) };
        vec![int(number), text(&name), int(owner), Value::Flag(is_template), Value::Flag(!is_template)]
    };
    Ok(all.into_iter().map(row).collect())
}

impl Listing {
    pub(super) fn partitions(&self, parent: &str) -> Result<Vec<Arc<Table>>, Error> {
        if let Some(error) = &self.unread {
            return Err(error.clone());
        }
        Ok(self
            .tables
            .iter()
            .filter(|it| it.table.bound.as_ref().is_some_and(|(_, b)| b.parent.text == parent))
            .map(|it| it.table.clone())
            .collect())
    }

    pub fn new(tables: Vec<Arc<Table>>, unread: Option<Error>) -> Listing {
        let is_settled = tables.iter().all(|table| table.view.is_none());
        let listed = |table: Arc<Table>| Listed { schema: "public", parts: parts(&table), table };
        let mut tables: Vec<_> = tables.into_iter().map(listed).collect();
        let mut all = Vec::new();
        for (at, Listed { table, parts, .. }) in tables.iter().enumerate() {
            all.extend(parts.iter().enumerate().map(|(n, part)| (part.number, (&part.name, &table.name, at, n))));
        }
        let places = numbered(all).into_iter().map(|(number, (.., at, part))| (number, (at, part)));
        let places: HashMap<_, _> = places.collect();
        places.iter().for_each(|(number, (at, part))| tables[*at].parts[*part].number = *number);
        Listing {
            functions: Vec::new(),
            types: Vec::new(),
            row_types: HashMap::new(),
            namespaces: Vec::new(),
            schema_owners: HashMap::new(),
            tables,
            places,
            unread,
            is_settled,
            roles: Vec::new(),
            memberships: Vec::new(),
        }
    }

    pub(super) fn with_types(mut self, entries: Result<Vec<TypeEntry>, Error>) -> Self {
        let entries = match entries {
            Ok(entries) => entries,
            Err(error) => {
                self.unread.get_or_insert(error);
                return self;
            }
        };
        let mut all = Vec::new();
        for entry in entries {
            let at = self.types.len();
            match entry {
                TypeEntry::Standalone(id, table) => {
                    let Some((it, part)) = self.named(&table.name) else { continue };
                    let oid = Type::Composite(id as u32).oid();
                    let item = UserType::composite(it, oid);
                    self.row_types.insert(part.number, oid);
                    self.types.push(item);
                }
                TypeEntry::Relation(name) => {
                    let Some((it, part)) = self.named(&name) else { continue };
                    if !matches!(part.what, What::Table | What::View) {
                        continue;
                    }
                    // Engine table numbers survive a rename. Keep the high half of the OID range for row types.
                    if it.table.number >= 1 << 29 {
                        self.unread.get_or_insert_with(|| Error::unsupported("more row type identifiers"));
                        return self;
                    }
                    let oid = 0x8000_0000 + 2 * it.table.number as u32;
                    let item = UserType::composite(it, oid);
                    self.row_types.insert(part.number, oid);
                    self.types.push(item);
                }
                TypeEntry::Domain(id, name, domain) => {
                    self.types.push(UserType {
                        // Enum and domain definitions share the same catalog row number space.
                        oid: Type::Enum(id as u32).oid(),
                        name: name.text,
                        schema: name.schema.unwrap_or_else(|| "public".into()),
                        array: String::new(),
                        relation: None,
                        owner: None,
                        labels: Vec::new(),
                        domain: Some(domain),
                    });
                }
                TypeEntry::Enum(item) => {
                    let oid = Type::Enum(item.id as u32).oid();
                    let labels = item
                        .labels
                        .into_iter()
                        .zip(item.order)
                        .enumerate()
                        .map(|(n, (label, (index, value)))| {
                            let key = format!("enum\0{oid}\0{index}");
                            all.push((wanted(What::Table, "", &key), (at, n)));
                            (0, label, value)
                        })
                        .collect();
                    self.types.push(UserType {
                        oid,
                        name: item.name.text,
                        schema: item.name.schema.unwrap_or_else(|| "public".into()),
                        domain: None,
                        array: String::new(),
                        relation: None,
                        owner: None,
                        labels,
                    });
                }
            }
        }
        for (number, (at, n)) in numbered(all) {
            self.types[at].labels[n].0 = number;
        }
        name_arrays(&mut self.types);
        self
    }

    pub(super) fn trigger_function(&self, name: &Name) -> Option<&(u64, Routine)> {
        self.functions.iter().find(|(_, routine)| {
            routine.name.text == name.text
                && routine.schema() == name.schema.as_deref().unwrap_or("public")
                && routine.params.is_empty()
        })
    }

    pub(super) fn with_functions(mut self, functions: Result<Vec<(u64, Routine)>, Error>) -> Self {
        match functions {
            Ok(rows) => self.functions = rows,
            Err(error) => {
                self.unread.get_or_insert(error);
            }
        }
        self
    }

    pub fn with_namespaces(mut self, namespaces: Vec<String>, owners: HashMap<String, String>) -> Self {
        self.schema_owners = owners;
        self.namespaces = namespaces;
        self
    }

    pub fn with_roles(mut self, roles: Vec<(String, bool, bool)>, memberships: Vec<super::roles::Membership>) -> Self {
        self.memberships = memberships;
        self.roles = roles;
        self
    }

    pub fn references<'a>(&'a self, parent: &'a str) -> impl Iterator<Item = &'a Arc<Table>> {
        self.tables
            .iter()
            .filter(move |it| it.table.bound.is_none() && it.table.foreign.iter().any(|key| key.parent.text == parent))
            .map(|it| &it.table)
    }

    /// Whatever has this number
    fn part(&self, number: u32) -> Option<(&Listed, &Part)> {
        let own = || OWN.iter().find(|it| it.parts[0].number == number).map(|it| (it, &it.parts[0]));
        let (at, part) = match self.places.get(&number) {
            Some(place) => place,
            None => return own(),
        };
        Some((&self.tables[*at], &self.tables[*at].parts[*part]))
    }

    /// A root has no parent. A standalone index on a leaf has no place in the tree.
    fn partition(&self, value: &Value) -> Option<(&Part, Option<&Part>)> {
        let Value::Text(id) = value else { return None };
        let (it, part) = self.part(number_in(id))?;
        if !matches!(part.what, What::Table | What::Index) {
            return None;
        }
        if it.table.partition_key.is_some() {
            return Some((part, None));
        }
        let parent = it.partition_parent(part)?;
        Some((part, Some(self.named(parent)?.1)))
    }

    /// A temporary name can't change a permanent table's number, even on a hash collision.
    fn for_session(&self, temporary: &super::temporary::Temporary) -> Listing {
        let mut listing = self.clone();
        let mut tables: Vec<_> = temporary.tables().collect();
        let permanent = listing.types.len();
        let mut used = HashSet::new();
        tables.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        for table in tables {
            let mut parts = parts(&table);
            for (at, part) in parts.iter_mut().enumerate() {
                while listing.places.contains_key(&part.number) {
                    part.number += 1;
                }
                listing.places.insert(part.number, (listing.tables.len(), at));
            }
            let it = Listed { schema: "pg_temp", table, parts };
            let mut oid = 0xc000_0000 | ((it.parts[0].number & 0x1fff_ffff) << 1);
            while !used.insert(oid) {
                oid = 0xc000_0000 | oid.wrapping_add(2);
            }
            listing.row_types.insert(it.parts[0].number, oid);
            listing.types.push(UserType::composite(&it, oid));
            listing.tables.push(it);
        }
        name_arrays(&mut listing.types[permanent..]);
        listing
    }

    fn temporary(&self, name: &str) -> Option<&Part> {
        self.tables
            .iter()
            .rev()
            .take_while(|it| it.table.temporary())
            .flat_map(|it| &it.parts)
            .find(|part| RELATIONS.contains(&part.what) && part.name == name)
    }

    /// The permanent relation with this name. A collision puts it behind its preferred number.
    fn named(&self, name: &str) -> Option<(&Listed, &Part)> {
        let first = wanted(What::Table, name, name);
        let places = (first..).map_while(|number| self.places.get(&number));
        let mut all = places.map(|(at, part)| (&self.tables[*at], &self.tables[*at].parts[*part]));
        all.find(|(it, part)| !it.table.temporary() && RELATIONS.contains(&part.what) && part.name == name)
    }

    /// The column that a sequence is dropped with, and whether that is an identity
    fn owner<'l>(&'l self, it: &'l Listed, part: &Part) -> Option<(&'l Listed, usize, bool)> {
        let Some(sequence) = &it.table.sequence else {
            return Some((it, part.at, it.table.columns[part.at].identity != Some(Identity::Serial)));
        };
        let (table, column) = sequence.owner.as_ref()?;
        let (owner, _) = self.named(&table.text)?;
        let at = owner.table.column(&column.text)?;
        Some((owner, at, owner.table.columns[at].called() == Some(&sequence.name)))
    }

    /// The rows of `pg_depend`: which constraint an index belongs to, and which column a sequence
    fn links(&self, (it, part): (&Listed, &Part)) -> Option<Row> {
        let (number, class, of, column, letter) = match part.what {
            What::Key => (it.index_of(part)?.number, 2606, part.number, 0, "i"),
            _ => {
                let (table, at, is_identity) = self.owner(it, part)?;
                (part.number, 1259, table.parts[0].number, at + 1, if is_identity { "i" } else { "a" })
            }
        };
        Some(vec![int(1259), int(number), int(0), int(class), int(of), int(column), text(letter)])
    }

    pub fn count(&self) -> usize {
        self.tables.len()
    }

    /// The tables that a row of this one can be about if it meets these conditions
    fn tables_of(&self, system: &System, preds: &[Pred]) -> Vec<&Listed> {
        let mut columns = (0..system.columns.len()).filter(|at| system.is_about_table(*at));
        let Some(values) = columns.find_map(|at| preds.iter().find_map(|pred| values(pred, at))) else {
            return OWN.iter().chain(&self.tables).collect();
        };
        let mut found: Vec<&Listed> = Vec::new();
        for value in values {
            match value {
                Value::Int(number) => found.extend(self.part(number as u32).map(|it| it.0)),
                Value::Text(name) => {
                    let name = String::from_utf8_lossy(&name);
                    found.extend(OWN.iter().filter(|it| it.table.name == name));
                    found.extend(
                        self.tables
                            .iter()
                            .filter(|it| it.parts.iter().any(|part| super::schema::bare(&part.name) == name)),
                    );
                }
                _ => {}
            }
        }
        found.sort_unstable_by_key(|it| it.parts[0].number);
        found.dedup_by_key(|it| it.parts[0].number);
        found
    }

    fn domain_of(&self, column: &ColumnDef) -> Option<&UserType> {
        let name = column.domain.as_ref()?;
        let schema = name.schema.as_deref().unwrap_or("public");
        self.types.iter().find(|t| t.domain.is_some() && t.name == name.text && t.schema == schema)
    }

    fn domain_constraints(&self) -> impl Iterator<Item = DomainConstraint<'_>> {
        let mut id = 0x8000_0000u32;
        self.types
            .iter()
            .filter_map(|item| Some((item, item.domain.as_ref()?)))
            .flat_map(|(item, domain)| {
                let required = domain.required.as_ref().map(|label| (label, None));
                let checks = domain.checks.iter().map(|(label, expr)| (label, Some(expr)));
                required.into_iter().chain(checks).map(move |(label, expr)| (item, label, expr))
            })
            .map(move |(item, label, expr)| {
                id += 1;
                DomainConstraint { id, item, label, expr }
            })
    }

    fn type_links(&self) -> impl Iterator<Item = Row> {
        self.tables.iter().flat_map(move |it| {
            it.table.columns.iter().enumerate().filter_map(move |(at, column)| {
                let oid = match column.kind {
                    Type::Enum(_) | Type::Composite(_) => column.kind.oid(),
                    _ => self.domain_of(column)?.oid,
                };
                Some(vec![int(1259), it.number(), int(at + 1), int(1247), int(oid), int(0), text("n")])
            })
        })
    }

    /// The rows of a table of the catalog, or those of them that can meet these conditions
    fn rows<'l>(
        &'l self,
        system: &'static System,
        context: &'l Context,
        preds: &[Pred],
    ) -> Result<Box<dyn Iterator<Item = Row> + 'l>, Error> {
        let login = &context.login;
        let parts = |what| parts_of(self.tables_of(system, preds), what);
        let index = &[What::Index];
        let made: Box<dyn Iterator<Item = Row>> = match system.name {
            "pg_proc" => {
                let builtin = system.rows.iter().map(|row| row.iter().map(copy_value).collect());
                return Ok(Box::new(builtin.chain(self.functions.iter().map(|(id, r)| r.procedure(*id, system)))));
            }
            "information_schema.routines" => {
                let settings = context.settings.borrow();
                let roles = settings
                    .selected_role()
                    .map(|role| super::roles::reachable(self.memberships.iter(), role, "USAGE"));
                let rows = self
                    .functions
                    .iter()
                    .map(|(id, r)| {
                        let owner = roles
                            .as_ref()
                            .is_none_or(|roles| r.owner.as_deref().is_some_and(|owner| roles.contains(owner)));
                        r.information(*id, login, system, owner)
                    })
                    .collect::<Vec<_>>();
                return Ok(Box::new(rows.into_iter()));
            }
            "pg_enum" => Box::new(self.types.iter().flat_map(|it| {
                it.labels.iter().map(|(oid, label, position)| {
                    vec![int(*oid), int(it.oid), int(super::types::from_float(f64::from(*position))), text(label)]
                })
            })),
            "pg_type" => {
                let builtin = system.rows.iter().map(|row| row.iter().map(copy_value).collect());
                return Ok(Box::new(builtin.chain(self.types.iter().flat_map(|it| it.rows(system, login)))));
            }
            "pg_attrdef" => Box::new(parts(&[What::Default]).map(|(it, part)| it.default(part))),
            "pg_attribute" => Box::new(parts(RELATIONS).flat_map(|(it, part)| it.columns(part, self))),
            "pg_depend" => Box::new(
                parts(&[What::Key, What::Sequence])
                    .filter_map(|it| self.links(it))
                    .chain(self.types.iter().flat_map(|item| item.links(self)))
                    .chain(self.type_links()),
            ),
            "pg_sequence" => Box::new(parts(&[What::Sequence]).filter_map(|(it, part)| it.counts(part))),
            "pg_auth_members" => Box::new(self.memberships.iter().enumerate().map(|(at, link)| {
                vec![
                    int(20000 + at),
                    int(role_oid(&link.group)),
                    int(role_oid(&link.member)),
                    int(link.grantor.as_deref().map_or(OWNER, role_oid)),
                    Value::Flag(link.admin),
                    Value::Flag(link.inherit),
                    Value::Flag(link.set),
                ]
            })),
            "pg_roles" => Box::new(
                roles(login)
                    .filter(|(_, name)| !self.roles.iter().any(|(role, ..)| role == name))
                    .map(|(oid, name)| {
                        let can_login = oid != PUBLIC_OWNER;
                        vec![text(name), Value::Flag(true), Value::Flag(can_login), Value::Flag(can_login), int(oid)]
                    })
                    .chain(self.roles.iter().map(|(name, inherit, allowed)| {
                        vec![
                            text(name),
                            Value::Flag(*inherit),
                            Value::Flag(false),
                            Value::Flag(*allowed),
                            int(role_oid(name)),
                        ]
                    })),
            ),
            "pg_user" => Box::new(
                roles(login)
                    .filter(|(id, name)| *id != PUBLIC_OWNER && !self.roles.iter().any(|(role, ..)| role == name))
                    .map(|(id, name)| vec![text(name), int(id)])
                    .chain(
                        self.roles
                            .iter()
                            .filter(|(_, _, yes)| *yes)
                            .map(|(name, ..)| vec![text(name), int(role_oid(name))]),
                    ),
            ),
            "pg_class" => Box::new(parts(RELATIONS).map(move |(it, part)| it.relation(part, login, self))),
            "pg_constraint" => Box::new(
                parts(CONSTRAINTS)
                    .map(|(it, part)| it.constraint(part, self))
                    .chain(self.domain_constraints().map(|constraint| constraint.row())),
            ),
            "pg_database" => Box::new(databases(login)?.into_iter()),
            "pg_partitioned_table" => Box::new(parts(&[What::Table]).filter_map(move |(it, _)| {
                let at = it.table.partition_key?;
                let kind = it.table.columns[at].kind;
                let default = self.tables.iter().find(|child| {
                    child.table.is_default_partition()
                        && child.table.bound.as_ref().is_some_and(|(_, b)| b.parent.text == it.table.name)
                });
                let (strategy, method) = match it.table.partition_by {
                    super::ast::PartitionBy::List => ("l", 403),
                    super::ast::PartitionBy::Range => ("r", 403),
                    super::ast::PartitionBy::Hash => ("h", 405),
                };
                let [_, _, _, collation] = traits(kind);
                Some(vec![
                    it.number(),
                    text(strategy),
                    int(1),
                    default.map_or(int(0), Listed::number),
                    vector(vec![int(at + 1)]),
                    vector(vec![class(kind, method)]),
                    vector(vec![collation]),
                    Value::Null,
                ])
            })),
            "pg_inherits" => {
                let mut rows = Vec::new();
                for child in &self.tables {
                    let Some((_, bounds)) = &child.table.bound else { continue };
                    let Some((parent, _)) = self.named(&bounds.parent.text) else { continue };
                    rows.push(vec![child.number(), parent.number(), int(1), Value::Flag(false)]);
                    for part in child.parts.iter().filter(|p| p.what == What::Index) {
                        if let Some(name) = &child.table.indexes[part.at].parent
                            && let Some((_, owner)) = self.named(name)
                        {
                            rows.push(vec![int(part.number), int(owner.number), int(1), Value::Flag(false)]);
                        }
                    }
                }
                Box::new(rows.into_iter())
            }
            "pg_index" => Box::new(parts(index).map(|(it, part)| it.index(part))),
            "pg_indexes" => Box::new(parts(index).map(|(it, part)| {
                vec![
                    text(it.namespace()),
                    text(super::schema::bare(&it.table.name)),
                    text(super::schema::bare(&part.name)),
                    text(&it.index_text(part, true)),
                ]
            })),
            "pg_matviews" => {
                Box::new(parts(&[What::View]).filter(|(it, _)| it.table.materialized).map(move |(it, _)| {
                    vec![
                        text(it.namespace()),
                        text(super::schema::bare(&it.table.name)),
                        text(it.table.owner.as_deref().unwrap_or(&login.user)),
                        Value::Null,
                        Value::Flag(!it.table.indexes.is_empty()),
                        Value::Flag(!it.table.no_data),
                        it.definition().map_or(Value::Null, |sql| text(&sql)),
                    ]
                }))
            }
            "information_schema.triggers" | "information_schema.triggered_update_columns" => {
                let settings = context.settings.borrow();
                let roles = settings
                    .selected_role()
                    .map(|role| super::roles::reachable(self.memberships.iter(), role, "USAGE"));
                let mut rows = Vec::new();
                for (it, _) in parts(&[What::Table]) {
                    let table = &it.table;
                    if let Some(roles) = &roles
                        && !table.owner.as_deref().is_some_and(|name| roles.contains(name))
                        && !table.grants.iter().any(|grant| {
                            grant.right != "SELECT"
                                && !grant.sequence
                                && (grant.role == "public" || roles.contains(grant.role.as_str()))
                        })
                    {
                        continue;
                    }
                    let mut order = HashMap::new();
                    for (trigger, _) in &table.triggers {
                        if system.name == "information_schema.triggered_update_columns" {
                            for column in &trigger.columns {
                                rows.push(vec![
                                    text(&login.database),
                                    text(it.namespace()),
                                    text(&trigger.name.text),
                                    text(&login.database),
                                    text(it.namespace()),
                                    text(super::schema::bare(&table.name)),
                                    text(&column.text),
                                ]);
                            }
                            continue;
                        }
                        for &event in &trigger.events {
                            if event == super::triggers::Event::Truncate {
                                continue;
                            }
                            let group = (trigger.before, trigger.row, event as i32);
                            let rank = order.entry(group).or_insert(0);
                            *rank += 1;
                            rows.push(vec![
                                text(&login.database),
                                text(it.namespace()),
                                text(&trigger.name.text),
                                text(event.name()),
                                text(&login.database),
                                text(it.namespace()),
                                text(super::schema::bare(&table.name)),
                                int(*rank),
                                Value::Null,
                                text(&format!("EXECUTE FUNCTION {}()", quoted_name(&trigger.function.text))),
                                text(trigger.level()),
                                text(trigger.timing()),
                                trigger.old_table.as_ref().map_or(Value::Null, |name| text(&name.text)),
                                trigger.new_table.as_ref().map_or(Value::Null, |name| text(&name.text)),
                            ]);
                        }
                    }
                }
                Box::new(rows.into_iter())
            }
            "pg_trigger" => Box::new(parts(&[What::Table]).flat_map(move |(it, part)| {
                it.table.triggers.iter().map(move |(trigger, enabled)| {
                    let number = wanted(What::Table, "", &trigger.key(&it.table.name));
                    let function = self.trigger_function(&trigger.function).map_or(0, |(id, _)| routine_oid(*id));
                    let flags = trigger.flags();
                    vec![
                        int(number),
                        int(part.number),
                        int(0),
                        text(&trigger.name.text),
                        int(function),
                        int(flags),
                        text(if *enabled { "O" } else { "D" }),
                        Value::Flag(false),
                        int(0),
                        int(0),
                        int(0),
                        Value::Flag(false),
                        Value::Flag(false),
                        int(0),
                        vector(
                            trigger
                                .columns
                                .iter()
                                .filter_map(|column| it.table.column(&column.text))
                                .map(|at| int(at + 1))
                                .collect(),
                        ),
                        text(""),
                        Value::Null,
                        trigger.old_table.as_ref().map_or(Value::Null, |name| text(&name.text)),
                        trigger.new_table.as_ref().map_or(Value::Null, |name| text(&name.text)),
                    ]
                })
            })),
            "pg_namespace" => {
                let temp = self.tables.last().is_some_and(|it| it.table.temporary()).then_some((
                    TEMP_SCHEMA,
                    "pg_temp",
                    OWNER,
                ));
                Box::new(
                    SCHEMAS
                        .into_iter()
                        .chain(temp)
                        .chain(self.namespaces.iter().map(move |n| {
                            (
                                namespace_oid(n),
                                n.as_str(),
                                self.schema_owners.get(n).map_or_else(|| login_oid(login), |owner| role_oid(owner)),
                            )
                        }))
                        .map(|(number, name, owner)| vec![int(number), text(name), int(owner)]),
                )
            }
            "pg_settings" => {
                Box::new(context.settings.borrow().rows(context.isolation).collect::<Vec<_>>().into_iter())
            }
            "pg_tables" => Box::new(parts(&[What::Table]).map(move |(it, _)| {
                vec![
                    text(it.namespace()),
                    text(super::schema::bare(&it.table.name)),
                    text(it.table.owner.as_deref().unwrap_or(&login.user)),
                    Value::Flag(!it.table.indexes.is_empty()),
                    Value::Flag(it.has_triggers(self)),
                ]
            })),
            "information_schema.views" => {
                Box::new(parts(&[What::View]).filter(|(it, _)| !it.table.materialized).map(move |(it, _)| {
                    let option = match it.table.view_check {
                        Some(super::ast::CheckOption::Local) => "LOCAL",
                        Some(super::ast::CheckOption::Cascaded) => "CASCADED",
                        None => "NONE",
                    };
                    let writable = if it.table.writable { "YES" } else { "NO" };
                    vec![
                        text(&login.database),
                        text(it.namespace()),
                        text(super::schema::bare(&it.table.name)),
                        it.definition().map_or(Value::Null, |sql| text(&sql)),
                        text(option),
                        text(writable),
                        text(writable),
                    ]
                }))
            }
            "pg_views" => {
                Box::new(parts(&[What::View]).filter(|(it, _)| !it.table.materialized).map(move |(it, _)| {
                    let definition = it.definition().map_or(Value::Null, |definition| text(&definition));
                    vec![
                        text(it.namespace()),
                        text(super::schema::bare(&it.table.name)),
                        text(it.table.owner.as_deref().unwrap_or(&login.user)),
                        definition,
                    ]
                }))
            }
            _ => return Ok(Box::new(system.rows.iter().map(|row| row.iter().map(copy_value).collect()))),
        };
        Ok(Box::new(made.map(|values| system.row(values))))
    }
}

// ---- The rows

/// A list as an `int2vector` or an `oidvector`
fn vector(entries: Vec<Value>) -> Value {
    Array::vector(entries).map_or(Value::Null, |array| array.keep(Type::Int8))
}

/// The numbers of columns, of which the first is 1
fn numbers(places: &[usize]) -> Vec<Value> {
    places.iter().map(|at| int(at + 1)).collect()
}

fn traits(kind: Type) -> [Value; 4] {
    if matches!(kind, Type::Composite(_)) {
        return [Value::Flag(false), text("d"), text("x"), int(0)];
    }
    if matches!(kind, Type::Enum(_)) {
        return [Value::Flag(true), text("i"), text("p"), int(0)];
    }
    TRAITS.get(&kind.oid().into()).map_or([const { Value::Null }; 4], |found| found.each_ref().map(copy_value))
}

/// The number of the operator class that an index on a column of this type uses
fn class(kind: Type, method: i64) -> Value {
    let of = match kind {
        Type::Varchar(_) => Type::Text.oid(),
        // This one is for arrays of all types.
        Type::Array(_) => 2277,
        Type::Int4MultiRange => 4537,
        _ if kind.bound().is_some() => 3831,
        _ => kind.oid(),
    };
    let classes = system(&Name::new("pg_opclass", 0)).map_or(&[][..], |system| &system.rows);
    // The type is behind the number, the method, the name, the schema, the owner and the family.
    classes
        .iter()
        .find(|row| number(&row[1]) == method && number(&row[6]) == i64::from(of))
        .map_or(int(0), |row| copy_value(&row[0]))
}

impl Part {
    /// Whether it is a table, a view or an index, as `relkind` says it
    fn letter(&self) -> &'static str {
        match self.what {
            What::Index => "i",
            What::Sequence => "S",
            What::View => "v",
            What::Composite => "c",
            _ => "r",
        }
    }
}

fn namespace_oid(name: &str) -> u32 {
    if name == "pg_temp" {
        return TEMP_SCHEMA;
    }
    SCHEMAS
        .iter()
        .find(|it| it.1 == name)
        .map_or_else(|| wanted(What::Table, "", &format!("namespace\0{name}")), |it| it.0)
}

impl Listed {
    fn namespace(&self) -> &str {
        if self.schema == "public" { super::schema::of(&self.table.name) } else { self.schema }
    }

    fn number(&self) -> Value {
        int(self.parts[0].number)
    }

    /// The places of the columns that a part is about
    fn places(&self, part: &Part) -> Vec<usize> {
        match part.what {
            What::Composite | What::Table | What::View => (0..self.table.columns.len()).collect(),
            What::Foreign => {
                self.table.foreign[part.at].columns.iter().filter_map(|name| self.table.column(&name.text)).collect()
            }
            What::Index | What::Key => self.table.indexes[part.at].columns.clone(),
            What::NotNull | What::Default | What::Sequence => vec![part.at],
            What::Check => {
                let (mut places, mut check) = (Vec::new(), self.table.checks[part.at].expr.clone());
                check.each(&mut |part| {
                    if let Node::Column(_, name) = &part.node {
                        places.extend(self.table.column(&name.text).filter(|at| !places.contains(at)));
                    }
                });
                places
            }
        }
    }

    /// The index behind a key
    fn index_of(&self, part: &Part) -> Option<&Part> {
        self.parts.iter().find(|it| part.what == What::Key && it.what == What::Index && it.at == part.at)
    }

    /// The sequence that this part is, as a table
    fn sequence(&self, part: &Part) -> Option<Table> {
        let own = || self.table.sequence.clone().or_else(|| self.table.counting(part.at));
        (part.what == What::Sequence).then(own)?.map(Table::of)
    }

    fn counts(&self, part: &Part) -> Option<Row> {
        let (kind, numbers, cycles) = self.sequence(part)?.sequence?.range();
        let mut row = vec![int(part.number), int(kind.oid())];
        row.extend(numbers.map(Value::Int));
        row.push(Value::Flag(cycles));
        Some(row)
    }

    fn partition_parent(&self, part: &Part) -> Option<&str> {
        match part.what {
            What::Table => self.table.bound.as_ref().map(|(_, bounds)| bounds.parent.text.as_str()),
            What::Index => self.table.indexes[part.at].parent.as_deref(),
            _ => None,
        }
    }

    fn has_triggers(&self, listing: &Listing) -> bool {
        !self.table.triggers.is_empty()
            || !self.table.foreign.is_empty()
            || listing.references(&self.table.name).next().is_some()
            || self.table.bound.as_ref().is_some_and(|(_, b)| listing.references(&b.parent.text).next().is_some())
    }

    fn relation(&self, part: &Part, login: &Login, listing: &Listing) -> Row {
        let letter = if self.table.partition_key.is_some() && part.what == What::Table {
            "p"
        } else if self.table.partition_key.is_some() && part.what == What::Index {
            "I"
        } else if self.table.materialized && part.what == What::View {
            "m"
        } else {
            part.letter()
        };
        let is_own = part.number < FIRST;
        let is_table = letter == "r";
        let method = match letter {
            "r" | "m" => 2,
            "i" if self.table.indexes[part.at].key == IndexKey::Hash => 405,
            "i" | "I" => 403,
            _ => 0,
        };
        let schema = if self.table.temporary() { TEMP_SCHEMA } else { namespace_oid(self.namespace()) };
        let count = self.sequence(part).map_or_else(|| self.places(part).len(), |it| it.columns.len());
        vec![
            int(part.number),
            text(super::schema::bare(&part.name)),
            int(schema),
            int(ROW_TYPES.get(&part.number).or_else(|| listing.row_types.get(&part.number)).copied().unwrap_or(0)),
            int(if is_own { OWNER } else { self.table.owner.as_deref().map_or_else(|| login_oid(login), role_oid) }),
            int(method),
            int(if is_own || matches!(letter, "c" | "v" | "p" | "I") { 0 } else { part.number }),
            Value::Flag(matches!(letter, "r" | "p" | "m") && !self.table.indexes.is_empty()),
            text(if self.table.temporary() { "t" } else { "p" }),
            text(letter),
            int(count),
            int(if is_table { self.table.checks.len() } else { 0 }),
            Value::Flag((is_table || letter == "p") && self.has_triggers(listing)),
            Value::Flag(
                matches!(letter, "p" | "I")
                    && listing
                        .tables
                        .iter()
                        .any(|child| child.table.bound.as_ref().is_some_and(|(_, b)| b.parent.text == self.table.name)),
            ),
            Value::Flag(letter != "m" || !self.table.no_data),
            text(if (is_table || letter == "p") && !is_own { "d" } else { "n" }),
            Value::Flag(
                is_table && self.table.bound.is_some()
                    || part.what == What::Index && self.table.indexes[part.at].parent.is_some(),
            ),
            self.table
                .bound
                .as_ref()
                .filter(|_| is_table)
                .map_or(Value::Null, |(at, b)| text(&b.catalog_text(self.table.columns[*at].kind))),
        ]
    }

    /// The columns of a table, of an index or of a sequence
    fn columns(&self, part: &Part, listing: &Listing) -> Vec<Row> {
        let (is_table, sequence) = (part.what == What::Table, self.sequence(part));
        let table = sequence.as_ref().unwrap_or(&self.table);
        let places = if sequence.is_some() { (0..table.columns.len()).collect() } else { self.places(part) };
        let system = (part.number < FIRST).then(|| SYSTEMS.0.iter().find(|s| s.number == part.number)).flatten();
        let labels = (part.what == What::Index && matches!(table.indexes[part.at].key, IndexKey::Expression(..)))
            .then(|| table.indexes[part.at].key.labels(table, &places));
        let row = |(place, at): (i64, usize)| {
            let column = &table.columns[at];
            let identity = match column.identity.filter(|_| is_table) {
                Some(Identity::Always) => "a",
                Some(Identity::ByDefault) => "d",
                _ => "",
            };
            let function = labels.as_ref().and_then(|_| table.indexes[part.at].key.function(place as usize - 1));
            let kind = function.map_or(column.kind, IndexFunction::result);
            let (oid, length) = system.and_then(|s| s.originals[at]).unwrap_or((kind.oid(), kind.size()));
            let domain = listing.domain_of(column).filter(|_| function.is_none());
            let [by_value, align, storage, mut collation] =
                TRAITS.get(&i64::from(oid)).map_or_else(|| traits(kind), |found| found.each_ref().map(copy_value));
            if part.number < FIRST && number(&collation) > 0 {
                // That is the order of the locale C, for which every text in the catalog asks.
                collation = int(950);
            }
            vec![
                int(part.number),
                text(labels.as_ref().map_or(&column.name.text, |names| &names[place as usize - 1])),
                int(domain.map_or(oid, |item| item.oid)),
                int(length),
                Value::Int(place),
                int(if domain.is_some() { -1 } else { kind.modifier() }),
                int(u8::from(kind.element().is_some() && part.what != What::View)),
                by_value,
                align,
                storage,
                Value::Flag(is_table && column.not_null || sequence.is_some()),
                Value::Flag(is_table && is_filled(column)),
                text(identity),
                text(if is_table && column.generated.is_some() { "s" } else { "" }),
                collation,
            ]
        };
        (1..).zip(places).map(row).collect()
    }

    fn index(&self, part: &Part) -> Row {
        let index = &self.table.indexes[part.at];
        let method = if index.key == IndexKey::Hash { 405 } else { 403 };
        let count = index.columns.len();
        let keys = index.parts();
        let mut places = numbers(&index.columns);
        let mut expressions = Vec::new();
        for (i, place) in places.iter_mut().enumerate() {
            if index.key.function(i).is_some() {
                *place = int(0);
                expressions.push(index.column_sql(&self.table, i));
            }
        }
        let kinds = || {
            keys.iter()
                .enumerate()
                .map(|(i, at)| index.key.function(i).map_or(self.table.columns[*at].kind, IndexFunction::result))
        };
        vec![
            int(part.number),
            self.number(),
            int(count),
            int(keys.len()),
            Value::Flag(index.unique && !index.exclusion),
            Value::Flag(index.nulls_equal),
            Value::Flag(index.primary),
            Value::Flag(index.exclusion),
            vector(places),
            vector(kinds().map(traits).map(|[.., collation]| collation).collect()),
            vector(kinds().map(|kind| class(kind, method)).collect()),
            vector(keys.iter().map(|_| int(if index.descending { 3 } else { 0 })).collect()),
            if expressions.is_empty() { Value::Null } else { text(&expressions.join(", ")) },
            self.index_filter(part).map_or(Value::Null, |filter| text(&filter)),
        ]
    }

    fn constraint(&self, part: &Part, listing: &Listing) -> Row {
        let is_key = part.what == What::Key;
        let letter = match part.what {
            What::Foreign => "f",
            What::Check => "c",
            What::NotNull => "n",
            _ if self.table.indexes[part.at].primary => "p",
            _ if self.table.indexes[part.at].exclusion => "x",
            _ => "u",
        };
        let mut index = self.index_of(part).map_or(0, |index| index.number);
        let timing = (part.what == What::Foreign).then(|| self.table.foreign[part.at].initially_deferred).flatten();
        let (mut parent, mut remote, mut subset) = (int(0), Value::Null, Value::Null);
        let (mut update, mut delete, mut matched) = (" ", " ", " ");
        if part.what == What::Foreign {
            let key = &self.table.foreign[part.at];
            if let Some((other, _)) = listing.named(&key.parent.text) {
                parent = other.number();
                if !key.delete_columns.is_empty() {
                    let at: Vec<_> =
                        key.delete_columns.iter().filter_map(|name| self.table.column(&name.text)).collect();
                    subset = Array::list(numbers(&at)).map_or(Value::Null, |array| array.keep(Type::Int2));
                }
                let places: Vec<_> = key.referenced.iter().filter_map(|name| other.table.column(&name.text)).collect();
                remote = Array::list(numbers(&places)).map_or(Value::Null, |array| array.keep(Type::Int2));
                index = key.index(&other.table).and_then(|it| listing.named(&it.name)).map_or(0, |(_, it)| it.number);
                (update, delete, matched) =
                    (key.on_update.code(), key.on_delete.code(), if key.match_full { "f" } else { "s" });
            }
        }
        let places = numbers(&self.places(part));
        let places = match Array::list(places) {
            Ok(array) if !array.entries.is_empty() => array.keep(Type::Int2),
            _ => Value::Null,
        };
        let condition = (part.what == What::Check).then(|| text(&condition(&self.table.checks[part.at].expr)));
        vec![
            int(part.number),
            text(super::schema::bare(&part.name)),
            int(namespace_oid(self.namespace())),
            text(letter),
            Value::Flag(timing.is_some()),
            Value::Flag(timing == Some(true)),
            Value::Flag(match part.what {
                What::Foreign => !self.table.foreign[part.at].not_valid,
                What::Check => !self.table.checks[part.at].not_valid,
                _ => true,
            }),
            self.number(),
            int(0),
            int(index),
            parent,
            text(update),
            text(delete),
            text(matched),
            Value::Flag(is_key || part.what == What::Foreign),
            places,
            remote,
            subset,
            condition.unwrap_or(Value::Null),
        ]
    }

    fn default(&self, part: &Part) -> Row {
        let column = &self.table.columns[part.at];
        let behind = || self.table.counting(part.at).map(|sequence| next_of(&sequence.name));
        let mut default = column
            .generated
            .clone()
            .or_else(|| column.default.clone())
            .or_else(behind)
            .unwrap_or(Expr { at: 0, node: Node::Null });
        default.each(&mut |part| {
            // For PostgreSQL this isn't a text but the number of the sequence.
            if let Node::Call(call) = &mut part.node
                && asks_sequence(&call.name.text)
                && let Some(name) = call.args.first_mut()
            {
                *name = Expr { at: 0, node: Node::Cast(Box::new(name.clone()), Type::Regclass) };
            }
        });
        let sql = match (&column.domain, column.kind) {
            (Some(name), Type::Enum(_)) => format!("{default}::{name}"),
            _ => written(&default, column.kind),
        };
        vec![int(part.number), self.number(), int(part.at + 1), text(&sql)]
    }

    // ---- As SQL

    fn names(&self, places: &[usize]) -> String {
        places.iter().map(|at| quoted_name(&self.table.columns[*at].name.text)).collect::<Vec<_>>().join(", ")
    }

    /// The query of a view. Those of the catalog itself have none here.
    fn definition(&self) -> Option<String> {
        self.table.view.as_ref().map(|select| format!("{select};"))
    }

    fn index_filter(&self, part: &Part) -> Option<String> {
        match self.table.indexes[part.at].key {
            IndexKey::Filter(ref tests) | IndexKey::Expression(_, ref tests) if !tests.is_empty() => {
                Some(super::print::index_predicate(
                    &tests.iter().map(|(at, t)| (self.table.columns[*at].name.clone(), t.clone())).collect::<Vec<_>>(),
                    true,
                ))
            }
            IndexKey::Partial(at, op, n) => {
                let bound = if i32::try_from(n).is_err() {
                    format!("'{n}'::bigint")
                } else if n < 0 {
                    format!("'{n}'::integer")
                } else {
                    n.to_string()
                };
                Some(format!("({} {} {bound})", self.names(&[at]), op.written().0))
            }
            _ => None,
        }
    }

    /// CREATE INDEX for one of its indexes, with the schema of the table or without
    fn index_text(&self, part: &Part, is_long: bool) -> String {
        let index = &self.table.indexes[part.at];
        let (unique, schema) = (
            if index.unique && !index.exclusion { "UNIQUE " } else { "" },
            if is_long { format!("{}.", quoted_name(self.namespace())) } else { String::new() },
        );
        let (name, table) =
            (quoted_name(super::schema::bare(&part.name)), quoted_name(super::schema::bare(&self.table.name)));
        let nulls = if index.nulls_equal { " NULLS NOT DISTINCT" } else { "" };
        let direction = if index.descending { " DESC" } else { "" };
        let (keys, include) = index.columns.split_at(index.columns.len() - index.included);
        let include = if include.is_empty() { String::new() } else { format!(" INCLUDE ({})", self.names(include)) };
        let keys = (0..keys.len())
            .map(|i| {
                let column = index.column_sql(&self.table, i);
                if matches!(index.key.function(i), Some(IndexFunction::Remainder(_))) {
                    format!("({column}){direction}")
                } else {
                    format!("{column}{direction}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let method = if index.key == IndexKey::Hash { "hash" } else { "btree" };
        let filter = self.index_filter(part).map_or(String::new(), |test| format!(" WHERE {test}"));
        let only = if self.table.partition_key.is_some() { "ONLY " } else { "" };
        format!("CREATE {unique}INDEX {name} ON {only}{schema}{table} USING {method} ({keys}){include}{nulls}{filter}")
    }

    /// A constraint as it stands behind its name. PostgreSQL leaves out some parentheses if it is to be pretty.
    fn constraint_text(&self, part: &Part, is_pretty: bool) -> String {
        let names = self.names(&self.places(part));
        match part.what {
            What::Foreign => format!("FOREIGN KEY ({names}) {}", self.table.foreign[part.at]),
            What::Check => {
                let check = &self.table.checks[part.at];
                let expr = if is_pretty { check.expr.to_string() } else { condition(&check.expr) };
                format!("CHECK ({expr}){}", if check.not_valid { " NOT VALID" } else { "" })
            }
            What::NotNull => format!("NOT NULL {names}"),
            _ if self.table.indexes[part.at].primary => format!("PRIMARY KEY ({names})"),
            _ if self.table.indexes[part.at].exclusion => {
                let parts =
                    self.places(part).into_iter().map(|at| format!("{} WITH =", self.names(&[at]))).collect::<Vec<_>>();
                format!("EXCLUDE USING btree ({})", parts.join(", "))
            }
            _ if self.table.indexes[part.at].nulls_equal => format!("UNIQUE NULLS NOT DISTINCT ({names})"),
            _ => format!("UNIQUE ({names})"),
        }
    }
}

struct DomainConstraint<'a> {
    id: u32,
    item: &'a UserType,
    label: &'a Name,
    expr: Option<&'a Expr>,
}

impl DomainConstraint<'_> {
    fn check(expr: &Expr, pretty: bool) -> String {
        let mut sql = if pretty { expr.to_string() } else { condition(expr) };
        // VALUE denotes the proposed input. Leave text constants and quoted names alone.
        let mut ranges = Vec::new();
        for word in super::lex::words(&sql).0 {
            if word.kind == super::lex::Kind::Word && word.text == "value" {
                ranges.push(word.at..word.end);
            }
        }
        for range in ranges {
            sql[range].make_ascii_uppercase();
        }
        sql
    }

    fn definition(&self, pretty: bool) -> String {
        match self.expr {
            Some(expr) => format!("CHECK ({})", Self::check(expr, pretty)),
            None => "NOT NULL".to_owned(),
        }
    }

    fn row(&self) -> Row {
        let (kind, expression) = match self.expr {
            Some(expr) => ("c", text(&Self::check(expr, false))),
            None => ("n", Value::Null),
        };
        vec![
            int(self.id),
            text(&self.label.text),
            int(namespace_oid(&self.item.schema)),
            text(kind),
            Value::Flag(false),
            Value::Flag(false),
            Value::Flag(true),
            int(0),
            int(self.item.oid),
            int(0),
            int(0),
            text(" "),
            text(" "),
            text(" "),
            Value::Flag(false),
            Value::Null,
            Value::Null,
            Value::Null,
            expression,
        ]
    }
}

/// A condition as PostgreSQL writes it, apart from casts that change nothing
fn condition(expr: &Expr) -> String {
    match expr.node {
        Node::Column(..) | Node::Bool(_) => expr.to_string(),
        _ => format!("({expr})"),
    }
}

/// A default as PostgreSQL writes it. A literal there says its type, unless it is an integer or a boolean.
fn written(expr: &Expr, kind: Type) -> String {
    let literal = |text: &str, kind: Type| match kind.parse(text).ok().and_then(|value| kind.print(&value)) {
        Some(text) if kind == Type::Bool => (if text == "t" { "true" } else { "false" }).to_string(),
        Some(text) if kind == Type::Int4 && !text.starts_with('-') => text,
        text => format!("{}::{kind}", Expr { at: 0, node: Node::Text(text.unwrap_or_default()) }),
    };
    match &expr.node {
        Node::Null => format!("NULL::{}", kind.plain()),
        Node::Bits(text) => literal(text, Type::Bit(None)),
        Node::Text(text) => literal(text, kind.plain()),
        Node::Cast(inner, kind) if matches!(inner.node, Node::Text(_)) => written(inner, *kind),
        Node::Int(number) if i32::try_from(*number).is_err() => literal(&number.to_string(), Type::Int8),
        Node::Int(number) => literal(&number.to_string(), Type::Int4),
        Node::Decimal(number) if number.starts_with('-') => literal(number, NUMERIC),
        Node::Call(call) if call.args.is_empty() && BARE.split('|').any(|bare| bare == call.name.text) => {
            expr.to_string().to_uppercase()
        }
        Node::Binary(..) | Node::Not(_) => format!("({expr})"),
        _ => expr.to_string(),
    }
}

/// Whether PostgreSQL keeps a default for a column. It does for a `serial` one.
pub(super) fn is_filled(column: &ColumnDef) -> bool {
    let is_other = |expr: &Expr| !is_only_null(expr, column.kind);
    column.generated.is_some()
        || column.identity == Some(Identity::Serial)
        || column.default.as_ref().is_some_and(is_other)
}

/// Whether a default is no more than a NULL. It is more for `varchar(5)`, since that has to be made of a `varchar`.
fn is_only_null(expr: &Expr, kind: Type) -> bool {
    let is_null = match &expr.node {
        Node::Cast(inner, other) => *other == kind && is_only_null(inner, kind),
        node => *node == Node::Null,
    };
    is_null && kind == kind.plain()
}

// ---- Names and numbers

impl Work<'_> {
    /// Makes the tables known for a query that reads this one. If it is a view, this gives its query.
    pub fn look_into(&mut self, system: &System) -> Result<Option<Box<Query>>, Error> {
        self.list();
        if matches!(system.name, "pg_attribute" | "information_schema.views") {
            self.settle_views()?;
        }
        let Some(view) = &system.view else { return Ok(None) };
        let query = self.apart(|work| bind(work, view, false))?;
        Ok(Some(Box::new(query.0)))
    }

    /// Gives the columns of all views their types.
    fn settle_views(&mut self) -> Result<(), Error> {
        let listing = self.permanent_listing()?;
        if listing.is_settled {
            return Ok(());
        }
        let mut tables: Vec<_> = listing.tables.iter().map(|it| it.table.clone()).collect();
        // A view that reads `pg_attribute` asks for this again, and needs no row of it to say what its own types are.
        let functions = listing.functions.clone();
        let schema_owners = listing.schema_owners.clone();
        let namespaces = listing.namespaces.clone();
        let types = listing.types.clone();
        let row_types = listing.row_types.clone();
        let roles = listing.roles.clone();
        let memberships = listing.memberships.clone();
        let unsettled = self.listing.replace(Arc::new(Listing::new(Vec::new(), None)));
        // To say which columns a view has is no use of its tables. So the database gets no name by it, and the session
        // remembers none of them, since each still has to give it one.
        let login = Arc::new(Login::new(&self.context.login.user, Some(&self.context.login.database)));
        let own = (mem::take(&mut self.known), mem::replace(&mut self.context.login, login));
        let settled = tables.iter_mut().try_for_each(|table| match self.settle_view(table) {
            // An earlier version knows no views, and can have dropped what this one reads. The others are still there.
            Err(error) if error.code.starts_with("42") => Ok(()),
            settled => settled,
        });
        (self.known, self.context.login) = own;
        self.listing = unsettled;
        self.local_listing.take();
        settled?;
        self.keep_listing(Arc::new(Listing {
            is_settled: true,
            functions,
            schema_owners,
            types,
            row_types,
            namespaces,
            roles,
            memberships,
            ..Listing::new(tables, None)
        }));
        Ok(())
    }

    /// The number of a table that a query reads. The engine's own table with the definitions has none.
    pub fn number(&mut self, table: &Table) -> u32 {
        self.list();
        if table.temporary() {
            return self.listed().ok().and_then(|all| all.temporary(&table.name)).map_or(0, |part| part.number);
        }
        self.listing.as_ref().and_then(|listing| listing.named(&table.name)).map_or(0, |(_, part)| part.number)
    }

    /// All tables. If one of them can't be read, whoever asks what tables there are has to know that.
    pub(super) fn listed(&self) -> Result<&Listing, Error> {
        let permanent = self.permanent_listing()?;
        if self.known.temporary.is_empty() {
            return Ok(permanent);
        }
        Ok(self.local_listing.get_or_init(|| permanent.for_session(&self.known.temporary)))
    }

    fn permanent_listing(&self) -> Result<&Listing, Error> {
        let listing = self.listing.as_deref().ok_or_else(|| internal("nobody has listed the tables"))?;
        listing.unread.clone().map_or(Ok(listing), Err)
    }

    /// The rows of a table of the catalog, or those of them that can meet these conditions
    pub fn system_rows(
        &self,
        system: &'static System,
        preds: &[Pred],
    ) -> Result<Box<dyn Iterator<Item = Row> + '_>, Error> {
        if system.name == "pg_cursors" {
            return Ok(Box::new(self.known.cursors.rows()));
        }
        self.listed()?.rows(system, &self.context, preds)
    }

    /// The schema and the name of the table or the index with this number
    fn relation(&self, number: u32) -> Result<Option<(&str, &str)>, Error> {
        let found = self.listed()?.part(number).filter(|(_, part)| RELATIONS.contains(&part.what));
        Ok(found.map(|(it, part)| (it.namespace(), super::schema::bare(&part.name))))
    }

    /// Whether a query finds something in this schema without naming that
    fn is_visible(&self, schema: &str, name: &str) -> bool {
        match schema {
            "pg_temp" => self.local_first(&Name::new(name, 0)),
            "pg_catalog" => true,
            _ => {
                self.sought(&Name::new(name, 0)) == super::schema::join(schema, name)
                    && !(self.known.temporary.taken(name) && self.local_first(&Name::new(name, 0)))
                    && system(&Name::new(name, 0)).is_none()
            }
        }
    }

    /// Domains use the base type during evaluation. A direct cast or table column retains its declared name.
    pub(super) fn domain_value(&mut self, cast: Option<&Name>, origin: (u32, u16)) -> Option<Value> {
        self.list();
        let listing = self.listed().ok()?;
        let number = if let Some(name) = cast {
            self.named_type(Some(name.schema.as_deref().unwrap_or("public")), &name.text)?
        } else {
            let (table, _) = listing.part(origin.0)?;
            let column = table.table.columns.get(usize::from(origin.1).checked_sub(1)?)?;
            listing.domain_of(column)?.oid
        };
        Some(named_number(number, &self.type_name(number)?))
    }

    fn named_type(&self, schema: Option<&str>, name: &str) -> Option<u32> {
        let types = &self.listed().ok()?.types;
        let in_schema = |schema: &str| {
            if schema == "pg_catalog" {
                return CATALOG_TYPES.get(name).map(|it| it.0);
            }
            let item = types.iter().find(|it| it.schema == schema && (name == it.name || name == it.array))?;
            Some(item.oid + u32::from(name == item.array))
        };
        if let Some(schema) = schema {
            return in_schema(schema);
        }
        let mut path = self.path_names();
        if !path.iter().any(|schema| schema == "pg_catalog") {
            path.insert(0, "pg_catalog".into());
        }
        in_schema("pg_temp").or_else(|| path.iter().find_map(|schema| in_schema(schema)))
    }

    fn type_name(&self, number: u32) -> Option<String> {
        let (schema, name, oid) = if number < FIRST {
            let (&name, &(oid, _)) = CATALOG_TYPES.iter().find(|(_, (oid, _))| number == *oid)?;
            let (base, scalar) = match name.strip_prefix('_') {
                Some(base) => (base, CATALOG_TYPES.get(base)?.0),
                None => (name, oid),
            };
            ("pg_catalog", base, scalar)
        } else {
            let item = self.listed().ok()?.types.iter().find(|it| it.has(number))?;
            (item.schema.as_str(), item.name.as_str(), item.oid)
        };
        let mut shown = quoted_name(name);
        if self.named_type(None, name) != Some(oid) {
            shown = format!("{}.{shown}", quoted_name(schema));
        }
        if number != oid {
            shown.push_str("[]");
        }
        Some(shown)
    }

    fn type_number(&self, text: &str) -> Option<u32> {
        let text = text.trim();
        let base = text.strip_suffix("[]");
        let names = names_in(base.unwrap_or(text))?;
        let name = names.last()?.as_str();
        let oid = match &names[..] {
            [_] => self.named_type(None, name)?,
            [schema, _] => self.named_type(Some(schema), name)?,
            _ => return None,
        };
        if oid < FIRST {
            // The SQL parser also knows aliases such as char, whose catalog spelling differs.
            if let Ok(kind) = kind_of(text) {
                return Some(kind.oid());
            }
            return if base.is_some() { Some(CATALOG_TYPES.get(name)?.1).filter(|&n| n != 0) } else { Some(oid) };
        }
        Some(if base.is_some() { oid | 1 } else { oid })
    }

    /// The name that a type such as `regclass` shows for a number
    fn name_of(&self, number: u32, kind: Type) -> Result<String, Error> {
        let found = match kind {
            _ if number == 0 => Some("-".to_string()),
            Type::Regclass => self.relation(number)?.map(|(schema, name)| match self.is_visible(schema, name) {
                true => quoted_name(name),
                false => format!("{}.{}", quoted_name(schema), quoted_name(name)),
            }),
            Type::Regtype => {
                Type::from_oid(number).map(|kind| kind.name().to_string()).or_else(|| self.type_name(number))
            }
            Type::Regnamespace if number == TEMP_SCHEMA && !self.known.temporary.is_empty() => Some("pg_temp".into()),
            Type::Regnamespace => SCHEMAS.iter().find(|it| it.0 == number).map(|it| it.1.to_string()).or_else(|| {
                self.listed().ok()?.namespaces.iter().find(|n| namespace_oid(n) == number).map(|name| quoted_name(name))
            }),
            Type::Regrole => self.role_name(number).map(|name| quoted_name(&name)),
            _ => PROCEDURES.get(&number).map(|name| name.to_string()),
        };
        Ok(found.unwrap_or_else(|| number.to_string()))
    }

    /// The number that a text stands for as a type such as `regclass`
    fn number_of(&self, text: &str, kind: Type) -> Result<u32, Error> {
        if text == "-" {
            return Ok(0);
        }
        if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Ok(number(&Type::Oid.parse(text)?) as u32);
        }
        let none = |code, what, name: &str| Error::new(code, format!("{what} \"{name}\" does not exist"));
        let schema = |name: &str| {
            if name == "pg_temp" && !self.known.temporary.is_empty() {
                return Ok(TEMP_SCHEMA);
            }
            SCHEMAS
                .iter()
                .find(|it| it.1 == name)
                .map(|it| it.0)
                .or_else(|| self.has_schema(name).then(|| namespace_oid(name)))
                .ok_or_else(|| none("3F000", "schema", name))
        };
        let names = names_in(text);
        if kind == Type::Regtype {
            if let Some(oid) = self.type_number(text) {
                return Ok(oid);
            }
            if let Some([.., of, _]) = names.as_deref() {
                schema(of)?;
            }
            return kind_of(text).map(Type::oid).map_err(|error| Error { at: None, ..error });
        }
        let names = names.ok_or_else(|| Error::new("42602", "invalid name syntax"))?;
        let whole = names.join(".");
        match (kind, &names[..]) {
            (Type::Regclass, [before @ .., of, name]) => {
                self.check_database(before, &whole)?;
                let name = Name::new(name, 0).of(Name::new(of, 0));
                self.number_of_relation(&name)?.ok_or_else(|| none("42P01", "relation", &whole))
            }
            (Type::Regclass, [name]) => {
                self.number_of_relation(&Name::new(name, 0))?.ok_or_else(|| none("42P01", "relation", name))
            }
            (Type::Regnamespace, [name]) => schema(name),
            (Type::Regrole, [name]) => roles(&self.context.login)
                .find(|(_, role)| role == name)
                .map(|(id, _)| id)
                .or_else(|| super::roles::find(self.turn.view(), self.transaction.xid, name).map(|_| role_oid(name)))
                .ok_or_else(|| none("42704", "role", name)),
            (Type::Regproc, [.., name]) => match PROCEDURES.iter().find(|it| it.1 == name) {
                Some((number, _)) => Ok(*number),
                None if is_function(name) => Err(Error::unsupported(format!("the number of the function {name}"))),
                None => Err(none("42883", "function", &whole)),
            },
            _ => Err(Error::new("42602", "invalid name syntax")),
        }
    }

    /// Refuses a name with another database in front of its schema, or with even more.
    fn check_database(&self, before: &[String], whole: &str) -> Result<(), Error> {
        match before {
            [] => Ok(()),
            [name] if *name == self.context.login.database => Ok(()),
            [_] => Err(Error::new("0A000", format!("cross-database references are not implemented: \"{whole}\""))),
            _ => Err(Error::new("42601", format!("improper relation name (too many dotted names): {whole}"))),
        }
    }

    fn number_of_relation(&self, name: &Name) -> Result<Option<u32>, Error> {
        if is_missing(name) {
            return Err(Error::unsupported(format!("the catalog table {}", name.shown())));
        }
        if let Some(system) = system(name) {
            return Ok(Some(system.number));
        }
        if (name.schema.is_none() || name.is_in("pg_temp"))
            && !self.known.temporary.is_empty()
            && let Some(part) = self.listed()?.temporary(&name.text)
            && self.local_first(name)
        {
            return Ok(Some(part.number));
        }
        Ok(self.listed()?.named(&self.sought(name)).map(|(_, part)| part.number))
    }

    /// A value as `regclass` or as another type that shows a number by a name, or an array of values as an array of those
    pub fn looked_up(&self, value: &Value, from: Type, to: Type) -> Result<Value, Error> {
        let number = match value {
            Value::Null => return Ok(Value::Null),
            Value::Text(text) if to.element().is_some() && from.element().is_none() => {
                let texts = Type::Text.array();
                return self.looked_up(&texts.parse(check_text(text)?)?, texts, to);
            }
            _ if to.element().is_some() => {
                let (from, to) = (from.each(), to.each());
                return Ok(Array::of(value).map(|entry| self.looked_up(entry, from, to))?.keep(to));
            }
            // A bigint has to fit, while a negative integer has the bits of a large number.
            Value::Int(it) if from == Type::Int8 => number(&Type::Oid.fits(Value::Int(*it))?) as u32,
            Value::Int(it) => *it as u32,
            Value::Text(kept) if from.is_reg() => number_in(kept),
            Value::Text(text) => self.number_of(check_text(text)?, to)?,
            Value::Flag(_) => return Err(internal("a boolean can't be a number")),
        };
        Ok(named_number(number, &self.name_of(number, to)?))
    }

    fn regclass(&self, part: &Part) -> Result<Value, Error> {
        Ok(named_number(part.number, &self.name_of(part.number, Type::Regclass)?))
    }

    /// Level zero is the requested relation, even when it is itself a leaf.
    pub(super) fn partition_tree(&self, relation: &Value, counted: bool) -> Result<Vec<Row>, Error> {
        let listing = self.listed()?;
        let Some((part, parent)) = listing.partition(relation) else { return Ok(Vec::new()) };
        let mut rows = Vec::new();
        let mut add = |part: &Part, parent: Option<&Part>, level: i64| -> Result<(), Error> {
            let mut row = vec![
                self.regclass(part)?,
                parent.map_or(Ok(Value::Null), |p| self.regclass(p))?,
                Value::Flag(parent.is_some()),
                Value::Int(level),
            ];
            if counted {
                row.push(int(rows.len() + 1));
            }
            self.makes(select::bytes_of(&row))?;
            rows.push(row);
            Ok(())
        };
        add(part, parent, 0)?;
        if parent.is_none() {
            let mut children = Vec::new();
            for child in &listing.tables {
                self.limits.check()?;
                if let Some(leaf) =
                    child.parts.iter().find(|p| p.what == part.what && child.partition_parent(p) == Some(&part.name))
                {
                    children.push((child.table.number, leaf));
                }
            }
            children.sort_by_key(|(number, _)| *number);
            for (_, leaf) in children {
                add(leaf, Some(part), 1)?;
            }
        }
        Ok(rows)
    }

    /// What a function says about something in the catalog. It is NULL if there is no such thing.
    pub fn asked(&self, fact: Fact, args: &[Value]) -> Result<Value, Error> {
        let (first, is_known) = (args.first().map_or(0, number) as u32, !args.iter().any(is_null));
        let flag = |at: usize| matches!(args.get(at), Some(Value::Flag(true)));
        let part = || Ok::<_, Error>(self.listed()?.part(first));
        let found = match fact {
            Fact::Type if !is_null(&args[0]) => Some(self.type_text(first, &args[1])),
            Fact::HashPartition(kind) => {
                let [Value::Int(_), Value::Int(modulus), Value::Int(remainder), key, ..] = args else {
                    return Ok(Value::Flag(false));
                };
                if *modulus <= 0 {
                    return Err(Error::new(
                        "22023",
                        "modulus for hash partition must be an integer value greater than zero",
                    ));
                }
                if *remainder < 0 {
                    return Err(Error::new(
                        "22023",
                        "remainder for hash partition must be an integer value greater than or equal to zero",
                    ));
                }
                if remainder >= modulus {
                    return Err(Error::new("22023", "remainder for hash partition must be less than modulus"));
                }
                let Some((it, relation)) = part()? else {
                    return Err(Error::new("XX000", format!("could not open relation with OID {first}")));
                };
                let table = &it.table;
                let Some(pos) = table
                    .partition_key
                    .filter(|_| relation.what == What::Table && table.partition_by == super::ast::PartitionBy::Hash)
                else {
                    return Err(Error::new(
                        "22023",
                        format!(r#""{}" is not a hash partitioned table"#, super::schema::bare(&table.name)),
                    ));
                };
                if args.len() != 4 {
                    let count = args.len() - 3;
                    return Err(Error::new(
                        "22023",
                        format!(
                            "number of partitioning columns (1) does not match number of partition keys provided ({count})"
                        ),
                    ));
                }
                let wanted = table.columns[pos].kind.plain();
                let string = |t| matches!(t, Type::Text | Type::Varchar(_));
                if wanted != kind.plain() && !(string(wanted) && string(kind)) {
                    let message = format!(
                        "column 1 of the partition key has type {}, but supplied value is of type {}",
                        wanted.name(),
                        self.type_label(kind)
                    );
                    return Err(Error::new("22023", message));
                }
                return Ok(Value::Flag(super::partition::partition_hash(key) % *modulus as u64 == *remainder as u64));
            }
            _ if !is_known => None,
            Fact::Encoding => Some(ENCODINGS.split(' ').nth(first as usize).unwrap_or_default().to_string()),
            Fact::Function if PROCEDURES.contains_key(&first) => {
                return Err(Error::unsupported("the definition of a built-in function"));
            }
            Fact::Itself => {
                let Value::Text(written) = &args[0] else { return Err(internal("a text has another type")) };
                let is_seen = self.context.settings.borrow().is_open();
                Some(check_text(written)?.replace("val('public.", if is_seen { "val('" } else { "val('public." }))
            }
            Fact::Last => {
                let Some((it, part)) = self.listed()?.part(first) else { return Ok(Value::Null) };
                if !self.permitted(&it.table, |grant| grant.sequence && matches!(grant.right, "SELECT" | "USAGE"))? {
                    return Ok(Value::Null);
                }
                let found = it.sequence(part).and_then(|table| table.sequence);
                return Ok(match found.map(|sequence| self.row_of(&sequence)) {
                    Some([last, _, Value::Flag(true)]) => last,
                    _ => Value::Null,
                });
            }
            Fact::May(right) => return self.may(right, args),
            Fact::Never => return Ok(Value::Flag(false)),
            Fact::Nothing | Fact::Function | Fact::Type => None,
            Fact::Path => return self.path(flag(0)),
            Fact::Published => {
                let Value::Text(kept) = &args[0] else { return Err(internal("a table has no name")) };
                let is_own = |(it, part): (&Listed, &Part)| part.what == What::Table && it.schema == "public";
                return Ok(self
                    .listed()?
                    .part(number_in(kept))
                    .map_or(Value::Null, |found| Value::Flag(is_own(found))));
            }
            Fact::Sequence => {
                let (Value::Text(table), Value::Text(column)) = (&args[0], &args[1]) else {
                    return Err(internal("a name is no text"));
                };
                self.behind(check_text(table)?, check_text(column)?)?
            }
            Fact::Types => {
                let mut names = Vec::new();
                Array::of(&args[0])
                    .entries
                    .iter()
                    .for_each(|kind| names.push(self.type_text(number(kind) as u32, &Value::Null)));
                Some(names.join(", "))
            }
            Fact::User => Some(self.role(first)),
            Fact::Visible("pg_class") => {
                return Ok(self.relation(first)?.map_or(Value::Null, |it| Value::Flag(self.is_visible(it.0, it.1))));
            }
            Fact::Visible("pg_proc") if first >= FIRST => {
                let functions = &self.listed()?.functions;
                let Some((_, routine)) = functions.iter().find(|(id, _)| routine_oid(*id) == first) else {
                    return Ok(Value::Null);
                };
                let visible = self.path_names().iter().find_map(|schema| {
                    functions.iter().find(|(_, r)| {
                        r.schema() == schema && r.name.text == routine.name.text && r.types() == routine.types()
                    })
                });
                return Ok(Value::Flag(visible.is_some_and(|(id, _)| routine_oid(*id) == first)));
            }
            Fact::Visible(table) => {
                if table == "pg_type" {
                    let name = if first < FIRST {
                        CATALOG_TYPES.iter().find_map(|(&name, &(oid, _))| (oid == first).then_some(name))
                    } else {
                        self.listed()?
                            .types
                            .iter()
                            .find(|it| it.has(first))
                            .map(|it| if first == it.oid { it.name.as_str() } else { it.array.as_str() })
                    };
                    return Ok(name.map_or(Value::Null, |name| Value::Flag(self.named_type(None, name) == Some(first))));
                }
                let rows = system(&Name::new(table, 0)).map_or(&[][..], |system| &system.rows);
                return Ok(if_there(rows.iter().any(|row| number(&row[0]) == first.into())));
            }
            Fact::Number(kind) => match self.looked_up(&args[0], Type::Text, kind) {
                Err(error) if !["0A000", "42601"].contains(&error.code) => None,
                found => return found,
            },
            Fact::PartitionConstraint => {
                let listing = self.listed()?;
                part()?.and_then(|(it, part)| {
                    if part.what != What::Table {
                        return None;
                    }
                    let (at, bounds) = it.table.bound.as_ref()?;
                    let (_, parent) = listing.named(&bounds.parent.text)?;
                    let siblings = listing
                        .tables
                        .iter()
                        .filter_map(|child| child.table.bound.as_ref().map(|(_, bound)| bound))
                        .filter(|b| b.parent.text == bounds.parent.text);
                    bounds.constraint(&it.table.columns[*at], parent.number, siblings)
                })
            }
            Fact::PartitionKey => part()?.and_then(|(it, part)| {
                let at = it.table.partition_key?;
                let by = it.table.partition_by;
                (part.what == What::Table).then(|| format!("{by} ({})", it.table.columns[at].name))
            }),
            Fact::PartitionRoot => {
                let Some((part, parent)) = self.listed()?.partition(&args[0]) else { return Ok(Value::Null) };
                return self.regclass(parent.unwrap_or(part));
            }
            Fact::PartitionAncestors => {
                let Some((part, parent)) = self.listed()?.partition(&args[0]) else { return Ok(Value::Null) };
                let mut ancestors = vec![self.regclass(part)?];
                if let Some(parent) = parent {
                    ancestors.push(self.regclass(parent)?);
                }
                return Ok(Array::list(ancestors)?.keep(Type::Regclass));
            }
            Fact::PartitionTree(field) => {
                let rows = self.partition_tree(&args[0], false)?;
                let values = rows.into_iter().map(|mut row| match field {
                    Some(at) => row.swap_remove(at),
                    None => tree_record(&row),
                });
                return Ok(Array::list(values)?.keep(field.map_or(Type::Record, |at| TREE_FIELDS[at].1)));
            }
            Fact::Trigger => self.listed()?.tables.iter().find_map(|it| {
                let name = &it.table.name;
                let (trigger, _) = it
                    .table
                    .triggers
                    .iter()
                    .find(|(trigger, _)| wanted(What::Table, "", &trigger.key(name)) == first)?;
                let mut trigger = trigger.clone();
                let visible = self.path_names().iter().find_map(|schema| {
                    self.listed().ok()?.trigger_function(&Name::new(&trigger.function.text, 0).of(Name::new(schema, 0)))
                });
                let same = visible.is_some_and(|(_, r)| {
                    super::schema::physical(&r.name) == super::schema::physical(&trigger.function)
                });
                trigger.function = if same {
                    Name::new(&trigger.function.text, 0)
                } else {
                    super::schema::qualified(&super::schema::physical(&trigger.function))
                };
                let bare = super::schema::bare(name);
                let table = if flag(1) && self.is_visible(it.namespace(), bare) {
                    Name::new(bare, 0)
                } else {
                    super::schema::qualified(name)
                };
                Some(Statement::Trigger(table, trigger).to_string())
            }),
            Fact::Constraint => {
                let found = part()?.filter(|(_, part)| CONSTRAINTS.contains(&part.what));
                if let Some((it, part)) = found {
                    Some(it.constraint_text(part, flag(1)))
                } else {
                    self.listed()?.domain_constraints().find(|it| it.id == first).map(|it| it.definition(flag(1)))
                }
            }
            Fact::View => {
                let number = |name| self.number_of(check_text(name)?, Type::Regclass);
                let view = if let Value::Text(name) = &args[0] { number(name)? } else { first };
                self.listed()?.part(view).and_then(|(it, _)| it.definition())
            }
            Fact::Index => part()?.filter(|(_, part)| part.what == What::Index).map(|(it, part)| {
                let index = &it.table.indexes[part.at];
                match args.get(1).map_or(0, number) {
                    0 => it.index_text(
                        part,
                        !flag(2) || !self.is_visible(it.namespace(), super::schema::bare(&it.table.name)),
                    ),
                    at if at > 0 && (at as usize) <= index.columns.len() => {
                        index.column_sql(&it.table, at as usize - 1)
                    }
                    _ => String::new(),
                }
            }),
        };
        Ok(found.map_or(Value::Null, |found| text(&found)))
    }

    /// Check the requested role, or the effective role when the caller leaves it out.
    fn may(&self, (function, kind, rights, has_column): &Right, args: &[Value]) -> Result<Value, Error> {
        let words = args.iter().map(word).collect::<Result<Vec<_>, _>>()?;
        let at = args.len() - 2 - usize::from(*has_column);
        let settings = self.context.settings.borrow();
        let oid_name;
        let who = if at == 0 {
            settings.selected_role()
        } else if let Some(name) = words[0] {
            Some(name)
        } else {
            let Some(name) = self.role_name(number(&args[0]) as u32) else {
                return Ok(Value::Flag(false));
            };
            oid_name = name;
            Some(oid_name.as_str())
        }
        .filter(|who| *who != "postgres" && (settings.restricted || *who != self.context.login.user));
        if let Some(who) = who
            && (who != "public" || *kind == Type::Regrole)
            && super::roles::find(self.turn.view(), self.transaction.xid, who).is_none()
        {
            return Err(Error::new("42704", format!("role \"{who}\" does not exist")));
        }
        let mut requested = Vec::new();
        let mut delegable = Vec::new();
        let object = match words[at] {
            Some(name) if *kind == Type::Regnamespace => self.number_of(&quoted_name(name), *kind)?,
            Some(name) => self.number_of(name, *kind)?,
            None => number(&args[at]) as u32,
        };
        for word in words[args.len() - 1].unwrap_or_default().split(',').map(str::trim) {
            let plain = word.to_ascii_uppercase();
            let option = plain
                .strip_suffix(" WITH GRANT OPTION")
                .or_else(|| (*kind == Type::Regrole).then(|| plain.strip_suffix(" WITH ADMIN OPTION")).flatten());
            if option.is_none() {
                requested.push(plain.clone());
            } else if let Some(name) = option {
                delegable.push(name.to_string());
            }
            let plain = option.unwrap_or(&plain);
            if !rights.split(' ').any(|right| right == plain) {
                return Err(Error::new("22023", format!("unrecognized privilege type: \"{word}\"")));
            }
        }
        if *kind == Type::Regrole {
            let Some(target) = self.role_name(object) else { return Ok(Value::Flag(false)) };
            let Some(who) = who else { return Ok(Value::Flag(true)) };
            let links = &self.listed()?.memberships;
            let admin =
                !delegable.is_empty() && super::roles::administrator(links.iter(), who, &target, "MEMBER").is_some();
            return Ok(Value::Flag(
                admin
                    || requested
                        .iter()
                        .any(|right| super::roles::reachable(links.iter(), who, right).contains(target.as_str())),
            ));
        }
        if *kind == Type::Regnamespace {
            let user_schema = self.listed()?.namespaces.iter().find(|n| namespace_oid(n) == object).map(String::as_str);
            if let Some(schema) = user_schema.or_else(|| (object == namespace_oid("public")).then_some("public")) {
                return Ok(Value::Flag(who.is_none_or(|role| {
                    requested.iter().any(|right| self.schema_privilege(schema, role, right, false))
                        || delegable.iter().any(|right| self.schema_privilege(schema, role, right, true))
                })));
            }
            let exists =
                (object == TEMP_SCHEMA && !self.known.temporary.is_empty()) || SCHEMAS.iter().any(|it| it.0 == object);
            return Ok(if exists {
                Value::Flag(who.is_none() || requested.iter().any(|r| r == "USAGE"))
            } else {
                Value::Null
            });
        }
        let Some((it, part)) = self.listed()?.part(object) else { return Ok(Value::Null) };
        if *function == "has_sequence_privilege" && part.what != What::Sequence {
            return Err(super::sequence::not_sequence(&it.table.name));
        }
        let column = match words[at + 1] {
            _ if !has_column => None,
            Some(name) => Some(column_of(&it.table, &Name::new(name, 0)).map_err(unplaced)?),
            None => {
                let number = number(&args[at + 1]);
                if !(1..=it.table.columns.len() as i64).contains(&number) {
                    return Ok(Value::Null);
                }
                Some(number as usize - 1)
            }
        };
        let Some(who) = who else { return Ok(Value::Flag(true)) };
        let allowed = self.allows(who, &it.table, |grant| {
            if part.what == What::Sequence && !grant.sequence {
                return false;
            }
            (requested.iter().any(|right| right == grant.right)
                || grant.option && delegable.iter().any(|right| right == grant.right))
                && (grant.column.is_none()
                    || *function == "has_any_column_privilege"
                    || column.is_some_and(|i| grant.column.as_ref() == Some(&it.table.columns[i].name.text)))
        })?;
        Ok(Value::Flag(allowed))
    }

    /// The name of the sequence that is dropped with a column
    fn behind(&self, table: &str, column: &str) -> Result<Option<String>, Error> {
        let (listing, number) = (self.listed()?, self.number_of(table, Type::Regclass)?);
        let Some((it, _)) = listing.part(number) else { return Err(no_relation(table)) };
        let at = column_of(&it.table, &Name::new(column, 0)).map_err(unplaced)?;
        let is_its = |other: &&Listed| {
            let owner = other.table.sequence.as_ref().and_then(|sequence| sequence.owner.as_ref());
            owner.is_some_and(|(table, name)| table.text == it.table.name && name.text == column)
        };
        let own = it.table.counting(at).map(|sequence| sequence.name);
        let name = own.or_else(|| listing.tables.iter().find(is_its).map(|other| other.table.name.clone()));
        Ok(name.map(|name| super::schema::qualified(&name).to_string()))
    }

    /// The role that owns an object, as shown by pg_get_userbyid.
    fn role(&self, number: u32) -> String {
        self.role_name(number).unwrap_or_else(|| format!("unknown (OID={number})"))
    }

    fn role_name(&self, number: u32) -> Option<String> {
        roles(&self.context.login).find(|(id, _)| *id == number).map(|(_, name)| name.to_owned()).or_else(|| {
            if let Some(listing) = &self.listing {
                return listing.roles.iter().find(|(name, ..)| role_oid(name) == number).map(|(name, ..)| name.clone());
            }
            self.turn
                .view()
                .scan(self.transaction.xid, super::catalog::SCHEMA)?
                .iter()
                .filter(|(_, row)| {
                    matches!(
                        super::catalog::text_at(row, 0),
                        "role" | "role-noinherit" | "login-role" | "login-noinherit"
                    )
                })
                .filter_map(|(_, row)| super::roles::definition(row).ok())
                .map(|(name, ..)| name.text)
                .find(|name| role_oid(name) == number)
        })
    }

    /// `format_type`. Without a modifier it says `character` for what is `bpchar` with the modifier -1.
    fn type_text(&self, number: u32, modifier: &Value) -> String {
        match (Type::from_oid(number), modifier) {
            (None, _) => self.type_name(number).unwrap_or_else(|| (if number == 0 { "-" } else { "???" }).to_string()),
            (Some(kind), Value::Int(modifier)) => kind.with(*modifier as i32).to_string(),
            (Some(kind), _) => kind.name().to_string(),
        }
    }

    /// The schemas where a name is looked for. The catalog always is, and this says so only if it is asked to.
    fn path(&self, with_catalog: bool) -> Result<Value, Error> {
        let mut path = self.path_names();
        if with_catalog && !path.iter().any(|n| n == "pg_catalog") {
            path.insert(0, "pg_catalog".into());
        }
        Ok(Array::list(path.iter().map(|n| text(n)))?.keep(Type::Name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_has_every_type() {
        for kind in (1..FIRST).filter_map(Type::from_oid).filter(|kind| *kind != Type::Unknown) {
            assert!(TRAITS.contains_key(&kind.oid().into()), "add {kind} to pg_type in system.txt");
            // PostgreSQL can't compare values of the first two types, and LemmaDB none of the third.
            let is_compared = !matches!(kind, Type::Json | Type::Jsonpath | Type::Void | Type::Record);
            let is_kept = is_compared && !kind.is_reg() && !kind.is_vector() && kind.element().is_none();
            assert!(!is_kept || number(&class(kind, 403)) > 0, "add an operator class for {kind} to system.txt");
        }
    }

    /// Two names can want the same number. Then the first of them in their own order gets it, whichever was there first.
    #[test]
    fn names_that_meet_have_two_numbers() {
        let mut seen = HashMap::new();
        let mut meet = (0..1_000_000).filter_map(|at| {
            let name = format!("t{at}");
            seen.insert(wanted(What::Table, &name, &name), name.clone()).map(|other| [other, name])
        });
        let [one, other] = meet.next().expect("a million names are enough");
        let listed = |names: &[&str]| {
            let table = |name: &&str| Arc::new(Table { name: name.to_string(), ..Table::default() });
            let listing = Listing::new(names.iter().map(table).collect(), None);
            let mut all: Vec<_> = listing.places.iter().map(|(number, at)| (*number, at.0)).collect();
            all.sort();
            all.into_iter().map(|(number, at)| (names[at].to_string(), number)).collect::<Vec<_>>()
        };
        let first = wanted(What::Table, &one, &one);
        let mut both = [one.clone(), other.clone()];
        both.sort();
        let expected: Vec<_> = both.into_iter().zip([first, first + 1]).collect();
        assert_eq!(listed(&[&one, &other]), expected);
        assert_eq!(listed(&[&other, &one]), expected);
        assert_eq!(listed(&[&other]), [(other, first)]);
    }
}
