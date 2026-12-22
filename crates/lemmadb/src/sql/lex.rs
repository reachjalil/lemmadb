//! SQL text to words, by PostgreSQL's rules.
//! <https://www.postgresql.org/docs/18/sql-syntax-lexical.html>

use super::types::Type;
use crate::Error;

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    /// A key word, or a name without quotes, in lower case
    Word(String),
    /// A name in quotes, which is never a key word
    Quoted(String),
    /// A quoted literal
    Text(String),
    Int(i64),
    /// A number with a point or an exponent, or one that is too large for an i64
    Decimal(String),
    /// `$1` is 1.
    Param(usize),
    /// An operator, a bracket or another mark. Its place in the text says which one.
    Sign,
    /// What can't be read. The parser gives this error if it comes this far, as an error before it goes first.
    Bad(Error),
    End,
}

pub struct Word {
    pub token: Token,
    pub at: usize,
    pub end: usize,
}

/// The words of a text. The last one is `End` or `Bad`.
pub fn words(sql: &str) -> Vec<Word> {
    let mut lexer = Lexer { sql, at: 0 };
    let mut words = Vec::new();
    loop {
        let mut at = lexer.at;
        let token = lexer.space().and_then(|()| {
            at = lexer.at;
            lexer.token()
        });
        let token = token.unwrap_or_else(Token::Bad);
        let last = matches!(token, Token::End | Token::Bad(_));
        words.push(Word { token, at, end: lexer.at });
        if last {
            return words;
        }
    }
}

/// What a word can name without quotes. PostgreSQL has these four groups.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Class {
    Anything,
    /// A column or a table, but no function
    Column,
    /// A function, but no column or table
    Function,
    /// Nothing. It can still be a label after AS.
    Reserved,
}

pub fn class(word: &str) -> Class {
    match word {
        "all" | "analyse" | "analyze" | "and" | "any" | "array" | "as" | "asc" | "asymmetric" | "both" | "case"
        | "cast" | "check" | "collate" | "column" | "constraint" | "create" | "current_catalog" | "current_date"
        | "current_role" | "current_time" | "current_timestamp" | "current_user" | "default" | "deferrable"
        | "desc" | "distinct" | "do" | "else" | "end" | "except" | "false" | "fetch" | "for" | "foreign" | "from"
        | "grant" | "group" | "having" | "in" | "initially" | "intersect" | "into" | "lateral" | "leading"
        | "limit" | "localtime" | "localtimestamp" | "not" | "null" | "offset" | "on" | "only" | "or" | "order"
        | "placing" | "primary" | "references" | "returning" | "select" | "session_user" | "some" | "symmetric"
        | "system_user" | "table" | "then" | "to" | "trailing" | "true" | "union" | "unique" | "user" | "using"
        | "variadic" | "when" | "where" | "window" | "with" => Class::Reserved,
        "authorization" | "binary" | "collation" | "concurrently" | "cross" | "current_schema" | "freeze" | "full"
        | "ilike" | "inner" | "is" | "isnull" | "join" | "left" | "like" | "natural" | "notnull" | "outer"
        | "overlaps" | "right" | "similar" | "tablesample" | "verbose" => Class::Function,
        "between" | "bigint" | "bit" | "boolean" | "char" | "character" | "coalesce" | "dec" | "decimal" | "exists"
        | "extract" | "float" | "greatest" | "grouping" | "inout" | "int" | "integer" | "interval" | "json"
        | "json_array" | "json_arrayagg" | "json_exists" | "json_object" | "json_objectagg" | "json_query"
        | "json_scalar" | "json_serialize" | "json_table" | "json_value" | "least" | "merge_action" | "national"
        | "nchar" | "none" | "normalize" | "nullif" | "numeric" | "out" | "overlay" | "position" | "precision"
        | "real" | "row" | "setof" | "smallint" | "substring" | "time" | "timestamp" | "treat" | "trim" | "values"
        | "varchar" | "xmlattributes" | "xmlconcat" | "xmlelement" | "xmlexists" | "xmlforest" | "xmlnamespaces"
        | "xmlparse" | "xmlpi" | "xmlroot" | "xmlserialize" | "xmltable" => Class::Column,
        _ => Class::Anything,
    }
}

/// The most bytes that a name has
pub const LONGEST: usize = 63;

/// The beginning of a name, without a part of a character at its end
pub fn clip(name: &str, most: usize) -> &str {
    let mut end = most.min(name.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// PostgreSQL takes every character outside of ASCII as a letter.
fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_in_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit() || byte == b'$'
}

/// Text from bytes, or PostgreSQL's error if they aren't UTF-8 or have a zero among them
fn utf8(bytes: Vec<u8>) -> Result<String, Error> {
    Type::Text.receive(&bytes)?;
    Ok(String::from_utf8(bytes).expect("a text that was received is UTF-8"))
}

struct Lexer<'a> {
    sql: &'a str,
    at: usize,
}

impl Lexer<'_> {
    /// The byte that far ahead, or 0 after the end
    fn byte(&self, ahead: usize) -> u8 {
        self.sql.as_bytes().get(self.at + ahead).copied().unwrap_or(0)
    }

    fn ended(&self) -> bool {
        self.at >= self.sql.len()
    }

    fn skip_while(&mut self, test: impl Fn(u8) -> bool) {
        while !self.ended() && test(self.byte(0)) {
            self.at += 1;
        }
    }

    /// How many bytes the next character has
    fn width(&self) -> usize {
        self.sql[self.at..].chars().next().map_or(0, char::len_utf8)
    }

    /// PostgreSQL's error for the text from `start` to here
    fn bad(&self, message: &str, start: usize) -> Error {
        Error::new("42601", format!("{message} at or near \"{}\"", &self.sql[start..self.at])).at(start)
    }

    /// Goes over spaces and comments.
    fn space(&mut self) -> Result<(), Error> {
        loop {
            match (self.byte(0), self.byte(1)) {
                (b'-', b'-') => self.skip_while(|byte| byte != b'\n' && byte != b'\r'),
                (b'/', b'*') => self.comment()?,
                (byte, _) if is_space(byte) => self.at += 1,
                _ => return Ok(()),
            }
        }
    }

    /// Goes over a `/* comment */`, which can have others in it.
    fn comment(&mut self) -> Result<(), Error> {
        let start = self.at;
        let mut open = 0;
        while !self.ended() {
            match (self.byte(0), self.byte(1)) {
                (b'/', b'*') => open += 1,
                (b'*', b'/') => open -= 1,
                _ => {
                    self.at += 1;
                    continue;
                }
            }
            self.at += 2;
            if open == 0 {
                return Ok(());
            }
        }
        Err(self.bad("unterminated /* comment", start))
    }

    fn token(&mut self) -> Result<Token, Error> {
        let start = self.at;
        match (self.byte(0), self.byte(1)) {
            _ if self.ended() => Ok(Token::End),
            (b'\'', _) => self.text(1, false),
            (b'e' | b'E', b'\'') => self.text(2, true),
            (b'b' | b'B' | b'x' | b'X', b'\'') => Err(Error::unsupported("a bit string").at(start)),
            (b'n' | b'N', b'\'') => Err(Error::unsupported("the type character").at(start)),
            (b'u' | b'U', b'&') if matches!(self.byte(2), b'\'' | b'"') => Err(Error::unsupported("U&").at(start)),
            (b'"', _) => self.quoted(),
            (b'$', _) => self.dollar(),
            (b'0'..=b'9', _) | (b'.', b'0'..=b'9') => self.number(),
            (byte, _) if starts_name(byte) => {
                self.skip_while(is_in_name);
                let word = self.sql[start..self.at].to_ascii_lowercase();
                Ok(Token::Word(clip(&word, LONGEST).to_string()))
            }
            _ => self.sign(),
        }
    }

    /// `"a name"`, where two quotes stand for one
    fn quoted(&mut self) -> Result<Token, Error> {
        let start = self.at;
        let mut name = String::new();
        loop {
            self.at += 1;
            let from = self.at;
            self.skip_while(|byte| byte != b'"');
            if self.ended() {
                return Err(self.bad("unterminated quoted identifier", start));
            }
            name.push_str(&self.sql[from..self.at]);
            self.at += 1;
            if self.byte(0) != b'"' {
                break;
            }
            name.push('"');
        }
        if name.is_empty() {
            return Err(self.bad("zero-length delimited identifier", start));
        }
        Ok(Token::Quoted(clip(&utf8(name.into_bytes())?, LONGEST).to_string()))
    }

    /// `'a literal'`, where two quotes stand for one, or `E'..'`, where a backslash begins an escape
    fn text(&mut self, opening: usize, escapes: bool) -> Result<Token, Error> {
        let start = self.at;
        let mut text = Vec::new();
        self.at += opening;
        while !self.ended() {
            match (self.byte(0), self.byte(1)) {
                (b'\'', b'\'') => {
                    text.push(b'\'');
                    self.at += 2;
                }
                (b'\'', _) => {
                    self.at += 1;
                    if !self.goes_on() {
                        return Ok(Token::Text(utf8(text)?));
                    }
                }
                (b'\\', _) if escapes => self.escape(&mut text)?,
                (byte, _) => {
                    text.push(byte);
                    self.at += 1;
                }
            }
        }
        Err(self.bad("unterminated quoted string", start))
    }

    /// Whether the literal goes on in another pair of quotes, which has to stand on a later line
    fn goes_on(&mut self) -> bool {
        let end = self.at;
        loop {
            match (self.byte(0), self.byte(1)) {
                (b'-', b'-') => self.skip_while(|byte| byte != b'\n' && byte != b'\r'),
                (byte, _) if is_space(byte) => self.at += 1,
                _ => break,
            }
        }
        let goes_on = self.byte(0) == b'\'' && self.sql[end..self.at].contains(['\n', '\r']);
        self.at = if goes_on { self.at + 1 } else { end };
        goes_on
    }

    /// A backslash and what it stands for. An octal or hexadecimal number is a byte and not a character.
    fn escape(&mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        let letter = self.byte(1);
        if matches!(letter, b'u' | b'U') {
            let character = self.unicode()?;
            text.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
            return Ok(());
        }
        self.at += 1;
        if matches!(letter, b'0'..=b'7') {
            text.push(self.code(8, 3) as u8);
        } else if letter == b'x' && self.byte(1).is_ascii_hexdigit() {
            self.at += 1;
            text.push(self.code(16, 2) as u8);
        } else if !self.ended() {
            self.at += 1;
            text.push(match letter {
                b'b' => 0x08,
                b'f' => 0x0c,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'v' => 0x0b,
                other => other,
            });
        }
        Ok(())
    }

    /// The number that the next digits make, which are at most so many
    fn code(&mut self, base: u32, most: usize) -> u32 {
        let mut number = 0;
        for _ in 0..most {
            let Some(digit) = (self.byte(0) as char).to_digit(base) else { break };
            number = number * base + digit;
            self.at += 1;
        }
        number
    }

    /// `\u` with four digits or `\U` with eight. Two of them can make one character, as in UTF-16.
    fn unicode(&mut self) -> Result<char, Error> {
        let mut start = self.at;
        let mut code = self.unit()?;
        if (0xd800..0xdc00).contains(&code) {
            start = self.at;
            let mut low = 0;
            if self.byte(0) == b'\\' && matches!(self.byte(1), b'u' | b'U') {
                low = self.unit()?;
            } else {
                self.at += self.width();
            }
            let pair = (0xdc00..0xe000).contains(&low);
            // Half of a pair is no character, so without the other half this fails below.
            code = if pair { 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00) } else { 0xdc00 };
        }
        let half = (0xdc00..0xe000).contains(&code);
        let message = if half { "invalid Unicode surrogate pair" } else { "invalid Unicode escape value" };
        char::from_u32(code).filter(|character| *character != '\0').ok_or_else(|| self.bad(message, start))
    }

    fn unit(&mut self) -> Result<u32, Error> {
        let start = self.at;
        let digits = if self.byte(1) == b'u' { 4 } else { 8 };
        self.at += 2;
        let code = self.code(16, digits);
        if self.at < start + 2 + digits {
            let hint = "Unicode escapes must be \\uXXXX or \\UXXXXXXXX.";
            return Err(Error::new("22025", "invalid Unicode escape").hint(hint).at(start));
        }
        Ok(code)
    }

    /// `$1`, or a literal between two `$tag$`
    fn dollar(&mut self) -> Result<Token, Error> {
        let start = self.at;
        self.at += 1;
        if self.byte(0).is_ascii_digit() {
            return self.param(start);
        }
        if starts_name(self.byte(0)) {
            self.skip_while(|byte| is_in_name(byte) && byte != b'$');
        }
        if self.byte(0) != b'$' {
            self.at = start + 1;
            return Ok(Token::Sign);
        }
        self.at += 1;
        let from = self.at;
        let Some(length) = self.sql[from..].find(&self.sql[start..from]) else {
            self.at = self.sql.len();
            return Err(self.bad("unterminated dollar-quoted string", start));
        };
        self.at = from + length + (from - start);
        Ok(Token::Text(utf8(self.sql[from..from + length].into())?))
    }

    fn param(&mut self, start: usize) -> Result<Token, Error> {
        self.skip_while(|byte| byte.is_ascii_digit());
        let number = self.sql[start + 1..self.at].parse::<i32>();
        if starts_name(self.byte(0)) {
            self.skip_while(is_in_name);
            return Err(self.bad("trailing junk after parameter", start));
        }
        match number {
            // The protocol can't send more.
            Ok(number @ 1..=0xffff) => Ok(Token::Param(number as usize)),
            Ok(number) => Err(Error::new("42P02", format!("there is no parameter ${number}")).at(start)),
            Err(_) => Err(self.bad("parameter number too large", start)),
        }
    }

    fn number(&mut self) -> Result<Token, Error> {
        let start = self.at;
        let (base, name) = match (self.byte(0), self.byte(1)) {
            (b'0', b'x' | b'X') => (16, "hexadecimal"),
            (b'0', b'o' | b'O') => (8, "octal"),
            (b'0', b'b' | b'B') => (2, "binary"),
            _ => (10, "decimal"),
        };
        if base == 10 {
            self.decimal(start)?;
        } else {
            self.at += 2;
            self.digits(base);
        }
        let empty = base != 10 && self.at == start + 2;
        if empty || starts_name(self.byte(0)) {
            self.skip_while(is_in_name);
            let empty = empty && matches!(&self.sql[start + 2..self.at], "" | "_");
            let message = format!("invalid {name} integer");
            return Err(self.bad(if empty { &message } else { "trailing junk after numeric literal" }, start));
        }
        let text = self.sql[start..self.at].replace('_', "");
        let digits = if base == 10 { &text } else { &text[2..] };
        if let Ok(number) = i64::from_str_radix(digits, base) {
            return Ok(Token::Int(number));
        }
        if base == 10 {
            return Ok(Token::Decimal(text));
        }
        match u128::from_str_radix(digits, base) {
            Ok(number) => Ok(Token::Decimal(number.to_string())),
            Err(_) => Err(Error::unsupported(format!("so large a {name} integer")).at(start)),
        }
    }

    /// Goes over a number in base 10, with its point and its exponent.
    fn decimal(&mut self, start: usize) -> Result<(), Error> {
        self.digits(10);
        if self.byte(0) == b'.' && self.byte(1) != b'.' {
            self.at += 1;
            self.digits(10);
        }
        if matches!(self.byte(0), b'e' | b'E') {
            let sign = usize::from(matches!(self.byte(1), b'+' | b'-'));
            if self.byte(1 + sign).is_ascii_digit() {
                self.at += 1 + sign;
                self.digits(10);
            } else if sign == 1 {
                self.at += 2;
                return Err(self.bad("trailing junk after numeric literal", start));
            }
        }
        Ok(())
    }

    /// Goes over digits, with single `_` between them. PostgreSQL takes `0x_1` too, but not `_1`.
    fn digits(&mut self, base: u32) {
        let mut skip = usize::from(base != 10 && self.byte(0) == b'_');
        while (self.byte(skip) as char).is_digit(base) {
            self.at += skip + 1;
            skip = usize::from(self.byte(0) == b'_');
        }
    }

    fn sign(&mut self) -> Result<Token, Error> {
        let start = self.at;
        let rest = &self.sql[start..];
        let mut length = rest.bytes().take_while(|byte| b"~!@#^&|`?+-*/%<>=".contains(byte)).count();
        // A comment can begin right behind an operator.
        for comment in ["--", "/*"] {
            length = rest[..length].find(comment).unwrap_or(length);
        }
        // `a=-1` is `a = -1`. Only an operator with one of these signs in it can end in + or -.
        if !rest[..length].contains(['~', '!', '@', '#', '^', '&', '|', '`', '?', '%']) {
            while length > 1 && rest[..length].ends_with(['+', '-']) {
                length -= 1;
            }
        }
        if length == 0 {
            let pair = ["::", "..", ":="].iter().any(|pair| rest.starts_with(pair));
            length = if pair { 2 } else { self.width() };
        }
        self.at += length;
        if length > LONGEST {
            return Err(self.bad("operator too long", start));
        }
        Ok(Token::Sign)
    }
}
