//! SQL text to words, by PostgreSQL's rules.
//! <https://www.postgresql.org/docs/18/sql-syntax-lexical.html>

use super::types::{check_text, numeric};
use crate::Error;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A key word, or a name without quotes
    Word,
    /// A name in quotes, which is never a key word
    Quoted,
    /// A quoted literal
    Text,
    Bits,
    Number,
    /// `$1`
    Param,
    /// An operator, a bracket or another mark
    Sign,
    End,
}

pub struct Word<'a> {
    pub kind: Kind,
    /// A word in lower case, a literal without its quotes and escapes, a number in base 10 without `_`
    pub text: Cow<'a, str>,
    pub at: usize,
    pub end: usize,
}

/// COPY needs an exchange of messages before the next SQL statement can run.
pub(crate) fn starts_copy(sql: &str) -> bool {
    let mut lexer = Lexer { sql, at: 0, single: 0 };
    lexer.word().is_ok_and(|word| word.kind == Kind::Word && word.text == "copy")
}

/// The words of a text, with an `End` behind them. If something can't be read, they end before it and the
/// error comes along. It only counts if the parser gets that far, since what is wrong before it goes first.
pub fn words(sql: &str) -> (Vec<Word<'_>>, Option<Error>) {
    let mut lexer = Lexer { sql, at: 0, single: 0 };
    let mut words = Vec::new();
    loop {
        let (word, error) = match lexer.word() {
            Ok(word) => (word, None),
            Err(error) => {
                let at = error.at.unwrap_or(lexer.at);
                (Word { kind: Kind::End, text: "".into(), at, end: at }, Some(error))
            }
        };
        let last = word.kind == Kind::End;
        words.push(word);
        if last {
            return (words, error);
        }
    }
}

/// Looks for the end of a statement in a text that gets longer, so that a shell knows when to ask for another line.
/// It goes on where it was, since one INSERT can have a great many lines.
#[derive(Default)]
pub struct Ending {
    /// How much of the text it knows
    seen: usize,
    /// Where the last word begins, which may go on in the next line
    last: usize,
    /// Where the quotes or the comment begin that the text ends in
    open: Option<usize>,
}

impl Ending {
    /// Where the first statement ends, which is behind a semicolon in no quotes and no comment. The text has to
    /// begin like the one before, with whole lines.
    pub fn find(&mut self, sql: &str) -> Option<usize> {
        let news = &sql[self.seen..];
        self.seen = sql.len();
        if self.open.is_some_and(|start| !can_close(&sql[start..], news)) {
            return None;
        }
        self.open = None;
        let mut lexer = Lexer { sql, at: self.last, single: 0 };
        while !lexer.ended() {
            let start = lexer.at;
            match lexer.word() {
                Ok(word) if word.kind == Kind::End => break,
                Ok(word) if word.kind == Kind::Sign && word.text == ";" => return Some(word.end),
                Err(error) if lexer.ended() => self.open = error.at,
                // What can't be read is for the parser to say, and the statement still goes on behind it.
                Err(_) if lexer.at == start => lexer.at += 1,
                _ => {}
            }
            self.last = start;
        }
        None
    }

    /// What the prompt of `psql` has inside a statement: the quotes that are open, `*` in a comment, or else `-`
    pub fn sign(&self, sql: &str) -> char {
        match self.open.map(|start| sql.as_bytes()[start]) {
            Some(mark @ (b'"' | b'$')) => mark.into(),
            Some(b'/') => '*',
            // E'..' begins with a letter.
            Some(_) => '\'',
            None => '-',
        }
    }
}

/// Whether the quotes or the comment that `open` begins with can end in the lines that are new
fn can_close(open: &str, news: &str) -> bool {
    let quote = match open.as_bytes()[0] {
        b'/' => return news.contains("*/"),
        b'$' => return open[1..].find('$').is_none_or(|end| news.contains(&open[..end + 2])),
        b'"' => '"',
        _ => '\'',
    };
    // In E'..' a quote behind a backslash ends nothing, and in all of them two quotes stand for one.
    let has_escapes = !open.starts_with(['"', '\'']);
    let mut letters = news.chars();
    while let Some(letter) = letters.next() {
        if letter == '\\' && has_escapes {
            letters.next();
        } else if letter == quote && letters.next() != Some(quote) {
            return true;
        }
    }
    false
}

/// What a word can be without quotes. Each one can also be what comes before it here.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Class {
    /// Any name
    Name,
    /// The name of a function or a type, and not of a table or a column
    Function,
    /// Only a label after AS, or a name behind a dot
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
        _ => Class::Name,
    }
}

/// The most bytes that a name has
pub const LONGEST: usize = 63;

/// The beginning of a name, without half a character at its end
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
pub fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

pub fn is_in_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit() || byte == b'$'
}

struct Lexer<'a> {
    sql: &'a str,
    at: usize,
    /// Up to here, each + and - is known to be an operator by itself.
    single: usize,
}

impl<'a> Lexer<'a> {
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

    /// PostgreSQL's error for the text from `start` to here
    fn bad(&self, message: &str, start: usize) -> Error {
        Error::new("42601", format!("{message} at or near \"{}\"", &self.sql[start..self.at])).at(start)
    }

    /// Goes over spaces and `-- comments`.
    fn space(&mut self) {
        while is_space(self.byte(0)) || (self.byte(0), self.byte(1)) == (b'-', b'-') {
            if is_space(self.byte(0)) {
                self.at += 1;
            } else {
                self.skip_while(|byte| byte != b'\n' && byte != b'\r');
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

    fn word(&mut self) -> Result<Word<'a>, Error> {
        self.space();
        while (self.byte(0), self.byte(1)) == (b'/', b'*') {
            self.comment()?;
            self.space();
        }
        let at = self.at;
        let (kind, text) = self.kind_and_text()?;
        Ok(Word { kind, text, at, end: self.at })
    }

    fn kind_and_text(&mut self) -> Result<(Kind, Cow<'a, str>), Error> {
        let start = self.at;
        Ok(match (self.byte(0), self.byte(1)) {
            _ if self.ended() => (Kind::End, "".into()),
            (b'\'', _) => (Kind::Text, self.text(1)?.into()),
            (b'e' | b'E', b'\'') => (Kind::Text, self.text(2)?.into()),
            (b'u' | b'U', b'&') if self.byte(2) == b'\'' => (Kind::Text, self.text(3)?.into()),
            (marker @ (b'b' | b'B' | b'x' | b'X'), b'\'') => {
                self.at += 1;
                let digits = self.text(1)?;
                (Kind::Bits, format!("{}{digits}", char::from(marker.to_ascii_uppercase())).into())
            }
            (b'n' | b'N', b'\'') | (b'u' | b'U', b'&') => {
                return Err(Error::unsupported(self.sql[start..start + 2].to_uppercase()).at(start));
            }
            (b'"', _) => (Kind::Quoted, self.quoted()?.into()),
            (b'$', b'0'..=b'9') => (Kind::Param, self.param()?.into()),
            (b'$', _) => self.dollar()?,
            (b'0'..=b'9', _) | (b'.', b'0'..=b'9') => (Kind::Number, self.number()?),
            (byte, _) if starts_name(byte) => {
                self.skip_while(is_in_name);
                let word = clip(&self.sql[start..self.at], LONGEST);
                let folds = word.bytes().any(|byte| byte.is_ascii_uppercase());
                (Kind::Word, if folds { word.to_ascii_lowercase().into() } else { word.into() })
            }
            _ => (Kind::Sign, self.sign()?.into()),
        })
    }

    /// `"a name"`, where two quotes stand for one
    fn quoted(&mut self) -> Result<String, Error> {
        let start = self.at;
        loop {
            self.at += 1;
            self.skip_while(|byte| byte != b'"');
            if self.ended() {
                return Err(self.bad("unterminated quoted identifier", start));
            }
            self.at += 1;
            if self.byte(0) != b'"' {
                break;
            }
        }
        let name = self.sql[start + 1..self.at - 1].replace("\"\"", "\"");
        if name.is_empty() {
            return Err(self.bad("zero-length delimited identifier", start));
        }
        check_text(name.as_bytes())?;
        if name.contains(super::schema::SEP) {
            return Err(self.bad("reserved character in identifier", start));
        }
        Ok(clip(&name, LONGEST).to_string())
    }

    /// `'a literal'`, or `E'..'` with escapes. Two quotes stand for one.
    fn text(&mut self, opening: usize) -> Result<String, Error> {
        let start = self.at;
        let mut text = Vec::new();
        // The literal is read to its end in any case, so that whoever goes on doesn't start in the middle of it.
        let mut wrong = None;
        self.at += opening;
        while !self.ended() {
            match self.byte(0) {
                b'\'' => {
                    self.at += 1;
                    if self.byte(0) == b'\'' {
                        text.push(b'\'');
                        self.at += 1;
                    } else if !self.goes_on() {
                        return wrong.map_or_else(|| Ok(check_text(&text)?.to_string()), Err);
                    }
                }
                b'\\' if opening == 2 => wrong = wrong.or(self.escape(&mut text).err()),
                b'\\' if opening == 3 => wrong = wrong.or(self.unicode(&mut text).err()),
                byte => {
                    text.push(byte);
                    self.at += 1;
                }
            }
        }
        Err(wrong.unwrap_or_else(|| self.bad("unterminated quoted string", start)))
    }

    /// Whether the literal goes on in other quotes, which has to be on a later line
    fn goes_on(&mut self) -> bool {
        let end = self.at;
        self.space();
        let goes_on = self.byte(0) == b'\'' && self.sql[end..self.at].contains(['\n', '\r']);
        self.at = if goes_on { self.at + 1 } else { end };
        goes_on
    }

    fn unicode(&mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        let start = self.at;
        self.at += 1;
        if self.byte(0) == b'\\' {
            self.at += 1;
            text.push(b'\\');
            return Ok(());
        }
        let mut code = self.unicode_code(start)?;
        if (0xd800..0xdc00).contains(&code) {
            let second = self.at;
            if self.byte(0) != b'\\' {
                return Err(Error::new("42601", "invalid Unicode surrogate pair").at(second));
            }
            self.at += 1;
            let low = self.unicode_code(second)?;
            if !(0xdc00..0xe000).contains(&low) {
                return Err(Error::new("42601", "invalid Unicode surrogate pair").at(second));
            }
            code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
        } else if (0xdc00..0xe000).contains(&code) {
            return Err(Error::new("42601", "invalid Unicode surrogate pair").at(start));
        }
        let ch = char::from_u32(code)
            .filter(|ch| *ch != '\0')
            .ok_or_else(|| Error::new("42601", "invalid Unicode escape value").at(start))?;
        text.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
        Ok(())
    }

    fn unicode_code(&mut self, start: usize) -> Result<u32, Error> {
        let digits = if self.byte(0) == b'+' {
            self.at += 1;
            6
        } else {
            4
        };
        let end = self.at + digits;
        let code = self.code(16, digits);
        if self.at != end {
            return Err(Error::new("42601", "invalid Unicode escape")
                .at(start)
                .hint(r"Unicode escapes must be \XXXX or \+XXXXXX."));
        }
        Ok(code)
    }

    /// A backslash and what it stands for. After `\` or `\x` comes the number of a byte, not of a character.
    fn escape(&mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        let (start, letter) = (self.at, self.byte(1));
        self.at = (start + 2).min(self.sql.len());
        match letter {
            b'0'..=b'7' => {
                self.at -= 1;
                text.push(self.code(8, 3) as u8);
            }
            b'x' if self.byte(0).is_ascii_hexdigit() => text.push(self.code(16, 2) as u8),
            b'u' | b'U' => {
                let digits = if letter == b'u' { 4 } else { 8 };
                let code = self.code(16, digits);
                if self.at < start + 2 + digits {
                    let hint = "Unicode escapes must be \\uXXXX or \\UXXXXXXXX.";
                    return Err(Error::new("22025", "invalid Unicode escape").hint(hint).at(start));
                }
                if (0xd800..0xe000).contains(&code) {
                    return Err(Error::unsupported("a character in two halves").at(start));
                }
                let character = char::from_u32(code).filter(|character| *character != '\0');
                let character = character.ok_or_else(|| self.bad("invalid Unicode escape value", start))?;
                text.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
            }
            b'b' => text.push(0x08),
            b'f' => text.push(0x0c),
            b'n' => text.push(b'\n'),
            b'r' => text.push(b'\r'),
            b't' => text.push(b'\t'),
            b'v' => text.push(0x0b),
            _ => text.push(letter),
        }
        Ok(())
    }

    /// The number that the next digits make, which are at most so many
    fn code(&mut self, base: u32, most: usize) -> u32 {
        let mut code = 0;
        for _ in 0..most {
            let Some(digit) = (self.byte(0) as char).to_digit(base) else { break };
            code = code * base + digit;
            self.at += 1;
        }
        code
    }

    fn param(&mut self) -> Result<&'a str, Error> {
        let start = self.at;
        self.at += 1;
        self.skip_while(|byte| byte.is_ascii_digit());
        let number = &self.sql[start + 1..self.at];
        if starts_name(self.byte(0)) {
            self.skip_while(is_in_name);
            return Err(self.bad("trailing junk after parameter", start));
        }
        match number.parse::<i32>() {
            // The protocol can't send more.
            Ok(1..=0xffff) => Ok(number),
            Ok(number) => Err(Error::new("42P02", format!("there is no parameter ${number}")).at(start)),
            Err(_) => Err(self.bad("parameter number too large", start)),
        }
    }

    /// `$tag$a literal$tag$`, where the tag can be empty
    fn dollar(&mut self) -> Result<(Kind, Cow<'a, str>), Error> {
        let start = self.at;
        self.at += 1;
        if starts_name(self.byte(0)) {
            self.skip_while(|byte| is_in_name(byte) && byte != b'$');
        }
        if self.byte(0) != b'$' {
            self.at = start + 1;
            return Ok((Kind::Sign, "$".into()));
        }
        self.at += 1;
        let (from, tag) = (self.at, &self.sql[start..self.at]);
        let Some(length) = self.sql[from..].find(tag) else {
            self.at = self.sql.len();
            return Err(self.bad("unterminated dollar-quoted string", start));
        };
        self.at = from + length + tag.len();
        Ok((Kind::Text, check_text(&self.sql.as_bytes()[from..from + length])?.to_string().into()))
    }

    fn number(&mut self) -> Result<Cow<'a, str>, Error> {
        let start = self.at;
        let base = match (self.byte(0), self.byte(1)) {
            (b'0', b'x' | b'X') => 16,
            (b'0', b'o' | b'O') => 8,
            (b'0', b'b' | b'B') => 2,
            _ => 10,
        };
        if base == 10 {
            self.decimal();
        } else {
            self.at += 2;
            self.digits(base);
        }
        let empty = base != 10 && self.at == start + 2;
        if empty || starts_name(self.byte(0)) {
            self.skip_while(is_in_name);
            return Err(self.bad("trailing junk after numeric literal", start));
        }
        let mut text = Cow::Borrowed(&self.sql[start..self.at]);
        if text.contains('_') {
            text = text.replace('_', "").into();
        }
        if base == 10 {
            return Ok(text);
        }
        match u128::from_str_radix(&text[2..], base) {
            Ok(number) => Ok(number.to_string().into()),
            Err(_) => {
                let parsed = numeric::parse(&text).ok_or_else(|| self.bad("invalid numeric literal", start))?;
                Ok(parsed.map_err(|error| error.at(start))?.to_string().into())
            }
        }
    }

    /// Goes over a number in base 10, with its point and its exponent.
    fn decimal(&mut self) {
        self.digits(10);
        if self.byte(0) == b'.' && self.byte(1) != b'.' {
            self.at += 1;
            self.digits(10);
        }
        let sign = usize::from(matches!(self.byte(1), b'+' | b'-'));
        if matches!(self.byte(0), b'e' | b'E') && self.byte(1 + sign).is_ascii_digit() {
            self.at += 1 + sign;
            self.digits(10);
        }
    }

    /// Goes over digits, with single `_` between them. PostgreSQL takes `0x_1` too, but not `_1`.
    fn digits(&mut self, base: u32) {
        let mut skip = usize::from(base != 10 && self.byte(0) == b'_');
        while (self.byte(skip) as char).is_digit(base) {
            self.at += skip + 1;
            skip = usize::from(self.byte(0) == b'_');
        }
    }

    fn sign(&mut self) -> Result<&'a str, Error> {
        let (sql, start) = (self.sql, self.at);
        let rest = &sql[start..];
        if start < self.single {
            self.at += 1;
            return Ok(&rest[..1]);
        }
        let mut length = rest.bytes().take_while(|byte| b"~!@#^&|`?+-*/%<>=".contains(byte)).count();
        // A comment can begin right behind an operator.
        for comment in ["--", "/*"] {
            length = rest[..length].find(comment).unwrap_or(length);
        }
        // `a=-1` is `a = -1`. Only an operator with one of these signs in it can end in + or -.
        if !rest[..length].contains(['~', '!', '@', '#', '^', '&', '|', '`', '?', '%']) {
            self.single = start + length;
            while length > 1 && rest[..length].ends_with(['+', '-']) {
                length -= 1;
            }
        }
        if length == 0 {
            let pair = ["::", "..", ":="].iter().any(|pair| rest.starts_with(pair));
            length = if pair { 2 } else { rest.chars().next().map_or(0, char::len_utf8) };
        }
        self.at += length;
        if length > LONGEST { Err(self.bad("operator too long", start)) } else { Ok(&rest[..length]) }
    }
}
