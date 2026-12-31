//! Words to statements, by recursive descent.
//!
//! What PostgreSQL has and LemmaDB doesn't is refused by its name, so that nobody looks for a typing error.

use super::ast::*;
use super::bind::short_name;
use super::json::Act;
pub use super::lex::Ending;
use super::lex::{Class, Kind, LONGEST, Word, class, clip, words};
use super::sequence::check_counts;
use super::types::interval::Interval;
use super::types::jsonpath::KindOfPath;
use super::types::{Math, NUMERIC, Style, TIME, TIMESTAMP, TIMESTAMPTZ, TIMETZ, Type, Zone};
use crate::Error;
use std::mem;

/// How high a tree of expressions can be, so that whoever walks one can use recursion. A statement with such a
/// tree needs less than 1 MiB of stack in all, but up to 6 MiB in a debug build.
const HIGHEST: usize = 200;

/// How deep expressions can stand in each other in the text. The printer puts parentheses around operands, and
/// what the catalog has printed must be read again, whatever tree it is.
const DEEPEST: usize = 2 * HIGHEST + 2;

/// How many keys and checks a table can have. Each one is compared with all others for its name.
const MOST_CONSTRAINTS: usize = 1600;

// How tightly operators bind, from the loosest on.
// https://www.postgresql.org/docs/18/sql-syntax-lexical.html#SQL-PRECEDENCE
pub(super) const OR: u8 = 1;
pub(super) const AND: u8 = 2;
pub(super) const NOT: u8 = 3;
pub(super) const IS: u8 = 4;
pub(super) const COMPARE: u8 = 5;
/// BETWEEN, IN and LIKE
pub(super) const MATCH: u8 = 6;
pub(super) const OTHER: u8 = 7;
pub(super) const ADD: u8 = 8;
pub(super) const MULTIPLY: u8 = 9;
const POWER: u8 = 10;
/// AT TIME ZONE
const ZONE: u8 = 11;
pub(super) const COLLATE: u8 = 12;
pub(super) const SIGN: u8 = 13;
pub(super) const CAST: u8 = 14;

static OPERATORS: [(&str, Binary, u8); 42] = [
    ("or", Binary::Or, OR),
    ("and", Binary::And, AND),
    ("=", Binary::Equal, COMPARE),
    ("<>", Binary::NotEqual, COMPARE),
    ("!=", Binary::NotEqual, COMPARE),
    ("<", Binary::Less, COMPARE),
    ("<=", Binary::LessEqual, COMPARE),
    (">", Binary::Greater, COMPARE),
    (">=", Binary::GreaterEqual, COMPARE),
    ("||", Binary::Concat, OTHER),
    ("@>", Binary::Contains, OTHER),
    ("<@", Binary::Within, OTHER),
    ("&&", Binary::Overlaps, OTHER),
    ("-|-", Binary::Adjacent, OTHER),
    ("~", Binary::Match(false, false), OTHER),
    ("!~", Binary::Match(true, false), OTHER),
    ("~*", Binary::Match(false, true), OTHER),
    ("!~*", Binary::Match(true, true), OTHER),
    ("~~", Binary::Like(false, false), OTHER),
    ("!~~", Binary::Like(true, false), OTHER),
    ("~~*", Binary::Like(false, true), OTHER),
    ("!~~*", Binary::Like(true, true), OTHER),
    ("&", Binary::Math(Math::And), OTHER),
    ("|", Binary::Math(Math::Or), OTHER),
    ("#", Binary::Math(Math::Xor), OTHER),
    ("<<", Binary::Math(Math::Left), OTHER),
    (">>", Binary::Math(Math::Right), OTHER),
    ("->", Binary::Json(Act::Get(false)), OTHER),
    ("->>", Binary::Json(Act::Get(true)), OTHER),
    ("#>", Binary::Json(Act::Follow(false)), OTHER),
    ("#>>", Binary::Json(Act::Follow(true)), OTHER),
    ("@?", Binary::Json(Act::Path(KindOfPath::Operator)), OTHER),
    ("?", Binary::Json(Act::Has), OTHER),
    ("?|", Binary::Json(Act::HasSome(false)), OTHER),
    ("?&", Binary::Json(Act::HasSome(true)), OTHER),
    ("#-", Binary::Json(Act::RemoveAt), OTHER),
    ("+", Binary::Math(Math::Plus), ADD),
    ("-", Binary::Math(Math::Minus), ADD),
    ("*", Binary::Math(Math::Times), MULTIPLY),
    ("/", Binary::Math(Math::Divide), MULTIPLY),
    ("%", Binary::Math(Math::Modulo), MULTIPLY),
    ("^", Binary::Math(Math::Power), POWER),
];

impl Binary {
    /// How it is written, and how tightly it binds
    pub(super) fn written(self) -> (&'static str, u8) {
        if let Binary::Similar(not) = self {
            return (if not { "not similar to" } else { "similar to" }, MATCH);
        }
        let entry = OPERATORS.iter().find(|entry| entry.1 == self).expect("every operator is in the list");
        (entry.0, entry.2)
    }
}

// What PostgreSQL has and LemmaDB doesn't, by the place where it could stand. Between two bars is a phrase.

const STATEMENTS: &str = "alter|analyze|call|checkpoint|cluster|comment|copy|\
    discard|do|grant|import foreign schema|load|\
    reassign|refresh|reindex|revoke|security label|table";

/// Session resets and their command tags.
const NOTHING: [(&str, &str); 4] = [
    ("discard plans", "DISCARD PLANS"),
    ("discard sequences", "DISCARD SEQUENCES"),
    ("discard temp", "DISCARD TEMP"),
    ("discard temporary", "DISCARD TEMP"),
];

/// What ALTER TABLE could do
const ACTIONS: &str = "attach partition|cluster on|detach partition|disable|enable|force|inherit|no force|no inherit|not of|\
    of|options (|replica identity|reset (|set";

/// Behind ALTER COLUMN and its name
const OF_COLUMNS: &str = "set default|drop default|set not null|drop not null|set data type|type|add generated|\
    drop identity";

/// Behind CREATE and DROP
const OBJECTS: &str = "access method|aggregate|cast|collation|constraint trigger|conversion|database|\
    default conversion|domain|event trigger|extension|foreign|function|global temp|global temporary|group|language|\
    local temp|local temporary|materialized view|operator|or replace|owned|policy|procedural language|procedure|\
    publication|recursive view|role|routine|rule|server|statistics|subscription|temp|temporary|\
    text search|transform|trigger|trusted|type|user";

/// What a sequence can be told
const COUNTING: &str = "as|cache|cycle|increment by|increment|maxvalue|minvalue|no cycle|no maxvalue|no minvalue|\
    owned by none|owned by|restart with|restart|sequence name|start with|start";

const REDUNDANT: &str = "conflicting or redundant options";

/// Behind something that could have ended there
const CLAUSES: &str = "collate|concurrently|deferrable|for key share|\
    for no key update|for share|for update|foreign key|include (|inherits (|initially|\
    no inherit|not deferrable|not enforced|of|on commit|on constraint|only|over|\
    partition|references|rows from|symmetric|tablesample|tablespace|using|variadic|window|\
    with (|with ties|within group|without oids";

/// Where a value could stand
const VALUES: &str = "all (|any (|grouping (|json (|json_array (|\
    json_arrayagg (|json_exists (|json_object (|json_objectagg (|json_query (|json_scalar (|json_serialize (|\
    json_value (|merge_action (|normalize (|operator (|some (|\
    system_user|treat (|xmlconcat (|xmlelement (|xmlexists (|xmlforest (|xmlparse (|xmlpi (|xmlroot (|\
    xmlserialize (";

/// Functions without brackets. `current_schema` takes both.
pub(super) const BARE: &str = "current_date|current_time|current_timestamp|localtime|localtimestamp|current_catalog|current_schema|current_role|current_user|session_user|user";

const TYPES: &str = "aclitem|box|cid|cidr|circle|datemultirange|\
    inet|int8multirange|line|lseg|\
    macaddr|macaddr8|money|national|nchar|nummultirange|path|pg_lsn|pg_snapshot|\
    point|polygon|refcursor|regcollation|regconfig|regdictionary|regoper|regoperator|\
    regprocedure|tid|tsmultirange|tsquery|tsrange|tstzmultirange|tstzrange|\
    tsvector|txid_snapshot|void|xid|xid8|xml";

/// The fields that an interval can have
const SPANS: &str = "year to month|day to hour|day to minute|day to second|hour to minute|hour to second|\
    minute to second|year|month|day|hour|minute|second";

/// A label can't be one of these words without AS, since the query could go on with them.
const NEEDS_AS: &str = "array|as|char|character|create|day|except|fetch|filter|for|from|grant|group|having|hour|\
    ignore|intersect|into|isnull|limit|minute|month|notnull|offset|on|order|over|overlaps|precision|respect|returning|second|to|\
    union|varying|where|window|with|within|without|year";

/// What can stand behind the SELECT that a query begins with, also if that one is in parentheses
const BEHIND: &str = "except|fetch|for|intersect|limit|offset|order|union";

/// PostgreSQL quotes table names in cross-database errors. For types it omits the position,
/// and for collations it points at COLLATE.
#[derive(Clone, Copy)]
enum Qualified {
    Table,
    Column,
    Type,
    Function,
    Collation(usize),
}

/// Where types and functions can be.
const OWN: &str = "pg_catalog|public";

/// Where tables can be: those that somebody has made, and the two schemas of the catalog
pub(super) const SCHEMAS: &str = "public|pg_catalog|information_schema|pg_temp";

/// The names of the order that every text has here
const ORDERS: [&str; 4] = ["C", "POSIX", "default", "ucs_basic"];

const LONG_TYPES: [&str; 4] = ["bit varying", "character varying", "char varying", "double precision"];

pub(super) const SERIALS: [(&str, Type); 3] =
    [("serial|serial4", Type::Int4), ("bigserial|serial8", Type::Int8), ("smallserial|serial2", Type::Int2)];

/// All statements in a text, each with the byte offset where it starts.
pub fn parse(sql: &str) -> Result<Vec<(usize, Statement)>, Error> {
    parse_in("", sql, &mut Vec::new())
}

/// Like `parse`, where names can have this database in front of them. It also gives PostgreSQL's notice for each name
/// that is too long, since it loses its end.
pub(super) fn parse_in(database: &str, sql: &str, notices: &mut Vec<Error>) -> Result<Vec<(usize, Statement)>, Error> {
    let mut parser = Parser { database, ..Parser::new(sql) };
    let statements = parser.statements().map_err(|error| *error);
    for word in parser.words.iter().filter(|word| word.end - word.at > LONGEST) {
        let name = match word.kind {
            Kind::Word => sql[word.at..word.end].to_ascii_lowercase(),
            Kind::Quoted => sql[word.at + 1..word.end - 1].replace("\"\"", "\""),
            _ => continue,
        };
        let short = clip(&name, LONGEST);
        if short != name {
            let message = format!("identifier \"{name}\" will be truncated to \"{short}\"");
            notices.push(Error::new("42622", message));
        }
    }
    statements
}

/// The type that a text names, as a cast to `regtype` reads it
pub(super) fn kind_of(text: &str) -> Result<Type, Error> {
    let mut parser = Parser::new(text);
    let kind = parser.kind().map_err(|error| *error)?;
    if parser.word(0).kind == Kind::End { Ok(kind) } else { Err(*parser.unexpected()) }
}

/// The names in a text such as `public."Order Item"`. PostgreSQL doesn't read it as SQL: without quotes every sign but a dot
/// and a blank belongs to one.
pub(super) fn names_in(text: &str) -> Option<Vec<String>> {
    let mut is_quoted = false;
    let parts = text.split(|sign| {
        is_quoted ^= sign == '"';
        sign == '.' && !is_quoted
    });
    let name = |part: &str| {
        let part = part.trim_matches(|sign: char| sign.is_ascii_whitespace());
        let inner = part.strip_prefix('"').map(|part| part.strip_suffix('"').unwrap_or_default());
        let is_whole = inner.map_or(!part.contains(|sign: char| sign.is_ascii_whitespace()), |_| true);
        let name = inner.map_or(part.to_ascii_lowercase(), |inner| inner.replace("\"\"", "\""));
        (is_whole && !name.is_empty() && !name.contains(super::schema::SEP)).then(|| clip(&name, LONGEST).to_string())
    };
    parts.map(name).collect()
}

/// Whether this error refused one SELECT from PostgreSQL's catalog and nothing else
pub(super) fn is_catalog_query(sql: &str, error: &Error) -> bool {
    let (words, bad) = words(sql);
    let is = |word: &Word, own: &[&str]| matches!(word.kind, Kind::Word | Kind::Sign) && own.contains(&&word.text[..]);
    let ending = words.iter().rev().take_while(|word| word.kind == Kind::End || is(word, &[";"])).count();
    let words = &words[..words.len() - ending];
    // All names of the catalog begin alike, those of its functions too.
    let is_its = |word: &Word| matches!(word.kind, Kind::Word | Kind::Quoted) && is_catalog_name(&word.text);
    // SELECT INTO makes a table, and a WITH can have a change in it.
    let changes = |word| is(word, &["into", "insert", "update", "delete", "merge", ";"]);
    let begins = words.first().is_some_and(|word| is(word, &["select", "with"]));
    error.code == "0A000" && bad.is_none() && begins && words.iter().any(is_its) && !words.iter().any(changes)
}

fn is_catalog_name(name: &str) -> bool {
    name.starts_with("pg_") || name == "information_schema"
}

/// Whether a function takes the name of a sequence as its first argument
pub fn asks_sequence(function: &str) -> bool {
    matches!(function, "currval" | "nextval" | "setval")
}

/// Whether a function takes advisory locks or gives them back
pub fn asks_lock(function: &str) -> bool {
    function.contains("_advisory_")
}

/// The name of a relation in another text, as in `nextval('public."Numbers"')`, which stands at this place
pub fn relation_name(text: &str, at: usize) -> Result<Name, Error> {
    match &names_in(text).ok_or_else(|| Error::new("42602", "invalid name syntax").at(at))?[..] {
        [name] => Ok(Name::new(name, at)),
        [schema, name] => {
            let name = Name::new(name, at).of(Name::new(schema, at));
            Ok(name)
        }
        _ => Err(Error::unsupported("a database in front of a schema").at(at)),
    }
}

/// Whether a call of a function with this name needs quotes, because the word has a grammar of its own
pub(super) fn is_special(name: &str) -> bool {
    matches!(name, "exists" | "extract" | "position" | "trim")
        || VALUES.split('|').any(|value| value.trim_end_matches(" (") == name)
}

/// The error is in a box, since every level of an expression keeps room on the stack for some of them.
type Parsed<T> = Result<T, Box<Error>>;

fn stop<T>(error: Error) -> Parsed<T> {
    Err(Box::new(error))
}

/// Refuses a clause behind a query in parentheses that has one already.
fn once(is_first: bool, clause: &str, at: usize) -> Parsed<()> {
    if is_first { Ok(()) } else { stop(Error::new("42601", format!("multiple {clause} clauses not allowed")).at(at)) }
}

struct Parser<'a> {
    sql: &'a str,
    /// The name of the database
    database: &'a str,
    words: Vec<Word<'a>>,
    /// Why the words end before the text does
    bad: Option<Error>,
    next: usize,
    /// How many expressions are open around this place
    depth: usize,
    /// The height of the highest tree that was read since the innermost of them began
    height: usize,
    /// Whether a sequence counts for the query that was read last
    counts: bool,
    /// Whether that has to do with advisory locks
    locks: bool,
}

/// Words and names
impl<'a> Parser<'a> {
    fn new(sql: &'a str) -> Parser<'a> {
        let (words, bad) = words(sql);
        Parser { sql, database: "", words, bad, next: 0, depth: 0, height: 0, counts: false, locks: false }
    }

    /// The word that far ahead, which is the end for whoever looks too far
    fn word(&self, ahead: usize) -> &Word<'a> {
        &self.words[(self.next + ahead).min(self.words.len() - 1)]
    }

    fn at(&self) -> usize {
        self.word(0).at
    }

    fn at_end(&self) -> bool {
        self.word(0).kind == Kind::End && self.bad.is_none()
    }

    /// The phrase of these that comes next. It has key words and signs, with a space between two of them.
    fn phrase<'p>(&self, phrases: &'p str) -> Option<&'p str> {
        phrases.split('|').find(|phrase| {
            phrase.split(' ').enumerate().all(|(ahead, text)| {
                let word = self.word(ahead);
                word.text == text && matches!(word.kind, Kind::Word | Kind::Sign)
            })
        })
    }

    fn is(&self, phrases: &str) -> bool {
        self.phrase(phrases).is_some()
    }

    /// Whether this sign stands that far ahead. A quoted name can have the same text.
    fn is_sign(&self, ahead: usize, sign: &str) -> bool {
        self.word(ahead).kind == Kind::Sign && self.word(ahead).text == sign
    }

    /// Takes one of these phrases if all of it comes next.
    fn eat(&mut self, phrases: &str) -> bool {
        let found = self.phrase(phrases);
        self.next += found.map_or(0, |phrase| phrase.split(' ').count());
        found.is_some()
    }

    /// Takes these words, which have to come next. For one of them, others can do as well: `first|next`.
    fn expect(&mut self, words: &str) -> Parsed<()> {
        words.split(' ').try_for_each(|word| if self.eat(word) { Ok(()) } else { Err(self.unexpected()) })
    }

    /// Takes these words if the first one comes next. Then the others have to follow.
    fn begins(&mut self, words: &str) -> Parsed<bool> {
        let begins = words.split(' ').next().is_some_and(|word| self.is(word));
        if begins { self.expect(words).map(|_| true) } else { Ok(false) }
    }

    /// The error for a word that can't be here: PostgreSQL's, or what is missing if PostgreSQL could go on
    fn unexpected(&self) -> Box<Error> {
        let word = self.word(0);
        let is_operator = word.text.starts_with(|sign| "~!@#^&|`?+-*/%<>=".contains(sign));
        let message = match (word.kind, &self.bad) {
            (Kind::End, Some(error)) => return error.clone().into(),
            (Kind::End, None) => "syntax error at end of input".to_string(),
            (Kind::Sign, _) if is_operator && OPERATORS.iter().all(|entry| entry.0 != word.text) => {
                return Error::unsupported(format!("the operator {}", word.text)).at(word.at).into();
            }
            _ => format!("syntax error at or near \"{}\"", &self.sql[word.at..word.end]),
        };
        self.without(CLAUSES).err().unwrap_or(Error::new("42601", message).at(word.at).into())
    }

    fn refuse<T>(&self, what: &str) -> Parsed<T> {
        stop(Error::unsupported(what).at(self.at()))
    }

    /// Refuses these phrases, each of which PostgreSQL would take here.
    fn without(&self, phrases: &str) -> Parsed<()> {
        match self.phrase(phrases) {
            Some(phrase) => self.refuse(&phrase.trim_end_matches(" (").to_uppercase()),
            None => Ok(()),
        }
    }

    /// One or more, with commas between them
    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        let mut all = vec![one(self)?];
        while self.eat(",") {
            all.push(one(self)?);
        }
        Ok(all)
    }

    /// The same in parentheses
    fn tuple<T>(&mut self, one: impl FnMut(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        self.expect("(")?;
        let all = self.list(one)?;
        self.expect(")")?;
        Ok(all)
    }

    /// Whether a name comes next. Without quotes it can be a word of this class, or of one before it.
    fn is_name(&self, most: Class) -> bool {
        let word = self.word(0);
        word.kind == Kind::Quoted || word.kind == Kind::Word && class(&word.text) <= most
    }

    fn take_name(&mut self, most: Class) -> Parsed<Name> {
        if !self.is_name(most) {
            return Err(self.unexpected());
        }
        let word = self.word(0);
        let name = Name::new(&word.text[..], word.at);
        self.next += 1;
        Ok(name)
    }

    fn name(&mut self) -> Parsed<Name> {
        self.take_name(Class::Name)
    }

    /// The name of a table or an index. There is only one schema for them.
    fn table(&mut self) -> Parsed<Name> {
        self.name_in("public", Qualified::Table)
    }

    /// How many names with points between them come next. A `*` can be the last one.
    fn parts(&self) -> usize {
        let is_part = |at| matches!(self.word(at).kind, Kind::Word | Kind::Quoted) || self.is_sign(at, "*");
        1 + (0..).step_by(2).take_while(|at| self.is_sign(at + 1, ".") && is_part(at + 2)).count()
    }

    /// Skip the current database when it qualifies a name. Return the start of the whole name.
    fn pass_database(&mut self, what: Qualified) -> Parsed<usize> {
        let most = if matches!(what, Qualified::Column) { 3 } else { 2 };
        let (at, count) = (self.at(), self.parts());
        if count <= most || !self.is_name(Class::Name) {
            return Ok(at);
        }
        let all: Vec<&str> = (0..count).map(|part| &self.word(2 * part).text[..]).collect();
        let shown = all.join(".");
        let locate = |error: Error| match what {
            Qualified::Type => error,
            Qualified::Collation(place) => error.at(place),
            _ => error.at(at),
        };
        if count > most + 1 {
            let message = format!("improper qualified name (too many dotted names): {shown}");
            return stop(locate(Error::new("42601", message)));
        }
        if all[0] != self.database {
            let quote = if matches!(what, Qualified::Table) { "\"" } else { "" };
            let message = format!("cross-database references are not implemented: {quote}{shown}{quote}");
            return stop(locate(Error::new("0A000", message)));
        }
        self.next += 2;
        Ok(at)
    }

    /// A name that can have one of these schemas in front of it
    fn name_in(&mut self, schemas: &str, what: Qualified) -> Parsed<Name> {
        let at = self.pass_database(what)?;
        let most = match what {
            Qualified::Type | Qualified::Function => Class::Function,
            _ => Class::Name,
        };
        let name = Name { at, ..self.take_name(most)? };
        if !self.eat(".") {
            return Ok(name);
        }
        // The only function there that programs call
        let is_expanding =
            matches!(what, Qualified::Function) && name.text == "information_schema" && self.is("_pg_expandarray");
        if schemas.split('|').all(|schema| schema != name.text)
            && !is_expanding
            && !matches!(what, Qualified::Table | Qualified::Type)
            && (!matches!(what, Qualified::Function) || matches!(name.text.as_str(), "information_schema" | "pg_toast"))
        {
            return stop(Error::unsupported("a schema other than public").at(at));
        }
        Ok(self.take_name(Class::Reserved)?.of(name))
    }

    /// The table in front of a column or of `*`, which can have a schema in front of it too
    fn owner(&mut self) -> Parsed<Option<Name>> {
        let at = self.pass_database(Qualified::Column)?;
        let mut owner: Option<Name> = None;
        while self.is_sign(1, ".") && self.is_name(if owner.is_some() { Class::Reserved } else { Class::Name }) {
            let name = Name { at, ..self.take_name(Class::Reserved)? };
            self.expect(".")?;
            owner = Some(match owner {
                None => name,
                Some(schema) => name.of(schema),
            });
        }
        Ok(owner)
    }

    /// `AS name`, or only the name
    fn alias(&mut self) -> Parsed<Option<Name>> {
        if self.eat("as") || self.is_name(Class::Name) { self.name().map(Some) } else { Ok(None) }
    }

    /// The expression behind this word, if the word comes next
    fn optional(&mut self, word: &str) -> Parsed<Option<Expr>> {
        if self.eat(word) { self.expr().map(Some) } else { Ok(None) }
    }
}

/// Transactions, settings and upkeep
impl Parser<'_> {
    fn statements(&mut self) -> Parsed<Vec<(usize, Statement)>> {
        let mut statements = Vec::new();
        loop {
            while self.eat(";") {}
            if self.at_end() {
                return Ok(statements);
            }
            statements.push((self.at(), self.statement()?));
            if !self.at_end() && !self.is(";") {
                return Err(self.unexpected());
            }
        }
    }

    fn table_rights(&mut self) -> Parsed<Vec<Privilege>> {
        let mut rights = Vec::new();
        let words = TABLE_RIGHTS.iter().copied().chain(["USAGE", "ALL"]);
        while let Some(right) = words.clone().find(|word| self.eat(&word.to_ascii_lowercase())) {
            if right == "ALL" {
                self.eat("privileges");
            }
            if self.eat("(") {
                let names = self.list(Self::name)?;
                self.expect(")")?;
                for column in names {
                    if right == "ALL" {
                        for right in COLUMN_RIGHTS {
                            rights.push(Privilege { right, column: Some(column.clone()) });
                        }
                    } else {
                        rights.push(Privilege { right, column: Some(column) });
                    }
                }
            } else {
                rights.push(Privilege { right, column: None });
            }
            if right == "ALL" || !self.eat(",") {
                break;
            }
            if self.is("on") {
                return Err(self.unexpected());
            }
        }
        Ok(rights)
    }

    fn grantor(&mut self) -> Parsed<Grantor> {
        Ok(if !self.eat("granted by") {
            Grantor::Implicit
        } else if self.eat("current_user") {
            Grantor::CurrentUser
        } else if self.eat("current_role") {
            Grantor::CurrentRole
        } else if self.eat("session_user") {
            Grantor::SessionUser
        } else {
            Grantor::Named(self.name()?)
        })
    }

    fn grant_action(&mut self, grant: bool, option_only: bool) -> Parsed<(Grantor, GrantAction)> {
        let option = grant && self.eat("with grant option");
        let by = self.grantor()?;
        let action = if grant {
            GrantAction::Grant { option }
        } else {
            let cascade = self.eat("cascade");
            if !cascade {
                self.eat("restrict");
            }
            GrantAction::Revoke { option_only, cascade }
        };
        Ok((by, action))
    }

    fn grant(&mut self) -> Parsed<Statement> {
        let grant = self.eat("grant");
        if !grant {
            self.expect("revoke")?;
        }
        let direction = if grant { "to" } else { "from" };
        let option_only = !grant && self.eat("grant option for");
        let schema_rights = if self.eat("usage on schema") {
            Some(SchemaRights::Usage)
        } else if self.eat("create on schema") {
            Some(SchemaRights::Create)
        } else if self.eat("all privileges on schema|all on schema|usage , create on schema|create , usage on schema") {
            Some(SchemaRights::All)
        } else {
            None
        };
        if let Some(rights) = schema_rights {
            let schemas = self.list(Self::name)?;
            self.expect(direction)?;
            let roles = self.list(Self::name)?;
            let (by, action) = self.grant_action(grant, option_only)?;
            return Ok(Statement::SchemaGrant(schemas, roles, rights, by, action));
        }
        let mut options = MembershipOptions::default();
        if !grant && self.eat("admin option for") {
            options.admin = Some(false);
        } else if !grant && self.eat("inherit option for") {
            options.inherit = Some(false);
        } else if !grant && self.eat("set option for") {
            options.set = Some(false);
        }
        let start = self.next;
        let rights = self.table_rights()?;
        if options == MembershipOptions::default() && !rights.is_empty() && self.eat("on") {
            self.without("schema|function|database|all tables")?;
            let sequence = self.eat("sequence");
            if !sequence {
                self.eat("table");
            }
            let tables = self.list(Self::table)?;
            self.expect(direction)?;
            let members = self.list(Self::name)?;
            let (by, action) = self.grant_action(grant, option_only)?;
            return Ok(Statement::TableGrant(tables, members, rights, sequence, by, action));
        }
        if option_only {
            return Err(self.unexpected());
        }
        self.next = start;
        self.without("grant option for|admin option for|usage on|execute on|create on")?;
        let roles = self.list(Self::name)?;
        self.expect(direction)?;
        let members = self.list(Self::name)?;
        if grant && self.eat("with") {
            loop {
                let option = if self.eat("admin") {
                    &mut options.admin
                } else if self.eat("inherit") {
                    &mut options.inherit
                } else if self.eat("set") {
                    &mut options.set
                } else {
                    return self.refuse("this membership option");
                };
                let yes = self.eat("true|option");
                if !yes {
                    self.expect("false")?;
                }
                *option = Some(yes);
                if !self.eat(",") {
                    break;
                }
            }
        }
        let by = self.grantor()?;
        if !grant {
            options.cascade = self.eat("cascade");
            if !options.cascade {
                self.eat("restrict");
            }
        }
        Ok(Statement::Membership(roles, members, options, by, grant))
    }

    fn statement(&mut self) -> Parsed<Statement> {
        let user = self.is("create user|alter user");
        let alter = self.is("alter role|alter user");
        if self.eat("create role") || self.eat("create user") || self.eat("alter role") || self.eat("alter user") {
            let name = self.name()?;
            self.eat("with");
            let (mut inherit, mut login, mut password) = (None, None, None);
            while !self.at_end() && !self.is(";") {
                let at = self.at();
                let old = if self.eat("inherit") {
                    inherit.replace(true)
                } else if self.eat("noinherit") {
                    inherit.replace(false)
                } else if self.eat("login") {
                    login.replace(true)
                } else if self.eat("nologin") {
                    login.replace(false)
                } else if self.eat("encrypted password") || self.eat("password") {
                    let plain = if self.eat("null") { None } else { Some(self.string_literal()?) };
                    password.replace(Password(plain)).map(|_| true)
                } else {
                    return self.refuse("these role options");
                };
                if old.is_some() {
                    return stop(Error::new("42601", "conflicting or redundant options").at(at));
                }
            }
            if alter {
                if inherit.is_none() && login.is_none() && password.is_none() {
                    return Err(self.unexpected());
                }
                return Ok(Statement::AlterRole(name, inherit, login, password));
            }
            return Ok(Statement::CreateRole(name, inherit.unwrap_or(true), login.unwrap_or(user), password));
        }
        if self.eat("drop role") || self.eat("drop user") {
            let skip = self.eat("if exists");
            return Ok(Statement::DropRoles(self.list(Self::name)?, skip));
        }
        if self.eat("grant usage on schema public to public") {
            return Ok(Statement::PublicUsage);
        }
        if self.is("grant|revoke") {
            return self.grant();
        }
        if self.eat("refresh materialized view") {
            let concurrently = self.eat("concurrently");
            let name = self.table()?;
            let no_data = self.eat("with no data");
            if !no_data {
                self.eat("with data");
            }
            return Ok(Statement::Refresh { name, concurrently, no_data });
        }
        if self.eat("alter function") {
            let name = self.table()?;
            let types = if self.eat("( )") { vec![] } else { self.tuple(Self::kind)? };
            if !self.eat("owner to") {
                return self.refuse("this ALTER FUNCTION");
            }
            return Ok(Statement::FunctionOwner(name, types, self.name()?));
        }
        if self.eat("alter schema") {
            let schema = self.name()?;
            if self.eat("rename to") {
                return Ok(Statement::RenameSchema(schema, self.name()?));
            }
            self.expect("owner to")?;
            let owner = if self.eat("current_role|current_user|session_user") { None } else { Some(self.name()?) };
            return Ok(Statement::AlterSchemaOwner(schema, owner));
        }
        if self.eat("alter domain") {
            let name = self.table()?;
            if let Some(change) = self.type_move()? {
                return Ok(Statement::Domain(name, super::domains::Change::Move(change)));
            }
            if !self.eat("add check (") {
                return self.refuse("this ALTER DOMAIN action");
            }
            let test = self.domain_expr()?;
            self.expect(")")?;
            return Ok(Statement::Domain(name, super::domains::Change::Add(Box::new(test))));
        }
        if self.eat("alter table") {
            let start = self.next - 2;
            if let Ok(table) = self.table()
                && self.is("disable trigger|enable trigger")
                && !self.is("disable trigger all|enable trigger all|disable trigger user|enable trigger user")
            {
                let enabled = self.eat("enable");
                if !enabled {
                    self.expect("disable")?;
                }
                self.expect("trigger")?;
                return Ok(Statement::ChangeTrigger(table, self.name()?, Some(enabled)));
            }
            self.next = start;
        }
        if self.eat("do") {
            return self.notice();
        }
        if self.is("(|select|values") {
            let mut select = self.whole_query()?;
            if self.eat("for") {
                self.locking(&mut select)?;
            }
            return Ok(Statement::Select(select));
        }
        if let Some((text, tag)) = NOTHING.iter().find(|(text, _)| self.eat(text)) {
            return Ok(Statement::Nothing(text, tag));
        }
        let first = self.phrase(
            "with|insert|update|delete|merge|begin|start|commit|end|rollback|abort|savepoint|release|create|drop|set|reset|show|\
            vacuum|explain|prepare|execute|deallocate|declare|fetch|move|close|discard all|alter table|alter index|alter sequence|alter view|alter materialized view|\
            alter database|lock|truncate|reindex index|alter type|listen|unlisten|notify",
        );
        match first {
            Some("with") => {
                let start = self.next;
                self.expect("with")?;
                if self.is_name(Class::Name) && !self.is("recursive") {
                    let name = self.name()?;
                    if self.is("as ( delete|as ( update|as ( insert|as ( merge") {
                        self.expect("as (")?;
                        let change = self.statement()?;
                        self.expect(")")?;
                        if !self.is("select") {
                            return self.refuse("another statement after a change in WITH");
                        }
                        let mut select = self.whole_query()?;
                        // An ordinary table read here would see the change instead of the statement snapshot.
                        let mut nested = false;
                        select.each(&mut |part| {
                            if let Part::Expr(expr) = part {
                                nested |= matches!(
                                    expr.node,
                                    Node::Query(_) | Node::Exists(_) | Node::InQuery(..) | Node::ArrayQuery(_)
                                );
                            }
                        });
                        if nested {
                            return self.refuse("subqueries after a change in WITH");
                        }
                        return Ok(Statement::Returning(name, Box::new(change), select));
                    }
                }
                self.next = start;
                let (at, with) = (self.at(), self.with()?);
                if self.is("insert|update|delete|merge") {
                    return Ok(Statement::With(with, Box::new(self.statement()?)));
                }
                self.whole_query_with(with, at).map(Statement::Select)
            }
            Some("merge") => self.merge(),
            Some("insert") => self.insert().map(Statement::Insert),
            Some("update") => self.update().map(Statement::Update),
            Some("delete") => self.delete().map(Statement::Delete),
            Some("begin" | "start") => self.begin(),
            Some("savepoint") => {
                self.expect("savepoint")?;
                self.name().map(Statement::Savepoint)
            }
            Some("release") => {
                self.expect("release")?;
                self.name_behind("savepoint").map(Statement::Release)
            }
            Some("create") => self.create(),
            Some("drop") => self.drop_objects(),
            Some("alter type") => {
                self.expect("alter type")?;
                let name = self.table()?;
                if self.is("add attribute|rename attribute|alter attribute") {
                    let action = if self.eat("rename attribute") {
                        let from = self.name()?;
                        self.expect("to")?;
                        Attribute::Rename(from, self.name()?)
                    } else if self.eat("add attribute") {
                        Attribute::Add(self.name()?, self.attribute_type()?)
                    } else {
                        self.expect("alter attribute")?;
                        let field = self.name()?;
                        self.eat("set data");
                        self.expect("type")?;
                        Attribute::Change(field, self.attribute_type()?)
                    };
                    self.without("cascade|,")?;
                    self.eat("restrict");
                    return Ok(Statement::AlterComposite(name, action));
                }
                let action = if let Some(change) = self.type_move()? {
                    EnumAction::Move(change)
                } else if self.eat("add value") {
                    let label = self.string_literal()?;
                    let place = if self.is("before|after") {
                        let before = self.eat("before");
                        if !before {
                            self.expect("after")?;
                        }
                        Some((before, self.string_literal()?))
                    } else {
                        None
                    };
                    EnumAction::Add(label, place)
                } else if self.eat("rename value") {
                    let old = self.string_literal()?;
                    self.expect("to")?;
                    EnumAction::Rename(old, self.string_literal()?)
                } else {
                    return self.refuse("this form of ALTER TYPE");
                };
                Ok(Statement::Enum(name, action))
            }
            Some("reindex index") => {
                self.expect("reindex index")?;
                self.without("concurrently")?;
                self.table().map(Statement::Reindex)
            }
            Some("alter table" | "alter index" | "alter sequence" | "alter view" | "alter materialized view") => {
                self.alter()
            }
            Some("alter database") => self.alter_database(),
            Some("lock") => self.lock_tables(),
            Some("truncate") => self.truncate(),
            Some("set") => self.set(),
            Some("reset" | "show") => self.reset_or_show(),
            Some("vacuum") => self.vacuum(),
            Some("explain") => self.explain(),
            Some("declare") => self.declare(),
            Some("fetch" | "move") => self.fetch(),
            Some("close") => {
                self.expect("close")?;
                Ok(Statement::Close(if self.eat("all") { None } else { Some(self.name()?) }))
            }
            Some("prepare") => self.prepare(),
            Some("execute") => self.execute(),
            Some("deallocate") => self.deallocate(),
            Some("listen") => {
                self.expect("listen")?;
                self.name().map(Statement::Listen)
            }
            Some("unlisten") => {
                self.expect("unlisten")?;
                Ok(Statement::Unlisten(if self.eat("*") { None } else { Some(self.name()?) }))
            }
            Some("notify") => {
                self.expect("notify")?;
                let channel = self.name()?;
                let payload = if self.eat(",") { Some(self.string_literal()?) } else { None };
                Ok(Statement::Notify(channel, payload))
            }
            Some("discard all") => self.expect("discard all").map(|_| Statement::DiscardAll),
            Some(_) => self.finish(),
            None => self.without(STATEMENTS).and(Err(self.unexpected())),
        }
    }

    fn begin(&mut self) -> Parsed<Statement> {
        let words = if self.eat("begin") {
            self.eat("work|transaction");
            "BEGIN"
        } else {
            self.expect("start transaction")?;
            "START TRANSACTION"
        };
        Ok(Statement::Begin(words, self.modes()?))
    }

    fn finish(&mut self) -> Parsed<Statement> {
        let end = if self.is("commit|end") { Statement::Commit } else { Statement::Rollback };
        let is_rollback = self.is("rollback");
        self.next += 1;
        self.eat("work|transaction");
        if is_rollback && self.eat("to") {
            return self.name_behind("savepoint").map(Statement::RollbackTo);
        }
        self.without("and chain|prepared")?;
        self.begins("and no chain")?;
        Ok(end)
    }

    /// What a transaction is said to be, with commas or without
    fn modes(&mut self) -> Parsed<Vec<Mode>> {
        let (mut modes, mut comma) = (Vec::new(), false);
        loop {
            modes.push(if self.begins("isolation level")? {
                Mode::Isolation(self.isolation()?)
            } else if self.eat("read only") {
                Mode::ReadOnly(true)
            } else if self.begins("read write")? {
                Mode::ReadOnly(false)
            } else if self.eat("deferrable") {
                Mode::Deferrable(true)
            } else if self.begins("not deferrable")? {
                Mode::Deferrable(false)
            } else {
                return if comma { Err(self.unexpected()) } else { Ok(modes) };
            });
            comma = self.eat(",");
        }
    }

    fn isolation(&mut self) -> Parsed<Isolation> {
        if self.eat("serializable") {
            return Ok(Isolation::Serializable);
        }
        if self.begins("repeatable read")? {
            return Ok(Isolation::RepeatableRead);
        }
        if self.eat("read uncommitted") {
            return Ok(Isolation::ReadUncommitted);
        }
        self.expect("read committed")?;
        Ok(Isolation::ReadCommitted)
    }

    fn set(&mut self) -> Parsed<Statement> {
        self.expect("set")?;
        if self.eat("constraints") {
            let names = if self.eat("all") { Vec::new() } else { self.list(Self::table)? };
            let deferred = self.eat("deferred");
            if !deferred {
                self.expect("immediate")?;
            }
            return Ok(Statement::SetConstraints(names, deferred));
        }
        let is_local = !self.is_setting() && self.eat("local");
        if is_local && self.is("session characteristics") {
            return self.refuse("SET LOCAL SESSION CHARACTERISTICS");
        }
        let default = self.eat("session characteristics as");
        if !is_local && !self.is_setting() && !self.is("session authorization") {
            self.eat("session");
        }
        if !self.is_setting() {
            self.without("constraints|schema")?;
            if default || self.is("transaction") {
                self.expect("transaction")?;
                let modes = self.modes()?;
                return if modes.is_empty() { Err(self.unexpected()) } else { Ok(Statement::SetModes(modes, default)) };
            }
            if let Some((name, value)) = self.set_without_sign()? {
                return Ok(Statement::Set(name, value.map(|value| vec![value]), is_local));
            }
        }
        let name = self.setting_name(&[])?;
        self.without("from current")?;
        self.expect("=|to")?;
        let values = if self.eat("default") { None } else { Some(self.list(Self::setting)?) };
        Ok(Statement::Set(name, values, is_local))
    }

    /// Whether the next word is a setting or the first part of its name, whatever else it can mean behind SET
    fn is_setting(&self) -> bool {
        let next = self.word(1);
        matches!((next.kind, &next.text[..]), (Kind::Sign, "=" | ".") | (Kind::Word, "to"))
    }

    /// What SET takes without a sign between the name and the value, such as `TIME ZONE 'UTC'` or `ROLE postgres`
    fn set_without_sign(&mut self) -> Parsed<Option<(Name, Option<String>)>> {
        let at = self.at();
        let special = [
            ("names", "client_encoding"),
            ("time zone", "timezone"),
            ("role", "role"),
            ("session authorization", "session_authorization"),
        ];
        let Some((words, name)) = special.into_iter().find(|it| self.eat(it.0)) else { return Ok(None) };
        let is_zone = words == "time zone";
        let value = if words != "role" && self.eat("default") || is_zone && self.eat("local") {
            None
        } else if is_zone && self.eat("interval") {
            Some(self.distance()?)
        } else if is_zone || words == "names" || self.word(0).kind == Kind::Text {
            Some(self.setting()?)
        } else {
            Some(self.name()?.text)
        };
        Ok(Some((Name::new(name, at), value)))
    }

    /// How far a time zone is ahead of UTC, as in `INTERVAL '+05:30' HOUR TO MINUTE`
    fn distance(&mut self) -> Parsed<String> {
        let text = self.setting()?;
        let fields = self.phrase(SPANS);
        let last = match fields {
            Some("hour") => Some("hour"),
            Some("minute" | "hour to minute") => Some("minute"),
            Some(_) => {
                return stop(Error::new("42601", "time zone interval must be HOUR or HOUR TO MINUTE").at(self.at()));
            }
            None => None,
        };
        self.next += fields.map_or(0, |fields| fields.split(' ').count());
        let style = Style::default();
        let mut span = Interval::parse(&text, style)?;
        if let Some(unit) = last {
            if text.trim().parse::<f64>().is_ok_and(f64::is_finite) {
                span = Interval::parse(&format!("{text} {unit}"), style)?;
            }
            span = span.begin(unit)?;
        }
        Ok(Zone::from_interval(span)?)
    }

    /// The name of a setting, such as `work_mem` or `shop.customer`. Some have other words here, which `renamed` lists.
    fn setting_name(&mut self, renamed: &[(&str, &str)]) -> Parsed<Name> {
        let at = self.at();
        if let Some((_, name)) = renamed.iter().find(|(phrase, _)| self.eat(phrase)) {
            return Ok(Name::new(*name, at));
        }
        let mut name = self.name()?;
        while self.eat(".") {
            name.text += ".";
            name.text += &self.name()?.text;
        }
        Ok(name)
    }

    /// A value of a setting: a number, a literal or a word
    fn setting(&mut self) -> Parsed<String> {
        let is_signed = self.word(1).kind == Kind::Number && !self.eat("+");
        let sign = if is_signed && self.eat("-") { "-" } else { "" };
        let word = self.word(0);
        let is_word = self.is_name(Class::Function) || self.is("on|true|false");
        if !is_word && !matches!(word.kind, Kind::Number | Kind::Text) {
            return Err(self.unexpected());
        }
        let value = format!("{sign}{}", word.text);
        self.next += 1;
        Ok(value)
    }

    fn reset_or_show(&mut self) -> Parsed<Statement> {
        let show = self.eat("show");
        if !show {
            self.expect("reset")?;
        }
        if !show && self.eat("all") {
            return Ok(Statement::Reset(None));
        }
        let name = self.setting_name(&[
            ("all", "all"),
            ("time zone", "timezone"),
            ("transaction isolation level", "transaction_isolation"),
            ("session authorization", "session_authorization"),
        ])?;
        Ok(if show { Statement::Show(name) } else { Statement::Reset(Some(name)) })
    }

    fn deallocate(&mut self) -> Parsed<Statement> {
        self.expect("deallocate")?;
        let is_all = self.eat("all|prepare all");
        Ok(Statement::Deallocate(if is_all { None } else { Some(self.name_behind("prepare")?) }))
    }

    /// A name with a word in front of it that can be left out, and that can also be the name.
    fn name_behind(&mut self, word: &str) -> Parsed<Name> {
        if self.is(word) && matches!(self.word(1).kind, Kind::Word | Kind::Quoted) {
            self.next += 1;
        }
        self.name()
    }

    fn vacuum(&mut self) -> Parsed<Statement> {
        self.expect("vacuum")?;
        if self.is("(") {
            return self.refuse("VACUUM with options in parentheses");
        }
        self.eat("full");
        self.without("freeze|verbose")?;
        // There are no statistics that this could renew.
        self.eat("analyze");
        let tables = if self.is_name(Class::Name) { self.list(Self::table)? } else { Vec::new() };
        Ok(Statement::Vacuum(tables))
    }

    fn explain(&mut self) -> Parsed<Statement> {
        self.expect("explain")?;
        self.without("analyze|verbose")?;
        if !self.eat("( costs off )") && self.is("(") && !self.opens_query() {
            return self.refuse("EXPLAIN with an option other than COSTS OFF");
        }
        if let Some(what) = self.phrase("create|declare|execute|refresh") {
            return self.refuse(&format!("EXPLAIN {}", what.to_uppercase()));
        }
        self.query_or_change().map(Statement::Explain)
    }

    fn row_mode(&mut self) -> Parsed<RowMode> {
        if self.eat("update") {
            Ok(RowMode::Update)
        } else if self.eat("no key update") {
            Ok(RowMode::NoKeyUpdate)
        } else if self.eat("share") {
            Ok(RowMode::Share)
        } else if self.eat("key share") {
            Ok(RowMode::KeyShare)
        } else {
            self.refuse("this FOR clause")
        }
    }

    /// Only a statement can lock rows. A query inside another statement leaves the clause for `unexpected`.
    fn locking(&mut self, select: &mut Select) -> Parsed<()> {
        let mode = self.row_mode()?;
        let clause = lock_clause(mode);
        let of = if self.eat("of") {
            let name = self.name()?;
            if self.is(".") {
                return stop(
                    Error::new("42601", format!("{clause} must specify unqualified relation names")).at(name.at),
                );
            }
            if self.is(",") {
                return self.refuse(&format!("{clause} OF several tables"));
            }
            Some(name)
        } else {
            None
        };
        let wait = if self.eat("nowait") {
            LockWait::NoWait
        } else if self.begins("skip locked")? {
            LockWait::SkipLocked
        } else {
            LockWait::Wait
        };
        self.limits(select)?;
        let single = matches!(&select.from[..], [join] if matches!(join.source.from, From::Table(_)));
        if !single || !select.with.queries.is_empty() {
            return self.refuse(&format!("{clause} without a single table"));
        }
        let mut nested = false;
        select.each(&mut |part| {
            if let Part::Expr(expr) = part {
                nested |=
                    matches!(expr.node, Node::Query(_) | Node::Exists(_) | Node::InQuery(..) | Node::ArrayQuery(_));
            }
        });
        if nested {
            return self.refuse(&format!("{clause} with a subquery"));
        }
        if select.with_ties {
            return self.refuse("WITH TIES with row locking");
        }
        select.locking = Some(Locking { mode, of, wait });
        Ok(())
    }

    /// The query that a statement is about, or that gives its rows
    fn whole_query(&mut self) -> Parsed<Box<Select>> {
        let (at, with) = (self.at(), self.with()?);
        self.whole_query_with(with, at)
    }

    fn whole_query_with(&mut self, with: With, at: usize) -> Parsed<Box<Select>> {
        (self.counts, self.locks) = (false, false);
        let select = self.select_with(with, at)?;
        Ok(Box::new(Select { counts: self.counts, locks: self.locks, ..select }))
    }

    /// What can stand behind EXPLAIN and PREPARE
    fn query_or_change(&mut self) -> Parsed<Box<Statement>> {
        if self.is("(|select|values|insert|update|delete|merge|table|with") {
            self.statement().map(Box::new)
        } else {
            Err(self.unexpected())
        }
    }

    fn declare(&mut self) -> Parsed<Statement> {
        self.expect("declare")?;
        let name = self.name()?;
        let mut scroll = None;
        while !self.eat("cursor") {
            self.without("binary")?;
            if self.eat("insensitive") {
                continue;
            }
            let yes = !self.eat("no");
            self.expect("scroll")?;
            if scroll.replace(yes).is_some_and(|before| before != yes) {
                return stop(Error::new("42P11", "cannot specify both SCROLL and NO SCROLL"));
            }
        }
        let hold = self.eat("with hold");
        if !hold {
            self.eat("without hold");
        }
        self.expect("for")?;
        let mut select = self.whole_query()?;
        if self.eat("for") {
            self.locking(&mut select)?;
        }
        Ok(Statement::Declare(Declaration { name, scroll, hold, select }))
    }

    fn fetch(&mut self) -> Parsed<Statement> {
        let moving = self.eat("move");
        if !moving {
            self.expect("fetch")?;
        }
        let direction = if self.eat("first") {
            Direction::Absolute(1)
        } else if self.eat("last") {
            Direction::Absolute(-1)
        } else if self.eat("absolute") {
            Direction::Absolute(self.size()?)
        } else if self.eat("relative") {
            Direction::Relative(self.size()?)
        } else if self.eat("prior") {
            Direction::Backward(1)
        } else if self.eat("next") {
            Direction::Forward(1)
        } else {
            let backward = self.eat("backward");
            if !backward {
                self.eat("forward");
            }
            if self.eat("all") {
                Direction::All { backward }
            } else {
                let count = if self.word(0).kind == Kind::Number || self.is("-") { self.size()? } else { 1 };
                if backward { Direction::Backward(count) } else { Direction::Forward(count) }
            }
        };
        self.eat("from|in");
        Ok(Statement::Fetch { name: self.name()?, direction, moving })
    }

    fn prepare(&mut self) -> Parsed<Statement> {
        self.expect("prepare")?;
        if self.is("transaction") && self.word(1).kind == Kind::Text {
            return self.refuse("PREPARE TRANSACTION");
        }
        let name = self.name()?;
        let kinds = if self.is("(") { self.tuple(Self::parameter)? } else { Vec::new() };
        self.expect("as")?;
        Ok(Statement::Prepare(name, kinds, self.query_or_change()?))
    }

    /// The type of a parameter. `unknown` leaves it to what stands beside the parameter, as if there were no list.
    fn parameter(&mut self) -> Parsed<Option<Type>> {
        if self.eat("unknown") { Ok(None) } else { self.kind().map(Some) }
    }

    fn execute(&mut self) -> Parsed<Statement> {
        self.expect("execute")?;
        let name = self.name()?;
        Ok(Statement::Execute(name, if self.is("(") { self.tuple(Self::expr)? } else { Vec::new() }))
    }
}

/// Tables, indexes and sequences
impl Parser<'_> {
    fn string_literal(&mut self) -> Parsed<String> {
        if self.word(0).kind != Kind::Text {
            return Err(self.unexpected());
        }
        let label = self.word(0).text.to_string();
        self.next += 1;
        Ok(label)
    }

    fn create(&mut self) -> Parsed<Statement> {
        self.expect("create")?;
        if self.eat("temp table|temporary table") {
            let Statement::CreateTable(table) = self.create_table()? else {
                return self.refuse("CREATE TEMP TABLE AS");
            };
            let action = if self.eat("on commit delete rows") {
                OnCommit::Delete
            } else if self.eat("on commit drop") {
                OnCommit::Drop
            } else {
                self.eat("on commit preserve rows");
                OnCommit::Preserve
            };
            return Ok(Statement::CreateTemp(table, action));
        }
        if self.eat("domain") {
            let name = self.table()?;
            self.eat("as");
            let base = self.kind()?;
            let mut definition = super::domains::Domain { base, default: None, required: None, checks: Vec::new() };
            loop {
                let label = if self.eat("constraint") { Some(self.name()?) } else { None };
                if self.eat("not null") {
                    if definition.required.is_some() {
                        return self.refuse("multiple NOT NULL constraints on a domain");
                    }
                    definition.required = Some(label.unwrap_or_else(|| definition.unused_name(&name, "not_null")));
                } else if label.is_none() && definition.default.is_none() && self.eat("default") {
                    definition.default = Some(self.domain_expr()?);
                } else if self.eat("check (") {
                    let label = label.unwrap_or_else(|| definition.unused_name(&name, "check"));
                    definition.checks.push((label, self.domain_expr()?));
                    self.expect(")")?;
                } else if label.is_some() {
                    return self.refuse("this named domain constraint");
                } else {
                    break;
                }
            }
            return Ok(Statement::Domain(name, super::domains::Change::Create(Box::new(definition))));
        }
        if self.eat("trigger") {
            return self.create_trigger();
        }
        if self.is("function|or replace function") {
            let replace = self.eat("or replace");
            self.expect("function")?;
            return self.create_routine(replace);
        }
        if self.eat("type") {
            let name = self.table()?;
            if self.is("as (") {
                self.expect("as")?;
                let fields = if self.eat("( )") {
                    Vec::new()
                } else {
                    self.tuple(|parser| Ok((parser.name()?, parser.attribute_type()?)))?
                };
                return Ok(Statement::Composite(name, fields));
            }
            if !self.eat("as enum") {
                return self.refuse("a type other than an enum or composite");
            }
            let labels = if self.eat("( )") { Vec::new() } else { self.tuple(Self::string_literal)? };
            return Ok(Statement::Enum(name, EnumAction::Create(labels)));
        }
        // An UNLOGGED table may be empty after a crash. Here it is one like the others.
        if self.eat("table|unlogged table") {
            return self.create_table();
        }
        if self.eat("database") {
            return self.create_database();
        }
        if self.eat("sequence|unlogged sequence") {
            let if_not_exists = self.eat("if not exists");
            let (name, options) = (self.table()?, self.counting(Vec::new())?);
            return Ok(Statement::CreateSequence(CreateSequence { name, if_not_exists, options }));
        }
        if self.eat("materialized view") {
            let mut view = self.create_view(false)?;
            view.materialized = true;
            view.no_data = self.eat("with no data");
            if !view.no_data {
                self.eat("with data");
            }
            return Ok(Statement::CreateView(view));
        }
        if self.is("view|temp view|temporary view|or replace view|or replace temp view|or replace temporary view") {
            let replaces = self.eat("or replace");
            let temporary = self.eat("temp|temporary");
            self.expect("view")?;
            let mut view = self.create_view(replaces)?;
            view.temporary = temporary;
            if self.eat("with local check option") {
                view.check = Some(CheckOption::Local);
            } else if self.eat("with cascaded check option|with check option") {
                view.check = Some(CheckOption::Cascaded);
            }
            return Ok(Statement::CreateView(view));
        }
        let unique = self.eat("unique");
        if self.eat("index") {
            return self.create_index(unique).map(Statement::CreateIndex);
        }
        if self.eat("schema") {
            return self.create_schema();
        }
        if self.eat("extension") {
            return self.create_extension();
        }
        self.without(OBJECTS).and(Err(self.unexpected()))
    }

    fn create_view(&mut self, replaces: bool) -> Parsed<CreateView> {
        let name = self.table()?;
        let columns = if self.is("(") { self.tuple(Self::name)? } else { Vec::new() };
        if self.is("with") {
            return self.refuse("CREATE VIEW with an option");
        }
        self.expect("as")?;
        let select = self.whole_query()?;
        Ok(CreateView {
            check: None,
            name,
            replaces,
            columns,
            select,
            materialized: false,
            temporary: false,
            no_data: false,
        })
    }

    fn create_schema(&mut self) -> Parsed<Statement> {
        let if_not_exists = self.eat("if not exists");
        let (name, owner) = if self.eat("authorization") {
            let role = self.name()?;
            (role.clone(), Some(role))
        } else {
            let name = self.name()?;
            let owner = if self.eat("authorization") { Some(self.name()?) } else { None };
            (name, owner)
        };
        if self.is("authorization|create|grant") {
            return self.refuse("CREATE SCHEMA with more than a name");
        }
        Ok(Statement::CreateSchema(name, if_not_exists, owner))
    }

    fn create_extension(&mut self) -> Parsed<Statement> {
        let (if_not_exists, name) = (self.eat("if not exists"), self.name()?);
        if name.text != "plpgsql" {
            return stop(Error::unsupported(format!("the extension \"{}\"", name.text)).at(name.at));
        }
        self.eat("with");
        while self.eat("cascade") || self.eat("schema|version") && self.setting().map(|_| true)? {}
        Ok(Statement::CreateExtension(if_not_exists))
    }

    /// The options of a database have no commas between them.
    fn create_database(&mut self) -> Parsed<Statement> {
        let (name, mut options) = (self.name()?, Vec::new());
        self.eat("with");
        while !self.at_end() && !self.is(";") {
            let option = self.setting_name(&[("connection limit", "connection_limit")])?;
            self.eat("=");
            options.push((option, if self.eat("default") { None } else { Some(self.setting()?) }));
        }
        Ok(Statement::Database(name, DatabaseAction::Create(options)))
    }

    fn alter_database(&mut self) -> Parsed<Statement> {
        self.expect("alter database")?;
        let name = self.name()?;
        self.without("allow_connections|connection limit|is_template|owner to|refresh collation version|reset|with")?;
        if !self.is("set") {
            self.expect("rename to")?;
            return Ok(Statement::Database(name, DatabaseAction::RenameTo(self.name()?)));
        }
        let start = self.next;
        if let Statement::Set(setting, Some(values), false) = self.set()?
            && setting.text == "timezone"
            && matches!(&*values.join(",").to_ascii_lowercase(), "utc" | "etc/utc")
        {
            return Ok(Statement::Database(name, DatabaseAction::SetUtc));
        }
        self.next = start;
        self.refuse("ALTER DATABASE with SET for anything but the time zone UTC")
    }

    fn drop_database(&mut self) -> Parsed<Statement> {
        let (if_exists, name) = (self.eat("if exists"), self.name()?);
        let is_forced = self.eat("with") || self.is("(");
        if is_forced {
            self.tuple(|parser| parser.expect("force"))?;
        }
        Ok(Statement::Database(name, DatabaseAction::Drop { if_exists, is_forced }))
    }

    fn drop_objects(&mut self) -> Parsed<Statement> {
        if self.eat("drop trigger") {
            let name = self.name()?;
            self.expect("on")?;
            return Ok(Statement::ChangeTrigger(self.table()?, name, None));
        }
        if self.eat("drop function") {
            let name = self.table()?;
            let types = if self.eat("( )") { vec![] } else { self.tuple(Self::kind)? };
            return Ok(Statement::DropFunction(name, types));
        }
        if self.eat("drop domain") {
            return Ok(Statement::Domain(self.table()?, super::domains::Change::Drop));
        }
        if self.eat("drop type") {
            let exists = self.eat("if exists");
            return Ok(Statement::Enum(self.table()?, EnumAction::Drop(exists)));
        }
        self.expect("drop")?;
        if self.eat("database") {
            return self.drop_database();
        }
        let Some(what) = self.phrase("table|index|schema|sequence|view|materialized view") else {
            return self.without(OBJECTS).and(Err(self.unexpected()));
        };
        self.eat(what);
        let if_exists = self.eat("if exists");
        let names = self.list(|parser| if what == "schema" { parser.name() } else { parser.table() })?;
        Ok(Statement::Drop(Drop { what, names, if_exists, cascades: self.cascades() }))
    }

    /// Whether CASCADE comes next. RESTRICT is what happens without it.
    fn cascades(&mut self) -> bool {
        self.phrase("cascade|restrict").is_some_and(|word| self.eat(word) && word == "cascade")
    }

    /// What a sequence is told besides these, none of which can stand there again
    fn counting(&mut self, mut all: Vec<Counting>) -> Parsed<Vec<Counting>> {
        let is_identity = !all.is_empty();
        while self.told(&mut all, is_identity)? {}
        Ok(all)
    }

    /// Takes one more thing that a sequence is told, if one comes next.
    fn told(&mut self, all: &mut Vec<Counting>, is_identity: bool) -> Parsed<bool> {
        let at = self.at();
        let Some(phrase) = self.phrase(COUNTING) else { return Ok(false) };
        self.eat(phrase);
        let option = match phrase {
            "as" => Counting::As(self.kind()?),
            "cache" => Counting::Cache(self.long()?),
            "cycle" | "no cycle" => Counting::Cycles(phrase == "cycle"),
            "increment by" | "increment" => Counting::By(self.long()?),
            "minvalue" => Counting::Least(Some(self.long()?)),
            "maxvalue" => Counting::Most(Some(self.long()?)),
            "no minvalue" => Counting::Least(None),
            "no maxvalue" => Counting::Most(None),
            "owned by none" | "owned by" if is_identity => {
                return stop(Error::unsupported("another owner of an identity").at(at));
            }
            "owned by none" => Counting::Owner(None),
            "owned by" => Counting::Owner(Some(self.column_of()?)),
            "restart" if self.word(0).kind != Kind::Number && !self.is("+|-") => Counting::Restart(None),
            "restart" | "restart with" => Counting::Restart(Some(self.long()?)),
            "sequence name" if is_identity => Counting::Called(self.table()?),
            "start" | "start with" => Counting::Start(self.long()?),
            _ => return stop(Error::new("42601", "invalid sequence option SEQUENCE NAME").at(at)),
        };
        if all.iter().any(|other| mem::discriminant(other) == mem::discriminant(&option)) {
            return stop(Error::new("42601", REDUNDANT).at(at));
        }
        all.push(option);
        Ok(true)
    }

    /// What an identity is told: RESTART, and anything else behind a SET of its own
    fn identity_changes(&mut self, name: Name) -> Parsed<Action> {
        let (mut kind, mut options) = (None, Vec::new());
        while self.is("restart|set") {
            if self.eat("set generated") {
                if kind.replace(self.always()?).is_some() {
                    return stop(Error::new("42601", REDUNDANT));
                }
                continue;
            }
            if self.eat("set")
                && let Some(option) = self.phrase("as|owned by|restart")
            {
                let message = format!("sequence option \"{}\" not supported here", option.replace(' ', "_"));
                return stop(Error::new("42601", message).at(self.at()));
            }
            if !self.told(&mut options, false)? {
                return Err(self.unexpected());
            }
        }
        Ok(Action::Tell(name, kind, options))
    }

    /// An integer with its sign
    fn long(&mut self) -> Parsed<i64> {
        let sign = if self.eat("-") { "-" } else { "" };
        self.eat("+");
        if self.word(0).kind != Kind::Number {
            return Err(self.unexpected());
        }
        let text = format!("{sign}{}", self.word(0).text);
        self.next += 1;
        // This gives PostgreSQL's error for a number that isn't one of these.
        Type::Int8.parse(&text)?;
        Ok(text.parse().unwrap_or_default())
    }

    /// The table and the column behind OWNED BY
    fn column_of(&mut self) -> Parsed<(Name, Name)> {
        let table = self.owner()?.ok_or_else(|| {
            let hint = "Specify OWNED BY table.column or OWNED BY NONE.";
            Error::new("42601", "invalid OWNED BY option").hint(hint)
        })?;
        Ok((table, self.take_name(Class::Reserved)?))
    }

    /// Both CREATE INDEX and ON CONFLICT let a function call omit its outer parentheses.
    fn index_expression(&mut self) -> Parsed<Option<(IndexFunction, Name)>> {
        // pg_get_indexdef puts another pair around an arithmetic key.
        let wrapped = (0..).take_while(|ahead| self.is_sign(*ahead, "(")).count();
        self.next += wrapped;
        if wrapped > 0 && self.is_sign(1, "%") && self.is_name(Class::Name) {
            let column = self.name()?;
            self.expect("%")?;
            if self.word(0).kind == Kind::Number
                && let Ok(n) = self.word(0).text.parse::<std::num::NonZeroI32>()
                && n.get() > 0
                && (1..=wrapped).all(|ahead| self.is_sign(ahead, ")"))
            {
                self.next += 1 + wrapped;
                return Ok(Some((IndexFunction::Remainder(n), column)));
            }
            return self.refuse("an index divisor other than a positive integer constant");
        }
        let mut calls = Vec::new();
        while self.is_sign(1, "(") && self.word(0).kind == Kind::Word {
            if calls.len() >= HIGHEST {
                return stop(Error::new("54001", "stack depth limit exceeded").at(self.at()));
            }
            let name = Name::new(self.word(0).text.to_string(), self.at());
            let Some(call) = super::bind::index_call(name) else {
                return self.refuse("an index on an expression");
            };
            calls.push(call);
            self.next += 2;
        }
        if calls.is_empty() {
            return if wrapped > 0 { self.refuse("an index on an expression") } else { Ok(None) };
        }
        if !self.is_name(Class::Name) {
            return self.refuse("an index function on anything but a column");
        }
        let column = self.name()?;
        for _ in 0..calls.len() + wrapped {
            if !self.eat(")") {
                return self.refuse("an index expression around a function");
            }
        }
        calls.reverse();
        Ok(Some((IndexFunction::Text(calls), column)))
    }

    fn create_index(&mut self, unique: bool) -> Parsed<CreateIndex> {
        let if_not_exists = self.eat("if not exists");
        let name = if self.is("on") && !if_not_exists { None } else { Some(self.name()?) };
        self.expect("on")?;
        let table = self.table()?;
        let mut key = IndexKey::Direct;
        if self.eat("using") && !self.eat("btree") {
            if !self.eat("hash") {
                return self.refuse("an index method other than btree or hash");
            }
            key = IndexKey::Hash;
        }
        let mut direction = None;
        let mut functions = Vec::new();
        let columns = self.tuple(|parser| {
            let name = if key == IndexKey::Direct
                && let Some((function, name)) = parser.index_expression()?
            {
                functions.push(Some(function));
                name
            } else {
                if parser.is("(") || parser.is_sign(1, "(") {
                    return parser.refuse("an index on an expression");
                }
                functions.push(None);
                parser.name()?
            };
            if key == IndexKey::Hash && parser.is("asc|desc|nulls") {
                return parser.refuse("ordering on a hash index");
            }
            let desc = parser.eat("desc");
            if !desc {
                parser.eat("asc");
            }
            if direction.replace(desc).is_some_and(|old| old != desc) {
                return parser.refuse("mixed index directions");
            }
            parser.eat(if desc { "nulls first" } else { "nulls last" });
            parser.without("nulls first|nulls last")?;
            if parser.is_name(Class::Name) { parser.refuse("an operator class") } else { Ok(name) }
        })?;
        if functions.iter().any(Option::is_some) {
            key = IndexKey::Expression(functions, Vec::new());
        }
        let include = if self.eat("include") { self.tuple(Self::name)? } else { Vec::new() };
        let nulls_equal = unique && self.eat("nulls not distinct");
        if !nulls_equal {
            self.eat("nulls distinct");
            self.without("nulls not distinct")?;
        }
        self.fill_factor()?;
        if key == IndexKey::Direct && unique && !include.is_empty() && self.is("where") {
            return self.refuse("INCLUDE on a partial unique index");
        }
        if let IndexKey::Expression(_, tests) = &mut key
            && self.eat("where")
        {
            *tests = self.index_tests()?;
        } else if key == IndexKey::Direct && self.eat("where") {
            let tests = self.index_tests()?;
            key = match tests.as_slice() {
                // Keep the original physical encoding for existing integer comparisons.
                [(name, IndexTest::Integer(op, n))]
                    if !unique && columns.len() == 1 && include.is_empty() && direction != Some(true) =>
                {
                    IndexKey::Partial(name.clone(), *op, *n)
                }
                _ => IndexKey::Filter(tests),
            };
        }
        self.without("where")?;
        if key == IndexKey::Hash && (unique || columns.len() != 1 || !include.is_empty()) {
            return self.refuse("additional options on a computed index");
        }
        Ok(CreateIndex {
            key,
            name,
            if_not_exists,
            unique,
            nulls_equal,
            table,
            columns,
            include,
            descending: direction.unwrap_or_default(),
        })
    }

    fn index_tests(&mut self) -> Parsed<Vec<(Name, IndexTest)>> {
        let mut tests = Vec::new();
        loop {
            if self.eat("(") {
                tests.extend(self.nested(1, Self::index_tests)?);
                self.expect(")")?;
            } else {
                let negated = self.eat("not");
                let col = self.name()?;
                let test = if negated {
                    IndexTest::Flag(false)
                } else if self.eat("is") {
                    let not = self.eat("not");
                    if self.eat("null") {
                        IndexTest::Null(not)
                    } else if self.eat("true") {
                        IndexTest::Is(true, not)
                    } else if self.eat("false") {
                        IndexTest::Is(false, not)
                    } else {
                        return self.refuse("this IS predicate in an index");
                    }
                } else if let Some(&(sign, op, _)) =
                    OPERATORS.iter().find(|(sign, _, p)| *p == COMPARE && self.is_sign(0, sign))
                {
                    self.expect(sign)?;
                    if self.word(0).kind == Kind::Text
                        && !(self.is_sign(1, "::") && matches!(self.word(2).text.as_ref(), "integer" | "bigint"))
                    {
                        let text = self.string_literal()?;
                        if self.eat("::") {
                            self.expect("text")?;
                        }
                        IndexTest::Text(op, text)
                    } else if op == Binary::Equal && self.eat("true") {
                        IndexTest::Flag(true)
                    } else if op == Binary::Equal && self.eat("false") {
                        IndexTest::Flag(false)
                    } else {
                        IndexTest::Integer(op, self.index_bound()?)
                    }
                } else {
                    IndexTest::Flag(true)
                };
                tests.push((col, test));
            }
            self.without("or")?;
            if !self.eat("and") {
                break;
            }
        }
        Ok(tests)
    }

    /// pg_dump quotes negative integers and constants outside the integer range.
    fn index_bound(&mut self) -> Parsed<i64> {
        if self.word(0).kind != Kind::Text {
            return self.long();
        }
        let literal = self.string_literal()?;
        self.expect("::")?;
        let kind = if self.eat("integer") {
            Type::Int4
        } else {
            self.expect("bigint")?;
            Type::Int8
        };
        let crate::Value::Int(value) = kind.parse(&literal)? else {
            return Err(self.unexpected());
        };
        if kind == Type::Int8 && i32::try_from(value).is_ok() {
            return self.refuse("an explicit bigint cast on a small index bound");
        }
        Ok(value)
    }

    fn partition_value(&mut self) -> Parsed<i64> {
        if self.word(0).kind != Kind::Text {
            return self.long();
        }
        let literal = self.string_literal()?;
        let crate::Value::Int(value) = Type::Int8.parse(&literal)? else {
            return Err(self.unexpected());
        };
        Ok(value)
    }

    fn partition_bounds(&mut self, parent: Name) -> Parsed<Bounds> {
        let at = self.at();
        if self.eat("default") {
            return Ok(Bounds { parent, at, values: PartitionValues::Default, low_at: at, high_at: at });
        }
        let keyword = self.word(2).at;
        if self.eat("for values with") {
            let mut modulus = None;
            let mut remainder = None;
            self.tuple(|p| {
                let name = p.name()?;
                let token = p.word(0);
                let Ok(crate::Value::Int(value)) = Type::Int4.parse(&token.text) else { return Err(p.unexpected()) };
                if token.kind != Kind::Number || value < 0 {
                    return Err(p.unexpected());
                }
                p.next += 1;
                let slot = match name.text.as_str() {
                    "modulus" => &mut modulus,
                    "remainder" => &mut remainder,
                    other => {
                        return stop(
                            Error::new(
                                "42601",
                                format!(r#"unrecognized hash partition bound specification "{other}""#),
                            )
                            .at(name.at),
                        );
                    }
                };
                if slot.replace(value as u32).is_some() {
                    return stop(
                        Error::new("42710", format!("{} for hash partition provided more than once", name.text))
                            .at(name.at),
                    );
                }
                Ok(())
            })?;
            let missing =
                |what| Error::new("42601", format!("{what} for hash partition must be specified")).at(keyword);
            let values = PartitionValues::Hash {
                modulus: modulus.ok_or_else(|| missing("modulus"))?,
                remainder: remainder.ok_or_else(|| missing("remainder"))?,
            };
            return Ok(Bounds { parent, at: keyword, values, low_at: at, high_at: at });
        }
        if self.eat("for values in") {
            let entries = self.tuple(|p| {
                let at = p.at();
                let node = if p.eat("null") {
                    Node::Null
                } else if p.eat("true") {
                    Node::Bool(true)
                } else if p.eat("false") {
                    Node::Bool(false)
                } else if p.word(0).kind == Kind::Text {
                    Node::Text(p.string_literal()?)
                } else if p.word(0).kind == Kind::Number || p.is("-|+") {
                    Node::Int(p.long()?)
                } else {
                    return p.refuse("nonliteral list partition bounds");
                };
                if !p.is(",|)") {
                    return p.refuse("nonliteral list partition bounds");
                }
                Ok(Expr { node, at })
            })?;
            return Ok(Bounds { parent, at: keyword, values: PartitionValues::List(entries), low_at: at, high_at: at });
        }
        if !self.eat("for values from (") {
            return self.refuse("partitions without integer range bounds");
        }
        let low_at = self.at();
        let low = self.partition_value()?;
        self.expect(") to (")?;
        let high_at = self.at();
        let high = self.partition_value()?;
        self.expect(")")?;
        Ok(Bounds { parent, at: keyword, values: PartitionValues::Range(low, high), low_at, high_at })
    }

    fn create_table(&mut self) -> Parsed<Statement> {
        let if_not_exists = self.eat("if not exists");
        let name = self.table()?;
        if self.eat("partition of") {
            let parent = self.table()?;
            return Ok(Statement::CreatePartition(name, if_not_exists, self.partition_bounds(parent)?));
        }
        // Names without types are those for the columns of a query.
        let has_names = self.is("(") && (self.is_sign(2, ",") || self.is_sign(2, ")"));
        if has_names || !self.is("(") {
            let columns = if has_names { self.tuple(Self::name)? } else { Vec::new() };
            self.fill_factor()?;
            return self.table_as(name, if_not_exists, columns).map(Statement::CreateTableAs);
        }
        let mut table = CreateTable {
            name,
            if_not_exists,
            partition: None,
            columns: vec![],
            keys: vec![],
            checks: vec![],
            foreign: vec![],
        };
        if !self.eat("( )") {
            self.tuple(|parser| parser.column_or_constraint(&mut table))?;
        }
        if self.eat("partition by range (|partition by list (|partition by hash (") {
            let by = match self.words[self.next - 2].text.as_ref() {
                "list" => PartitionBy::List,
                "hash" => PartitionBy::Hash,
                _ => PartitionBy::Range,
            };
            if self.is_sign(1, "(") {
                return self.refuse("partition key expressions");
            }
            table.partition = Some((by, self.name()?));
            if self.is(",") {
                return self.refuse("multiple partition keys");
            }
            self.expect(")")?;
        }
        self.fill_factor()?;
        Ok(Statement::CreateTable(table))
    }

    /// The query of a CREATE TABLE, from its AS on
    fn table_as(&mut self, name: Name, if_not_exists: bool, columns: Vec<Name>) -> Parsed<CreateTableAs> {
        self.expect("as")?;
        if self.is("execute") {
            return self.refuse("CREATE TABLE AS EXECUTE");
        }
        let select = self.whole_query()?;
        let mut is_empty = false;
        if self.eat("with") {
            is_empty = self.eat("no");
            self.expect("data")?;
        }
        Ok(CreateTableAs { name, if_not_exists, columns, select, is_empty })
    }

    /// `WITH (fillfactor = 75)`, which says how much room the pages of a file keep. There are none here.
    fn fill_factor(&mut self) -> Parsed<()> {
        if !self.eat("with ( fillfactor =") {
            return Ok(());
        }
        let value = self.setting()?;
        if !value.parse().is_ok_and(|percent| matches!(percent, 10..=100)) {
            let error = Error::new("22023", format!("value {value} out of bounds for option \"fillfactor\""));
            return stop(error.detail("Valid values are between \"10\" and \"100\"."));
        }
        if self.is(",") { self.refuse("a storage parameter other than fillfactor") } else { self.expect(")") }
    }

    /// A column with its keys and checks, or one of those alone
    fn column_or_constraint(&mut self, table: &mut CreateTable) -> Parsed<()> {
        self.without("like")?;
        let name = self.constraint_name()?;
        self.without("not null")?;
        if self.constraint(table, name, None)? { Ok(()) } else { self.column(table) }
    }

    fn alter(&mut self) -> Parsed<Statement> {
        self.expect("alter")?;
        let what = self.phrase("table|index|sequence|view|materialized view").ok_or_else(|| self.unexpected())?;
        self.eat(what);
        let if_exists = self.eat("if exists");
        let name = self.only_table()?;
        if what == "table" && !if_exists && self.eat("detach partition") {
            let child = self.table()?;
            self.without("concurrently|finalize")?;
            return Ok(Statement::DetachPartition(name, child));
        }
        if what == "table" && !if_exists && self.eat("attach partition") {
            let child = self.table()?;
            return Ok(Statement::AttachPartition(child, self.partition_bounds(name)?));
        }
        let actions = match what {
            "materialized view" if self.is("owner") => vec![self.new_owner()?],
            "materialized view" => return self.refuse("ALTER MATERIALIZED VIEW with anything but OWNER TO"),
            "table" | "view" if self.eat("rename") => vec![self.rename()?],
            _ if self.eat("rename to") => vec![Action::Rename(self.name()?)],
            "index" => return self.refuse("ALTER INDEX with anything but RENAME TO"),
            "sequence" | "view" if self.is("owner") => vec![self.new_owner()?],
            "view" if self.is("alter|reset|set") => {
                return self.refuse("ALTER VIEW with anything but RENAME and OWNER TO");
            }
            "view" => return Err(self.unexpected()),
            "sequence" => match self.counting(Vec::new())? {
                options if options.is_empty() => return self.without(ACTIONS).and(Err(self.unexpected())),
                options => vec![Action::Count(options)],
            },
            _ => self.list(|parser| parser.action(&name))?,
        };
        Ok(Statement::AlterTable(AlterTable { what, if_exists, name, actions }))
    }

    fn new_owner(&mut self) -> Parsed<Action> {
        self.expect("owner to")?;
        let is_own = self.eat("current_role|current_user|session_user");
        Ok(Action::Owner(if is_own { None } else { Some(self.name()?) }))
    }

    /// The relation named in an ALTER or TRUNCATE statement.
    fn only_table(&mut self) -> Parsed<Name> {
        self.eat("only");
        let name = self.table()?;
        self.eat("*");
        Ok(name)
    }

    fn lock_tables(&mut self) -> Parsed<Statement> {
        self.expect("lock")?;
        self.eat("table");
        let names = self.list(|parser| {
            let only = parser.eat("only");
            let enclosed = only && parser.eat("(");
            let name = parser.table()?;
            if enclosed {
                parser.expect(")")?;
            }
            if !only {
                parser.eat("*");
            }
            Ok((name, only))
        })?;
        let mode = if self.eat("in") {
            let mode = self.table_mode()?;
            self.expect("mode")?;
            mode
        } else {
            TableLock::AccessExclusive
        };
        Ok(Statement::Lock(names, mode, self.eat("nowait")))
    }

    fn table_mode(&mut self) -> Parsed<TableLock> {
        use TableLock::*;
        if self.eat("access") {
            if self.eat("share") {
                return Ok(AccessShare);
            }
            self.expect("exclusive")?;
            Ok(AccessExclusive)
        } else if self.eat("row") {
            if self.eat("share") {
                return Ok(RowShare);
            }
            self.expect("exclusive")?;
            Ok(RowExclusive)
        } else if self.eat("share") {
            if self.begins("update exclusive")? {
                Ok(ShareUpdateExclusive)
            } else if self.begins("row exclusive")? {
                Ok(ShareRowExclusive)
            } else {
                Ok(Share)
            }
        } else {
            self.expect("exclusive")?;
            Ok(Exclusive)
        }
    }

    fn truncate(&mut self) -> Parsed<Statement> {
        self.expect("truncate")?;
        self.eat("table");
        let mut only = Vec::new();
        let mut at = 0;
        let names = self.list(|parser| {
            if parser.is("only") {
                only.push(at);
            }
            at += 1;
            parser.only_table()
        })?;
        let restarts = self.begins("restart identity")?;
        if !restarts {
            self.begins("continue identity")?;
        }
        Ok(Statement::Truncate(names, restarts, self.cascades(), only))
    }

    fn rename(&mut self) -> Parsed<Action> {
        if self.eat("to") {
            return self.name().map(Action::Rename);
        }
        let is_constraint = self.eat("constraint");
        if !is_constraint {
            self.eat("column");
        }
        let name = self.name()?;
        self.expect("to")?;
        let new = self.name()?;
        Ok(if is_constraint { Action::RenameConstraint(name, new) } else { Action::RenameColumn(name, new) })
    }

    /// Something that ALTER TABLE does with the table of this name
    fn action(&mut self, table: &Name) -> Parsed<Action> {
        if self.eat("add") {
            let is_column = self.eat("column");
            let if_not_exists = self.eat("if not exists");
            let mut part = CreateTable {
                name: table.clone(),
                partition: None,
                if_not_exists,
                columns: vec![],
                keys: vec![],
                checks: vec![],
                foreign: vec![],
            };
            if is_column || if_not_exists {
                self.column(&mut part)?;
            } else {
                self.column_or_constraint(&mut part)?;
            }
            return Ok(Action::Add(part));
        }
        if self.eat("drop") {
            let is_constraint = self.eat("constraint");
            self.eat("column");
            let if_exists = self.eat("if exists");
            let (name, cascades) = (self.name()?, self.cascades());
            let action = if is_constraint { Action::DropConstraint } else { Action::DropColumn };
            return Ok(action(name, if_exists, cascades));
        }
        if self.is("owner") {
            return self.new_owner();
        }
        if self.eat("validate constraint") {
            return self.name().map(Action::ValidateConstraint);
        }
        if self.eat("alter constraint") {
            let name = self.name()?;
            if !self.is("deferrable|not deferrable|initially") {
                return self.refuse("this ALTER CONSTRAINT action");
            }
            return Ok(Action::AlterConstraint(name, self.foreign_timing()?));
        }
        if !self.eat("alter") {
            return self.without(ACTIONS).and(Err(self.unexpected()));
        }
        self.eat("column");
        let name = self.name()?;
        let Some(phrase) = self.phrase(OF_COLUMNS) else {
            self.without(
                "drop expression|options (|reset (|set (|set compression|set expression|set statistics|set storage",
            )?;
            return if self.is("restart|set") { self.identity_changes(name) } else { Err(self.unexpected()) };
        };
        self.eat(phrase);
        Ok(match phrase {
            "set default" => Action::Default(name, Some(self.expr()?)),
            "drop default" => Action::Default(name, None),
            "set not null" => Action::NotNull(name, true),
            "drop not null" => Action::NotNull(name, false),
            "drop identity" => Action::DropIdentity(name, self.eat("if exists")),
            "add generated" => {
                let (kind, options) = self.identity()?;
                Action::Identify(name, kind, options)
            }
            _ => Action::Type(name, self.kind()?, self.optional("using")?),
        })
    }

    /// The name of a constraint, or an empty one. Its place is where the constraint begins.
    fn constraint_name(&mut self) -> Parsed<Name> {
        let at = self.at();
        let text = if self.eat("constraint") { self.name()?.text } else { String::new() };
        Ok(Name::new(text, at))
    }

    /// Takes a key or a check, if one comes next. A key has its own list of columns, unless it is behind one.
    fn constraint(&mut self, table: &mut CreateTable, name: Name, column: Option<&mut ColumnDef>) -> Parsed<bool> {
        let primary = self.begins("primary key")?;
        if primary || self.eat("unique") {
            let nulls_equal = !primary && self.eat("nulls not distinct");
            if !primary && !nulls_equal {
                self.eat("nulls distinct");
            }
            if primary && table.keys.iter().any(|key| key.primary) {
                let message = format!("multiple primary keys for table \"{}\" are not allowed", table.name.text);
                return stop(Error::new("42P16", message).at(name.at));
            }
            let mut key = Key { name, columns: Vec::new(), primary, exclusion: false, nulls_equal, index: None };
            match column {
                Some(column) => {
                    column.not_null |= primary;
                    key.columns.push(column.name.clone());
                }
                None if !nulls_equal && self.eat("using index") => key.index = Some(self.name()?),
                None => key.columns = self.tuple(Self::name)?,
            }
            table.keys.push(key);
        } else if column.is_none() && self.is("exclude using|exclude (") {
            self.expect("exclude")?;
            if !self.eat("using btree") {
                return self.refuse("EXCLUDE without USING btree");
            }
            let columns = self.tuple(|parser| {
                let column = parser.name()?;
                parser.expect("with")?;
                if !parser.eat("=") {
                    return parser.refuse("EXCLUDE with an operator other than =");
                }
                Ok(column)
            })?;
            table.keys.push(Key { name, columns, primary: false, exclusion: true, nulls_equal: false, index: None });
        } else if column.is_some() && self.is("references") || column.is_none() && self.eat("foreign key") {
            let columns = match column {
                Some(column) => vec![column.name.clone()],
                None => self.tuple(Self::name)?,
            };
            table.foreign.push(self.references(name, columns)?);
        } else if self.eat("check") {
            self.expect("(")?;
            let expr = self.expr()?;
            self.expect(")")?;
            self.without("enforced|not enforced")?;
            table.checks.push(Check { name, expr, not_valid: self.eat("not valid") });
        } else {
            return if name.text.is_empty() { Ok(false) } else { Err(self.unexpected()) };
        }
        if table.keys.len() + table.checks.len() + table.foreign.len() > MOST_CONSTRAINTS {
            return self.refuse(&format!("a table with more than {MOST_CONSTRAINTS} keys and checks"));
        }
        Ok(true)
    }

    fn references(&mut self, name: Name, columns: Vec<Name>) -> Parsed<ForeignKey> {
        self.expect("references")?;
        let parent = self.table()?;
        let referenced = if self.is("(") { self.tuple(Self::name)? } else { Vec::new() };
        self.without("match partial")?;
        let match_full = self.eat("match full");
        if !match_full {
            self.eat("match simple");
        }
        let mut actions = [None; 2];
        let mut delete_columns = Vec::new();
        while self.is("on") {
            let start = self.at();
            self.expect("on")?;
            let at = usize::from(self.is("update"));
            if actions[at].is_some() || !self.eat("delete|update") {
                return Err(self.unexpected());
            }
            let action = self.reference_action()?;
            if matches!(action, ReferenceAction::SetDefault | ReferenceAction::SetNull) && self.is("(") {
                delete_columns = self.tuple(Self::name)?;
                if at == 1 {
                    let what = if action == ReferenceAction::SetNull { "NULL" } else { "DEFAULT" };
                    let msg = format!("a column list with SET {what} is only supported for ON DELETE actions");
                    return stop(Error::new("0A000", msg).at(start));
                }
            }
            actions[at] = Some(action);
        }
        let before = self.eat("not valid");
        let initially_deferred = self.foreign_timing()?;
        let not_valid = before || self.eat("not valid");
        let [on_delete, on_update] = actions.map(Option::unwrap_or_default);
        Ok(ForeignKey {
            name,
            columns,
            parent,
            referenced,
            on_delete,
            on_update,
            delete_columns,
            initially_deferred,
            match_full,
            not_valid,
        })
    }

    fn foreign_timing(&mut self) -> Parsed<Option<bool>> {
        let (mut deferrable, mut initially) = (None, None);
        let mut timing = self.at();
        loop {
            if deferrable.is_none() && self.is("deferrable|not deferrable") {
                deferrable = Some(!self.eat("not"));
                self.expect("deferrable")?;
            } else if initially.is_none() && self.is("initially") {
                timing = self.at();
                self.expect("initially")?;
                let deferred = self.eat("deferred");
                if !deferred {
                    self.expect("immediate")?;
                }
                initially = Some(deferred);
            } else {
                break;
            }
        }
        self.without("not enforced")?;
        let deferred = initially.unwrap_or(false);
        if deferred && deferrable == Some(false) {
            return stop(Error::new("42601", "constraint declared INITIALLY DEFERRED must be DEFERRABLE").at(timing));
        }
        Ok(deferrable.unwrap_or(deferred).then_some(deferred))
    }

    fn reference_action(&mut self) -> Parsed<ReferenceAction> {
        if self.eat("cascade") {
            Ok(ReferenceAction::Cascade)
        } else if self.eat("restrict") {
            Ok(ReferenceAction::Restrict)
        } else if self.eat("no action") {
            Ok(ReferenceAction::NoAction)
        } else {
            self.expect("set")?;
            let action = if self.eat("null") {
                ReferenceAction::SetNull
            } else {
                self.expect("default")?;
                ReferenceAction::SetDefault
            };
            Ok(action)
        }
    }

    fn attribute_type(&mut self) -> Parsed<Type> {
        let at = self.at();
        let kind = self.kind().map_err(|error| {
            if error.code == "42704" {
                Box::new(Error::unsupported("a named type as a composite field").at(at))
            } else {
                error
            }
        })?;
        self.without("collate")?;
        Ok(kind)
    }

    fn type_move(&mut self) -> Parsed<Option<TypeMove>> {
        if self.eat("rename to") {
            Ok(Some(TypeMove::Rename(self.name()?)))
        } else if self.eat("set schema") {
            Ok(Some(TypeMove::SetSchema(self.name()?)))
        } else {
            Ok(None)
        }
    }

    fn domain_expr(&mut self) -> Parsed<Expr> {
        let mut expr = self.expr()?;
        let mut valid = true;
        expr.each(&mut |e| {
            if matches!(
                e.node,
                Node::Param(_)
                    | Node::Query(_)
                    | Node::ArrayQuery(_)
                    | Node::Exists(_)
                    | Node::InQuery(..)
                    | Node::NamedCast(..)
            ) {
                valid = false;
            }
        });
        if !valid {
            return self.refuse("this domain expression");
        }
        Ok(expr)
    }

    fn column(&mut self, table: &mut CreateTable) -> Parsed<()> {
        let name = self.name()?;
        let at = self.at();
        let serial = SERIALS.iter().find(|(names, _)| self.eat(names));
        if serial.is_some() && self.is("[|array") {
            return stop(Error::new("0A000", "array of serial is not implemented").at(at));
        }
        let start = self.next;
        let mut domain = None;
        let kind = if let Some((_, kind)) = serial {
            *kind
        } else {
            match self.kind() {
                Ok(kind) => kind,
                Err(error) if error.code == "42704" && !self.is("[|array") => {
                    self.next = start;
                    domain = Some(self.name_in(OWN, Qualified::Type)?);
                    Type::Unknown
                }
                Err(error) => return Err(error),
            }
        };
        let (is_serial, identity) = (serial.is_some(), serial.map(|_| Identity::Serial));
        let mut column = ColumnDef { domain, not_null: is_serial, identity, ..ColumnDef::new(name, kind) };
        let mut null = false;
        loop {
            let name = self.constraint_name()?;
            let at = name.at;
            let mut wrong = None;
            if self.begins("not null")? {
                column.not_null = true;
                column.label = Some(name).filter(|name| !name.text.is_empty());
            } else if self.eat("null") {
                null = true;
            } else if self.eat("default") {
                let twice = column.default.replace(self.default()?).is_some() || is_serial;
                wrong = twice.then_some("multiple default values specified");
            } else if self.eat("generated always as (") {
                let expr = self.expr()?;
                self.expect(")")?;
                if !self.eat("stored") {
                    return self.refuse("a virtual generated column");
                }
                if column.generated.replace(expr).is_some() {
                    wrong = Some("multiple generation clauses");
                }
            } else if self.eat("generated") {
                let (identity, options) = self.identity()?;
                check_counts(kind)?;
                wrong = column.identity.replace(identity).is_some().then_some("multiple identity specifications");
                (column.options, column.not_null) = (options, true);
            } else if !self.constraint(table, name, Some(&mut column))? {
                table.columns.push(column);
                return Ok(());
            }
            if column.generated.is_some() && (column.default.is_some() || column.identity.is_some()) {
                wrong = Some("both default or identity and generation specified");
            }
            if (is_serial || column.default.is_some()) && column.is_identity() {
                wrong = Some("both default and identity specified");
            }
            // For PostgreSQL the default of a serial column has no place.
            let mut place = (!is_serial).then_some(at);
            if null && column.not_null {
                (wrong, place) = (Some("conflicting NULL/NOT NULL declarations"), Some(at));
            }
            if let Some(wrong) = wrong {
                let of = format!("for column \"{}\" of table \"{}\"", column.name.text, table.name.text);
                return stop(Error { at: place, ..Error::new("42601", format!("{wrong} {of}")) });
            }
        }
    }

    /// The value behind DEFAULT. PostgreSQL's grammar can't tell a NOT in front from the one of NOT NULL.
    fn default(&mut self) -> Parsed<Expr> {
        if self.is("not") {
            return Err(self.unexpected());
        }
        let value = self.operators(COMPARE)?;
        if self.is("is distinct from|is not distinct from") {
            return self.refuse("IS DISTINCT FROM in a DEFAULT, without parentheses around it,");
        }
        Ok(value)
    }

    /// What stands behind GENERATED, with the options in parentheses
    fn identity(&mut self) -> Parsed<(Identity, Vec<Counting>)> {
        let kind = self.always()?;
        self.expect("as")?;
        if self.is("(") {
            return self.refuse("a generated column");
        }
        self.expect("identity")?;
        if !self.eat("(") {
            return Ok((kind, Vec::new()));
        }
        // Its type is the one of its column, so it can't be told another.
        let options = self.counting(vec![Counting::As(Type::Int8)])?.split_off(1);
        if options.is_empty() { Err(self.unexpected()) } else { self.expect(")").map(|_| (kind, options)) }
    }

    fn always(&mut self) -> Parsed<Identity> {
        if self.eat("always") {
            return Ok(Identity::Always);
        }
        self.expect("by default")?;
        Ok(Identity::ByDefault)
    }

    /// A type, or an array of one, as in `int[]`, `int[3][3]` and `int ARRAY[3]`. No size changes anything, as in PostgreSQL.
    fn kind(&mut self) -> Parsed<Type> {
        let kind = self.single_kind()?;
        if self.eat("array") {
            if self.eat("[") {
                self.room()?;
            }
            return Ok(kind.array());
        }
        let is_array = self.is("[");
        while self.eat("[") {
            if !self.eat("]") {
                self.room()?;
            }
        }
        Ok(if is_array { kind.array() } else { kind })
    }

    /// The size of a dimension, and the bracket behind it
    fn room(&mut self) -> Parsed<()> {
        if self.is("-") {
            return Err(self.unexpected());
        }
        self.size()?;
        self.expect("]")
    }

    fn single_kind(&mut self) -> Parsed<Type> {
        let at = self.at();
        let is_quoted = self.word(0).kind == Kind::Quoted;
        let name = match LONG_TYPES.iter().find(|name| self.eat(name)) {
            Some(name) => Name::new(*name, at),
            None => self.name_in(OWN, Qualified::Type)?,
        };
        // In quotes or behind a schema, a word such as `integer` names no type, and `char` another one.
        let is_word = !is_quoted && name.schema.is_none();
        let brackets = if self.is("[|array") { "[]" } else { "" };
        let (shown, is_there) = (name.shown() + brackets, name.schema.is_none() || name.is_in("pg_catalog"));
        let name = if name.text == "char" && !is_word { "\"char\"" } else { &name.text };
        let is_it = |kind: &Type| is_there && (is_word || short_name(*kind) == name.trim_matches('"'));
        let Some(kind) = Type::named(name).filter(is_it) else {
            if is_there && TYPES.split('|').any(|other| other == name) {
                return stop(Error::unsupported(format!("the type {name}")).at(at));
            }
            return stop(Error::new("42704", format!("type \"{shown}\" does not exist")).at(at));
        };
        if is_word && (name == "time" || name == "timestamp") {
            return self.time(kind);
        }
        if kind == Type::Interval && (self.is("(") || self.is(SPANS)) {
            return self.refuse("an interval type with fields or digits");
        }
        if !self.is("(") {
            return Ok(match kind {
                Type::Char(None) if name != "bpchar" => Type::Char(Some(1)),
                Type::Bit(None) if is_word => Type::Bit(Some(1)),
                _ => kind,
            });
        }
        if [TIME, TIMETZ, TIMESTAMP, TIMESTAMPTZ].contains(&kind) {
            return Ok(kind.keeping(self.places()?));
        }
        if kind == NUMERIC {
            return self.digits(at);
        }
        if name == "float" {
            return self.bits();
        }
        let of: fn(Option<u32>) -> Type = match kind {
            Type::Bit(_) => Type::Bit,
            Type::Varbit(_) => Type::Varbit,
            Type::Char(_) => Type::Char,
            _ => Type::Varchar,
        };
        if kind != of(None) {
            return match name {
                // These are words of PostgreSQL's grammar, which has no place for one behind them.
                "bigint" | "boolean" | "int" | "integer" | "json" | "real" | "smallint" => Err(self.unexpected()),
                long if long.contains(' ') => Err(self.unexpected()),
                _ => stop(Error::new("42601", format!("type modifier is not allowed for type \"{name}\"")).at(at)),
            };
        }
        self.next += 1;
        if self.is("-") {
            return Err(self.unexpected());
        }
        let length = self.size()?;
        self.expect(")")?;
        let wrong = match length {
            1..=83_886_080 if kind.is_bits() => return Ok(of(Some(length as u32))),
            83_886_081.. if kind.is_bits() => "cannot exceed 83886080",
            ..=0 => "must be at least 1",
            1..=10_485_760 => return Ok(of(Some(length as u32))),
            _ => "cannot exceed 10485760",
        };
        let what = if kind == Type::Char(None) { "char" } else { short_name(kind) };
        stop(Error::new("22023", format!("length for type {what} {wrong}")).at(at))
    }

    /// What can stand behind the words `time` and `timestamp`
    fn time(&mut self, mut kind: Type) -> Parsed<Type> {
        let places = if self.is("(") { Some(self.places()?) } else { None };
        if self.eat("with time zone") {
            kind = if kind == TIME { TIMETZ } else { TIMESTAMPTZ };
        } else {
            self.eat("without time zone");
        }
        Ok(places.map_or(kind, |places| kind.keeping(places)))
    }

    /// `(3)`, for a time that keeps so many digits of a second
    fn places(&mut self) -> Parsed<u8> {
        self.expect("(")?;
        let at = self.at();
        let places = if self.is("-") { return Err(self.unexpected()) } else { self.size()? };
        self.expect(")")?;
        let places = u8::try_from(places).ok().filter(|places| *places <= 6);
        places.map_or_else(|| stop(Error::unsupported("a time with more than six digits of a second").at(at)), Ok)
    }

    /// How many bits a `float` has at least
    fn bits(&mut self) -> Parsed<Type> {
        self.expect("(")?;
        let at = self.at();
        let bits = if self.is("-") { return Err(self.unexpected()) } else { self.size()? };
        self.expect(")")?;
        let wrong = match bits {
            ..=0 => "precision for type float must be at least 1 bit",
            1..=24 => return Ok(Type::Float4),
            25..=53 => return Ok(Type::Float8),
            _ => "precision for type float must be less than 54 bits",
        };
        stop(Error::new("22023", wrong).at(at))
    }

    /// How many digits a `numeric` may have, and how many of them are behind the point
    fn digits(&mut self, at: usize) -> Parsed<Type> {
        self.expect("(")?;
        let precision = self.size()?;
        let scale = if self.eat(",") { self.size()? } else { 0 };
        self.expect(")")?;
        let wrong = match (precision, scale) {
            (1..=1000, -1000..=1000) => return Ok(Type::Numeric(Some((precision as u16, scale as i16)))),
            (1..=1000, _) => format!("NUMERIC scale {scale} must be between -1000 and 1000"),
            _ => format!("NUMERIC precision {precision} must be between 1 and 1000"),
        };
        stop(Error::new("22023", wrong).at(at))
    }

    /// A number in the parentheses or the brackets behind the name of a type
    fn size(&mut self) -> Parsed<i32> {
        let sign = if self.eat("-") { -1 } else { 1 };
        let size = self.word(0).text.parse::<i32>().ok().filter(|_| self.word(0).kind == Kind::Number);
        let Some(size) = size else { return Err(self.unexpected()) };
        self.next += 1;
        Ok(sign * size)
    }
}

/// Queries and changes
impl Parser<'_> {
    /// A query, which can begin with a WITH
    fn select(&mut self) -> Parsed<Select> {
        let (at, with) = (self.at(), self.with()?);
        self.select_with(with, at)
    }

    /// A query behind its WITH, which stands at this place. The SELECT that it begins with can be in parentheses, and
    /// what is in them is a query too.
    fn select_with(&mut self, with: With, at: usize) -> Parsed<Select> {
        let mut open = vec![(with, at)];
        while self.eat("(") {
            let at = self.at();
            open.push((self.with()?, at));
        }
        let mut select = self.one_select()?;
        while let Some((with, at)) = open.pop() {
            select = self.whole(select)?;
            if !with.queries.is_empty() {
                once(select.with.queries.is_empty(), "WITH", at)?;
                select.with = with;
            }
            if !open.is_empty() {
                self.expect(")")?;
            }
        }
        Ok(select)
    }

    /// `WITH` and its queries, if one stands here
    fn with(&mut self) -> Parsed<With> {
        if !self.eat("with") {
            return Ok(With::default());
        }
        Ok(With { is_recursive: self.eat("recursive"), queries: self.list(Self::named)? })
    }

    fn named(&mut self) -> Parsed<Named> {
        let name = self.name()?;
        let columns = if self.is("(") { self.tuple(Self::name)? } else { Vec::new() };
        self.expect("as")?;
        // Such a query runs once at most, so nobody can see a difference.
        let _ = self.eat("not materialized") || self.eat("materialized");
        if self.is("( insert|( update|( delete|( merge") {
            self.expect("(")?;
            return self.refuse("INSERT, UPDATE or DELETE in WITH");
        }
        let query = self.query()?;
        self.without("search|cycle")?;
        Ok(Named { name, columns, query })
    }

    /// The query that begins with this one, with others behind UNION and the like, an order and limits
    fn whole(&mut self, first: Select) -> Parsed<Select> {
        let mut select = self.sets(first, false)?;
        if self.begins("order by")? {
            let order = self.list(Self::order)?;
            once(select.order.is_empty(), "ORDER BY", order[0].expr.at)?;
            select.order = order;
        }
        self.limits(&mut select)?;
        Ok(select)
    }

    /// This query and those behind it, put together from left to right. INTERSECT binds more tightly than the others.
    fn sets(&mut self, first: Select, is_tight: bool) -> Parsed<Select> {
        let at = self.at();
        let mut parts = vec![if is_tight { first } else { self.sets(first, true)? }];
        let mut last = None;
        while let Some(word) = self.phrase(if is_tight { "intersect" } else { "union|except" }) {
            self.eat(word);
            let is_all = self.eat("all");
            if !is_all {
                self.eat("distinct");
            }
            let kind = match word {
                "union" => SetKind::Union,
                "except" => SetKind::Except,
                _ => SetKind::Intersect,
            };
            // Without ALL, UNION and INTERSECT leave each row once, also of what others have put together before.
            let goes_on = |before| before == (kind, is_all) || before == (kind, true) && kind != SetKind::Except;
            if let Some(before) = last.filter(|before| !goes_on(*before)) {
                parts = vec![self.set_of(before, parts, at)?];
            }
            last = Some((kind, is_all));
            let outer = mem::take(&mut self.height);
            self.depth += 9;
            self.check_depth()?;
            let part = self.part()?;
            self.depth -= 9;
            parts.push(if is_tight { part } else { self.sets(part, true)? });
            self.height = self.height.max(outer);
        }
        if let Some(last) = last { self.set_of(last, parts, at) } else { Ok(parts.remove(0)) }
    }

    /// What stands behind UNION
    fn part(&mut self) -> Parsed<Select> {
        if !self.eat("(") {
            return self.one_select();
        }
        let select = self.select()?;
        self.expect(")")?;
        Ok(select)
    }

    fn set_of(&mut self, (kind, is_all): (SetKind, bool), parts: Vec<Select>, at: usize) -> Parsed<Select> {
        self.height += 10;
        self.check_depth()?;
        Ok(Select::around(From::Set(kind, is_all, parts), at))
    }

    /// `VALUES` with its rows, or `SELECT` with its clauses up to HAVING
    fn one_select(&mut self) -> Parsed<Select> {
        self.without("table")?;
        let at = self.at();
        if self.eat("values") {
            return Ok(Select::around(From::Values(self.list(|parser| parser.tuple(Self::no_default))?), at));
        }
        self.expect("select")?;
        let is_distinct = self.eat("distinct");
        let compared = if is_distinct && self.eat("on") { self.tuple(Self::expr)? } else { Vec::new() };
        let distinct_on: Vec<Order> =
            compared.into_iter().map(|expr| Order { expr, descending: false, nulls_first: None }).collect();
        // A query without columns gives rows with nothing in them.
        let ends = self.at_end() || self.is(";|)|from|where|group|having") || self.is(BEHIND);
        let none = !is_distinct && !self.eat("all") && ends;
        let items = if none { Vec::new() } else { self.list(Self::item)? };
        if self.is("into") {
            return self.refuse("SELECT INTO");
        }
        let from = if self.eat("from") { self.from()? } else { Vec::new() };
        let filter = self.optional("where")?;
        let mut grouping = None;
        let group = if self.begins("group by")? { self.grouping(&mut grouping)? } else { Vec::new() };
        let having = self.optional("having")?;
        let windows = if self.eat("window") {
            self.list(|parser| {
                let name = parser.name()?;
                parser.expect("as")?;
                Ok((name, parser.window()?))
            })?
        } else {
            Vec::new()
        };
        let distinct = is_distinct && distinct_on.is_empty();
        Ok(Select { distinct, distinct_on, items, from, filter, group, grouping, having, windows, ..Select::default() })
    }

    fn item(&mut self) -> Parsed<Item> {
        let at = self.at();
        if self.eat("*") {
            return Ok(Item::All(Name::new("*", at)));
        }
        let start = self.next;
        if self.is_sign(2 * (self.parts() - 1), "*")
            && let Some(table) = self.owner()?
            && self.eat("*")
        {
            return Ok(Item::AllOf(table));
        }
        self.next = start;
        let expr = self.expr()?;
        let named = self.eat("as") || self.is_name(Class::Reserved) && !self.is(NEEDS_AS);
        let label = if named { Some(self.take_name(Class::Reserved)?) } else { None };
        Ok(Item::Expr(expr, label))
    }

    fn from(&mut self) -> Parsed<Vec<Join>> {
        let joins = |parser: &mut Self| parser.source().and_then(|first| parser.joined(first));
        Ok(self.list(joins)?.into_iter().flatten().collect())
    }

    /// A source and all that is joined with it
    fn joined(&mut self, first: Source) -> Parsed<Vec<Join>> {
        // `(a JOIN b ON ...) JOIN c ON ...` says the same without the parentheses.
        let mut joins = match first {
            Source { from: From::Joined(joins), alias: None, .. } => joins,
            _ => vec![Join::first(first)],
        };
        while let Some(join) = self.join()? {
            joins.push(join);
        }
        Ok(joins)
    }

    /// The next join, if one comes here
    fn join(&mut self) -> Parsed<Option<Join>> {
        let is_natural = self.eat("natural");
        let kind = match self.phrase("join|inner|left|right|full|cross") {
            Some("join" | "inner") => JoinKind::Inner,
            Some("left") => JoinKind::Left,
            Some("right") => JoinKind::Right,
            Some("full") => JoinKind::Full,
            Some(_) if !is_natural => JoinKind::Cross,
            None if !is_natural => return Ok(None),
            _ => return Err(self.unexpected()),
        };
        if !self.eat("join") {
            self.next += 1;
            if !matches!(kind, JoinKind::Inner | JoinKind::Cross) {
                self.eat("outer");
            }
            self.expect("join")?;
        }
        if is_natural || kind == JoinKind::Cross {
            let on = if is_natural { On::Natural } else { On::Nothing };
            return Ok(Some(Join { kind, source: self.source()?, on }));
        }
        let source = self.nested(3, Self::right_side)?;
        let on = if self.eat("using") {
            let columns = self.tuple(Self::name)?;
            On::Using(columns, if self.eat("as") { Some(self.name()?) } else { None })
        } else {
            self.expect("on")?;
            On::True(self.expr()?)
        };
        Ok(Some(Join { kind, source, on }))
    }

    /// What stands behind JOIN. An ON belongs to the last JOIN that has none yet, so `a JOIN b JOIN c ON p ON q` is
    /// `a JOIN (b JOIN c ON p) ON q`.
    fn right_side(&mut self) -> Parsed<Source> {
        let first = self.source()?;
        if !self.is("cross|full|inner|join|left|natural|right") {
            return Ok(first);
        }
        let joins = self.joined(first)?;
        // It counts as if it had the parentheses, since it is printed with them.
        self.height += 2;
        Ok(Source::of(From::Joined(joins)))
    }

    fn source(&mut self) -> Parsed<Source> {
        let is_lateral = self.eat("lateral");
        self.without("json_table (|rows from|xmltable (")?;
        let from = if is_lateral && self.is("(") {
            From::Lateral(self.query()?)
        } else if self.eat("(") {
            let from = self.nested(2, Self::query_or_joins)?;
            self.expect(")")?;
            from
        } else if is_lateral || self.opens_call() || self.is(BARE) || self.is(VALUES) {
            From::Call(self.called()?, self.eat("with ordinality"))
        } else {
            let table = self.name_in(SCHEMAS, Qualified::Table)?;
            // With the tables that inherit from it, of which there are none here
            self.eat("*");
            From::Table(table)
        };
        self.named_source(from)
    }

    /// What stands in parentheses in FROM. Both a query and joins can begin with a query in parentheses of its own.
    fn query_or_joins(&mut self) -> Parsed<From> {
        if self.is("select|table|values (|with") {
            return Ok(From::Query(Box::new(self.nested(7, Self::select)?)));
        }
        let first = self.source()?;
        if first.alias.is_none()
            && (self.is(")") || self.is(BEHIND))
            && let From::Query(select) = first.from
        {
            return Ok(From::Query(Box::new(self.whole(*select)?)));
        }
        let joins = self.joined(first)?;
        if joins.len() == 1 { Err(self.unexpected()) } else { Ok(From::Joined(joins)) }
    }

    /// Something in FROM with its alias
    fn named_source(&mut self, from: From) -> Parsed<Source> {
        self.without("tablesample")?;
        if let From::Call(call, is_counted) = from {
            return self.named_call(call, is_counted);
        }
        let alias = self.alias()?;
        let columns = if alias.is_some() && self.is("(") { self.tuple(Self::name)? } else { Vec::new() };
        Ok(Source { from, alias, columns })
    }

    /// The same behind a call, where the columns can have types: `AS t (a, b)`, `AS t (a int, b text)`, `AS (a int)`
    fn named_call(&mut self, call: Box<Call>, is_counted: bool) -> Parsed<Source> {
        let has_types = self.is("as (") && self.eat("as");
        let alias = if has_types { None } else { self.alias()? };
        let (mut columns, mut kinds, mut is_first) = (Vec::new(), Vec::new(), true);
        if self.is("(") && (alias.is_some() || has_types) {
            columns = self.tuple(|parser| {
                let name = parser.name()?;
                // The first column says whether they have types.
                if has_types || !kinds.is_empty() || mem::take(&mut is_first) && !parser.is(",|)") {
                    kinds.push(parser.kind()?);
                }
                Ok(name)
            })?;
        }
        if kinds.is_empty() {
            return Ok(Source { from: From::Call(call, is_counted), alias, columns });
        }
        if is_counted {
            let message = "WITH ORDINALITY cannot be used with a column definition list";
            let hint = "Put the column definition list inside ROWS FROM().";
            return Err(Error::new("42601", message).hint(hint).at(columns[0].at).into());
        }
        let from = From::Record(call, columns.into_iter().zip(kinds).collect());
        Ok(Source { from, alias, columns: Vec::new() })
    }

    /// A call in FROM. An expression that only begins like one can't stand there.
    fn called(&mut self) -> Parsed<Box<Call>> {
        if self.is("cast (|current_time (|current_timestamp (|localtime (|localtimestamp (") {
            return self.refuse("CAST in FROM");
        }
        let start = self.next;
        if let Node::Call(call) = self.column_or_call()?.node {
            return Ok(call);
        }
        self.next = start + 1;
        Err(self.unexpected())
    }

    fn grouping(&mut self, grouping: &mut Option<Grouping>) -> Parsed<Vec<Expr>> {
        if self.eat("( )") {
            *grouping = Some(Grouping::Sets(vec![vec![]]));
            return Ok(Vec::new());
        }
        if self.is("rollup (|cube (") {
            *grouping = Some(if self.eat("rollup") {
                Grouping::Rollup
            } else {
                self.expect("cube")?;
                Grouping::Cube
            });
            return self.tuple(Self::group);
        }
        if !self.eat("grouping sets") {
            return self.list(Self::group);
        }
        let mut keys = Vec::new();
        let mut positions = std::collections::HashMap::new();
        let sets = self.tuple(|parser| {
            if parser.eat("( )") {
                return Ok(Vec::new());
            }
            parser.tuple(|parser| {
                let expr = parser.group()?;
                let index = positions.entry(expr.to_string()).or_insert_with(|| {
                    keys.push(expr);
                    keys.len() - 1
                });
                Ok(*index)
            })
        })?;
        *grouping = Some(Grouping::Sets(sets));
        Ok(keys)
    }

    fn group(&mut self) -> Parsed<Expr> {
        self.without("all|cube (|distinct|grouping sets|rollup (")?;
        if self.is("( )") { self.refuse("GROUP BY ()") } else { self.expr() }
    }

    fn over(&mut self) -> Parsed<Box<Window>> {
        let spec = if self.is("(") {
            self.nested(4, Self::window)?
        } else {
            Window { at: self.at(), base: Some(self.name()?), direct: true, ..Window::default() }
        };
        Ok(Box::new(spec))
    }

    fn window(&mut self) -> Parsed<Window> {
        let at = self.at();
        self.expect("(")?;
        let base = if self.is_name(Class::Name) && !self.is("partition|order|rows|range|groups|exclude") {
            Some(self.name()?)
        } else {
            None
        };
        let partition = if self.begins("partition by")? { self.list(Self::expr)? } else { Vec::new() };
        let order = if self.begins("order by")? { self.list(Self::order)? } else { Vec::new() };
        let frame = if self.is("rows|range|groups") { Some(Box::new(self.frame()?)) } else { None };
        self.without("exclude")?;
        self.expect(")")?;
        Ok(Window { at, base, direct: false, partition, order, frame })
    }

    fn frame(&mut self) -> Parsed<Frame<Expr>> {
        let mode = if self.eat("rows") {
            FrameMode::Rows
        } else if self.eat("groups") {
            FrameMode::Groups
        } else {
            self.expect("range")?;
            FrameMode::Range
        };
        let between = self.eat("between");
        let at = self.at();
        let start = self.bound()?;
        if between {
            self.expect("and")?;
        }
        let end_at = if between { self.at() } else { at };
        let end = if between { self.bound()? } else { Bound::Current };
        let exclude = if !self.eat("exclude") || self.eat("no others") {
            Exclude::NoOthers
        } else if self.eat("current row") {
            Exclude::Current
        } else if self.eat("group") {
            Exclude::Group
        } else {
            self.expect("ties")?;
            Exclude::Ties
        };
        let frame = Frame { mode, exclude, start, end };
        super::window::check_bounds(&frame, at, end_at, between)?;
        Ok(frame)
    }

    fn bound(&mut self) -> Parsed<Bound<Expr>> {
        if self.eat("current row") {
            return Ok(Bound::Current);
        }
        let n = if self.eat("unbounded") { None } else { Some(self.expr()?) };
        if self.eat("preceding") {
            return Ok(Bound::Preceding(n));
        }
        self.expect("following")?;
        Ok(Bound::Following(n))
    }

    fn order(&mut self) -> Parsed<Order> {
        let expr = self.expr()?;
        let descending = self.eat("desc");
        if !descending {
            self.eat("asc");
        }
        let first = self.eat("nulls first");
        let nulls_first = if first || self.eat("nulls last") { Some(first) } else { None };
        Ok(Order { expr, descending, nulls_first })
    }

    /// LIMIT or FETCH FIRST, and OFFSET, which can come in either order
    fn limits(&mut self, select: &mut Select) -> Parsed<()> {
        let (mut limited, mut moved) = (false, false);
        loop {
            let at = self.at();
            if !limited && self.is("limit|fetch") {
                once(select.limit.is_none(), "LIMIT", at)?;
            }
            if !limited && self.eat("limit") {
                select.limit = if self.eat("all") { None } else { Some(self.expr()?) };
                limited = true;
                if self.is(",") {
                    let error = Error::new("42601", "LIMIT #,# syntax is not supported").at(at);
                    return stop(error.hint("Use separate LIMIT and OFFSET clauses."));
                }
            } else if !limited && self.eat("fetch") {
                self.expect("first|next")?;
                let one = Expr { node: Node::Int(1), at: self.at() };
                select.limit = Some(if self.is("row|rows") { one } else { self.operators(SIGN)? });
                self.expect("row|rows")?;
                if self.is("with ties") && select.order.is_empty() {
                    return stop(
                        Error::new("42601", "WITH TIES cannot be specified without ORDER BY clause").at(self.at()),
                    );
                }
                select.with_ties = self.eat("with ties");
                if !select.with_ties {
                    self.expect("only")?;
                }
                limited = true;
            } else if !moved && self.eat("offset") {
                once(select.offset.is_none(), "OFFSET", at)?;
                select.offset = Some(self.expr()?);
                self.eat("row|rows");
                moved = true;
            } else {
                return Ok(());
            }
        }
    }

    fn merge(&mut self) -> Parsed<Statement> {
        self.expect("merge into")?;
        self.without("only")?;
        let table = self.table()?;
        self.eat("*");
        let alias = self.alias()?;
        self.expect("using")?;
        self.without("only")?;
        let source = self.source()?;
        self.expect("on")?;
        let on = self.expr()?;
        let mut branches = Vec::new();
        let mut closed = [false; 3];
        loop {
            self.expect("when")?;
            let found = if self.eat("matched") {
                Match::Both
            } else {
                self.expect("not matched")?;
                if self.eat("by source") {
                    Match::TargetOnly
                } else {
                    self.eat("by target");
                    Match::SourceOnly
                }
            };
            let condition = self.optional("and")?;
            self.expect("then")?;
            let action = if self.eat("do nothing") {
                MergeAction::Nothing
            } else if found == Match::SourceOnly {
                self.expect("insert")?;
                let columns = if self.is("(") { self.tuple(Self::insert_column)? } else { Vec::new() };
                let overriding = self.overriding()?;
                let rows = if columns.is_empty() && overriding.is_none() && self.eat("default values") {
                    Rows::Defaults
                } else {
                    self.expect("values")?;
                    Rows::Values(vec![self.tuple(Self::value)?])
                };
                MergeAction::Insert(Box::new(Insert {
                    table: table.clone(),
                    alias: alias.clone(),
                    columns,
                    overriding,
                    rows,
                    conflict: None,
                    returning: Vec::new(),
                }))
            } else if self.eat("delete") {
                MergeAction::Delete
            } else {
                self.expect("update set")?;
                MergeAction::Update(self.assignments()?)
            };
            if closed[found as usize] {
                return stop(Error::new("42601", "unreachable WHEN clause specified after unconditional WHEN clause"));
            }
            closed[found as usize] = condition.is_none();
            branches.push(Branch { found, condition, action });
            if !self.is("when") {
                break;
            }
        }
        let returning = if self.eat("returning") {
            self.without("with (")?;
            self.list(|parser| {
                if parser.eat("merge_action ( )") {
                    let named = parser.eat("as") || parser.is_name(Class::Reserved) && !parser.is(NEEDS_AS);
                    let label = if named { Some(parser.take_name(Class::Reserved)?) } else { None };
                    Ok(MergeItem::Action(label))
                } else {
                    parser.item().map(MergeItem::Output)
                }
            })?
        } else {
            Vec::new()
        };
        Ok(Statement::Merge(Box::new(Merge { table, alias, source, on, branches, returning })))
    }

    fn overriding(&mut self) -> Parsed<Option<bool>> {
        if !self.eat("overriding") {
            return Ok(None);
        }
        let system = self.eat("system") || self.expect("user").map(|_| false)?;
        self.expect("value")?;
        Ok(Some(system))
    }

    fn insert(&mut self) -> Parsed<Insert> {
        self.expect("insert into")?;
        let table = self.table()?;
        let alias = if self.eat("as") { Some(self.name()?) } else { None };
        let is_list = self.is("(") && !self.opens_query();
        let columns = if is_list { self.tuple(Self::insert_column)? } else { Vec::new() };
        let overriding = self.overriding()?;
        let rows = if !is_list && overriding.is_none() && self.begins("default values")? {
            Rows::Defaults
        } else if let Some(rows) = self.rows()? {
            Rows::Values(rows)
        } else {
            Rows::Select(self.whole_query()?)
        };
        let conflict = if self.is("on") { Some(self.conflict()?) } else { None };
        Ok(Insert { table, alias, columns, overriding, rows, conflict, returning: self.returning()? })
    }

    fn insert_column(&mut self) -> Parsed<InsertColumn> {
        let name = self.name()?;
        let path = self.path_steps()?;
        if self.is(".") { self.refuse("a field of a column") } else { Ok(InsertColumn { name, path }) }
    }

    /// The rows of a VALUES, if nothing is added to them. Otherwise they are a query, in which no DEFAULT can stand.
    fn rows(&mut self) -> Parsed<Option<Vec<Vec<Option<Expr>>>>> {
        let start = self.next;
        let is_inside = self.is("( values (") && self.eat("(");
        if self.eat("values") {
            let rows = self.list(|parser| parser.tuple(Self::value))?;
            if !self.is(BEHIND) && (!is_inside || self.eat(")")) && !self.is(BEHIND) {
                return Ok(Some(rows));
            }
        }
        self.next = start;
        Ok(None)
    }

    /// An expression, or `None` for DEFAULT
    fn value(&mut self) -> Parsed<Option<Expr>> {
        if self.eat("default") { Ok(None) } else { self.expr().map(Some) }
    }

    fn no_default(&mut self) -> Parsed<Expr> {
        let error = Error::new("42601", "DEFAULT is not allowed in this context").at(self.at());
        self.value()?.map_or(stop(error), Ok)
    }

    fn conflict(&mut self) -> Parsed<Conflict> {
        let at = self.at();
        self.expect("on conflict")?;
        let constraint = if self.eat("on constraint") { Some(self.name()?) } else { None };
        let list = self.at();
        let columns = if constraint.is_none() && self.is("(") {
            self.tuple(|parser| {
                if let Some((call, column)) = parser.index_expression()? {
                    return Ok((column, Some(call)));
                }
                // PostgreSQL points at the list for a bare column it doesn't know.
                Ok((Name { at: list, ..parser.key_column()? }, None))
            })?
        } else {
            Vec::new()
        };
        let predicate = if !columns.is_empty() && self.eat("where") { self.index_tests()? } else { Vec::new() };
        self.expect("do")?;
        if self.eat("nothing") {
            return Ok(Conflict { predicate, constraint, columns, update: None });
        }
        self.expect("update set")?;
        if columns.is_empty() && constraint.is_none() {
            let message = "ON CONFLICT DO UPDATE requires inference specification or constraint name";
            return stop(Error::new("42601", message).hint("For example, ON CONFLICT (column_name).").at(at));
        }
        let set = self.assignments()?;
        Ok(Conflict { predicate, constraint, columns, update: Some((set, self.optional("where")?)) })
    }

    /// A column in the list behind ON CONFLICT
    fn key_column(&mut self) -> Parsed<Name> {
        if self.is("(") || self.is_sign(1, "(") {
            return self.refuse("an expression in ON CONFLICT");
        }
        let name = self.name()?;
        if self.is_name(Class::Name) { self.refuse("an operator class") } else { Ok(name) }
    }

    fn assignments(&mut self) -> Parsed<Vec<Assign>> {
        let mut items = Vec::new();
        loop {
            if self.is("(") {
                let columns = self.tuple(Self::name)?;
                self.expect("=")?;
                let at = self.at();
                let row = self.eat("row");
                if !self.is("(") || self.is("( select|( with|( values") {
                    return self.refuse("a subquery as a row in SET");
                }
                let values = self.tuple(Self::value)?;
                if !row && values.len() == 1 {
                    return stop(
                        Error::new(
                            "0A000",
                            "source for a multiple-column UPDATE item must be a sub-SELECT or ROW() expression",
                        )
                        .at(at),
                    );
                }
                if columns.len() != values.len() {
                    return stop(Error::new("42601", "number of columns does not match number of values").at(at));
                }
                items.extend(columns.into_iter().zip(values).map(|(column, value)| Assign {
                    column,
                    path: Vec::new(),
                    field: None,
                    value,
                }));
            } else {
                items.push(self.assign()?);
            }
            if !self.eat(",") {
                return Ok(items);
            }
        }
    }

    fn assign(&mut self) -> Parsed<Assign> {
        let column = self.name()?;
        let path = self.path_steps()?;
        let mut field = None;
        while self.eat(".") {
            let name = self.take_name(Class::Reserved)?;
            if field.is_some() {
                return self.refuse("nested field assignments");
            }
            field = Some(name);
        }
        self.expect("=")?;
        Ok(Assign { column, path, field, value: self.value()? })
    }

    fn update(&mut self) -> Parsed<Update> {
        self.expect("update")?;
        let table = self.table()?;
        let alias = if self.is("set") { None } else { self.alias()? };
        self.expect("set")?;
        let set = self.assignments()?;
        let joined = if self.eat("from") { Some((self.table()?, self.alias()?)) } else { None };
        self.without(",|join")?;
        Ok(Update { table, alias, joined, set, filter: self.optional("where")?, returning: self.returning()? })
    }

    fn delete(&mut self) -> Parsed<Delete> {
        self.expect("delete from")?;
        let (table, alias) = (self.table()?, self.alias()?);
        let joined = if self.eat("using") { Some((self.table()?, self.alias()?)) } else { None };
        self.without(",|join")?;
        Ok(Delete { table, alias, joined, filter: self.optional("where")?, returning: self.returning()? })
    }

    fn returning(&mut self) -> Parsed<Vec<Item>> {
        if !self.eat("returning") {
            return Ok(Vec::new());
        }
        self.without("with (")?;
        self.list(Self::item)
    }
}

/// Expressions
impl Parser<'_> {
    fn expr(&mut self) -> Parsed<Expr> {
        self.operators(OR)
    }

    fn check_depth(&self) -> Parsed<()> {
        if self.height > HIGHEST || self.depth > DEEPEST {
            return stop(Error::new("54001", "stack depth limit exceeded").at(self.at()));
        }
        Ok(())
    }

    /// A node above all that the innermost open expression has read
    fn node(&mut self, at: usize, node: Node) -> Parsed<Expr> {
        self.height += 1;
        self.check_depth()?;
        Ok(Expr { node, at })
    }

    /// Operands with operators between them, as far as those bind at least as tightly as `least`
    fn operators(&mut self, least: u8) -> Parsed<Expr> {
        self.depth += 1;
        self.check_depth()?;
        let outer = mem::take(&mut self.height);
        let expr = self.operand().and_then(|first| self.behind(first, least));
        self.height = self.height.max(outer);
        self.depth -= 1;
        expr
    }

    fn behind(&mut self, mut left: Expr, least: u8) -> Parsed<Expr> {
        // Of two operators like those in `a < b < c`, none goes first. So the second one is an error.
        let mut once = 0;
        loop {
            let level = self.level()?;
            if level == 0 || level < least {
                return Ok(left);
            }
            if level == once {
                return Err(self.unexpected());
            }
            left = self.operator(left, level)?;
            let open = matches!(left.node, Node::Binary(..) | Node::Between(..) | Node::IsDistinct(..));
            once = if open && (IS..=MATCH).contains(&level) { level } else { 0 };
        }
    }

    /// The word that could be an operator, and how many words it takes to say it: psql writes `=` as
    /// `OPERATOR(pg_catalog.=)`.
    fn sign(&self) -> (&Word<'_>, usize) {
        let is_long = self.is("operator ( pg_catalog .") && self.is_sign(5, ")");
        if is_long { (self.word(4), 6) } else { (self.word(0), 1) }
    }

    fn next_operator(&self) -> Option<&'static (&'static str, Binary, u8)> {
        let (word, size) = self.sign();
        // A text or a name in quotes is none, whatever stands in it, and only signs have a long form.
        let is_one = word.kind == Kind::Sign || word.kind == Kind::Word && size == 1;
        OPERATORS.iter().find(|entry| is_one && entry.0 == word.text)
    }

    /// How tightly the operator that comes next binds, or 0 if there is none
    fn level(&self) -> Parsed<u8> {
        if let Some(entry) = self.next_operator() {
            // In the long form, all of them bind alike.
            return Ok(if self.sign().1 == 1 { entry.2 } else { OTHER });
        }
        self.without("operator (|overlaps")?;
        let others = "::|collate|at time zone|at local|is|isnull|notnull|between|in|like|ilike|\
            not between|not in|not like|not ilike|similar to|not similar to";
        Ok(match self.phrase(others) {
            Some("::") => CAST,
            Some("collate") => COLLATE,
            Some("at time zone" | "at local") => ZONE,
            Some("is" | "isnull" | "notnull") => IS,
            Some(_) => MATCH,
            None => 0,
        })
    }

    /// What an operator makes of the expression on its left and of what comes behind it
    fn operator(&mut self, left: Expr, level: u8) -> Parsed<Expr> {
        match level {
            OR | AND => self.chain(left, level),
            IS => self.test(left),
            MATCH => self.matching(left),
            CAST => self.cast_behind(left),
            ZONE => self.zone_behind(left),
            COLLATE => self.collate(left),
            _ => self.binary(left, level),
        }
    }

    /// `a AND b AND c`, or the same with OR
    fn chain(&mut self, first: Expr, level: u8) -> Parsed<Expr> {
        let (word, operator) = if level == OR { ("or", Binary::Or) } else { ("and", Binary::And) };
        let mut terms = vec![Term { at: 0, expr: first, height: mem::take(&mut self.height) }];
        while self.is(word) {
            let at = self.at();
            self.next += 1;
            let expr = self.operators(level + 1)?;
            terms.push(Term { at, expr, height: mem::take(&mut self.height) });
        }
        let count = terms.len();
        let chain = join(&mut terms.into_iter(), count, operator);
        self.height = chain.height;
        self.check_depth()?;
        Ok(chain.expr)
    }

    fn binary(&mut self, left: Expr, level: u8) -> Parsed<Expr> {
        let at = self.at();
        let entry = self.next_operator().expect("the level says that one comes next");
        self.next += self.sign().1;
        if entry.2 == COMPARE
            && let Some(word) = self.phrase("any|some|all")
        {
            self.next += 1;
            let all = Box::new(self.parentheses(true)?);
            return self.node(at, Node::Any(entry.1, Box::new(left), all, word == "all"));
        }
        let right = Box::new(self.operators(level + 1)?);
        self.node(at, Node::Binary(entry.1, Box::new(left), right))
    }

    fn cast_behind(&mut self, left: Expr) -> Parsed<Expr> {
        let at = self.at();
        self.expect("::")?;
        // `nextval('s'::regclass)`, as PostgreSQL's own tools write it. LemmaDB finds the sequence by the text.
        let is_name =
            self.next > 3 && asks_sequence(&self.words[self.next - 4].text) && matches!(left.node, Node::Text(_));
        if is_name && self.eat("regclass") {
            return Ok(left);
        }
        self.cast_as(at, Box::new(left))
    }

    fn cast_as(&mut self, at: usize, inner: Box<Expr>) -> Parsed<Expr> {
        let start = self.next;
        match self.kind() {
            Ok(kind) => self.node(at, Node::Cast(inner, kind)),
            Err(error) if error.code == "42704" && !self.is("[|array") => {
                self.next = start;
                let name = self.name_in(OWN, Qualified::Type)?;
                self.node(at, Node::NamedCast(inner, name))
            }
            Err(error) => Err(error),
        }
    }

    /// `at AT TIME ZONE 'UTC'`, which is the function `timezone('UTC', at)`, or `at AT LOCAL`, which is `timezone(at)`
    fn zone_behind(&mut self, value: Expr) -> Parsed<Expr> {
        let at = self.at();
        let args = if self.eat("at local") {
            vec![value]
        } else {
            self.expect("at time zone")?;
            vec![self.operators(ZONE + 1)?, value]
        };
        self.function(Name::special("timezone", at), args)
    }

    fn collate(&mut self, left: Expr) -> Parsed<Expr> {
        let at = self.at();
        self.expect("collate")?;
        let name = self.name_in("pg_catalog", Qualified::Collation(at))?;
        if !ORDERS.contains(&&name.text[..]) {
            return stop(Error::unsupported(format!("the collation \"{}\"", name.text)).at(name.at));
        }
        self.node(at, Node::Collate(Box::new(left), name))
    }

    /// IS and what can be behind it
    fn test(&mut self, left: Expr) -> Parsed<Expr> {
        let at = self.at();
        let left = Box::new(left);
        if self.eat("isnull|is null") {
            return self.node(at, Node::IsNull(left, false));
        }
        if self.eat("notnull|is not null") {
            return self.node(at, Node::IsNull(left, true));
        }
        self.expect("is")?;
        let not = self.eat("not");
        self.without("document|json|normalized")?;
        if self.eat("unknown") {
            return self.node(at, Node::IsBool(left, None, not));
        }
        let yes = self.eat("true");
        if yes || self.eat("false") {
            return self.node(at, Node::IsBool(left, Some(yes), not));
        }
        self.expect("distinct from")?;
        let right = Box::new(self.operators(IS + 1)?);
        self.node(at, Node::IsDistinct(left, right, not))
    }

    /// BETWEEN, IN or LIKE, with NOT in front or without it
    fn matching(&mut self, left: Expr) -> Parsed<Expr> {
        let at = self.at();
        let not = self.eat("not");
        let left = Box::new(left);
        let node = match self.phrase("in|between") {
            Some("in") => self.one_of(left, not),
            Some(_) => self.between(left, not),
            None => self.like(left, not, at),
        };
        self.node(at, node?)
    }

    fn one_of(&mut self, left: Box<Expr>, not: bool) -> Parsed<Node> {
        self.expect("in")?;
        if self.is_query() {
            return Ok(Node::InQuery(left, self.query()?, not));
        }
        self.expect("(")?;
        let mut all = vec![self.expr()?];
        if self.is(BEHIND) {
            all = vec![self.longer(all.remove(0))?];
        }
        while self.eat(",") {
            all.push(self.expr()?);
        }
        self.expect(")")?;
        // `IN ((SELECT ...))` is about all rows of the query too, and only a longer list is about one value of it.
        match all.pop() {
            Some(Expr { node: Node::Query(select), .. }) if all.is_empty() => Ok(Node::InQuery(left, select, not)),
            last => Ok(Node::In(left, all.into_iter().chain(last).collect(), not)),
        }
    }

    fn between(&mut self, left: Box<Expr>, not: bool) -> Parsed<Node> {
        self.expect("between")?;
        self.eat("asymmetric");
        let low = Box::new(self.operators(COMPARE)?);
        self.expect("and")?;
        Ok(Node::Between(left, low, Box::new(self.operators(MATCH + 1)?), not))
    }

    /// As in PostgreSQL, `a LIKE b ESCAPE c` is `a LIKE like_escape(b, c)`.
    fn like(&mut self, left: Box<Expr>, not: bool, at: usize) -> Parsed<Node> {
        if self.eat("similar to") {
            let pattern = self.operators(MATCH + 1)?;
            self.without("escape")?;
            return Ok(Node::Binary(Binary::Similar(not), left, Box::new(pattern)));
        }
        let any_case = self.is("ilike");
        self.expect("like|ilike")?;
        let mut pattern = self.operators(MATCH + 1)?;
        if self.eat("escape") {
            let args = vec![pattern, self.operators(MATCH + 1)?];
            pattern = self.function(Name::special("like_escape", at), args)?;
        }
        Ok(Node::Binary(Binary::Like(not, any_case), left, Box::new(pattern)))
    }

    /// Each form has its own function, so that the way through many levels of them takes little stack.
    fn operand(&mut self) -> Parsed<Expr> {
        let (word, size) = self.sign();
        if word.kind == Kind::Sign {
            let math = match &*word.text {
                "~" => Some(Math::Not),
                "|/" => Some(Math::Sqrt),
                "||/" => Some(Math::Cbrt),
                "@" => Some(Math::Abs),
                _ => None,
            };
            if let Some(math) = math {
                return self.prefix_operator(math, size);
            }
        }
        let value = match self.phrase("not|-|+|(|case|cast (|array|row (") {
            Some("not") => return self.not(),
            Some("-") => return self.minus(),
            Some("+") => return self.plus(),
            Some("(") => self.parentheses(false)?,
            Some("row (") => {
                let at = self.at();
                self.expect("row")?;
                let fields = if self.eat("( )") { Vec::new() } else { self.tuple(Self::expr)? };
                self.node(at, Node::Row(fields))?
            }
            Some("case") => return self.case(),
            Some("array") => return self.array(),
            Some(_) => return self.cast(),
            None => match self.value_or_name()? {
                value @ Expr { node: Node::Column(..) | Node::Param(_), .. } => value,
                value => return Ok(value),
            },
        };
        // Nothing else can have some.
        self.subscripts(value)
    }

    fn not(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("not")?;
        let inner = Box::new(self.operators(NOT)?);
        self.node(at, Node::Not(inner))
    }

    fn prefix_operator(&mut self, math: Math, size: usize) -> Parsed<Expr> {
        let at = self.at();
        self.next += size;
        let inner = Box::new(self.operators(ADD)?);
        let node = if size == 1 { Node::Prefix(math, inner) } else { Node::QualifiedPrefix(math, inner) };
        self.node(at, node)
    }

    /// A number behind a minus is one literal, as in PostgreSQL. Even `-(5)` is.
    fn minus(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("-")?;
        let inner = self.operators(SIGN)?;
        let text = match &inner.node {
            Node::Int(number) => number.to_string(),
            Node::Decimal(text) => text.clone(),
            _ => return self.node(at, Node::Prefix(Math::Negate, Box::new(inner))),
        };
        Ok(Expr { node: number(text.strip_prefix('-').map_or(format!("-{text}"), str::to_string)), at })
    }

    fn plus(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("+")?;
        let inner = self.operators(SIGN)?;
        match inner.node {
            Node::Int(_) | Node::Decimal(_) => Ok(inner),
            _ => stop(Error::unsupported("+ in front of an expression").at(at)),
        }
    }

    /// Whether a query comes next, in one or more parentheses
    fn opens_query(&self) -> bool {
        let open = (0..).take_while(|ahead| self.is_sign(*ahead, "(")).count();
        let word = self.word(open);
        let begins = matches!(&word.text[..], "select" | "table" | "with")
            || word.text == "values" && self.is_sign(open + 1, "(");
        open > 0 && word.kind == Kind::Word && begins
    }

    /// Whether a subquery comes next. Behind two parentheses, it can also be the first part of something else.
    fn is_query(&self) -> bool {
        !self.is("( (") && self.opens_query()
    }

    /// All of a query that only begins with the one in parentheses, as in `((SELECT 1) UNION SELECT 2)`
    fn longer(&mut self, first: Expr) -> Parsed<Expr> {
        let Node::Query(select) = first.node else { return Ok(first) };
        let select = Box::new(self.whole(*select)?);
        self.node(first.at, Node::Query(select))
    }

    /// Reads a part of the statement that takes about as much of the stack as so many operators do, here and later.
    fn nested<T>(&mut self, cost: usize, read: fn(&mut Self) -> Parsed<T>) -> Parsed<T> {
        let outer = mem::take(&mut self.height);
        self.depth += cost;
        self.check_depth()?;
        let part = read(self)?;
        self.depth -= cost;
        self.height = outer.max(self.height + cost);
        self.check_depth()?;
        Ok(part)
    }

    /// `(SELECT ...)`
    fn query(&mut self) -> Parsed<Box<Select>> {
        self.expect("(")?;
        let select = self.nested(9, Self::select)?;
        self.expect(")")?;
        Ok(Box::new(select))
    }

    /// An expression or a query. There can't be several, though a row would be a value if it weren't behind ANY.
    fn parentheses(&mut self, is_any: bool) -> Parsed<Expr> {
        let at = self.at();
        let mut inner;
        if self.is_query() {
            let select = self.query()?;
            inner = self.node(at, Node::Query(select))?;
        } else {
            self.expect("(")?;
            inner = self.expr()?;
            if self.is(BEHIND) {
                inner = self.longer(inner)?;
            }
            if self.is(",") && !is_any {
                let mut fields = vec![inner];
                while self.eat(",") {
                    fields.push(self.expr()?);
                }
                inner = self.node(at, Node::Row(fields))?;
            }
            self.expect(")")?;
        }
        Ok(inner)
    }

    fn path_steps(&mut self) -> Parsed<Vec<Subscript>> {
        let mut all = Vec::new();
        while self.eat("[") {
            let first = if self.is(":") { None } else { Some(self.expr()?) };
            all.push(match first {
                Some(at) if !self.is(":") => Subscript::Entry(at),
                _ => {
                    self.expect(":")?;
                    Subscript::Part(first, if self.is("]") { None } else { Some(self.expr()?) })
                }
            });
            self.expect("]")?;
        }
        Ok(all)
    }

    /// An array with the subscripts that stand behind it
    fn subscripts(&mut self, array: Expr) -> Parsed<Expr> {
        let all = self.path_steps()?;
        let value = if all.is_empty() { array } else { self.node(array.at, Node::At(Box::new(array), all))? };
        if !self.eat(".") {
            return Ok(value);
        }
        if self.is("*") {
            return self.refuse("all fields of a value");
        }
        let name = self.take_name(Class::Reserved)?;
        self.node(value.at, Node::Field(Box::new(value), name))
    }

    /// `ARRAY[1, 2]`, or `ARRAY(SELECT ...)`
    fn array(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("array")?;
        if self.is("(") {
            let select = self.query()?;
            return self.node(at, Node::ArrayQuery(select));
        }
        let array = self.entries()?;
        Ok(Expr { at, ..array })
    }

    /// Entries in brackets. If the first one has brackets of its own, all of them need some.
    fn entries(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("[")?;
        self.depth += 1;
        self.check_depth()?;
        let outer = mem::take(&mut self.height);
        let all = match self.phrase("]|[") {
            Some("]") => Vec::new(),
            Some(_) => self.list(Self::entries)?,
            None => self.list(Self::expr)?,
        };
        self.expect("]")?;
        self.depth -= 1;
        let array = self.node(at, Node::Array(all))?;
        self.height = self.height.max(outer);
        Ok(array)
    }

    fn cast(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("cast (")?;
        let inner = Box::new(self.expr()?);
        self.expect("as")?;
        let cast = self.cast_as(at, inner)?;
        self.expect(")")?;
        Ok(cast)
    }

    fn value_or_name(&mut self) -> Parsed<Expr> {
        let word = self.word(0);
        let at = word.at;
        let node = match (word.kind, &word.text[..]) {
            (Kind::Number, text) => number(text.to_string()),
            (Kind::Bits, text) => Node::Bits(text.to_string()),
            (Kind::Text, text) => Node::Text(text.to_string()),
            (Kind::Param, text) => Node::Param(text.parse().expect("the lexer has checked the number")),
            (Kind::Word, "null") => Node::Null,
            (Kind::Word, "true") => Node::Bool(true),
            (Kind::Word, "false") => Node::Bool(false),
            (Kind::Word | Kind::Quoted, _) => return self.column_or_call(),
            _ => return Err(self.unexpected()),
        };
        self.next += 1;
        self.node(at, node)
    }

    fn case(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("case")?;
        let operand = if self.is("when") { None } else { Some(Box::new(self.expr()?)) };
        let mut arms = Vec::new();
        while arms.is_empty() || self.is("when") {
            let at = self.at();
            self.expect("when")?;
            let test = self.expr()?;
            self.expect("then")?;
            arms.push(Arm { test, value: self.expr()?, at });
        }
        let otherwise = self.optional("else")?.map(Box::new);
        self.expect("end")?;
        self.node(at, Node::Case(operand, arms, otherwise))
    }

    fn column_or_call(&mut self) -> Parsed<Expr> {
        if self.is_literal() {
            return self.literal();
        }
        self.without(VALUES)?;
        match self.phrase("extract (|position (|trim (|exists (") {
            Some("extract (") => return self.extract(),
            Some("position (") => return self.position(),
            Some("trim (") => return self.trim(),
            Some(_) => return self.exists(),
            None => {}
        }
        if self.is(BARE) && !self.is("current_schema (") {
            return self.bare_call();
        }
        if !self.opens_call() {
            return self.column_of_table();
        }
        let name = self.name_in(OWN, Qualified::Function)?;
        self.call(name)
    }

    /// `date '2026-12-23'`
    fn literal(&mut self) -> Parsed<Expr> {
        let at = self.at();
        let has_length = self.is_sign(1, "(");
        let kind = self.kind()?;
        // In front of a literal, a `char` that says no length has any.
        let kind = match kind {
            Type::Char(Some(1)) if !has_length => Type::Char(None),
            Type::Bit(Some(1)) if !has_length => Type::Bit(None),
            _ => kind,
        };
        let mut literal = self.value_or_name()?;
        if kind == Type::Interval {
            self.fields(&mut literal)?;
        }
        self.node(at, Node::Cast(Box::new(literal), kind))
    }

    /// The fields behind an interval, as in `interval '1' day` or `interval '2:30' hour to minute`. The last one says what
    /// a number counts that has no unit.
    fn fields(&mut self, literal: &mut Expr) -> Parsed<()> {
        let at = self.at();
        let Some(fields) = self.phrase(SPANS) else { return Ok(()) };
        self.next += fields.split(' ').count();
        if self.is("(") {
            return self.refuse("an interval type with fields or digits");
        }
        let Node::Text(text) = &mut literal.node else { return Ok(()) };
        let whole = |text: &str| Interval::parse(text, Style::default()).ok();
        let last = fields.rsplit(' ').next().unwrap_or(fields);
        let named = [text.clone(), format!("{text} {last}")].into_iter().rev().find(|text| whole(text).is_some());
        if let Some(named) = named {
            // PostgreSQL leaves out what is smaller than the last field, and reads `1:02` as minutes and seconds there.
            if fields == "minute to second" || whole(&named).is_some_and(|it| it.begin(last) != Ok(it)) {
                return stop(Error::unsupported(format!("the interval '{text}' {fields}")).at(at));
            }
            *text = named;
        }
        Ok(())
    }

    fn exists(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("exists")?;
        let select = self.query()?;
        self.node(at, Node::Exists(select))
    }

    /// `current_user`, and others that are called without parentheses
    fn bare_call(&mut self) -> Parsed<Expr> {
        let at = self.at();
        let name = self.take_name(Class::Reserved)?;
        let kind = match &name.text[..] {
            "current_time" if self.is("(") => TIMETZ,
            "current_timestamp" if self.is("(") => TIMESTAMPTZ,
            "localtime" if self.is("(") => TIME,
            "localtimestamp" if self.is("(") => TIMESTAMP,
            _ => return self.function(name, Vec::new()),
        };
        // A time with fewer digits is the same as a cast to a type that keeps so many.
        let time = self.function(name, Vec::new())?;
        let kind = kind.keeping(self.places()?);
        self.node(at, Node::Cast(Box::new(time), kind))
    }

    /// `name`, `table.name` or `schema.table.name`
    fn column_of_table(&mut self) -> Parsed<Expr> {
        let at = self.at();
        let table = self.owner()?;
        if self.is("*") {
            return self.refuse("a row as a value");
        }
        let name = self.take_name(if table.is_some() { Class::Reserved } else { Class::Name })?;
        self.node(at, Node::Column(table.map(Box::new), name))
    }

    /// Whether a call comes next, also of a function with its schema
    fn opens_call(&self) -> bool {
        self.is_sign(2 * self.parts() - 1, "(")
    }

    /// Whether a type comes next, and then a text. The type can have numbers behind it, as in `varchar(2) 'abc'`.
    fn is_literal(&self) -> bool {
        let short = 2 * self.parts() - 1;
        let mut end = LONG_TYPES.iter().find(|name| self.is(name)).map_or(short, |name| name.split(' ').count());
        if self.is_sign(end, "(") && self.word(end + 1).kind == Kind::Number {
            let is_inside = |at: &usize| self.word(*at).kind == Kind::Number || self.is_sign(*at, ",");
            let inside = (end + 1..).take_while(is_inside).count();
            end += if self.is_sign(end + 1 + inside, ")") { inside + 2 } else { 0 };
        }
        let is_time = ["with", "without"].contains(&&self.word(end).text[..]) && self.word(end + 1).text == "time";
        self.word(end).kind == Kind::Text || is_time
    }

    /// `trim(LEADING 'x' FROM name)`, which is `ltrim(name, 'x')` for PostgreSQL too
    fn trim(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("trim (")?;
        let name = match self.phrase("leading|trailing|both") {
            Some("leading") => "ltrim",
            Some("trailing") => "rtrim",
            _ => "btrim",
        };
        self.eat("leading|trailing|both");
        let characters = if self.is("from") { Vec::new() } else { self.list(Self::expr)? };
        let mut args = if self.eat("from") { self.list(Self::expr)? } else { Vec::new() };
        args.extend(characters);
        self.expect(")")?;
        self.function(Name::special(name, at), args)
    }

    /// `EXTRACT(year FROM born)`, which is the function `"extract"('year', born)`
    fn extract(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("extract (")?;
        if self.word(0).kind != Kind::Text && !self.is_name(Class::Name) {
            return Err(self.unexpected());
        }
        let unit = Expr { node: Node::Text(self.word(0).text.to_string()), at: self.at() };
        self.next += 1;
        self.expect("from")?;
        let args = vec![unit, self.expr()?];
        self.expect(")")?;
        self.function(Name::special("extract", at), args)
    }

    /// `position('b' IN name)`, which is the function `"position"(name, 'b')`
    fn position(&mut self) -> Parsed<Expr> {
        let at = self.at();
        self.expect("position (")?;
        let part = self.operators(MATCH + 1)?;
        self.expect("in")?;
        let args = vec![self.operators(MATCH + 1)?, part];
        self.expect(")")?;
        self.function(Name::special("position", at), args)
    }

    fn function(&mut self, name: Name, args: Vec<Expr>) -> Parsed<Expr> {
        self.node(name.at, Node::Call(Box::new(Call::new(name, args))))
    }

    /// `FROM 2 FOR 3` inside of `substring(name FROM 2 FOR 3)`, which is `substring(name, 2, 3)`. Like PostgreSQL, this
    /// makes a whole number of the count only if FOR stands alone.
    fn span(&mut self, args: &mut Vec<Expr>) -> Parsed<()> {
        let at = self.at();
        if let Some(first) = self.optional("from")? {
            args.push(first);
            args.extend(self.optional("for")?);
        } else if let Some(count) = self.optional("for")? {
            args.extend([Expr { node: Node::Int(1), at }, Expr { node: Node::Cast(Box::new(count), Type::Int4), at }]);
        }
        Ok(())
    }

    /// `PLACING b FROM 2 FOR 3` inside of `overlay(a PLACING b FROM 2 FOR 3)`, which is `overlay(a, b, 2, 3)`
    fn placing(&mut self, args: &mut Vec<Expr>) -> Parsed<()> {
        self.expect("placing")?;
        args.push(self.expr()?);
        self.expect("from")?;
        args.push(self.expr()?);
        args.extend(self.optional("for")?);
        Ok(())
    }

    /// The name in front of an argument, if there is one. Then all that follow have one.
    fn argument_name(&mut self, names: &mut Vec<Name>) -> Parsed<()> {
        let at = self.at();
        if self.is_sign(1, "=>") || self.is_sign(1, ":=") {
            let name = self.name()?;
            self.next += 1;
            if names.iter().any(|other| other.text == name.text) {
                let message = format!("argument name \"{}\" used more than once", name.text);
                return stop(Error::new("42601", message).at(at));
            }
            names.push(name);
        } else if !names.is_empty() {
            return stop(Error::new("42601", "positional argument cannot follow named argument").at(at));
        }
        Ok(())
    }

    fn call(&mut self, name: Name) -> Parsed<Expr> {
        let at = name.at;
        let mut call = Box::new(Call::new(name, Vec::new()));
        self.expect("(")?;
        if self.eat("*") {
            call.star = true;
        } else if !self.is(")") {
            call.distinct = self.eat("distinct");
            if !call.distinct {
                self.eat("all");
            }
            call.args = self.list(|parser| parser.argument_name(&mut call.names).and_then(|()| parser.expr()))?;
            if call.args.len() == 1 && call.name.schema.is_none() && self.is("for|from|placing") {
                match &call.name.text[..] {
                    "substring" => self.span(&mut call.args)?,
                    "overlay" => self.placing(&mut call.args)?,
                    _ => {}
                }
                call.name = Name::special(&call.name.text, at);
            }
            if self.eat("order by") {
                call.order = self.list(Self::order)?;
            }
        }
        self.without("for|from|similar")?;
        self.expect(")")?;
        self.call_suffix(at, call)
    }

    fn call_suffix(&mut self, at: usize, mut call: Box<Call>) -> Parsed<Expr> {
        if call.name.text == "percentile_disc" && self.is("within group") {
            if !call.is_plain() {
                return self.refuse("DISTINCT or ORDER BY before WITHIN GROUP");
            }
            self.expect("within group ( order by")?;
            call.order = self.list(Self::order)?;
            self.expect(")")?;
        } else {
            self.without("within group")?;
            if call.name.text == "percentile_disc" {
                return Err(Box::new(
                    Error::new("42809", "WITHIN GROUP is required for ordered-set aggregate percentile_disc").at(at),
                ));
            }
        }
        // In FROM, a call can have this word as another name.
        if self.eat("filter ( where") {
            call.filter = Some(self.expr()?);
            self.expect(")")?;
        }
        if self.is("ignore nulls|respect nulls") {
            call.ignore_nulls = Some(self.is("ignore"));
            self.next += 2;
        }
        if self.eat("over") {
            call.over = Some(self.over()?);
        }
        self.counts |= matches!(&call.name.text[..], "nextval" | "setval");
        self.locks |= asks_lock(&call.name.text);
        self.node(at, Node::Call(call))
    }
}

/// A term of a chain of AND or OR, with the place of the word in front of it and the height of its tree
struct Term {
    at: usize,
    expr: Expr,
    height: usize,
}

/// Joins so many terms to a tree that is as low as it can be, so that a chain can be long.
fn join(terms: &mut impl Iterator<Item = Term>, count: usize, operator: Binary) -> Term {
    if count == 1 {
        return terms.next().expect("someone has counted the terms");
    }
    let half = count.next_power_of_two() / 2;
    let (left, right) = (join(terms, half, operator), join(terms, count - half, operator));
    let node = Node::Binary(operator, Box::new(left.expr), Box::new(right.expr));
    Term { at: left.at, expr: Expr { node, at: right.at }, height: left.height.max(right.height) + 1 }
}

/// An integer, or a decimal number if it is no integer or too large for one
fn number(text: String) -> Node {
    text.parse().map_or(Node::Decimal(text), Node::Int)
}

// Only scalar expressions can appear here. Excluding subqueries, calls to other routines,
// and session effects keeps a body independent of the invoking query and its privileges.
pub(super) fn routine_body(routine: &super::routines::Routine) -> Result<super::routines::Body, Error> {
    Parser::new(&routine.body).body(routine).map_err(|error| *error)
}

impl Parser<'_> {
    fn create_trigger(&mut self) -> Parsed<Statement> {
        use super::triggers::{Event, Trigger};
        let name = self.name()?;
        let before = self.eat("before");
        if !before && !self.eat("after") {
            return self.refuse("this trigger timing");
        }
        let mut events = Vec::new();
        let mut columns = Vec::new();
        loop {
            let event = if self.eat("insert") {
                Event::Insert
            } else if self.eat("update") {
                Event::Update
            } else if self.eat("delete") {
                Event::Delete
            } else if self.eat("truncate") {
                Event::Truncate
            } else {
                return self.refuse("this trigger event");
            };
            if events.contains(&event) {
                let word = &self.words[self.next - 1];
                let text = &self.sql[word.at..word.end];
                return stop(
                    Error::new("42601", format!("duplicate trigger events specified at or near \"{text}\""))
                        .at(word.at),
                );
            }
            if event == Event::Update && self.eat("of") {
                columns = self.list(Self::name)?;
            }
            events.push(event);
            if !self.eat("or") {
                break;
            }
        }
        events.sort_by_key(|event| *event as i32);
        self.expect("on")?;
        let table = self.table()?;
        let (old_table, new_table) = self.referencing(before, &events, !columns.is_empty())?;
        let row = self.eat("for each row|for row");
        if row {
            if events.contains(&Event::Truncate) {
                return stop(Error::new("0A000", "TRUNCATE FOR EACH ROW triggers are not supported"));
            }
            if before && events.contains(&Event::Delete) {
                return self.refuse("this row trigger");
            }
        } else {
            self.eat("for each statement|for statement");
        }
        self.without("when")?;
        self.expect("execute function|procedure")?;
        let function = self.table()?;
        if !self.eat("( )") {
            return self.refuse("trigger arguments");
        }
        Ok(Statement::Trigger(table, Trigger { name, function, before, row, events, columns, old_table, new_table }))
    }

    fn referencing(
        &mut self,
        before: bool,
        events: &[super::triggers::Event],
        has_columns: bool,
    ) -> Parsed<(Option<Name>, Option<Name>)> {
        use super::triggers::Event;
        let (mut old_table, mut new_table) = (None, None);
        if self.eat("referencing") {
            if before {
                return stop(Error::new("42P17", "transition table name can only be specified for an AFTER trigger"));
            }
            if events.contains(&Event::Truncate) {
                return stop(Error::new("0A000", "TRUNCATE triggers with transition tables are not supported"));
            }
            if events.len() != 1 {
                return stop(Error::new(
                    "0A000",
                    "transition tables cannot be specified for triggers with more than one event",
                ));
            }
            if has_columns {
                return stop(Error::new(
                    "0A000",
                    "transition tables cannot be specified for triggers with column lists",
                ));
            }
            loop {
                let old = self.eat("old");
                if !old {
                    self.expect("new")?;
                }
                self.without("row")?;
                self.expect("table")?;
                self.eat("as");
                let name = self.name()?;
                if old && events[0] == Event::Insert {
                    return stop(Error::new("42P17", "OLD TABLE can only be specified for a DELETE or UPDATE trigger"));
                }
                if !old && events[0] == Event::Delete {
                    return stop(Error::new(
                        "42P17",
                        "NEW TABLE can only be specified for an INSERT or UPDATE trigger",
                    ));
                }
                let (word, slot) = if old { ("OLD", &mut old_table) } else { ("NEW", &mut new_table) };
                if slot.replace(name).is_some() {
                    return stop(Error::new("42P17", format!("{word} TABLE cannot be specified multiple times")));
                }
                if !self.is("old|new") {
                    break;
                }
            }
            if old_table == new_table {
                return stop(Error::new("42P17", "OLD TABLE name and NEW TABLE name cannot be the same"));
            }
        }
        Ok((old_table, new_table))
    }

    fn create_routine(&mut self, replace: bool) -> Parsed<Statement> {
        let name = self.table()?;
        if super::bind::is_function(&name.text)
            || matches!(name.text.as_str(), "coalesce" | "nullif" | "least" | "greatest")
        {
            return self.refuse("overriding a built-in function");
        }
        let params = if self.eat("( )") {
            vec![]
        } else {
            self.tuple(|parser| {
                let start = parser.next;
                match parser.kind() {
                    Ok(kind) if parser.is(",|)") => Ok((None, kind)),
                    _ => {
                        parser.next = start;
                        let name = parser.name()?;
                        Ok((Some(name), parser.kind()?))
                    }
                }
            })?
        };
        let mut named = std::collections::HashSet::new();
        for (param, _) in &params {
            if let Some(param) = param
                && !named.insert(&param.text)
            {
                return stop(Error::new("42P13", format!("parameter name \"{}\" used more than once", param.text)));
            }
        }
        self.expect("returns")?;
        self.without("setof")?;
        let trigger = self.eat("trigger");
        let result = if trigger { Type::Void } else { self.kind()? };
        self.expect("language")?;
        let pl = self.eat("plpgsql");
        if !pl && !self.eat("sql") {
            return self.refuse("this function language");
        }
        if trigger && (!pl || !params.is_empty()) {
            return self.refuse("this trigger function signature");
        }
        let immutable = self.eat("immutable");
        self.expect("as")?;
        let body = self.string_literal()?;
        Ok(Statement::Function(
            Box::new(super::routines::Routine {
                name,
                params,
                result,
                pl,
                immutable,
                body,
                trigger,
                owner: None,
                reads: false,
            }),
            replace,
        ))
    }

    fn scalar(&mut self, routine: &super::routines::Routine) -> Parsed<Expr> {
        let mut value = self.expr()?;
        let mut valid = true;
        value.each(&mut |part| match &part.node {
            Node::Param(n) => {
                if let Some((name, _)) = routine.params.get(n.wrapping_sub(1)) {
                    let input = name.clone().unwrap_or_else(|| Name::new(format!("${n}"), part.at));
                    part.node = Node::Column(None, input);
                } else {
                    valid = false;
                }
            }
            Node::Query(_) | Node::ArrayQuery(_) | Node::Exists(_) | Node::InQuery(..) | Node::NamedCast(..) => {
                valid = false
            }
            Node::Call(call)
                if call.over.is_some()
                    || call.filter.is_some()
                    || !call.order.is_empty()
                    || !matches!(
                        call.name.text.as_str(),
                        "abs" | "coalesce" | "length" | "upper" | "lower" | "greatest" | "least" | "nullif"
                    ) =>
            {
                valid = false
            }
            _ => {}
        });
        if valid { Ok(value) } else { self.refuse("this function expression") }
    }

    fn message(&mut self) -> Parsed<String> {
        let text = self.string_literal()?;
        if text.contains('%') {
            return self.refuse("RAISE placeholders");
        }
        Ok(text)
    }

    fn end_body(&mut self) -> Parsed<()> {
        self.eat(";");
        if !self.at_end() || self.bad.is_some() {
            return Err(self.unexpected());
        }
        Ok(())
    }

    fn body(&mut self, routine: &super::routines::Routine) -> Parsed<super::routines::Body> {
        let (mut guard, mut on_zero) = (None, None);
        if routine.pl {
            self.expect("begin")?;
            if self.eat("if") {
                let test = self.scalar(routine)?;
                self.expect("then raise exception")?;
                guard = Some((test, self.message()?));
                self.expect("; end if ;")?;
            }
            self.expect("return")?;
        } else {
            self.expect("select")?;
        }
        let value = self.scalar(routine)?;
        if routine.pl {
            self.expect(";")?;
            if self.eat("exception") {
                self.expect("when division_by_zero then return")?;
                on_zero = Some(self.scalar(routine)?);
                self.expect(";")?;
            }
            self.expect("end")?;
        }
        self.end_body()?;
        Ok(super::routines::Body { guard, value, on_zero })
    }

    fn notice(&mut self) -> Parsed<Statement> {
        let body = self.string_literal()?;
        let mut inner = Parser::new(&body);
        if !inner.eat("begin raise notice") {
            return self.refuse("this form of DO");
        }
        let message = inner.message()?;
        inner.expect("; end")?;
        inner.end_body()?;
        Ok(Statement::Notice(message))
    }
}

pub(super) fn trigger_body(routine: &super::routines::Routine) -> Result<super::triggers::Action, Error> {
    use super::triggers::Action;
    let mut parser = Parser::new(&routine.body);
    let mut read = || -> Parsed<Action> {
        parser.expect("begin")?;
        let action = if parser.eat("new .") {
            let name = parser.name()?;
            parser.expect(":=|=")?;
            let value = parser.scalar(routine)?;
            parser.expect("; return new ;")?;
            Action::Assign(name, Box::new(value))
        } else {
            let start = parser.at();
            let action = if parser.eat("insert into") {
                if routine.immutable {
                    return parser.refuse("INSERT in an immutable trigger function");
                }
                let table = parser.table()?;
                let columns = if parser.is("(") { parser.tuple(Parser::insert_column)? } else { Vec::new() };
                let rows = if parser.is("select") {
                    let mut query = parser.select()?;
                    super::triggers::check_select(&mut query).map_err(Box::new)?;
                    Rows::Select(Box::new(query))
                } else {
                    parser.expect("values")?;
                    let row = parser.tuple(|parser| parser.scalar(routine).map(Some))?;
                    Rows::Values(vec![row])
                };
                let sql = routine.body[start..parser.at()].trim_end();
                let line = routine.body[..start].bytes().filter(|&b| b == b'\n').count() + 1;
                parser.expect(";")?;
                let context = format!(
                    "SQL statement \"{sql}\"\nPL/pgSQL function {}() line {line} at SQL statement",
                    routine.name
                );
                Action::Insert(
                    Box::new(Insert {
                        table,
                        alias: None,
                        columns,
                        overriding: None,
                        rows,
                        conflict: None,
                        returning: Vec::new(),
                    }),
                    context,
                )
            } else if parser.eat("raise") {
                let exception = parser.eat("exception");
                if !exception {
                    parser.expect("notice")?;
                }
                let message = parser.string_literal()?;
                let args = if parser.eat(",") { parser.list(Parser::table)? } else { Vec::new() };
                parser.expect(";")?;
                Action::Raise { exception, message, args }
            } else {
                Action::Nothing
            };
            if parser.eat("return") {
                if !parser.eat("null ;|new ;|old ;") {
                    return parser.refuse("this statement trigger return value");
                }
            } else if !matches!(action, Action::Raise { exception: true, .. }) {
                return parser.refuse("this trigger function body");
            }
            action
        };
        parser.expect("end")?;
        parser.end_body()?;
        Ok(action)
    };
    read().map_err(|error| *error)
}
