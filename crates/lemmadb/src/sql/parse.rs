//! Words to statements, by recursive descent.
//!
//! What PostgreSQL has and LemmaDB doesn't is refused by its name, so that nobody looks for a typing error.

use super::ast::*;
pub use super::lex::statement_end;
use super::lex::{Class, Kind, LONGEST, Word, class, clip, words};
use super::types::Type;
use crate::Error;
use std::mem;

/// How high a tree of expressions can be. So whoever walks one can use recursion, and no stack overflows.
const HIGHEST: usize = 200;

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
pub(super) const SIGN: u8 = 10;
pub(super) const CAST: u8 = 11;

pub(super) const OPERATORS: [(&str, Binary, u8); 15] = [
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
    ("+", Binary::Plus, ADD),
    ("-", Binary::Minus, ADD),
    ("*", Binary::Times, MULTIPLY),
    ("/", Binary::Divide, MULTIPLY),
    ("%", Binary::Modulo, MULTIPLY),
];

/// All statements in a text, each with the byte offset where it starts.
pub fn parse(sql: &str) -> Result<Vec<(usize, Statement)>, Error> {
    let mut parser = Parser::new(sql);
    let mut statements = Vec::new();
    loop {
        while parser.eat(";") {}
        if parser.at_end() {
            return Ok(statements);
        }
        statements.push((parser.at(), parser.statement()?));
        if !parser.at_end() && !parser.is(";") {
            return Err(parser.unexpected());
        }
    }
}

/// One expression, as the catalog keeps a default or a check.
pub fn parse_expr(sql: &str) -> Result<Expr, Error> {
    let mut parser = Parser::new(sql);
    let expr = parser.expr()?;
    if parser.at_end() { Ok(expr) } else { Err(parser.unexpected()) }
}

/// The name that PostgreSQL gives to a key, a check or an index without one: the table, the columns and a
/// label, with a number if that is taken. If it is too long, the longer of the first two gets shorter.
pub(super) fn free_name(table: &str, columns: &str, label: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut number = String::new();
    loop {
        let ending = if columns.is_empty() { 1 } else { 2 } + label.len() + number.len();
        let (mut left, mut right) = (table.len(), columns.len());
        while left + right + ending > LONGEST {
            if left > right { left -= 1 } else { right -= 1 }
        }
        let gap = if columns.is_empty() { "" } else { "_" };
        let name = format!("{}{gap}{}_{label}{number}", clip(table, left), clip(columns, right));
        if !taken(&name) {
            return name;
        }
        number = (number.parse().unwrap_or(0) + 1).to_string();
    }
}

struct Parser<'a> {
    sql: &'a str,
    words: Vec<Word<'a>>,
    /// Why the words end before the text does
    bad: Option<Error>,
    next: usize,
    /// How many expressions are open around this place
    depth: usize,
    /// The height of the highest tree that was read since the innermost of them began
    height: usize,
    /// The columns that were read since someone last cleared this, for the name of a CHECK
    columns: Vec<Name>,
}

// ---- Words and names

impl<'a> Parser<'a> {
    fn new(sql: &'a str) -> Parser<'a> {
        let (words, bad) = words(sql);
        Parser { sql, words, bad, next: 0, depth: 0, height: 0, columns: Vec::new() }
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

    /// Whether a phrase comes next. It has key words and signs, with one space between them.
    fn is(&self, phrase: &str) -> bool {
        phrase.split(' ').enumerate().all(|(ahead, text)| {
            let word = self.word(ahead);
            word.text == text && matches!(word.kind, Kind::Word | Kind::Sign)
        })
    }

    fn is_any(&self, phrases: &[&str]) -> bool {
        phrases.iter().any(|phrase| self.is(phrase))
    }

    /// Takes a phrase if all of it comes next.
    fn eat(&mut self, phrase: &str) -> bool {
        let found = self.is(phrase);
        if found {
            self.next += phrase.split(' ').count();
        }
        found
    }

    fn eat_any(&mut self, phrases: &[&str]) -> bool {
        phrases.iter().any(|phrase| self.eat(phrase))
    }

    /// Takes a phrase that has to come next.
    fn expect(&mut self, phrase: &str) -> Result<(), Error> {
        phrase.split(' ').try_for_each(|word| if self.eat(word) { Ok(()) } else { Err(self.unexpected()) })
    }

    /// Takes a phrase if its first word comes next. Then the others have to follow.
    fn begins(&mut self, phrase: &str) -> Result<bool, Error> {
        let begins = phrase.split(' ').next().is_some_and(|word| self.is(word));
        if begins {
            self.expect(phrase)?;
        }
        Ok(begins)
    }

    /// PostgreSQL's error for a word that can't be here
    fn unexpected(&self) -> Error {
        let word = self.word(0);
        let message = match (word.kind, &self.bad) {
            (Kind::End, Some(error)) => return error.clone(),
            (Kind::End, None) => "syntax error at end of input".to_string(),
            _ => format!("syntax error at or near \"{}\"", &self.sql[word.at..word.end]),
        };
        Error::new("42601", message).at(word.at)
    }

    fn refuse<T>(&self, what: &str) -> Result<T, Error> {
        Err(Error::unsupported(what).at(self.at()))
    }

    /// Refuses these phrases, each of which PostgreSQL would take here.
    fn without(&self, phrases: &[&str]) -> Result<(), Error> {
        match phrases.iter().find(|phrase| self.is(phrase)) {
            Some(phrase) => self.refuse(&phrase.trim_end_matches(" (").to_uppercase()),
            None => Ok(()),
        }
    }

    /// One or more, with commas between them
    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Result<T, Error>) -> Result<Vec<T>, Error> {
        let mut all = vec![one(self)?];
        while self.eat(",") {
            all.push(one(self)?);
        }
        Ok(all)
    }

    /// The same in parentheses
    fn tuple<T>(&mut self, one: impl FnMut(&mut Self) -> Result<T, Error>) -> Result<Vec<T>, Error> {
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

    fn take_name(&mut self, most: Class) -> Result<Name, Error> {
        if !self.is_name(most) {
            return Err(self.unexpected());
        }
        let word = self.word(0);
        let name = Name { text: word.text.to_string(), at: word.at };
        self.next += 1;
        Ok(name)
    }

    fn name(&mut self) -> Result<Name, Error> {
        self.take_name(Class::Name)
    }

    /// The name of a table or an index. There is only one schema, so `public.t` is `t`.
    fn table(&mut self) -> Result<Name, Error> {
        self.without(&["only"])?;
        let name = self.name()?;
        if !self.eat(".") {
            return Ok(name);
        }
        if name.text != "public" {
            return Err(Error::unsupported("a schema other than public").at(name.at));
        }
        self.take_name(Class::Reserved)
    }

    /// `AS name`, or only the name
    fn alias(&mut self) -> Result<Option<Name>, Error> {
        if self.eat("as") || self.is_name(Class::Name) { self.name().map(Some) } else { Ok(None) }
    }
}

// ---- Statements

/// What CREATE, ALTER and DROP are also for in PostgreSQL
const OBJECTS: &str = "access method|aggregate|cast|collation|conversion|database|default|domain|event trigger|\
    extension|foreign|function|global|group|index|language|local|materialized view|operator|or replace|owned|policy|\
    procedure|publication|role|rule|schema|sequence|server|statistics|subscription|system|table|tablespace|temp|\
    temporary|text search|trigger|type|unlogged|user|view";

/// The other statements that PostgreSQL has
const STATEMENTS: &str = "analyze|call|checkpoint|close|cluster|comment|copy|deallocate|declare|discard|do|execute|\
    fetch|grant|listen|load|lock|merge|move|notify|prepare|reassign|refresh|reindex|release|revoke|savepoint|\
    truncate|unlisten";

impl Parser<'_> {
    fn statement(&mut self) -> Result<Statement, Error> {
        if self.is_any(&["(", "select", "with", "values", "table"]) {
            return Ok(Statement::Select(Box::new(self.select()?)));
        }
        if self.word(0).kind != Kind::Word {
            return Err(self.unexpected());
        }
        match &self.word(0).text.to_string()[..] {
            "insert" => self.insert().map(Statement::Insert),
            "update" => self.update().map(Statement::Update),
            "delete" => self.delete().map(Statement::Delete),
            "begin" | "start" => self.begin(),
            "commit" | "end" | "rollback" | "abort" => self.finish(),
            "create" => self.create(),
            "drop" => self.drop_objects(),
            "alter" => {
                self.next += 1;
                Err(self.object("ALTER"))
            }
            "set" => self.set(),
            "reset" | "show" => self.reset_or_show(),
            "vacuum" => self.vacuum(),
            "explain" => self.explain(),
            word if STATEMENTS.split('|').any(|other| other == word) => self.refuse(&word.to_uppercase()),
            _ => Err(self.unexpected()),
        }
    }

    /// The error for a kind of object that LemmaDB doesn't have, or for a word that is no kind of object
    fn object(&self, verb: &str) -> Error {
        match OBJECTS.split('|').find(|object| self.is(object)) {
            Some(object) => Error::unsupported(format!("{verb} {}", object.to_uppercase())).at(self.at()),
            None => self.unexpected(),
        }
    }

    fn begin(&mut self) -> Result<Statement, Error> {
        if self.eat("begin") {
            self.eat_any(&["work", "transaction"]);
        } else {
            self.expect("start transaction")?;
        }
        Ok(Statement::Begin(self.modes()?))
    }

    fn finish(&mut self) -> Result<Statement, Error> {
        let commit = self.is_any(&["commit", "end"]);
        self.next += 1;
        self.without(&["prepared"])?;
        self.eat_any(&["work", "transaction"]);
        if self.is("to") {
            return self.refuse("SAVEPOINT");
        }
        self.without(&["and chain"])?;
        self.begins("and no chain")?;
        Ok(if commit { Statement::Commit } else { Statement::Rollback })
    }

    /// What a transaction can be, with commas or without. The last isolation level counts.
    fn modes(&mut self) -> Result<Option<Isolation>, Error> {
        let mut isolation = None;
        let mut comma = false;
        loop {
            self.without(&["read only"])?;
            if self.begins("isolation level")? {
                isolation = Some(self.isolation()?);
            } else if !(self.begins("read write")? || self.eat("deferrable") || self.begins("not deferrable")?) {
                return if comma { Err(self.unexpected()) } else { Ok(isolation) };
            }
            comma = self.eat(",");
        }
    }

    fn isolation(&mut self) -> Result<Isolation, Error> {
        if self.is("serializable") {
            let why = "The engine compares what transactions write and not what they read, so it allows write skew.";
            let error = Error::unsupported("SERIALIZABLE").detail(why).hint("Use REPEATABLE READ.");
            return Err(error.at(self.at()));
        }
        if self.begins("repeatable read")? {
            return Ok(Isolation::RepeatableRead);
        }
        // PostgreSQL makes no difference between these two either.
        self.expect("read")?;
        if self.eat_any(&["committed", "uncommitted"]) { Ok(Isolation::ReadCommitted) } else { Err(self.unexpected()) }
    }

    fn set(&mut self) -> Result<Statement, Error> {
        self.expect("set")?;
        let at = self.at();
        let known = |name: &str| Name { text: name.to_string(), at };
        let default = self.eat("session characteristics as");
        if !default {
            self.eat_any(&["session", "local"]);
        }
        self.without(&["authorization", "constraints", "role"])?;
        if default || self.is("transaction") {
            self.expect("transaction")?;
            return Ok(match (self.modes()?, default) {
                (None, _) => return self.refuse("SET TRANSACTION without ISOLATION LEVEL"),
                (Some(isolation), false) => Statement::SetIsolation(isolation),
                (Some(isolation), true) => {
                    Statement::Set(known("default_transaction_isolation"), Some(isolation.to_string()))
                }
            });
        }
        let name = if self.eat("names") {
            known("client_encoding")
        } else if self.eat("time zone") {
            known("timezone")
        } else {
            let name = self.setting_name()?;
            if !self.eat("=") {
                self.expect("to")?;
            }
            name
        };
        if self.eat("default") || name.text == "timezone" && self.eat("local") {
            return Ok(Statement::Set(name, None));
        }
        Ok(Statement::Set(name, Some(self.list(Self::setting)?.join(", "))))
    }

    /// A name such as `work_mem` or `app.user`
    fn setting_name(&mut self) -> Result<Name, Error> {
        let mut name = self.name()?;
        while self.eat(".") {
            name.text = format!("{}.{}", name.text, self.name()?.text);
        }
        Ok(name)
    }

    fn setting(&mut self) -> Result<String, Error> {
        let sign = if self.eat("-") { "-" } else { "" };
        let word = self.word(0);
        let is_value = match word.kind {
            Kind::Number => true,
            Kind::Text => sign.is_empty(),
            _ => sign.is_empty() && (self.is_name(Class::Function) || self.is_any(&["on", "true", "false"])),
        };
        if !is_value {
            return Err(self.unexpected());
        }
        let value = format!("{sign}{}", word.text);
        self.next += 1;
        Ok(value)
    }

    fn reset_or_show(&mut self) -> Result<Statement, Error> {
        let reset = self.is("reset");
        self.next += 1;
        self.without(&["session authorization"])?;
        let at = self.at();
        let name = if self.eat("time zone") {
            Name { text: "timezone".to_string(), at }
        } else if self.eat("transaction isolation level") {
            Name { text: "transaction_isolation".to_string(), at }
        } else if self.eat("all") {
            Name { text: "all".to_string(), at }
        } else {
            self.setting_name()?
        };
        Ok(if reset { Statement::Set(name, None) } else { Statement::Show(name) })
    }

    fn vacuum(&mut self) -> Result<Statement, Error> {
        self.expect("vacuum")?;
        self.eat("full");
        self.without(&["(", "freeze", "verbose"])?;
        // There are no statistics that this could renew.
        self.eat("analyze");
        if self.is_name(Class::Name) {
            self.list(Self::table)?;
        }
        Ok(Statement::Vacuum)
    }

    fn explain(&mut self) -> Result<Statement, Error> {
        self.expect("explain")?;
        self.without(&["analyze", "verbose"])?;
        if self.is("(") && !self.eat("( costs off )") && !self.is("( select") {
            return self.refuse("EXPLAIN with an option other than COSTS OFF");
        }
        if !self.is_any(&["(", "select", "insert", "update", "delete", "with", "values", "table"]) {
            return Err(self.unexpected());
        }
        Ok(Statement::Explain(Box::new(self.statement()?)))
    }
}

// ---- Tables and indexes

/// The types that people use and LemmaDB doesn't have
const OTHER_TYPES: &str = "numeric|decimal|dec|real|float4|char|character|bpchar|nchar|national|name|time|timetz|\
    interval|json|jsonb|xml|money|inet|cidr|macaddr|bit|varbit|oid|regclass|point|tsvector|tsquery";

impl Parser<'_> {
    fn create(&mut self) -> Result<Statement, Error> {
        self.expect("create")?;
        if self.eat("table") {
            return self.create_table().map(Statement::CreateTable);
        }
        let unique = self.eat("unique");
        if unique && !self.is("index") {
            return Err(self.unexpected());
        }
        if self.eat("index") {
            self.create_index(unique).map(Statement::CreateIndex)
        } else {
            Err(self.object("CREATE"))
        }
    }

    fn drop_objects(&mut self) -> Result<Statement, Error> {
        self.expect("drop")?;
        let table = self.eat("table");
        if !table && !self.eat("index") {
            return Err(self.object("DROP"));
        }
        self.without(&["concurrently"])?;
        let if_exists = self.eat("if exists");
        let names = self.list(Self::table)?;
        // Nothing can depend on a table yet, so these do the same.
        self.eat_any(&["cascade", "restrict"]);
        let drop = Drop { names, if_exists };
        Ok(if table { Statement::DropTable(drop) } else { Statement::DropIndex(drop) })
    }

    fn create_index(&mut self, unique: bool) -> Result<CreateIndex, Error> {
        self.without(&["concurrently"])?;
        let if_not_exists = self.eat("if not exists");
        let name = if self.is("on") && !if_not_exists { None } else { Some(self.name()?) };
        self.expect("on")?;
        let table = self.table()?;
        if self.eat("using") && !self.eat("btree") {
            return self.refuse("an index method other than btree");
        }
        let columns = self.tuple(|parser| {
            if parser.is("(") || parser.word(1).text == "(" {
                return parser.refuse("an index on an expression");
            }
            let name = parser.name()?;
            parser.eat("asc");
            parser.eat("nulls last");
            parser.without(&["collate", "desc", "nulls first"])?;
            if parser.is_name(Class::Name) { parser.refuse("an operator class") } else { Ok(name) }
        })?;
        self.eat("nulls distinct");
        self.without(&["include", "nulls not distinct", "tablespace", "where", "with"])?;
        Ok(CreateIndex { name, if_not_exists, unique, table, columns })
    }

    fn create_table(&mut self) -> Result<CreateTable, Error> {
        let if_not_exists = self.eat("if not exists");
        let name = self.table()?;
        self.without(&["as", "of", "partition of"])?;
        let mut table = CreateTable { name, if_not_exists, columns: vec![], keys: vec![], checks: vec![] };
        if self.is("( )") {
            return self.refuse("a table without columns");
        }
        self.tuple(|parser| {
            parser.without(&["exclude (", "exclude using", "foreign key", "like", "not null"])?;
            if parser.constraint(&mut table, None)? { Ok(()) } else { parser.column(&mut table) }
        })?;
        self.without(&["as", "inherits", "on commit", "partition by", "tablespace", "using", "with", "without"])?;
        settle_keys(&mut table);
        Ok(table)
    }

    fn column(&mut self, table: &mut CreateTable) -> Result<(), Error> {
        let name = self.name()?;
        let (kind, identity) = if self.eat_any(&["serial", "serial4"]) {
            (Type::Int4, Some(Identity::ByDefault))
        } else if self.eat_any(&["bigserial", "serial8"]) {
            (Type::Int8, Some(Identity::ByDefault))
        } else if self.eat_any(&["smallserial", "serial2"]) {
            (Type::Int2, Some(Identity::ByDefault))
        } else {
            (self.kind()?, None)
        };
        table.columns.push(ColumnDef { name, kind, not_null: identity.is_some(), default: None, identity });
        let mut null = false;
        while self.constraint(table, Some(&mut null))? {}
        Ok(())
    }

    /// Takes a constraint if one comes next. It is about the last column, whose NULL is kept in `null`, or
    /// about the table if there is no `null`.
    fn constraint(&mut self, table: &mut CreateTable, null: Option<&mut bool>) -> Result<bool, Error> {
        let at = self.at();
        let named = self.eat("constraint");
        let name = if named { self.name()? } else { Name { text: String::new(), at } };
        self.without(&["collate", "deferrable", "exclude using", "foreign key", "not deferrable", "references"])?;
        let primary = self.begins("primary key")?;
        if primary || self.eat("unique") {
            self.eat("nulls distinct");
            self.without(&["nulls not distinct"])?;
            let columns = match (&null, table.columns.last_mut()) {
                (Some(_), Some(column)) => {
                    column.not_null |= primary;
                    vec![column.name.clone()]
                }
                _ => self.tuple(Self::name)?,
            };
            if primary && table.keys.iter().any(|key| key.primary) {
                let message = format!("multiple primary keys for table \"{}\" are not allowed", table.name.text);
                return Err(Error::new("42P16", message).at(at));
            }
            table.keys.push(Key { name, columns, primary });
        } else if self.eat("check") {
            self.check(table, name)?;
        } else if let Some(null) = null {
            return self.column_constraint(table, null, at, named);
        } else {
            return if named { Err(self.unexpected()) } else { Ok(false) };
        }
        self.without(&["deferrable", "include", "initially", "no inherit", "not deferrable", "not enforced", "with"])?;
        Ok(true)
    }

    fn check(&mut self, table: &mut CreateTable, mut name: Name) -> Result<(), Error> {
        self.columns.clear();
        self.expect("(")?;
        let expr = self.expr()?;
        self.expect(")")?;
        let taken = |name: &str| table.checks.iter().any(|check| check.name.text == name);
        if name.text.is_empty() {
            // The name has the column in it if there is only one.
            let column = self.columns.first().filter(|first| self.columns.iter().all(|other| other == *first));
            name.text = free_name(&table.name.text, column.map_or("", |column| &column.text), "check", taken);
        } else if taken(&name.text) {
            let message = format!("check constraint \"{}\" already exists", name.text);
            return Err(Error::new("42710", message));
        }
        table.checks.push(Check { name, expr });
        Ok(())
    }

    /// NOT NULL, NULL, DEFAULT or GENERATED, which only a column can have
    fn column_constraint(
        &mut self,
        table: &mut CreateTable,
        null: &mut bool,
        at: usize,
        named: bool,
    ) -> Result<bool, Error> {
        let column = table.columns.last_mut().expect("the column was added first");
        let mut wrong = None;
        if self.begins("not null")? {
            column.not_null = true;
        } else if self.eat("null") {
            *null = true;
        } else if self.eat("default") {
            // PostgreSQL's grammar can't tell a NOT here from the one of NOT NULL.
            let default = if self.is("not") { Err(self.unexpected()) } else { self.operators(COMPARE) };
            if column.default.replace(default?).is_some() {
                wrong = Some("multiple default values specified");
            }
        } else if self.eat("generated") {
            if column.identity.replace(self.identity()?).is_some() {
                wrong = Some("multiple identity specifications");
            }
            column.not_null = true;
            if !matches!(column.kind, Type::Int2 | Type::Int4 | Type::Int8) {
                return Err(Error::new("22023", "identity column type must be smallint, integer, or bigint"));
            }
        } else {
            return if named { Err(self.unexpected()) } else { Ok(false) };
        }
        if column.default.is_some() && column.identity.is_some() {
            wrong = Some("both default and identity specified");
        }
        if *null && column.not_null {
            wrong = Some("conflicting NULL/NOT NULL declarations");
        }
        let Some(wrong) = wrong else { return Ok(true) };
        let message = format!("{wrong} for column \"{}\" of table \"{}\"", column.name.text, table.name.text);
        Err(Error::new("42601", message).at(at))
    }

    fn identity(&mut self) -> Result<Identity, Error> {
        let always = self.eat("always");
        if !always {
            self.expect("by default")?;
        }
        self.expect("as")?;
        if self.is("(") {
            return self.refuse("a generated column");
        }
        self.expect("identity")?;
        if self.is("(") {
            return self.refuse("an option of an identity");
        }
        Ok(if always { Identity::Always } else { Identity::ByDefault })
    }

    fn kind(&mut self) -> Result<Type, Error> {
        let at = self.at();
        self.eat("pg_catalog .");
        let long = ["character varying", "double precision", "timestamp with time zone", "timestamp without time zone"];
        let name = match long.iter().find(|name| self.eat(name)) {
            Some(name) => name.to_string(),
            None => self.take_name(Class::Function)?.text,
        };
        let Some(kind) = Type::named(&name) else {
            if OTHER_TYPES.split('|').any(|other| other == name) {
                return Err(Error::unsupported(format!("the type {name}")).at(at));
            }
            return Err(Error::new("42704", format!("type \"{name}\" does not exist")).at(at));
        };
        if self.is_any(&["[", "array"]) {
            return self.refuse("an array");
        }
        if !self.eat("(") {
            return Ok(kind);
        }
        if kind != Type::Varchar(None) {
            return Err(Error::unsupported(format!("an argument of the type {name}")).at(at));
        }
        let Ok(length) = self.word(0).text.parse::<i64>() else { return Err(self.unexpected()) };
        self.next += 1;
        self.expect(")")?;
        let wrong = |message| Err(Error::new("22023", message).at(at));
        match length {
            ..=0 => wrong("length for type varchar must be at least 1"),
            1..=10_485_760 => Ok(Type::Varchar(Some(length as u32))),
            _ => wrong("length for type varchar cannot exceed 10485760"),
        }
    }
}

/// Puts the primary key first and makes one key of two with the same columns, as PostgreSQL does. Those
/// without a name get one then, and the columns of the primary key can't be NULL.
fn settle_keys(table: &mut CreateTable) {
    let mut written = mem::take(&mut table.keys);
    written.sort_by_key(|key| !key.primary);
    for key in written {
        match table.keys.iter_mut().find(|other| other.columns == key.columns) {
            Some(other) if other.name.text.is_empty() => other.name = key.name,
            Some(_) => {}
            None => table.keys.push(key),
        }
    }
    for at in 0..table.keys.len() {
        let key = &table.keys[at];
        for column in table.columns.iter_mut().filter(|column| key.columns.contains(&column.name)) {
            column.not_null |= key.primary;
        }
        if key.name.text.is_empty() {
            let columns: Vec<&str> = key.columns.iter().map(|name| &name.text[..]).collect();
            let (columns, label) = if key.primary { (String::new(), "pkey") } else { (columns.join("_"), "key") };
            let taken = |name: &str| table.keys.iter().any(|key| key.name.text == name);
            table.keys[at].name.text = free_name(&table.name.text, &columns, label, taken);
        }
    }
}

// ---- Queries and changes

/// A label needs AS in front of it if it is one of these words, which could also go on with the query.
const NEEDS_AS: &str = "array|as|char|character|create|day|except|fetch|filter|for|from|grant|group|having|hour|\
    intersect|into|isnull|limit|minute|month|notnull|offset|on|order|over|overlaps|precision|returning|second|to|\
    union|varying|where|window|with|within|without|year";

/// What looks like a call and has a grammar of its own in PostgreSQL
const SPECIAL: &str = "all|any|exists|extract|grouping|json_object|normalize|overlay|position|row|some|treat|trim";

/// What stands without parentheses and isn't here
const BARE: &str = "array|current_catalog|current_role|current_schema|current_time|current_user|localtime|\
    localtimestamp|session_user|system_user|user";

pub(super) fn is_special(word: &str) -> bool {
    SPECIAL.split('|').any(|special| special == word)
}

/// How a query can begin behind a parenthesis
const QUERIES: [&str; 5] = ["( select", "( with", "( values (", "( table", "( ( select"];

impl Parser<'_> {
    fn select(&mut self) -> Result<Select, Error> {
        let mut open = 0;
        while self.eat("(") {
            open += 1;
        }
        self.without(&["table", "with"])?;
        if self.is("values") {
            return self.refuse("VALUES outside of INSERT");
        }
        self.expect("select")?;
        let distinct = self.eat("distinct");
        if distinct && self.is("on") {
            return self.refuse("DISTINCT ON");
        }
        // A query without columns gives rows with nothing in them.
        let ends = [";", ")", "from", "where", "group", "having", "order", "limit", "offset", "fetch"];
        let none = !distinct && !self.eat("all") && (self.at_end() || self.is_any(&ends));
        let items = if none { Vec::new() } else { self.list(Self::item)? };
        self.without(&["into"])?;
        let from = if self.eat("from") { self.from()? } else { Vec::new() };
        let filter = self.optional("where")?;
        let group = if self.begins("group by")? { self.group()? } else { Vec::new() };
        let having = self.optional("having")?;
        self.without(&["except", "intersect", "union", "window"])?;
        let order = if self.begins("order by")? { self.list(Self::order)? } else { Vec::new() };
        let (limit, offset) = self.limits()?;
        self.without(&["for update", "for no key update", "for share", "for key share"])?;
        if open > 0 {
            (0..open).try_for_each(|_| self.expect(")"))?;
            if self.is_any(&["except", "fetch", "for", "intersect", "limit", "offset", "order", "union"]) {
                return self.refuse("a clause behind a query in parentheses");
            }
        }
        Ok(Select { distinct, items, from, filter, group, having, order, limit, offset })
    }

    /// The expression behind this word, if the word comes next
    fn optional(&mut self, word: &str) -> Result<Option<Expr>, Error> {
        if self.eat(word) { self.expr().map(Some) } else { Ok(None) }
    }

    fn item(&mut self) -> Result<Item, Error> {
        if self.eat("*") {
            return Ok(Item::All);
        }
        if self.word(1).text == "." && self.word(2).text == "*" {
            let table = self.name()?;
            self.next += 2;
            return Ok(Item::AllOf(table));
        }
        let expr = self.expr()?;
        let bare = self.is_name(Class::Reserved) && !NEEDS_AS.split('|').any(|word| self.is(word));
        let label = if self.eat("as") || bare { Some(self.take_name(Class::Reserved)?) } else { None };
        Ok(Item::Expr(expr, label))
    }

    fn from(&mut self) -> Result<Vec<Join>, Error> {
        let mut joins = vec![Join { kind: JoinKind::Cross, source: self.source()?, on: None }];
        loop {
            self.without(&["full", "natural", "right"])?;
            let kind = if self.eat(",") || self.begins("cross join")? {
                JoinKind::Cross
            } else if self.eat("join") || self.begins("inner join")? {
                JoinKind::Inner
            } else if self.eat("left outer join") || self.begins("left join")? {
                JoinKind::Left
            } else {
                return Ok(joins);
            };
            let source = self.source()?;
            let mut on = None;
            if kind != JoinKind::Cross {
                self.without(&["using"])?;
                if self.is_any(&["cross", "full", "inner", "join", "left", "natural", "right"]) {
                    return self.refuse("a join inside of a join");
                }
                self.expect("on")?;
                on = Some(self.expr()?);
            }
            joins.push(Join { kind, source, on });
        }
    }

    fn source(&mut self) -> Result<Source, Error> {
        if self.is_any(&QUERIES) {
            return self.refuse("a subquery");
        }
        if self.is("(") {
            return self.refuse("a join in parentheses");
        }
        self.without(&["lateral", "rows from"])?;
        let from = if self.word(1).text == "(" {
            let name = self.take_name(Class::Function)?;
            let args = if self.eat("( )") { Vec::new() } else { self.tuple(Self::expr)? };
            From::Call(name, args)
        } else {
            From::Table(self.table()?)
        };
        self.without(&["tablesample", "with ordinality"])?;
        let alias = self.alias()?;
        if alias.is_some() && self.is("(") {
            return self.refuse("a list of columns behind an alias");
        }
        Ok(Source { from, alias })
    }

    fn group(&mut self) -> Result<Vec<Expr>, Error> {
        self.without(&["all", "distinct"])?;
        self.list(|parser| {
            parser.without(&["cube (", "grouping sets", "rollup ("])?;
            parser.expr()
        })
    }

    fn order(&mut self) -> Result<Order, Error> {
        let expr = self.expr()?;
        self.without(&["using"])?;
        let descending = self.eat("desc");
        if !descending {
            self.eat("asc");
        }
        let first = self.eat("nulls first");
        let nulls_first = if first || self.eat("nulls last") { Some(first) } else { None };
        Ok(Order { expr, descending, nulls_first })
    }

    /// LIMIT or FETCH FIRST, and OFFSET, which can come in either order
    fn limits(&mut self) -> Result<(Option<Expr>, Option<Expr>), Error> {
        let (mut limit, mut offset) = (None, None);
        let mut limited = false;
        loop {
            if !limited && self.eat("limit") {
                limit = if self.eat("all") { None } else { Some(self.expr()?) };
                limited = true;
            } else if !limited && self.eat("fetch") {
                limit = Some(self.fetch()?);
                limited = true;
            } else if offset.is_none() && self.eat("offset") {
                offset = Some(self.expr()?);
                self.eat_any(&["row", "rows"]);
            } else {
                return Ok((limit, offset));
            }
        }
    }

    /// `FIRST 5 ROWS ONLY`, where one row needs no number
    fn fetch(&mut self) -> Result<Expr, Error> {
        if !self.eat_any(&["first", "next"]) {
            return Err(self.unexpected());
        }
        let one = Expr { node: Node::Int(1), at: self.at() };
        let limit = if self.is_any(&["row", "rows"]) { one } else { self.operators(SIGN)? };
        if !self.eat_any(&["row", "rows"]) {
            return Err(self.unexpected());
        }
        self.without(&["with ties"])?;
        self.expect("only")?;
        Ok(limit)
    }

    fn insert(&mut self) -> Result<Insert, Error> {
        self.expect("insert into")?;
        let table = self.table()?;
        if self.is("as") {
            return self.refuse("an alias in INSERT");
        }
        let columns = if self.is("(") && !self.is_any(&QUERIES) { self.tuple(Self::name)? } else { Vec::new() };
        self.without(&["overriding"])?;
        let rows = if self.begins("default values")? {
            Rows::Defaults
        } else if self.eat("values") {
            Rows::Values(self.list(|parser| parser.tuple(Self::value))?)
        } else {
            Rows::Select(Box::new(self.select()?))
        };
        let conflict = if self.is("on") { Some(self.conflict()?) } else { None };
        Ok(Insert { table, columns, rows, conflict, returning: self.returning()? })
    }

    /// An expression, or `None` for DEFAULT
    fn value(&mut self) -> Result<Option<Expr>, Error> {
        if self.eat("default") { Ok(None) } else { self.expr().map(Some) }
    }

    fn conflict(&mut self) -> Result<Conflict, Error> {
        let at = self.at();
        self.expect("on conflict")?;
        self.without(&["on constraint"])?;
        let columns = if self.is("(") { self.tuple(Self::name)? } else { Vec::new() };
        self.without(&["where"])?;
        self.expect("do")?;
        if self.eat("nothing") {
            return Ok(Conflict { columns, update: None });
        }
        self.expect("update set")?;
        if columns.is_empty() {
            let message = "ON CONFLICT DO UPDATE requires inference specification or constraint name";
            return Err(Error::new("42601", message).hint("For example, ON CONFLICT (column_name).").at(at));
        }
        let set = self.list(Self::assign)?;
        Ok(Conflict { columns, update: Some((set, self.optional("where")?)) })
    }

    fn assign(&mut self) -> Result<Assign, Error> {
        if self.is("(") {
            return self.refuse("a list of columns in SET");
        }
        let column = self.name()?;
        self.expect("=")?;
        Ok(Assign { column, value: self.value()? })
    }

    fn update(&mut self) -> Result<Update, Error> {
        self.expect("update")?;
        let table = self.table()?;
        let alias = if self.is("set") { None } else { self.alias()? };
        self.expect("set")?;
        let set = self.list(Self::assign)?;
        self.without(&["from", "where current of"])?;
        Ok(Update { table, alias, set, filter: self.optional("where")?, returning: self.returning()? })
    }

    fn delete(&mut self) -> Result<Delete, Error> {
        self.expect("delete from")?;
        let table = self.table()?;
        let alias = self.alias()?;
        self.without(&["using", "where current of"])?;
        Ok(Delete { table, alias, filter: self.optional("where")?, returning: self.returning()? })
    }

    fn returning(&mut self) -> Result<Vec<Item>, Error> {
        if !self.eat("returning") {
            return Ok(Vec::new());
        }
        self.without(&["with"])?;
        self.list(Self::item)
    }
}

// ---- Expressions

impl Parser<'_> {
    fn expr(&mut self) -> Result<Expr, Error> {
        self.operators(OR)
    }

    fn too_deep(&self) -> Error {
        Error::new("54001", "stack depth limit exceeded").at(self.at())
    }

    /// A node above all that the innermost open expression has read
    fn node(&mut self, at: usize, node: Node) -> Result<Expr, Error> {
        self.height += 1;
        if self.height > HIGHEST { Err(self.too_deep()) } else { Ok(Expr { node, at }) }
    }

    /// Operands with operators between them, as far as those bind at least as tightly as `least`
    fn operators(&mut self, least: u8) -> Result<Expr, Error> {
        if self.depth == HIGHEST {
            return Err(self.too_deep());
        }
        self.depth += 1;
        let outer = mem::take(&mut self.height);
        let mut left = self.operand()?;
        // Of two operators like those in `a < b < c`, none goes first. So the second one is an error.
        let mut once = 0;
        loop {
            let level = self.level()?;
            if level == 0 || level < least {
                break;
            }
            if level == once {
                return Err(self.unexpected());
            }
            left = self.operator(left, level)?;
            let open =
                matches!(left.node, Node::Binary(..) | Node::Between(..) | Node::Like(..) | Node::IsDistinct(..));
            once = if open && (IS..=MATCH).contains(&level) { level } else { 0 };
        }
        self.height = self.height.max(outer);
        self.depth -= 1;
        Ok(left)
    }

    fn binary(&self) -> Option<(Binary, u8)> {
        OPERATORS.iter().find(|(text, _, _)| self.is(text)).map(|(_, operator, level)| (*operator, *level))
    }

    /// How tightly the operator that comes next binds, or 0 if there is none
    fn level(&self) -> Result<u8, Error> {
        if let Some((_, level)) = self.binary() {
            return Ok(level);
        }
        self.without(&[
            "at local",
            "at time zone",
            "collate",
            "operator (",
            "overlaps",
            "similar to",
            "not similar to",
        ])?;
        self.other_operator()?;
        let not = usize::from(self.is("not"));
        let word = self.word(not);
        Ok(match &word.text[..] {
            _ if word.kind == Kind::Quoted => 0,
            "between" | "in" | "like" | "ilike" => MATCH,
            "is" | "isnull" | "notnull" if not == 0 => IS,
            "::" if not == 0 => CAST,
            _ => 0,
        })
    }

    /// Refuses an operator that PostgreSQL has, or could have.
    fn other_operator(&self) -> Result<(), Error> {
        let word = self.word(0);
        if word.kind != Kind::Sign || self.binary().is_some() || matches!(&word.text[..], "=>") {
            return Ok(());
        }
        if self.is("[") {
            return self.refuse("an array");
        }
        let is_operator = word.text.starts_with(|sign| "~!@#^&|`?+-*/%<>=".contains(sign));
        if is_operator { self.refuse(&format!("the operator {}", word.text)) } else { Ok(()) }
    }

    /// What an operator makes of the expression on its left and of what comes behind it
    fn operator(&mut self, left: Expr, level: u8) -> Result<Expr, Error> {
        if level == OR || level == AND {
            return self.chain(left, level);
        }
        let at = self.at();
        let left = Box::new(left);
        let node = if let Some((operator, _)) = self.binary() {
            self.next += 1;
            Node::Binary(operator, left, Box::new(self.operators(level + 1)?))
        } else if self.eat("::") {
            Node::Cast(left, self.kind()?)
        } else if level == IS {
            self.test(left)?
        } else {
            self.matching(left)?
        };
        self.node(at, node)
    }

    /// `a AND b AND c`, or the same with OR. The tree is as low as it can be, so that a chain can be long.
    fn chain(&mut self, first: Expr, level: u8) -> Result<Expr, Error> {
        let (word, operator) = if level == OR { ("or", Binary::Or) } else { ("and", Binary::And) };
        let mut terms = vec![(0, first)];
        while self.is(word) {
            let at = self.at();
            self.next += 1;
            terms.push((at, self.operators(level + 1)?));
        }
        while terms.len() > 1 {
            let mut pairs = Vec::with_capacity(terms.len().div_ceil(2));
            let mut rest = terms.into_iter();
            while let Some((before, left)) = rest.next() {
                pairs.push(match rest.next() {
                    Some((at, right)) => {
                        (before, Expr { node: Node::Binary(operator, Box::new(left), Box::new(right)), at })
                    }
                    None => (before, left),
                });
            }
            terms = pairs;
            self.height += 1;
        }
        if self.height > HIGHEST { Err(self.too_deep()) } else { Ok(terms.remove(0).1) }
    }

    /// IS and what can be behind it
    fn test(&mut self, left: Box<Expr>) -> Result<Node, Error> {
        if self.eat_any(&["isnull", "is null"]) {
            return Ok(Node::IsNull(left, false));
        }
        if self.eat_any(&["notnull", "is not null"]) {
            return Ok(Node::IsNull(left, true));
        }
        self.expect("is")?;
        let not = self.eat("not");
        self.without(&["document", "json", "normalized", "unknown"])?;
        let yes = self.eat("true");
        if yes || self.eat("false") {
            return Ok(Node::IsBool(left, yes, not));
        }
        self.expect("distinct from")?;
        Ok(Node::IsDistinct(left, Box::new(self.operators(IS + 1)?), not))
    }

    fn matching(&mut self, left: Box<Expr>) -> Result<Node, Error> {
        let not = self.eat("not");
        if self.eat("in") {
            if self.is_any(&QUERIES) {
                return self.refuse("a subquery");
            }
            return Ok(Node::In(left, self.tuple(Self::expr)?, not));
        }
        if self.eat("between") {
            self.without(&["symmetric"])?;
            self.eat("asymmetric");
            let low = Box::new(self.operators(COMPARE)?);
            self.expect("and")?;
            return Ok(Node::Between(left, low, Box::new(self.operators(MATCH + 1)?), not));
        }
        let any_case = self.is("ilike");
        self.next += 1;
        let pattern = Box::new(self.operators(MATCH + 1)?);
        self.without(&["escape"])?;
        Ok(Node::Like(left, pattern, not, any_case))
    }

    /// An operand, with NOT or the signs in front of it
    fn operand(&mut self) -> Result<Expr, Error> {
        let at = self.at();
        if self.eat("not") {
            let inner = Box::new(self.operators(NOT)?);
            return self.node(at, Node::Not(inner));
        }
        if self.eat("-") {
            let inner = self.operators(SIGN)?;
            return match negative(&inner.node) {
                Some(node) => Ok(Expr { node, at }),
                None => self.node(at, Node::Minus(Box::new(inner))),
            };
        }
        if self.eat("+") {
            let inner = self.operators(SIGN)?;
            let number = matches!(inner.node, Node::Int(_) | Node::Decimal(_));
            return if number { Ok(inner) } else { Err(Error::unsupported("+ in front of an expression").at(at)) };
        }
        if self.is_any(&QUERIES) {
            return self.refuse("a subquery");
        }
        if self.eat("(") {
            let inner = self.expr()?;
            if self.is(",") {
                return self.refuse("a row as a value");
            }
            self.expect(")")?;
            return if self.is(".") { self.refuse("a field of a value") } else { Ok(inner) };
        }
        let word = self.word(0);
        let node = match (word.kind, &word.text[..]) {
            (Kind::Number, text) => number(text.to_string()),
            (Kind::Text, text) => Node::Text(text.to_string()),
            (Kind::Param, text) => Node::Param(text.parse().expect("the lexer has checked the number")),
            (Kind::Word, "null") => Node::Null,
            (Kind::Word, "true") => Node::Bool(true),
            (Kind::Word, "false") => Node::Bool(false),
            (Kind::Word, "case") => return self.case(),
            (Kind::Word, "cast") => return self.cast(),
            (Kind::Word | Kind::Quoted, _) => return self.column_or_call(),
            _ => return Err(self.other_operator().err().unwrap_or_else(|| self.unexpected())),
        };
        self.next += 1;
        self.node(at, node)
    }

    fn case(&mut self) -> Result<Expr, Error> {
        let at = self.at();
        self.expect("case")?;
        let operand = if self.is("when") { None } else { Some(Box::new(self.expr()?)) };
        let mut arms = Vec::new();
        while arms.is_empty() || self.is("when") {
            self.expect("when")?;
            let test = self.expr()?;
            self.expect("then")?;
            arms.push((test, self.expr()?));
        }
        let otherwise = self.optional("else")?.map(Box::new);
        self.expect("end")?;
        self.node(at, Node::Case(operand, arms, otherwise))
    }

    fn cast(&mut self) -> Result<Expr, Error> {
        let at = self.at();
        self.expect("cast (")?;
        let inner = Box::new(self.expr()?);
        self.expect("as")?;
        let kind = self.kind()?;
        self.expect(")")?;
        self.node(at, Node::Cast(inner, kind))
    }

    fn column_or_call(&mut self) -> Result<Expr, Error> {
        let at = self.at();
        // `date '2026-01-01'` is a cast too, and so with any other type.
        let long = ["character varying", "double precision", "timestamp with time zone", "timestamp without time zone"];
        let words = long.iter().find(|name| self.is(name)).map_or(1, |name| name.split(' ').count());
        if self.word(words).kind == Kind::Text {
            let kind = self.kind()?;
            let literal = Box::new(self.operand()?);
            return self.node(at, Node::Cast(literal, kind));
        }
        if self.is_any(&["current_date", "current_timestamp"]) {
            let name = self.take_name(Class::Reserved)?;
            self.without(&["("])?;
            return self.node(at, Node::Call(Call { name, args: Vec::new(), star: false, distinct: false }));
        }
        let word = &self.word(0).text;
        if self.word(0).kind == Kind::Word
            && (BARE.split('|').any(|bare| bare == word) || self.word(1).text == "(" && is_special(word))
        {
            return self.refuse(&word.to_uppercase());
        }
        if self.is("pg_catalog .") && self.word(3).text == "(" {
            self.next += 2;
        }
        if self.word(1).text == "(" {
            let name = self.take_name(Class::Function)?;
            return self.call(name);
        }
        let mut name = self.name()?;
        let mut table = None;
        if self.eat(".") {
            if self.is("*") {
                return self.refuse("a row as a value");
            }
            table = Some(mem::replace(&mut name, self.take_name(Class::Reserved)?));
            if self.is(".") {
                return self.refuse("a schema in front of a column");
            }
        }
        self.columns.push(name.clone());
        self.node(at, Node::Column(table, name))
    }

    fn call(&mut self, name: Name) -> Result<Expr, Error> {
        let at = name.at;
        let mut call = Call { name, args: Vec::new(), star: false, distinct: false };
        self.expect("(")?;
        if self.eat("*") {
            call.star = true;
        } else if !self.is(")") {
            self.without(&["variadic"])?;
            call.distinct = self.eat("distinct");
            if !call.distinct {
                self.eat("all");
            }
            call.args = self.list(Self::expr)?;
        }
        self.without(&["=>", "from", "order by"])?;
        self.expect(")")?;
        self.without(&["filter (", "over", "within group"])?;
        self.node(at, Node::Call(call))
    }
}

/// An integer, or a decimal number if it is no integer or too large for one
fn number(text: String) -> Node {
    text.parse().map_or(Node::Decimal(text), Node::Int)
}

/// The number with the other sign. PostgreSQL has `-5`, and even `-(5)`, as one literal too.
fn negative(node: &Node) -> Option<Node> {
    let text = match node {
        Node::Int(number) => number.to_string(),
        Node::Decimal(text) => text.clone(),
        _ => return None,
    };
    Some(number(text.strip_prefix('-').map_or(format!("-{text}"), str::to_string)))
}
