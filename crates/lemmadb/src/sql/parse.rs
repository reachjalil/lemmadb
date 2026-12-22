//! Words to statements, by recursive descent.
//!
//! What PostgreSQL has and LemmaDB doesn't is refused by its name, so that nobody looks for a typing error.

use super::ast::*;
use super::lex::{Class, LONGEST, Token, Word, class, clip, words};
use super::types::Type;
use crate::Error;
use std::mem;

/// How deep a statement can be. So whoever walks one can use recursion, and no stack overflows.
const DEEPEST: usize = 200;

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

/// SQL's functions that stand without parentheses
pub(super) const BARE_CALLS: [&str; 2] = ["current_date", "current_timestamp"];

/// All statements in a text, each with the byte offset where it starts.
pub fn parse(sql: &str) -> Result<Vec<(usize, Statement)>, Error> {
    let mut parser = Parser::new(sql);
    let mut statements = Vec::new();
    loop {
        while parser.eat(";") {}
        if parser.ended() {
            return Ok(statements);
        }
        statements.push((parser.at(), parser.statement()?));
        if !parser.ended() && !parser.is(";") {
            return Err(parser.unexpected());
        }
    }
}

/// One expression, as the catalog keeps a default or a check.
pub fn parse_expr(sql: &str) -> Result<Expr, Error> {
    let mut parser = Parser::new(sql);
    let expr = parser.expr()?;
    if parser.ended() { Ok(expr) } else { Err(parser.unexpected()) }
}

/// The name that PostgreSQL gives to a key, a check or an index without one: the table, the columns and a
/// label, with a number if that is taken. If it is too long, the longer of the first two gets shorter.
pub(super) fn free_name(table: &str, columns: &str, label: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut label = label.to_string();
    let letters = label.len();
    let mut tries = 0;
    loop {
        let (mut left, mut right) = (table.len(), columns.len());
        while left + right + label.len() + 1 + usize::from(right > 0) > LONGEST {
            if left > right { left -= 1 } else { right -= 1 }
        }
        let columns = if right > 0 { format!("{}_", clip(columns, right)) } else { String::new() };
        let name = format!("{}_{columns}{label}", clip(table, left));
        if !taken(&name) {
            return name;
        }
        tries += 1;
        label.truncate(letters);
        label.push_str(&tries.to_string());
    }
}

struct Parser<'a> {
    sql: &'a str,
    words: Vec<Word>,
    next: usize,
    /// How many expressions and parentheses are open here
    depth: usize,
    /// How high the highest tree is that was read since the expression around this place began
    height: usize,
    /// The columns that were read since someone last cleared this, for the name of a CHECK
    columns: Vec<String>,
}

// ---- Words

impl Parser<'_> {
    fn new(sql: &str) -> Parser<'_> {
        Parser { sql, words: words(sql), next: 0, depth: 0, height: 0, columns: Vec::new() }
    }

    /// The word that far ahead. However far that is, the last one is the end.
    fn word(&self, ahead: usize) -> &Word {
        &self.words[(self.next + ahead).min(self.words.len() - 1)]
    }

    fn at(&self) -> usize {
        self.word(0).at
    }

    fn ended(&self) -> bool {
        self.word(0).token == Token::End
    }

    /// Whether the word that far ahead is this key word or sign.
    fn sees(&self, ahead: usize, text: &str) -> bool {
        let word = self.word(ahead);
        match &word.token {
            Token::Word(name) => name == text,
            Token::Sign => &self.sql[word.at..word.end] == text,
            _ => false,
        }
    }

    /// Whether this phrase comes next, with one space between its words
    fn is(&self, phrase: &str) -> bool {
        phrase.split(' ').enumerate().all(|(ahead, text)| self.sees(ahead, text))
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
        for text in phrase.split(' ') {
            if !self.eat(text) {
                return Err(self.unexpected());
            }
        }
        Ok(())
    }

    /// Takes a phrase if its first word comes next. The others have to follow then.
    fn phrase(&mut self, phrase: &str) -> Result<bool, Error> {
        let mut words = phrase.split(' ');
        let found = words.next().is_some_and(|word| self.eat(word));
        if found {
            words.try_for_each(|word| self.expect(word))?;
        }
        Ok(found)
    }

    /// PostgreSQL's error for a word that can't stand here
    fn unexpected(&self) -> Error {
        let word = self.word(0);
        let message = match &word.token {
            Token::Bad(error) => return error.clone(),
            Token::End => "syntax error at end of input".to_string(),
            _ => format!("syntax error at or near \"{}\"", &self.sql[word.at..word.end]),
        };
        Error::new("42601", message).at(word.at)
    }

    fn refuse<T>(&self, what: &str) -> Result<T, Error> {
        Err(Error::unsupported(what).at(self.at()))
    }

    /// Refuses these phrases, which PostgreSQL would take here.
    fn without(&self, phrases: &[&str]) -> Result<(), Error> {
        match phrases.iter().find(|phrase| self.is(phrase)) {
            Some(phrase) => self.refuse(phrase.trim_end_matches(" (").to_uppercase().as_str()),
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

    fn in_parentheses<T>(&mut self, inner: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        self.expect("(")?;
        let inner = inner(self)?;
        self.expect(")")?;
        Ok(inner)
    }

    /// Reads a part that can contain itself, if this place isn't too deep for that.
    fn deeper<T>(&mut self, part: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        if self.depth == DEEPEST {
            return Err(self.too_deep());
        }
        self.depth += 1;
        let part = part(self);
        self.depth -= 1;
        part
    }

    fn too_deep(&self) -> Error {
        Error::new("54001", "stack depth limit exceeded").at(self.at())
    }

    // ---- Names

    fn take_name(&mut self, allowed: impl Fn(Class) -> bool) -> Result<Name, Error> {
        let word = self.word(0);
        let text = match &word.token {
            Token::Quoted(text) => text.clone(),
            Token::Word(text) if allowed(class(text)) => text.clone(),
            _ => return Err(self.unexpected()),
        };
        let name = Name { text, at: word.at };
        self.next += 1;
        Ok(name)
    }

    /// The name of a column, a table or an alias
    fn name(&mut self) -> Result<Name, Error> {
        self.take_name(|class| matches!(class, Class::Anything | Class::Column))
    }

    /// A name that stands behind AS or a dot, where any word can be one
    fn label(&mut self) -> Result<Name, Error> {
        self.take_name(|_| true)
    }

    fn names(&mut self) -> Result<Vec<Name>, Error> {
        self.in_parentheses(|parser| parser.list(Self::name))
    }

    /// The name of a table or an index. There is only one schema, so `public.t` is `t`.
    fn table(&mut self) -> Result<Name, Error> {
        self.without(&["only"])?;
        let name = self.name()?;
        if !self.is(".") {
            return Ok(name);
        }
        if name.text != "public" {
            return Err(Error::unsupported("a schema other than public").at(name.at));
        }
        self.next += 1;
        self.label()
    }

    /// `AS name`, or only the name
    fn alias(&mut self) -> Result<Option<Name>, Error> {
        let is_name = match &self.word(0).token {
            Token::Quoted(_) => true,
            Token::Word(text) => matches!(class(text), Class::Anything | Class::Column),
            _ => false,
        };
        if self.eat("as") || is_name { self.name().map(Some) } else { Ok(None) }
    }
}

// ---- Statements

/// What CREATE, ALTER and DROP are for in PostgreSQL and not here
const OBJECTS: [&str; 34] = [
    "access method",
    "aggregate",
    "cast",
    "collation",
    "conversion",
    "database",
    "default",
    "domain",
    "event trigger",
    "extension",
    "foreign",
    "function",
    "group",
    "language",
    "materialized view",
    "operator",
    "or replace",
    "policy",
    "procedure",
    "publication",
    "role",
    "rule",
    "schema",
    "sequence",
    "server",
    "statistics",
    "subscription",
    "table",
    "tablespace",
    "temporary",
    "trigger",
    "type",
    "user",
    "view",
];

impl Parser<'_> {
    fn statement(&mut self) -> Result<Statement, Error> {
        let word = match &self.word(0).token {
            Token::Word(word) => word.clone(),
            _ if self.is("(") => "select".to_string(),
            _ => return Err(self.unexpected()),
        };
        match &word[..] {
            "select" | "with" | "values" | "table" => Ok(Statement::Select(Box::new(self.select()?))),
            "insert" => Ok(Statement::Insert(self.insert()?)),
            "update" => Ok(Statement::Update(self.update()?)),
            "delete" => Ok(Statement::Delete(self.delete()?)),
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
            "analyze" | "call" | "checkpoint" | "close" | "cluster" | "comment" | "copy" | "deallocate" | "declare"
            | "discard" | "do" | "execute" | "fetch" | "grant" | "listen" | "lock" | "merge" | "move" | "notify"
            | "prepare" | "refresh" | "reindex" | "release" | "revoke" | "savepoint" | "truncate" | "unlisten" => {
                self.refuse(&word.to_uppercase())
            }
            _ => Err(self.unexpected()),
        }
    }

    /// The error for a kind of object that LemmaDB doesn't have, or for a word that is no kind of object
    fn object(&self, verb: &str) -> Error {
        match OBJECTS.iter().find(|object| self.is(object)) {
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
        let commit = self.eat_any(&["commit", "end"]);
        if !commit {
            self.eat_any(&["rollback", "abort"]);
        }
        self.without(&["prepared"])?;
        self.eat_any(&["work", "transaction"]);
        if self.is("to") {
            return self.refuse("SAVEPOINT");
        }
        self.without(&["and chain"])?;
        self.phrase("and no chain")?;
        Ok(if commit { Statement::Commit } else { Statement::Rollback })
    }

    /// What a transaction can be, with commas or without. The last isolation level counts.
    fn modes(&mut self) -> Result<Option<Isolation>, Error> {
        let mut isolation = None;
        let mut comma = false;
        loop {
            self.without(&["read only"])?;
            if self.phrase("isolation level")? {
                isolation = Some(self.isolation()?);
            } else if !(self.phrase("read write")? || self.eat("deferrable") || self.phrase("not deferrable")?) {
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
        if self.phrase("repeatable read")? {
            return Ok(Isolation::RepeatableRead);
        }
        // PostgreSQL has these two as one as well.
        self.expect("read")?;
        if self.eat_any(&["committed", "uncommitted"]) { Ok(Isolation::ReadCommitted) } else { Err(self.unexpected()) }
    }

    fn set(&mut self) -> Result<Statement, Error> {
        self.expect("set")?;
        let at = self.at();
        let named = |text: &str| Name { text: text.to_string(), at };
        if self.eat("session characteristics as") {
            return Ok(match self.transaction_modes()? {
                Some(Isolation::ReadCommitted) => {
                    Statement::Set(named("default_transaction_isolation"), Some("read committed".to_string()))
                }
                Some(Isolation::RepeatableRead) => {
                    Statement::Set(named("default_transaction_isolation"), Some("repeatable read".to_string()))
                }
                None => Statement::Set(named("default_transaction_read_only"), Some("off".to_string())),
            });
        }
        self.eat_any(&["session", "local"]);
        self.without(&["authorization", "role", "constraints"])?;
        if self.is("transaction") {
            return Ok(match self.transaction_modes()? {
                Some(isolation) => Statement::SetIsolation(isolation),
                None => Statement::Set(named("transaction_read_only"), Some("off".to_string())),
            });
        }
        if self.eat("time zone") {
            let value = if self.eat("local") { None } else { self.setting()? };
            return Ok(Statement::Set(named("timezone"), value));
        }
        if self.eat("names") {
            return Ok(Statement::Set(named("client_encoding"), self.setting()?));
        }
        let name = self.setting_name()?;
        if !self.eat("=") {
            self.expect("to")?;
        }
        Ok(Statement::Set(name, self.setting()?))
    }

    fn transaction_modes(&mut self) -> Result<Option<Isolation>, Error> {
        self.expect("transaction")?;
        let start = self.next;
        let isolation = self.modes()?;
        if self.next == start { Err(self.unexpected()) } else { Ok(isolation) }
    }

    /// A name such as `work_mem` or `app.user`
    fn setting_name(&mut self) -> Result<Name, Error> {
        let mut name = self.name()?;
        while self.eat(".") {
            name.text = format!("{}.{}", name.text, self.name()?.text);
        }
        Ok(name)
    }

    /// The value of a setting, or `None` for DEFAULT. A list becomes one text.
    fn setting(&mut self) -> Result<Option<String>, Error> {
        if self.eat("default") {
            return Ok(None);
        }
        let values = self.list(|parser| {
            let sign = if parser.eat("-") { "-" } else { "" };
            let text = match &parser.word(0).token {
                Token::Int(number) => format!("{sign}{number}"),
                Token::Decimal(number) => format!("{sign}{number}"),
                Token::Text(text) | Token::Quoted(text) if sign.is_empty() => text.clone(),
                Token::Word(text) if sign.is_empty() => match &text[..] {
                    "true" | "false" | "on" => text.clone(),
                    _ if class(text) != Class::Reserved => text.clone(),
                    _ => return Err(parser.unexpected()),
                },
                _ => return Err(parser.unexpected()),
            };
            parser.next += 1;
            Ok(text)
        })?;
        Ok(Some(values.join(", ")))
    }

    fn reset_or_show(&mut self) -> Result<Statement, Error> {
        let reset = self.eat("reset");
        if !reset {
            self.expect("show")?;
        }
        self.without(&["session authorization"])?;
        let at = self.at();
        let phrases =
            [("all", "all"), ("time zone", "timezone"), ("transaction isolation level", "transaction_isolation")];
        let name = match phrases.iter().find(|(phrase, _)| self.eat(phrase)) {
            Some((_, name)) => Name { text: name.to_string(), at },
            None => self.setting_name()?,
        };
        Ok(if reset { Statement::Set(name, None) } else { Statement::Show(name) })
    }

    fn vacuum(&mut self) -> Result<Statement, Error> {
        self.expect("vacuum")?;
        self.eat("full");
        self.without(&["freeze", "verbose", "("])?;
        // There are no statistics that this could bring up to date.
        self.eat("analyze");
        if !self.ended() && !self.is(";") {
            self.list(Self::table)?;
        }
        Ok(Statement::Vacuum)
    }

    fn explain(&mut self) -> Result<Statement, Error> {
        self.expect("explain")?;
        self.without(&["analyze", "verbose"])?;
        if self.is("(") && !self.is("( select") {
            self.in_parentheses(|parser| {
                parser.list(|parser| {
                    let off = parser.eat("costs off") || parser.eat("costs false");
                    if off { Ok(()) } else { parser.refuse("an option of EXPLAIN other than COSTS OFF") }
                })
            })?;
        }
        let known = ["select", "insert", "update", "delete", "with", "values", "table", "("];
        if !known.iter().any(|word| self.is(word)) {
            return Err(self.unexpected());
        }
        Ok(Statement::Explain(Box::new(self.statement()?)))
    }
}

// ---- Tables and indexes

impl Parser<'_> {
    fn create(&mut self) -> Result<Statement, Error> {
        self.expect("create")?;
        if self.eat("table") {
            return Ok(Statement::CreateTable(self.create_table()?));
        }
        self.without(&["temp", "global", "local", "unlogged"])?;
        if self.phrase("unique index")? {
            return Ok(Statement::CreateIndex(self.create_index(true)?));
        }
        if self.eat("index") {
            return Ok(Statement::CreateIndex(self.create_index(false)?));
        }
        Err(self.object("CREATE"))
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
        // Nothing can depend on a table yet, so both do the same.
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
        let columns = self.in_parentheses(|parser| parser.list(Self::index_column))?;
        self.eat("nulls distinct");
        self.without(&["nulls not distinct", "include", "with", "tablespace", "where"])?;
        Ok(CreateIndex { name, if_not_exists, unique, table, columns })
    }

    fn index_column(&mut self) -> Result<Name, Error> {
        if self.is("(") || self.sees(1, "(") {
            return self.refuse("an index on an expression");
        }
        let name = self.name()?;
        self.without(&["collate"])?;
        if !self.is("nulls first") && !self.is("nulls last") && self.alias()?.is_some() {
            return self.refuse("an operator class");
        }
        self.eat("asc");
        self.eat("nulls last");
        self.without(&["desc", "nulls first"])?;
        Ok(name)
    }

    fn create_table(&mut self) -> Result<CreateTable, Error> {
        let if_not_exists = self.eat("if not exists");
        let name = self.table()?;
        self.without(&["as", "of", "partition of"])?;
        let mut table = CreateTable { name, if_not_exists, columns: vec![], keys: vec![], checks: vec![] };
        if self.is("( )") {
            return self.refuse("a table without columns");
        }
        self.in_parentheses(|parser| parser.list(|parser| parser.element(&mut table)))?;
        self.without(&["inherits", "partition by", "using", "with", "without", "tablespace", "on commit", "as"])?;
        settle_keys(&mut table);
        Ok(table)
    }

    /// A column, or a constraint of the whole table
    fn element(&mut self, table: &mut CreateTable) -> Result<(), Error> {
        let at = self.at();
        let named = self.eat("constraint");
        let name = if named { Some(self.name()?) } else { None };
        self.without(&["foreign key", "exclude using", "exclude (", "like", "not null"])?;
        if self.phrase("primary key")? {
            let columns = self.names()?;
            self.key(table, Key { name: name.unwrap_or(Name { text: String::new(), at }), columns, primary: true }, at)
        } else if self.eat("unique") {
            self.nulls_distinct()?;
            let columns = self.names()?;
            self.key(table, Key { name: name.unwrap_or(Name { text: String::new(), at }), columns, primary: false }, at)
        } else if self.eat("check") {
            self.check(table, name, at)
        } else if named {
            Err(self.unexpected())
        } else {
            self.column(table)
        }
    }

    fn nulls_distinct(&mut self) -> Result<(), Error> {
        self.eat("nulls distinct");
        self.without(&["nulls not distinct"])
    }

    /// Adds a key, whose name can still be empty.
    fn key(&mut self, table: &mut CreateTable, key: Key, at: usize) -> Result<(), Error> {
        self.without(&["include", "with", "using index", "deferrable", "initially deferred"])?;
        if key.primary && table.keys.iter().any(|other| other.primary) {
            let message = format!("multiple primary keys for table \"{}\" are not allowed", table.name.text);
            return Err(Error::new("42P16", message).at(at));
        }
        table.keys.push(key);
        Ok(())
    }

    fn check(&mut self, table: &mut CreateTable, name: Option<Name>, at: usize) -> Result<(), Error> {
        self.columns.clear();
        let expr = self.in_parentheses(Self::expr)?;
        self.without(&["no inherit", "not enforced"])?;
        let taken = |name: &str| table.checks.iter().any(|check| check.name.text == name);
        let name = name.unwrap_or_else(|| {
            // PostgreSQL names the column if there is only one.
            let first = self.columns.first().filter(|first| self.columns.iter().all(|column| column == *first));
            let text = free_name(&table.name.text, first.map_or("", |first| first), "check", taken);
            Name { text, at }
        });
        if taken(&name.text) {
            return Err(Error::new("42710", format!("check constraint \"{}\" already exists", name.text)).at(name.at));
        }
        table.checks.push(Check { name, expr });
        Ok(())
    }

    fn column(&mut self, table: &mut CreateTable) -> Result<(), Error> {
        let name = self.name()?;
        let serial = ["serial", "serial4", "bigserial", "serial8", "smallserial", "serial2"];
        let column = match serial.iter().position(|word| self.eat(word)) {
            Some(which) => {
                let kind = [Type::Int4, Type::Int8, Type::Int2][which / 2];
                ColumnDef { name, kind, not_null: true, default: None, identity: Some(Identity::ByDefault) }
            }
            None => ColumnDef { name, kind: self.kind()?, not_null: false, default: None, identity: None },
        };
        table.columns.push(column);
        let mut null = false;
        while self.constraint(table, &mut null)? {}
        Ok(())
    }

    /// Takes a constraint of the column that was added last, if one comes next.
    fn constraint(&mut self, table: &mut CreateTable, null: &mut bool) -> Result<bool, Error> {
        let at = self.at();
        let named = self.eat("constraint");
        let name = if named { Some(self.name()?) } else { None };
        self.without(&["references", "collate", "compression", "storage", "not deferrable", "deferrable"])?;
        let last = table.columns.len() - 1;
        let columns = vec![table.columns[last].name.clone()];
        let name_or_empty = name.clone().unwrap_or(Name { text: String::new(), at });
        let mut not_null = false;
        if self.phrase("not null")? {
            not_null = true;
        } else if self.eat("null") {
            *null = true;
        } else if self.phrase("primary key")? {
            not_null = true;
            self.key(table, Key { name: name_or_empty, columns, primary: true }, at)?;
        } else if self.eat("unique") {
            self.nulls_distinct()?;
            self.key(table, Key { name: name_or_empty, columns, primary: false }, at)?;
        } else if self.eat("check") {
            self.check(table, name, at)?;
        } else if self.eat("default") {
            self.default(table, at)?;
        } else if self.eat("generated") {
            not_null = true;
            self.identity(table, at)?;
        } else if named {
            return Err(self.unexpected());
        } else {
            return Ok(false);
        }
        table.columns[last].not_null |= not_null;
        if *null && table.columns[last].not_null {
            return Err(about_column("conflicting NULL/NOT NULL declarations", table, at));
        }
        Ok(true)
    }

    fn default(&mut self, table: &mut CreateTable, at: usize) -> Result<(), Error> {
        if self.is("not") {
            // PostgreSQL leaves out what would look like the next constraint.
            return Err(self.unexpected());
        }
        let default = self.operators(COMPARE)?;
        let column = table.columns.last_mut().expect("a constraint has a column");
        if column.default.is_some() {
            return Err(about_column("multiple default values specified", table, at));
        }
        if column.identity.is_some() {
            return Err(about_column("both default and identity specified", table, at));
        }
        column.default = Some(default);
        Ok(())
    }

    fn identity(&mut self, table: &mut CreateTable, at: usize) -> Result<(), Error> {
        let identity = if self.eat("always") { Identity::Always } else { Identity::ByDefault };
        if identity == Identity::ByDefault {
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
        let column = table.columns.last_mut().expect("a constraint has a column");
        if column.identity.is_some() {
            return Err(about_column("multiple identity specifications", table, at));
        }
        if column.default.is_some() {
            return Err(about_column("both default and identity specified", table, at));
        }
        if !matches!(column.kind, Type::Int2 | Type::Int4 | Type::Int8) {
            return Err(Error::new("22023", "identity column type must be smallint, integer, or bigint").at(at));
        }
        column.identity = Some(identity);
        Ok(())
    }

    /// A type with its arguments, such as `varchar(20)`
    fn kind(&mut self) -> Result<Type, Error> {
        self.eat("pg_catalog .");
        let mut name = self.take_name(|class| class != Class::Reserved)?;
        if name.text == "double" && self.phrase("precision")? {
            name.text = "double precision".to_string();
        }
        if ["character", "char", "nchar"].contains(&&name.text[..]) && self.eat("varying") {
            name.text = "varchar".to_string();
        }
        let argument = match &name.text[..] {
            "varchar" | "timestamp" | "timestamptz" | "float" | "numeric" | "decimal" | "char" | "character"
            | "time"
                if self.is("(") =>
            {
                Some(self.in_parentheses(Self::type_argument)?)
            }
            _ => None,
        };
        if name.text == "timestamp" || name.text == "time" {
            for zone in ["with time zone", "without time zone"] {
                if self.phrase(zone)? {
                    name.text = format!("{} {zone}", name.text);
                }
            }
        }
        let kind = named_type(&name, argument)?;
        if self.is("[") || self.is("array") {
            return self.refuse("an array");
        }
        Ok(kind)
    }

    /// The first number in the parentheses, with its place
    fn type_argument(&mut self) -> Result<(i64, usize), Error> {
        let at = self.at();
        let numbers = self.list(|parser| match parser.word(0).token {
            Token::Int(number) => {
                parser.next += 1;
                Ok(number)
            }
            _ => Err(parser.unexpected()),
        })?;
        Ok((numbers[0], at))
    }
}

fn about_column(what: &str, table: &CreateTable, at: usize) -> Error {
    let column = table.columns.last().map_or("", |column| &column.name.text);
    Error::new("42601", format!("{what} for column \"{column}\" of table \"{}\"", table.name.text)).at(at)
}

/// Puts the primary key first and makes one of two keys with the same columns, as PostgreSQL does. Then
/// gives a name to those that have none, and makes the columns of the primary key NOT NULL.
fn settle_keys(table: &mut CreateTable) {
    let mut written = mem::take(&mut table.keys);
    written.sort_by_key(|key| !key.primary);
    for key in written {
        let same = |other: &&mut Key| {
            let texts = |key: &Key| key.columns.iter().map(|name| name.text.clone()).collect::<Vec<_>>();
            texts(other) == texts(&key)
        };
        match table.keys.iter_mut().find(same) {
            Some(other) if other.name.text.is_empty() => other.name = key.name,
            Some(_) => {}
            None => table.keys.push(key),
        }
    }
    for at in 0..table.keys.len() {
        let key = &table.keys[at];
        if key.name.text.is_empty() {
            let columns: Vec<&str> = key.columns.iter().map(|name| &name.text[..]).collect();
            let (columns, label) = if key.primary { (String::new(), "pkey") } else { (columns.join("_"), "key") };
            let taken = |name: &str| table.keys.iter().any(|key| key.name.text == name);
            table.keys[at].name.text = free_name(&table.name.text, &columns, label, taken);
        }
    }
    for column in &mut table.columns {
        let mut primary = table.keys.iter().filter(|key| key.primary).flat_map(|key| &key.columns);
        column.not_null |= primary.any(|name| name.text == column.name.text);
    }
}

/// The types that PostgreSQL has and LemmaDB doesn't, of those that people use
const OTHER_TYPES: [&str; 24] = [
    "numeric",
    "decimal",
    "dec",
    "real",
    "float4",
    "char",
    "character",
    "bpchar",
    "nchar",
    "national",
    "name",
    "time",
    "timetz",
    "time with time zone",
    "time without time zone",
    "interval",
    "json",
    "jsonb",
    "xml",
    "money",
    "inet",
    "cidr",
    "bit",
    "oid",
];

fn named_type(name: &Name, argument: Option<(i64, usize)>) -> Result<Type, Error> {
    let text = &name.text[..];
    let unsupported = |what: String| Err(Error::unsupported(what).at(name.at));
    let wrong = |message: &str, at: usize| Err(Error::new("22023", message).at(at));
    let Some(kind) = Type::named(text) else {
        if OTHER_TYPES.contains(&text) {
            return unsupported(format!("the type {text}"));
        }
        return Err(Error::new("42704", format!("type \"{text}\" does not exist")).at(name.at));
    };
    match (kind, argument) {
        (_, None) => Ok(kind),
        (Type::Varchar(_), Some((number, _))) => match number {
            ..=0 => wrong("length for type varchar must be at least 1", name.at),
            1..=10_485_760 => Ok(Type::Varchar(Some(number as u32))),
            _ => wrong("length for type varchar cannot exceed 10485760", name.at),
        },
        (Type::Float8, Some((number, at))) => match number {
            ..=0 => wrong("precision for type float must be at least 1 bit", at),
            1..=24 => unsupported("the type real".to_string()),
            25..=53 => Ok(kind),
            _ => wrong("precision for type float must be less than 54 bits", at),
        },
        // Microseconds are what these types have anyway.
        (_, Some((6, _))) => Ok(kind),
        _ => unsupported("a precision other than 6".to_string()),
    }
}

// ---- Queries and changes

/// A name behind an expression needs AS if it is one of these, which could go on with the expression or the query.
const NEEDS_AS: [&str; 39] = [
    "array",
    "as",
    "char",
    "character",
    "create",
    "day",
    "except",
    "fetch",
    "filter",
    "for",
    "from",
    "grant",
    "group",
    "having",
    "hour",
    "intersect",
    "into",
    "isnull",
    "limit",
    "minute",
    "month",
    "notnull",
    "offset",
    "on",
    "order",
    "over",
    "overlaps",
    "precision",
    "returning",
    "second",
    "to",
    "union",
    "varying",
    "where",
    "window",
    "with",
    "within",
    "without",
    "year",
];

impl Parser<'_> {
    fn select(&mut self) -> Result<Select, Error> {
        if self.is("(") {
            let select = self.deeper(|parser| parser.in_parentheses(Self::select))?;
            self.without(&["union", "intersect", "except"])?;
            if ["order", "limit", "offset", "fetch", "for"].iter().any(|word| self.is(word)) {
                return self.refuse("a clause behind a SELECT in parentheses");
            }
            return Ok(select);
        }
        self.without(&["with", "table"])?;
        if self.is("values") {
            return self.refuse("VALUES outside of INSERT");
        }
        self.expect("select")?;
        let distinct = self.eat("distinct");
        if distinct && self.is("on") {
            return self.refuse("DISTINCT ON");
        }
        if !distinct {
            self.eat("all");
        }
        let items = self.list(Self::item)?;
        self.without(&["into"])?;
        let from = if self.eat("from") { self.from()? } else { Vec::new() };
        let filter = self.optional("where")?;
        let group = if self.phrase("group by")? { self.group()? } else { Vec::new() };
        let having = self.optional("having")?;
        self.without(&["window", "union", "intersect", "except"])?;
        let order = if self.phrase("order by")? { self.list(Self::order)? } else { Vec::new() };
        let (limit, offset) = self.limits()?;
        self.without(&["for update", "for no key update", "for share", "for key share"])?;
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
        if self.sees(1, ".") && self.sees(2, "*") {
            let table = self.name()?;
            self.next += 2;
            return Ok(Item::AllOf(table));
        }
        let expr = self.expr()?;
        let bare = match &self.word(0).token {
            Token::Quoted(_) => true,
            Token::Word(word) => !NEEDS_AS.contains(&&word[..]),
            _ => false,
        };
        let label = if self.eat("as") || bare { Some(self.label()?) } else { None };
        Ok(Item::Expr(expr, label))
    }

    fn from(&mut self) -> Result<Vec<Join>, Error> {
        let mut joins = vec![Join { kind: JoinKind::Cross, source: self.source()?, on: None }];
        loop {
            self.without(&["right", "full", "natural"])?;
            let kind = if self.eat(",") || self.phrase("cross join")? {
                JoinKind::Cross
            } else if self.eat("join") || self.phrase("inner join")? {
                JoinKind::Inner
            } else if self.eat("left") {
                self.eat("outer");
                self.expect("join")?;
                JoinKind::Left
            } else {
                return Ok(joins);
            };
            let source = self.source()?;
            let on = if kind == JoinKind::Cross { None } else { Some(self.on()?) };
            joins.push(Join { kind, source, on });
        }
    }

    fn on(&mut self) -> Result<Expr, Error> {
        self.without(&["using"])?;
        if ["join", "inner", "left", "right", "full", "cross", "natural"].iter().any(|word| self.is(word)) {
            return self.refuse("a join inside of a join");
        }
        self.expect("on")?;
        self.expr()
    }

    fn source(&mut self) -> Result<Source, Error> {
        self.without(&["lateral", "rows from"])?;
        if self.is("(") {
            let query = ["( select", "( with", "( values", "( ("].iter().any(|start| self.is(start));
            return self.refuse(if query { "a subquery" } else { "a join in parentheses" });
        }
        let from = if self.sees(1, "(") {
            let name = self.take_name(|class| matches!(class, Class::Anything | Class::Function))?;
            From::Call(name, self.in_parentheses(|parser| parser.arguments())?)
        } else {
            From::Table(self.table()?)
        };
        self.without(&["with ordinality", "tablesample"])?;
        let alias = self.alias()?;
        if alias.is_some() && self.is("(") {
            return self.refuse("a list of columns behind an alias");
        }
        Ok(Source { from, alias })
    }

    fn arguments(&mut self) -> Result<Vec<Expr>, Error> {
        if self.is(")") { Ok(Vec::new()) } else { self.list(Self::expr) }
    }

    fn group(&mut self) -> Result<Vec<Expr>, Error> {
        self.without(&["distinct", "all"])?;
        self.list(|parser| {
            parser.without(&["rollup (", "cube (", "grouping sets"])?;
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
        let nulls_first = match (self.eat("nulls first"), self.eat("nulls last")) {
            (false, false) => None,
            (first, _) => Some(first),
        };
        Ok(Order { expr, descending, nulls_first })
    }

    /// LIMIT, or FETCH FIRST, and OFFSET, which can come in either order
    fn limits(&mut self) -> Result<(Option<Expr>, Option<Expr>), Error> {
        let (mut limit, mut offset) = (None, None);
        let mut limited = false;
        loop {
            if !limited && self.eat("limit") {
                limited = true;
                limit = if self.eat("all") { None } else { Some(self.expr()?) };
            } else if !limited && self.eat("fetch") {
                limited = true;
                limit = Some(self.fetch()?);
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
        let limit = if self.is("row") || self.is("rows") { one } else { self.operators(SIGN)? };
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
        let query = ["( select", "( with", "( values", "( ("].iter().any(|start| self.is(start));
        let columns = if self.is("(") && !query { self.names()? } else { Vec::new() };
        self.without(&["overriding"])?;
        let rows = if self.phrase("default values")? {
            Rows::Defaults
        } else if self.eat("values") {
            Rows::Values(self.list(|parser| parser.in_parentheses(|parser| parser.list(Self::value)))?)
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
        let columns = if self.is("(") { self.names()? } else { Vec::new() };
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
        let filter = self.optional("where")?;
        Ok(Update { table, alias, set, filter, returning: self.returning()? })
    }

    fn delete(&mut self) -> Result<Delete, Error> {
        self.expect("delete from")?;
        let table = self.table()?;
        let alias = self.alias()?;
        self.without(&["using", "where current of"])?;
        let filter = self.optional("where")?;
        Ok(Delete { table, alias, filter, returning: self.returning()? })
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

    /// A node above all that the expression around this place has read so far
    fn node(&mut self, at: usize, node: Node) -> Result<Expr, Error> {
        self.height += 1;
        if self.height > DEEPEST { Err(self.too_deep()) } else { Ok(Expr { node, at }) }
    }

    /// Operands and the operators between them, down to those that bind as loosely as `least`
    fn operators(&mut self, least: u8) -> Result<Expr, Error> {
        self.deeper(|parser| {
            let outer = mem::take(&mut parser.height);
            let mut left = parser.operand()?;
            // `a < b < c` is an error in PostgreSQL, so this is the level that can't come again.
            let mut once = 0;
            loop {
                let level = parser.level();
                if level == 0 || level < least {
                    break;
                }
                if level == once {
                    return Err(parser.unexpected());
                }
                left = parser.operator(left, level)?;
                let open =
                    matches!(left.node, Node::Binary(..) | Node::Between(..) | Node::Like(..) | Node::IsDistinct(..));
                once = if open && (IS..=MATCH).contains(&level) { level } else { 0 };
            }
            parser.height = parser.height.max(outer);
            Ok(left)
        })
    }

    /// How tightly the operator that comes next binds, or 0 if none does
    fn level(&self) -> u8 {
        if let Some((_, _, level)) = OPERATORS.iter().find(|(text, _, _)| self.is(text)) {
            return *level;
        }
        let negated = usize::from(self.is("not"));
        if ["between", "in", "like", "ilike", "similar"].iter().any(|word| self.sees(negated, word)) {
            MATCH
        } else if ["is", "isnull", "notnull"].iter().any(|word| self.is(word)) {
            IS
        } else if self.is("::") || self.is("[") || self.is("collate") || self.is("at time zone") {
            CAST
        } else if self.is("overlaps") || self.is("operator (") || self.other_operator().is_some() {
            OTHER
        } else {
            0
        }
    }

    /// An operator that PostgreSQL has or could have, and LemmaDB doesn't
    fn other_operator(&self) -> Option<&str> {
        let word = self.word(0);
        let text = &self.sql[word.at..word.end];
        let known = ["=", "=>"].contains(&text) || OPERATORS.iter().any(|(known, _, _)| *known == text);
        let is_operator = word.token == Token::Sign && text.starts_with(|sign| "~!@#^&|`?+-*/%<>=".contains(sign));
        Some(text).filter(|_| is_operator && !known)
    }

    /// What an operator makes of the expression on its left and of what comes behind it
    fn operator(&mut self, left: Expr, level: u8) -> Result<Expr, Error> {
        let at = self.at();
        self.without(&["[", "collate", "at time zone", "overlaps", "operator (", "similar to", "not similar to"])?;
        if let Some(text) = self.other_operator() {
            return self.refuse(&format!("the operator {text}"));
        }
        if level == OR || level == AND {
            return self.chain(left, level);
        }
        let left = Box::new(left);
        let node = if let Some((_, operator, _)) = OPERATORS.iter().find(|(text, _, _)| self.is(text)) {
            self.next += 1;
            Node::Binary(*operator, left, Box::new(self.operators(level + 1)?))
        } else if self.eat("::") {
            Node::Cast(left, self.kind()?)
        } else if level == IS {
            self.is_what(left)?
        } else {
            self.matches_what(left)?
        };
        self.node(at, node)
    }

    /// `a AND b AND c`, or the same with OR. The tree is as low as it can be, so a chain can be long.
    fn chain(&mut self, first: Expr, level: u8) -> Result<Expr, Error> {
        let (word, operator) = if level == OR { ("or", Binary::Or) } else { ("and", Binary::And) };
        let mut terms = vec![(0, first)];
        while self.is(word) {
            let at = self.at();
            self.next += 1;
            terms.push((at, self.operators(level + 1)?));
        }
        while terms.len() > 1 {
            let mut pairs = Vec::new();
            let mut rest = terms.into_iter();
            while let Some((before, left)) = rest.next() {
                let Some((at, right)) = rest.next() else {
                    pairs.push((before, left));
                    break;
                };
                let node = Node::Binary(operator, Box::new(left), Box::new(right));
                pairs.push((before, Expr { node, at }));
            }
            terms = pairs;
            self.height += 1;
        }
        if self.height > DEEPEST {
            return Err(self.too_deep());
        }
        Ok(terms.remove(0).1)
    }

    fn is_what(&mut self, left: Box<Expr>) -> Result<Node, Error> {
        if self.eat("isnull") {
            return Ok(Node::IsNull(left, false));
        }
        if self.eat("notnull") {
            return Ok(Node::IsNull(left, true));
        }
        self.expect("is")?;
        let not = self.eat("not");
        self.without(&["unknown", "json", "document", "normalized"])?;
        if self.eat("null") {
            Ok(Node::IsNull(left, not))
        } else if self.eat("true") {
            Ok(Node::IsBool(left, true, not))
        } else if self.eat("false") {
            Ok(Node::IsBool(left, false, not))
        } else {
            self.expect("distinct from")?;
            Ok(Node::IsDistinct(left, Box::new(self.operators(IS + 1)?), not))
        }
    }

    fn matches_what(&mut self, left: Box<Expr>) -> Result<Node, Error> {
        let not = self.eat("not");
        if self.eat("in") {
            self.no_subquery()?;
            let list = self.in_parentheses(|parser| parser.list(Self::expr))?;
            return Ok(Node::In(left, list, not));
        }
        if self.eat("between") {
            self.without(&["symmetric"])?;
            self.eat("asymmetric");
            let low = Box::new(self.operators(COMPARE)?);
            self.expect("and")?;
            let high = Box::new(self.operators(MATCH + 1)?);
            return Ok(Node::Between(left, low, high, not));
        }
        let any_case = self.eat("ilike");
        if !any_case {
            self.expect("like")?;
        }
        let pattern = Box::new(self.operators(MATCH + 1)?);
        self.without(&["escape"])?;
        Ok(Node::Like(left, pattern, not, any_case))
    }

    fn no_subquery(&self) -> Result<(), Error> {
        let starts = ["( select", "( with", "( values (", "( table"];
        if starts.iter().any(|start| self.is(start)) { self.refuse("a subquery") } else { Ok(()) }
    }

    /// One operand, with the signs or NOT in front of it
    fn operand(&mut self) -> Result<Expr, Error> {
        let at = self.at();
        if self.eat("not") {
            let inner = self.operators(NOT)?;
            return self.node(at, Node::Not(Box::new(inner)));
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
            return if number { Ok(inner) } else { Err(Error::unsupported("the operator + with one operand").at(at)) };
        }
        let node = match &self.word(0).token {
            Token::Int(number) => Node::Int(*number),
            Token::Decimal(number) => Node::Decimal(number.clone()),
            Token::Text(text) => Node::Text(text.clone()),
            Token::Param(number) => Node::Param(*number),
            Token::Quoted(_) => return self.named(),
            Token::Word(word) => match &word[..] {
                "null" => Node::Null,
                "true" => Node::Bool(true),
                "false" => Node::Bool(false),
                "case" => return self.case(),
                "cast" => return self.cast(),
                _ => return self.named(),
            },
            _ if self.is("(") => return self.parentheses(),
            _ => match self.other_operator() {
                Some(text) => return self.refuse(&format!("the operator {text}")),
                None => return Err(self.unexpected()),
            },
        };
        self.next += 1;
        self.node(at, node)
    }

    fn parentheses(&mut self) -> Result<Expr, Error> {
        self.no_subquery()?;
        self.expect("(")?;
        let inner = self.expr()?;
        if self.is(",") {
            return self.refuse("a row as a value");
        }
        self.expect(")")?;
        if self.is(".") { self.refuse("a field of a value") } else { Ok(inner) }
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
        self.expect("cast")?;
        let (inner, kind) = self.in_parentheses(|parser| {
            let inner = parser.expr()?;
            parser.expect("as")?;
            Ok((inner, parser.kind()?))
        })?;
        self.node(at, Node::Cast(Box::new(inner), kind))
    }

    /// A column, a call, or a type in front of a literal
    fn named(&mut self) -> Result<Expr, Error> {
        let at = self.at();
        if let Some(word) = BARE_CALLS.iter().find(|word| self.eat(word)) {
            if self.is("(") {
                return self.refuse(&format!("{} with a precision", word.to_uppercase()));
            }
            let name = Name { text: word.to_string(), at };
            return self.node(at, Node::Call(Call { name, args: Vec::new(), star: false, distinct: false }));
        }
        self.special_form()?;
        if self.typed_literal() {
            let kind = self.kind()?;
            let literal = self.operand()?;
            return self.node(at, Node::Cast(Box::new(literal), kind));
        }
        self.eat("pg_catalog .");
        if self.sees(1, "(") {
            let name = self.take_name(|class| class != Class::Reserved)?;
            return self.call(name);
        }
        let mut name = self.name()?;
        let mut table = None;
        while self.eat(".") {
            if self.is("*") {
                return self.refuse("a row as a value");
            }
            if table.is_some_and(|schema: Name| schema.text != "public") {
                return Err(Error::unsupported("a schema other than public").at(at));
            }
            table = Some(mem::replace(&mut name, self.label()?));
        }
        self.columns.push(name.text.clone());
        self.node(at, Node::Column(table, name))
    }

    /// Refuses what has a grammar of its own in PostgreSQL and isn't here.
    fn special_form(&self) -> Result<(), Error> {
        if self.is("exists (") || self.is("any (") || self.is("all (") || self.is("some (") {
            return self.refuse("a subquery");
        }
        if self.is("array") {
            return self.refuse("an array");
        }
        if self.is("row (") {
            return self.refuse("a row as a value");
        }
        self.without(&["extract (", "position (", "overlay (", "trim (", "grouping (", "normalize (", "treat ("])?;
        self.without(&["current_time", "localtime", "localtimestamp", "current_user", "session_user", "user"])?;
        self.without(&["current_role", "current_catalog", "current_schema", "system_user"])
    }

    /// Whether a type and a literal come next, such as `date '2026-01-01'`, which is a way to write a cast
    fn typed_literal(&self) -> bool {
        let long = ["double precision", "character varying", "timestamp with time zone", "timestamp without time zone"];
        let words = long.iter().find(|name| self.is(name)).map_or(1, |name| name.split(' ').count());
        matches!(self.word(words).token, Token::Text(_))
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
        if self.is("order by") {
            return self.refuse("ORDER BY in a call");
        }
        self.without(&["from", "for", "=>", ":="])?;
        self.expect(")")?;
        if self.is("over") {
            return self.refuse("a window function");
        }
        self.without(&["filter (", "within group"])?;
        self.node(at, Node::Call(call))
    }
}

/// The number with the other sign, which PostgreSQL has as one literal too
fn negative(node: &Node) -> Option<Node> {
    match node {
        Node::Int(number) => Some(match number.checked_neg() {
            Some(number) => Node::Int(number),
            None => Node::Decimal("9223372036854775808".to_string()),
        }),
        Node::Decimal(text) => {
            let text = match text.strip_prefix('-') {
                Some(positive) => positive.to_string(),
                None => format!("-{text}"),
            };
            Some(text.parse().map_or(Node::Decimal(text), Node::Int))
        }
        _ => None,
    }
}
