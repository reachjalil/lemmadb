//! SQL types, and how each one is kept in the engine's four kinds of value.
//!
//! The engine knows NULL, booleans, 64-bit integers and strings of bytes, and it sorts them.
//! A type of SQL is a way to write its values as one of those, so that two values of the type
//! compare as their images do. Then indexes, ORDER BY and `=` are right for the new type
//! without a change of the engine, and its theorems hold as they are.
//!
//! | Type | Kept as | Why the order is right |
//! |---|---|---|
//! | `boolean` | a flag | false is before true |
//! | `smallint`, `integer`, `bigint` | an integer | the same order |
//! | `double precision` | an integer | [`from_float`] flips the bits of negative numbers |
//! | `text`, `varchar(n)`, `bytea` | its bytes | PostgreSQL's order with the locale `C` |
//! | `uuid` | its 16 bytes | PostgreSQL compares those |
//! | `date` | days since 2000-01-01 | the same order |
//! | `timestamp`, `timestamptz` | microseconds since 2000-01-01 | the same order |

use crate::{Error, Value};
use std::{fmt, mem, str};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Bool,
    Int2,
    Int4,
    Int8,
    Float8,
    Text,
    /// With the most characters it may have, if it says
    Varchar(Option<u32>),
    Bytea,
    Uuid,
    Date,
    Timestamp,
    /// The time zone is always UTC.
    Timestamptz,
    /// A literal or a parameter whose type nothing has settled. PostgreSQL calls it `unknown`.
    Unknown,
}

/// Each type with its number and its size in PostgreSQL's catalog, and its names. Messages use the first one.
const TYPES: [(Type, u32, i16, &[&str]); 13] = [
    (Type::Bool, 16, 1, &["boolean", "bool"]),
    (Type::Bytea, 17, -1, &["bytea"]),
    (Type::Int8, 20, 8, &["bigint", "int8"]),
    (Type::Int2, 21, 2, &["smallint", "int2"]),
    (Type::Int4, 23, 4, &["integer", "int", "int4"]),
    (Type::Text, 25, -1, &["text"]),
    (Type::Float8, 701, 8, &["double precision", "float8", "float"]),
    (Type::Unknown, 705, -2, &["unknown"]),
    (Type::Varchar(None), 1043, -1, &["character varying", "varchar"]),
    (Type::Date, 1082, 4, &["date"]),
    (Type::Timestamp, 1114, 8, &["timestamp without time zone", "timestamp"]),
    (Type::Timestamptz, 1184, 8, &["timestamp with time zone", "timestamptz"]),
    (Type::Uuid, 2950, 16, &["uuid"]),
];

impl Type {
    /// The type with this name in SQL, in lower case, such as `int`, `int8` or `character varying`.
    pub fn named(name: &str) -> Option<Type> {
        let entry = TYPES.iter().find(|entry| entry.3.contains(&name))?;
        // Nobody may ask for `unknown`. It is only what a literal is until its place settles it.
        Some(entry.0).filter(|kind| *kind != Type::Unknown)
    }

    fn entry(self) -> &'static (Type, u32, i16, &'static [&'static str]) {
        // Without a look at the length of a varchar
        let same = |other: &Type| mem::discriminant(other) == mem::discriminant(&self);
        TYPES.iter().find(|entry| same(&entry.0)).expect("every type is in the table")
    }

    /// The name that PostgreSQL shows in its messages, such as `character varying`.
    pub fn name(self) -> &'static str {
        self.entry().3[0]
    }

    /// The number of the type in PostgreSQL's catalog, which drivers go by.
    pub fn oid(self) -> u32 {
        self.entry().1
    }

    pub fn from_oid(oid: u32) -> Option<Type> {
        TYPES.iter().find(|entry| entry.1 == oid).map(|entry| entry.0)
    }

    /// How many bytes a value has, or a negative number if that varies, as the protocol wants it.
    pub fn size(self) -> i16 {
        self.entry().2
    }

    /// Reads a value from text as PostgreSQL does, or gives its error.
    pub fn parse(self, text: &str) -> Result<Value, Error> {
        check_text(text.as_bytes())?;
        match self {
            Type::Bool => parse_bool(text).map(Value::Flag).ok_or_else(|| self.invalid(text)),
            Type::Int2 | Type::Int4 | Type::Int8 => self.parse_int(text).map(Value::Int),
            Type::Text | Type::Varchar(_) | Type::Unknown => self.fits(Value::Text(text.into())),
            _ => todo!(),
        }
    }

    /// PostgreSQL's error for a text that isn't one of the type
    fn invalid(self, text: &str) -> Error {
        Error::new("22P02", format!("invalid input syntax for type {}: \"{text}\"", self.name()))
    }

    /// A sign, digits with single `_` between them, and before them `0x`, `0o` or `0b` for another base.
    fn parse_int(self, text: &str) -> Result<i64, Error> {
        let too_large = || Error::new("22003", format!("value \"{text}\" is out of range for type {}", self.name()));
        let word = trim(text);
        let digits = word.strip_prefix(['-', '+']).unwrap_or(word);
        let (base, digits) = match digits.get(..2) {
            Some("0x" | "0X") => (16, &digits[2..]),
            Some("0o" | "0O") => (8, &digits[2..]),
            Some("0b" | "0B") => (2, &digits[2..]),
            _ => (10, digits),
        };
        // PostgreSQL takes `0x_1` and not `_1`.
        let digits = if base == 10 { digits } else { digits.strip_prefix('_').unwrap_or(digits) };
        let most = 1i128 << (8 * self.size() - 1);
        let mut number = 0;
        let mut last = '_';
        for next in digits.chars() {
            if next != '_' || last == '_' {
                let digit = next.to_digit(base).ok_or_else(|| self.invalid(text))?;
                if number > most / base as i128 {
                    return Err(too_large());
                }
                number = number * base as i128 + digit as i128;
            }
            last = next;
        }
        if last == '_' {
            return Err(self.invalid(text));
        }
        let number = if word.starts_with('-') { -number } else { number };
        if number < -most || number >= most { Err(too_large()) } else { Ok(number as i64) }
    }

    /// The text that PostgreSQL shows, or `None` for NULL.
    pub fn print(self, value: &Value) -> Option<String> {
        Some(match (self, value) {
            (_, Value::Null) => return None,
            (_, Value::Flag(yes)) => if *yes { "t" } else { "f" }.to_string(),
            (Type::Float8 | Type::Date | Type::Timestamp | Type::Timestamptz, _) => todo!(),
            (_, Value::Int(number)) => number.to_string(),
            (Type::Bytea | Type::Uuid, _) => todo!(),
            (_, Value::Text(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        })
    }

    /// Reads a value in PostgreSQL's binary format.
    pub fn receive(self, bytes: &[u8]) -> Result<Value, Error> {
        self.fits(match self {
            Type::Bool => Value::Flag(exactly(bytes)? != [0]),
            Type::Int2 => Value::Int(i16::from_be_bytes(exactly(bytes)?).into()),
            Type::Int4 => Value::Int(i32::from_be_bytes(exactly(bytes)?).into()),
            Type::Int8 => Value::Int(i64::from_be_bytes(exactly(bytes)?)),
            Type::Text | Type::Varchar(_) | Type::Unknown => {
                check_text(bytes)?;
                Value::Text(bytes.to_vec())
            }
            _ => todo!(),
        })
    }

    /// Writes a value in PostgreSQL's binary format, or `None` for NULL.
    pub fn send(self, value: &Value) -> Option<Vec<u8>> {
        Some(match (self, value) {
            (_, Value::Null) => return None,
            (_, Value::Flag(yes)) => vec![*yes as u8],
            (_, Value::Text(bytes)) => bytes.clone(),
            (Type::Int2, Value::Int(number)) => (*number as i16).to_be_bytes().to_vec(),
            (Type::Int4, Value::Int(number)) => (*number as i32).to_be_bytes().to_vec(),
            (Type::Int8, Value::Int(number)) => number.to_be_bytes().to_vec(),
            _ => todo!(),
        })
    }

    /// Checks a value that is on its way into a column of this type, or that a calculation gave, and gives
    /// it as it is kept. Spaces past the end of a `varchar(n)` are cut and anything else there is refused.
    pub fn fits(self, value: Value) -> Result<Value, Error> {
        let out_of_range = |code| Err(Error::new(code, format!("{} out of range", self.name())));
        match (self, &value) {
            (Type::Int2, Value::Int(number)) if i16::try_from(*number).is_err() => out_of_range("22003"),
            (Type::Int4, Value::Int(number)) if i32::try_from(*number).is_err() => out_of_range("22003"),
            (Type::Varchar(Some(most)), Value::Text(bytes)) => {
                let end = end_of(bytes, most);
                if bytes[end..].iter().any(|byte| *byte != b' ') {
                    return Err(Error::new("22001", format!("value too long for type {self}")));
                }
                Ok(self.cut(value))
            }
            _ => Ok(value),
        }
    }

    /// An explicit cast to `varchar(n)` cuts whatever is past the end, where `fits` would refuse it.
    pub fn cut(self, value: Value) -> Value {
        match (self, value) {
            (Type::Varchar(Some(most)), Value::Text(mut bytes)) => {
                bytes.truncate(end_of(&bytes, most));
                Value::Text(bytes)
            }
            (_, value) => value,
        }
    }
}

/// The type as SQL writes it, with the length of a varchar
impl fmt::Display for Type {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Varchar(Some(most)) => write!(out, "{}({most})", self.name()),
            _ => out.write_str(self.name()),
        }
    }
}

/// Without the spaces around, by C's idea of a space, which has one more than Rust's
fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c'])
}

/// The beginning of a word is enough, if no other word begins so.
fn parse_bool(text: &str) -> Option<bool> {
    match trim(text).to_ascii_lowercase().as_str() {
        "t" | "tr" | "tru" | "true" | "y" | "ye" | "yes" | "on" | "1" => Some(true),
        "f" | "fa" | "fal" | "fals" | "false" | "n" | "no" | "of" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// Text is UTF-8 without a zero byte, as in PostgreSQL, which ends its strings with one.
pub(crate) fn check_text(bytes: &[u8]) -> Result<&str, Error> {
    let (text, good) = match str::from_utf8(bytes) {
        Ok(text) => (text, bytes.len()),
        Err(error) => ("", error.valid_up_to()),
    };
    let at = bytes[..good].iter().position(|byte| *byte == 0).unwrap_or(good);
    // How long the character says that it is
    let size = match bytes.get(at) {
        None => return Ok(text),
        Some(0xc0..=0xdf) => 2,
        Some(0xe0..=0xef) => 3,
        Some(0xf0..=0xf7) => 4,
        Some(_) => 1,
    };
    let shown: Vec<String> = bytes[at..].iter().take(size).map(|byte| format!("0x{byte:02x}")).collect();
    Err(Error::new("22021", format!("invalid byte sequence for encoding \"UTF8\": {}", shown.join(" "))))
}

/// Where the first `most` characters of a text end
fn end_of(text: &[u8], most: u32) -> usize {
    // In UTF-8 each character has one byte that isn't of the form 10xxxxxx, and that is its first.
    let mut starts = (0..text.len()).filter(|at| text[*at] & 0xc0 != 0x80);
    starts.nth(most as usize).unwrap_or(text.len())
}

fn exactly<const N: usize>(bytes: &[u8]) -> Result<[u8; N], Error> {
    bytes.try_into().map_err(|_| Error::new("22P03", "incorrect binary data format"))
}

/// A number whose order among integers is the order of the numbers. NaN is the greatest, as in PostgreSQL.
pub fn from_float(number: f64) -> i64 {
    let _ = number;
    todo!()
}

pub fn to_float(kept: i64) -> f64 {
    let _ = kept;
    todo!()
}

#[cfg(test)]
mod tests;
