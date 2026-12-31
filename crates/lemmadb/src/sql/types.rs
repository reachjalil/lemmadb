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
//! | `numeric` | bytes | [`numeric`] has the sign first, then the size, and then the digits |
//! | `real`, `double precision` | an integer | [`from_float`] flips the bits of negative numbers |
//! | `text`, `varchar(n)`, `name`, `"char"`, `bytea` | its bytes | PostgreSQL's order with the locale `C` |
//! | `char(n)` | its bytes without the blanks at the end | PostgreSQL doesn't look at those when it compares |
//! | `uuid` | its 16 bytes | PostgreSQL compares those |
//! | ranges | bytes | lower bound, then upper bound, with empty first and the wire value last |
//! | `date` | days since 2000-01-01 | the same order |
//! | `time` | microseconds since midnight | the same order |
//! | `timestamp`, `timestamptz` | microseconds since 2000-01-01 | the same order |
//! | `interval` | bytes | [`interval`] has the length first, and then the months and the days |
//! | `oid` | an integer | the same order |
//! | `regclass` and its kind | the 4 bytes of the number, and the name behind them | the number decides |
//! | time with time zone | an integer | UTC microseconds first, then the signed offset in seconds west |
//! | bit, bit varying | a byte per digit | the first unequal digit decides, then the length |
//! | enum | 4 bytes of rank followed by the label | changing the order rewrites affected rows and indexes |
//! | `json` | its bytes | nothing compares it, in PostgreSQL either |
//! | `jsonb` | bytes | [`mod@json`] has for each value what it is, how large it is, and what is in it |
//! | an array of any of these | bytes | [`mod@array`] has the entries first, and then the dimensions |

pub mod array;
pub(crate) mod bits;
mod date_reader;
pub mod float;
pub mod interval;
pub mod json;
pub(super) mod jsonpath;
pub mod numeric;
pub(crate) mod ranges;
mod time;
pub(crate) mod timetz;
mod zone;

use crate::{Error, Value};
use array::Array;
use interval::Interval;
use json::Kept;
use lemmadb_core::lemma_row::{compare, copy_value};
use numeric::Numeric;
use std::borrow::Cow;
use std::ops::RangeInclusive;
use std::sync::LazyLock;
use std::{fmt, mem, str};
use timetz::Clock;

pub use float::{Math, from_float, to_float};
pub use time::{DAY, EPOCH, date_of, days_of, moment};
pub(crate) use time::{DateOrder, Style, since_epoch};
pub(crate) use zone::Zone;

/// The types that LemmaDB has. PostgreSQL's other names aren't there, rather than being nearly right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Bool,
    Int2,
    Int4,
    Int8,
    /// With how many digits it may have, and how many of them are behind the point, if it says
    Numeric(Option<(u16, i16)>),
    Float4,
    Float8,
    Text,
    /// With the most characters it may have, if it says
    Varchar(Option<u32>),
    /// With how many characters it has. Blanks at the end that make them so many are only there where one is shown.
    /// Without a number it is `bpchar`, where each value keeps the blanks that it comes with.
    Char(Option<u32>),
    /// The name of a user, a table and the like, which has at most 63 bytes
    Name,
    Bytea,
    Bit(Option<u32>),
    Varbit(Option<u32>),
    Uuid,
    /// Catalog row of a named enum in this database.
    Enum(u32),
    /// Catalog row of a standalone composite type.
    Composite(u32),
    Int4Range,
    NumRange,
    DateRange,
    Int8Range,
    Int4MultiRange,

    /// JSON as somebody wrote it
    Json,
    /// What a JSON says
    Jsonb,
    Jsonpath,
    Date,
    /// A time of day. The number says how many digits of a second it keeps.
    Time(Option<u8>),
    /// A clock time with its own offset in seconds
    Timetz(Option<u8>),
    /// A date and a time of day, with the same number
    Timestamp(Option<u8>),
    /// A moment, which each session shows in its own time zone
    Timestamptz(Option<u8>),
    /// So many months, days and microseconds
    Interval,
    /// The number of something in the catalog
    Oid,
    /// `"char"`, which is one byte or none
    Letter,
    // These are numbers from the catalog too, and each is shown as the name of what has it.
    Regclass,
    Regnamespace,
    Regproc,
    Regrole,
    Regtype,
    /// An array with entries of one type. Each value has dimensions of its own.
    Array(Element),
    /// A literal or a parameter whose type nothing has settled. PostgreSQL calls it `unknown`.
    Unknown,
    /// What a function gives that has nothing to say, such as `pg_advisory_lock`. It prints as an empty text.
    Void,
    /// A whole row, as its text
    Record,
}

/// For built-in types, the position and type modifier. For an enum, the reserved position
/// u8::MAX and the row number of its catalog definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Element {
    place: u8,
    modifier: i32,
}

/// A `numeric` that doesn't say how many digits it may have
pub const NUMERIC: Type = Type::Numeric(None);
/// The time types at full microsecond precision
pub const TIME: Type = Type::Time(None);
pub const TIMETZ: Type = Type::Timetz(None);
pub const TIMESTAMP: Type = Type::Timestamp(None);
pub const TIMESTAMPTZ: Type = Type::Timestamptz(None);

/// The modifier of an `int2vector` or an `oidvector`. Such a list in the catalog is an array whose first entry has the
/// number 0, and only its text is another one.
const VECTOR: i32 = -2;
/// The two vectors with their numbers and names
const VECTORS: [(Type, u32, &str); 2] = [(list(21, VECTOR), 22, "int2vector"), (OIDS, 30, "oidvector")];
/// `oidvector`
pub const OIDS: Type = list(26, VECTOR);
/// An array of names
pub const NAMES: Type = list(19, -1);

/// The array with entries of the type with this number
const fn list(oid: u32, modifier: i32) -> Type {
    let mut place = 0;
    while TYPES[place].1 != oid {
        place += 1;
    }
    Type::Array(Element { place: place as u8, modifier })
}

/// Each type with its number, the number of its array and its size in PostgreSQL's catalog, and its names. Messages use
/// the first one.
const TYPES: [(Type, u32, u32, i16, &[&str]); 39] = [
    (Type::Bool, 16, 1000, 1, &["boolean", "bool"]),
    (Type::Bytea, 17, 1001, -1, &["bytea"]),
    (Type::Letter, 18, 1002, 1, &["\"char\""]),
    (Type::Name, 19, 1003, 64, &["name"]),
    (Type::Int8, 20, 1016, 8, &["bigint", "int8"]),
    (Type::Int2, 21, 1005, 2, &["smallint", "int2"]),
    (Type::Int4, 23, 1007, 4, &["integer", "int", "int4"]),
    (Type::Regproc, 24, 1008, 4, &["regproc"]),
    (Type::Text, 25, 1009, -1, &["text"]),
    (Type::Oid, 26, 1028, 4, &["oid"]),
    (Type::Json, 114, 199, -1, &["json"]),
    (Type::Float4, 700, 1021, 4, &["real", "float4"]),
    (Type::Float8, 701, 1022, 8, &["double precision", "float8", "float"]),
    // It has no array, so this is its own number again.
    (Type::Unknown, 705, 705, -2, &["unknown"]),
    (Type::Char(None), 1042, 1014, -1, &["character", "char", "bpchar"]),
    (Type::Varchar(None), 1043, 1015, -1, &["character varying", "varchar", "char varying"]),
    (Type::Date, 1082, 1182, 4, &["date"]),
    (TIME, 1083, 1183, 8, &["time without time zone", "time"]),
    (TIMESTAMP, 1114, 1115, 8, &["timestamp without time zone", "timestamp"]),
    (TIMESTAMPTZ, 1184, 1185, 8, &["timestamp with time zone", "timestamptz"]),
    (Type::Interval, 1186, 1187, 16, &["interval"]),
    (NUMERIC, 1700, 1231, -1, &["numeric", "decimal", "dec"]),
    (Type::Regclass, 2205, 2210, 4, &["regclass"]),
    (Type::Regtype, 2206, 2211, 4, &["regtype"]),
    (Type::Record, 2249, 2287, -1, &["record"]),
    (Type::Void, 2278, 2278, 4, &["void"]),
    (Type::Uuid, 2950, 2951, 16, &["uuid"]),
    (Type::Jsonb, 3802, 3807, -1, &["jsonb"]),
    (Type::Regnamespace, 4089, 4090, 4, &["regnamespace"]),
    (Type::Regrole, 4096, 4097, 4, &["regrole"]),
    (Type::Int4Range, 3904, 3905, -1, &["int4range"]),
    (Type::NumRange, 3906, 3907, -1, &["numrange"]),
    (Type::DateRange, 3912, 3913, -1, &["daterange"]),
    (Type::Int8Range, 3926, 3927, -1, &["int8range"]),
    (Type::Int4MultiRange, 4451, 6150, -1, &["int4multirange"]),
    (Type::Bit(None), 1560, 1561, -1, &["bit"]),
    (Type::Varbit(None), 1562, 1563, -1, &["bit varying", "varbit"]),
    (TIMETZ, 1266, 1270, 12, &["time with time zone", "timetz"]),
    (Type::Jsonpath, 4072, 4073, -1, &["jsonpath"]),
];

/// What messages call an array of each type in the table
static ARRAYS: LazyLock<Vec<String>> =
    LazyLock::new(|| TYPES.iter().map(|(.., names)| format!("{}[]", names[0])).collect());

impl Type {
    /// The type with this name in SQL, in lower case, such as `int`, `int8[]` or `character varying`.
    pub fn named(name: &str) -> Option<Type> {
        if let Some(element) = name.strip_suffix("[]") {
            return Type::named(element).map(Type::array);
        }
        if let Some((kind, ..)) = VECTORS.iter().find(|(.., own)| *own == name) {
            return Some(*kind);
        }
        let (kind, ..) = TYPES.iter().find(|(.., names)| names.contains(&name))?;
        // Nobody may ask for these. A literal has the first until its place settles what it is.
        Some(*kind).filter(|kind| !matches!(kind, Type::Unknown | Type::Void | Type::Record))
    }

    /// The type of arrays with such entries. For an array it is the same type, since that has any number of dimensions.
    pub fn array(self) -> Type {
        let place = |kind: Type| TYPES.iter().position(|(other, ..)| *other == kind);
        match self {
            Type::Composite(id) => Type::Array(Element { place: u8::MAX - 1, modifier: id as i32 }),
            Type::Enum(id) => Type::Array(Element { place: u8::MAX, modifier: id as i32 }),
            Type::Array(_) => self,
            _ => {
                let place = place(self.plain()).expect("every type is in the table") as u8;
                Type::Array(Element { place, modifier: self.modifier() })
            }
        }
    }

    /// The type of the entries of an array
    pub fn element(self) -> Option<Type> {
        let Type::Array(Element { place, modifier }) = self else { return None };
        if place == u8::MAX - 1 {
            return Some(Type::Composite(modifier as u32));
        }
        if place == u8::MAX {
            return Some(Type::Enum(modifier as u32));
        }
        Some(TYPES[usize::from(place)].0.with(modifier))
    }

    /// The type with the length or the digits that this [`Type::modifier`] stands for
    pub fn with(self, modifier: i32) -> Type {
        match self {
            Type::Time(_) | Type::Timetz(_) | Type::Timestamp(_) | Type::Timestamptz(_)
                if (0..=6).contains(&modifier) =>
            {
                self.keeping(modifier as u8)
            }
            Type::Bit(_) if modifier > 0 => Type::Bit(Some(modifier as u32)),
            Type::Varbit(_) if modifier > 0 => Type::Varbit(Some(modifier as u32)),
            Type::Varchar(_) if modifier > 4 => Type::Varchar(Some(modifier as u32 - 4)),
            Type::Char(_) if modifier > 4 => Type::Char(Some(modifier as u32 - 4)),
            // The scale has the last 11 bits, and a sign among them.
            Type::Numeric(_) if modifier > 4 => {
                Type::Numeric(Some((((modifier - 4) >> 16) as u16, ((modifier - 4) << 21 >> 21) as i16)))
            }
            Type::Array(element) if element.place >= u8::MAX - 1 => self,
            Type::Array(element) if !self.is_vector() => Type::Array(Element { modifier, ..element }),
            _ => self,
        }
    }

    /// The type of the entries if this is an array, and otherwise the type itself
    pub fn each(self) -> Type {
        self.element().unwrap_or(self)
    }

    /// The type without the length of a varchar or a char, and without the digits of a numeric or a timestamp
    pub fn plain(self) -> Type {
        match self {
            _ if matches!(self.each(), Type::Enum(_) | Type::Composite(_)) => self,
            Type::Array(_) if self.is_vector() => self,
            Type::Array(element) => Type::Array(Element { modifier: -1, ..element }),
            _ => self.entry().0,
        }
    }

    /// The length or the digits as the one number that PostgreSQL makes of them, or -1. An array has that of its entries.
    pub fn modifier(self) -> i32 {
        match self {
            Type::Bit(Some(length)) | Type::Varbit(Some(length)) => length as i32,
            Type::Varchar(Some(most)) | Type::Char(Some(most)) => (most as i32).saturating_add(4),
            Type::Numeric(Some((precision, scale))) => (i32::from(precision) << 16 | i32::from(scale) & 0x7ff) + 4,
            Type::Array(element) if element.place >= u8::MAX - 1 => -1,
            Type::Array(element) => element.modifier.max(-1),
            _ => self.places().map_or(-1, i32::from),
        }
    }

    /// Its line in the table of vectors, if it is one
    fn as_vector(self) -> Option<&'static (Type, u32, &'static str)> {
        VECTORS.iter().find(|(kind, ..)| *kind == self)
    }

    /// Whether it is `int2vector` or `oidvector`
    pub fn is_vector(self) -> bool {
        self.as_vector().is_some()
    }

    /// The line of the table for the type, or for the type of the entries of an array
    fn entry(self) -> &'static (Type, u32, u32, i16, &'static [&'static str]) {
        let kind = mem::discriminant(&self.each());
        TYPES.iter().find(|(other, ..)| mem::discriminant(other) == kind).expect("every type is in the table")
    }

    /// The name that PostgreSQL shows in its messages, such as `character varying`.
    pub fn name(self) -> &'static str {
        if matches!(self.each(), Type::Composite(_)) {
            return if self.each() == self { "record" } else { "record[]" };
        }
        if matches!(self.each(), Type::Enum(_)) {
            return if self.each() == self { "enum" } else { "enum[]" };
        }
        match (self.as_vector(), self) {
            (Some((.., name)), _) => name,
            (_, Type::Array(element)) => &ARRAYS[usize::from(element.place)],
            _ => self.entry().4[0],
        }
    }

    /// The number of the type in PostgreSQL's catalog, which drivers go by.
    pub fn oid(self) -> u32 {
        if let Type::Enum(id) | Type::Composite(id) = self.each() {
            return 16384u32.wrapping_add(id.wrapping_mul(2)).wrapping_add(u32::from(self != self.each()));
        }
        let (_, own, array, ..) = self.entry();
        match (self.as_vector(), self) {
            (Some((_, own, _)), _) => *own,
            (_, Type::Array(_)) => *array,
            _ => *own,
        }
    }

    /// The type with this number, without a length
    pub fn from_oid(oid: u32) -> Option<Type> {
        if let Some((kind, ..)) = VECTORS.iter().find(|(_, own, _)| *own == oid) {
            return Some(*kind);
        }
        let (kind, own, ..) = TYPES.iter().find(|(_, own, array, ..)| [*own, *array].contains(&oid))?;
        Some(if *own == oid { *kind } else { kind.array() })
    }

    /// The type of a value that comes from a literal or from a client. The catalog has to look up a `regclass` and its
    /// kind, and until then they are texts.
    pub fn outside(self) -> Type {
        match self {
            Type::Enum(_) | Type::Composite(_) => Type::Text,
            _ if !self.each().is_reg() => self,
            Type::Array(_) => Type::Text.array(),
            _ => Type::Text,
        }
    }

    /// How many bytes a value has, or a negative number if that varies, as the protocol wants it.
    pub fn size(self) -> i16 {
        match self {
            Type::Array(_) => -1,
            Type::Enum(_) => 4,
            Type::Composite(_) => -1,
            _ => self.entry().3,
        }
    }

    pub fn is_bits(self) -> bool {
        matches!(self, Type::Bit(_) | Type::Varbit(_))
    }

    /// Whether the values are characters
    pub fn is_text(self) -> bool {
        matches!(self, Type::Text | Type::Varchar(_) | Type::Char(_) | Type::Name | Type::Letter)
    }

    /// Whether it is a number that is shown as a name. Only the catalog knows which one belongs to the other.
    pub fn is_reg(self) -> bool {
        matches!(self, Type::Regclass | Type::Regnamespace | Type::Regproc | Type::Regrole | Type::Regtype)
    }

    pub fn is_number(self) -> bool {
        self.is_float() || matches!(self, Type::Int2 | Type::Int4 | Type::Int8 | Type::Numeric(_))
    }

    pub fn is_float(self) -> bool {
        matches!(self, Type::Float4 | Type::Float8)
    }

    /// How many digits of a second a time keeps, if it says
    pub fn places(self) -> Option<u8> {
        if let Type::Time(places) | Type::Timetz(places) | Type::Timestamp(places) | Type::Timestamptz(places) = self {
            places
        } else {
            None
        }
    }

    /// The same type of time, but one that keeps only so many digits of a second
    pub fn keeping(self, places: u8) -> Type {
        match self {
            Type::Time(_) => Type::Time(Some(places)),
            Type::Timetz(_) => Type::Timetz(Some(places)),
            Type::Timestamp(_) => Type::Timestamp(Some(places)),
            Type::Timestamptz(_) => Type::Timestamptz(Some(places)),
            _ => self,
        }
    }

    /// Whether the values are days or moments
    pub fn is_time(self) -> bool {
        matches!(self, Type::Date | Type::Timestamp(_) | Type::Timestamptz(_))
    }

    /// Reads a value from text as PostgreSQL does, or gives its error. The time zone is UTC.
    pub fn parse(self, text: &str) -> Result<Value, Error> {
        self.parse_in(text, Style::default())
    }

    /// The same as a session does it
    pub(crate) fn parse_in(self, text: &str, style: Style) -> Result<Value, Error> {
        check_text(text.as_bytes())?;
        let invalid = || self.invalid(text);
        Ok(match self {
            Type::Bool => Value::Flag(parse_bool(text).ok_or_else(invalid)?),
            Type::Int2 | Type::Int4 | Type::Int8 | Type::Oid => Value::Int(self.parse_int(text)?),
            // The catalog has to look it up, and `Op::Cast` asks for that.
            _ if self.is_reg() => Value::Text(text.into()),
            Type::Numeric(_) => self.keep(numeric::parse(text).ok_or_else(invalid)??)?,
            Type::Float4 | Type::Float8 => Value::Int(from_float(self.parse_float(text)?)),
            Type::Text
            | Type::Varchar(_)
            | Type::Char(_)
            | Type::Name
            | Type::Letter
            | Type::Unknown
            | Type::Void
            | Type::Record => self.fits(Value::Text(text.into()))?,
            Type::Enum(_) => return Err(Error::unsupported("enum input without a catalog")),
            Type::Composite(_) => return Err(Error::unsupported("composite input without a catalog")),
            Type::Bit(_) | Type::Varbit(_) => self.fits(bits::parse(text)?)?,
            Type::Bytea => Value::Text(parse_bytes(text)?),
            _ if self.bound().is_some() => ranges::parse(self, text, style)?,
            Type::Uuid => Value::Text(parse_uuid(text).ok_or_else(invalid)?),
            Type::Json => json::check(text).map(|()| Value::Text(text.into()))?,
            Type::Jsonb => json::parse(text)?,
            Type::Jsonpath => jsonpath::parse(text)?,
            Type::Date | Type::Time(_) | Type::Timetz(_) | Type::Timestamp(_) | Type::Timestamptz(_) => {
                self.fits(Value::Int(self.parse_time(text, style)?))?
            }
            Type::Interval => Interval::parse(text, style)?.keep(),
            _ if self.is_vector() => {
                let entries = text.split_ascii_whitespace().map(|entry| self.each().parse(entry));
                Array::vector(entries.collect::<Result<_, _>>()?)?.keep(self.each())
            }
            _ => array::parse(self.each(), text, style)?.keep(self.each()),
        })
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
            // PostgreSQL leaves an oid to C, where such a number has the base 8.
            Some(first) if self == Type::Oid && first.starts_with('0') => return Err(self.invalid(text)),
            _ => (10, digits),
        };
        // PostgreSQL takes `0x_1` and not `_1`.
        let digits = if base == 10 { digits } else { digits.strip_prefix('_').unwrap_or(digits) };
        let (least, most) = (i128::from(*self.range().start()), i128::from(*self.range().end()));
        let mut number = 0;
        let mut last = '_';
        for next in digits.chars() {
            if next != '_' || last == '_' {
                let digit = next.to_digit(base).ok_or_else(|| self.invalid(text))?;
                if number > (most + 1) / base as i128 {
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
        if number < least || number > most { Err(too_large()) } else { Ok(number as i64) }
    }

    /// A decimal or hexadecimal number, an infinity or NaN.
    fn parse_float(self, text: &str) -> Result<f64, Error> {
        let word = trim(text);
        let unsigned = word.strip_prefix(['+', '-']).unwrap_or(word);
        if let Some(digits) = unsigned.strip_prefix("0x").or_else(|| unsigned.strip_prefix("0X")) {
            let (mantissa, exponent) = float::hex_parts(digits).ok_or_else(|| self.invalid(text))?;
            let number = float::binary(mantissa, exponent, self == Type::Float4)
                .ok_or_else(|| Error::new("22003", format!("\"{word}\" is out of range for type {}", self.name())))?;
            return Ok(if word.starts_with('-') { -number } else { number });
        }
        let number = if self == Type::Float4 { word.parse().map(f32::into) } else { word.parse() };
        let number: f64 = number.map_err(|_| self.invalid(text))?;
        // Rust makes infinity of what is too large and 0 of what is too small, and PostgreSQL refuses both.
        let digits = word.split(['e', 'E']).next().unwrap_or(word);
        let has_digit = |least| digits.bytes().any(|byte| (least..=b'9').contains(&byte));
        if number.is_infinite() && has_digit(b'0') || number == 0.0 && has_digit(b'1') {
            return Err(Error::new("22003", format!("\"{word}\" is out of range for type {}", self.name())));
        }
        Ok(number)
    }

    /// The numbers that a value can be kept as, without the infinities
    fn range(self) -> RangeInclusive<i64> {
        match self {
            Type::Int2 => i16::MIN.into()..=i16::MAX.into(),
            Type::Int4 => i32::MIN.into()..=i32::MAX.into(),
            Type::Oid => 0..=u32::MAX.into(),
            Type::Date => time::DATES,
            Type::Time(_) => 0..=DAY,
            Type::Timestamp(_) | Type::Timestamptz(_) => time::MOMENTS,
            _ => i64::MIN..=i64::MAX,
        }
    }

    /// PostgreSQL's error for a number that the type has no room for
    pub fn out_of_range(self) -> Error {
        match self {
            Type::Date => Error::new("22008", "date out of range"),
            Type::Time(_) => Error::new("22008", "time out of range"),
            Type::Timestamp(_) | Type::Timestamptz(_) => Error::new("22008", "timestamp out of range"),
            Type::Oid => Error::new("22003", "OID out of range"),
            _ => Error::new("22003", format!("{} out of range", self.name())),
        }
    }

    /// The text that PostgreSQL shows, or `None` for NULL. The time zone is UTC.
    pub fn print(self, value: &Value) -> Option<String> {
        self.print_in(value, Style::default())
    }

    /// The same as a session does it
    pub(crate) fn print_in(self, value: &Value, style: Style) -> Option<String> {
        Some(match (self, value) {
            (_, Value::Null) => return None,
            (_, Value::Flag(yes)) => if *yes { "t" } else { "f" }.to_string(),
            (Type::Float4 | Type::Float8, Value::Int(kept)) => float::print(to_float(*kept), self == Type::Float4),
            (Type::Date | Type::Timestamp(_) | Type::Timestamptz(_), Value::Int(number)) => {
                self.print_time(*number, style)
            }
            (Type::Timetz(_), Value::Int(number)) => Clock::of(*number).print(),
            (Type::Time(_), Value::Int(number)) => time::print_clock(*number as u64, 2),
            (_, Value::Int(number)) => number.to_string(),
            (Type::Numeric(_), Value::Text(_)) => self.number(value).to_string(),
            (Type::Bytea, Value::Text(bytes)) if style.escape_bytes => {
                let mut out = String::new();
                for &byte in bytes {
                    match byte {
                        b'\\' => out.push_str(r"\\"),
                        32..=126 => out.push(byte as char),
                        _ => out.extend([
                            '\\',
                            char::from(b'0' + (byte >> 6)),
                            char::from(b'0' + ((byte >> 3) & 7)),
                            char::from(b'0' + (byte & 7)),
                        ]),
                    }
                }
                out
            }
            (Type::Bytea, Value::Text(bytes)) => format!("\\x{}", hex(bytes)),
            (_, Value::Text(bytes)) if self.bound().is_some() => ranges::print(self, bytes, style)?,
            (Type::Composite(_), Value::Text(bytes)) => super::composite::print(bytes, style)?,
            (Type::Enum(_), Value::Text(bytes)) => String::from_utf8(bytes.get(4..)?.to_vec()).ok()?,
            (Type::Uuid, Value::Text(bytes)) => print_uuid(bytes),
            (Type::Interval, _) => Interval::of(value).print(style.look),
            (Type::Jsonb, Value::Text(kept)) => Kept::of(kept).print(false),
            (Type::Char(Some(length)), Value::Text(bytes)) => {
                let text = String::from_utf8_lossy(bytes);
                let blanks = (length as usize).saturating_sub(text.chars().count());
                text.into_owned() + &" ".repeat(blanks)
            }
            (_, Value::Text(bytes)) if self.is_reg() => name_in(bytes).to_string(),
            _ if self.is_vector() => {
                let entries = Array::of(value).entries;
                entries.iter().map(|entry| self.each().print(entry).unwrap_or_default()).collect::<Vec<_>>().join(" ")
            }
            (Type::Array(_), _) => Array::of(value).print(self.each(), style),
            (_, Value::Text(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
        })
    }

    /// Reads a value in PostgreSQL's binary format.
    pub fn receive(self, bytes: &[u8]) -> Result<Value, Error> {
        self.fits(match self {
            Type::Composite(_) => return Err(Error::unsupported("composite input without a catalog")),
            Type::Bool => Value::Flag(exactly(bytes)? != [0]),
            Type::Int2 => Value::Int(i16::from_be_bytes(exactly(bytes)?).into()),
            Type::Int4 | Type::Date => Value::Int(i32::from_be_bytes(exactly(bytes)?).into()),
            Type::Oid => Value::Int(u32::from_be_bytes(exactly(bytes)?).into()),
            // As the text of the number, which the catalog can look up like a name
            _ if self.is_reg() => Value::Text(u32::from_be_bytes(exactly(bytes)?).to_string().into()),
            Type::Letter => self.fits(Value::Text(exactly::<1>(bytes)?.into()))?,
            Type::Int8 | Type::Time(_) | Type::Timestamp(_) | Type::Timestamptz(_) => {
                Value::Int(i64::from_be_bytes(exactly(bytes)?))
            }
            Type::Numeric(_) => return self.keep(numeric::receive(bytes)?),
            Type::Float4 => Value::Int(from_float(f32::from_be_bytes(exactly(bytes)?).into())),
            Type::Float8 => Value::Int(from_float(f64::from_be_bytes(exactly(bytes)?))),
            _ if self.bound().is_some() => ranges::receive(self, bytes)?,
            Type::Uuid => Value::Text(exactly::<16>(bytes)?.to_vec()),
            Type::Interval => Interval::receive(exactly(bytes)?).keep(),
            Type::Timetz(_) => Value::Int(Clock::receive(bytes)?),
            Type::Bit(_) | Type::Varbit(_) => bits::receive(bytes)?,
            Type::Bytea => Value::Text(bytes.to_vec()),
            Type::Json => return self.parse(check_text(bytes)?),
            // The first byte says which way of writing it this is, and there is only one.
            Type::Jsonb | Type::Jsonpath => match bytes {
                [1, text @ ..] => return self.parse(check_text(text)?),
                [] => return Err(too_short()),
                [other, ..] => return Err(Error::new("XX000", format!("unsupported {self} version number {other}"))),
            },
            Type::Name if bytes.len() > 63 => {
                let detail = "Identifier must be less than 64 characters.";
                return Err(Error::new("42622", "identifier too long").detail(detail));
            }
            Type::Text | Type::Varchar(_) | Type::Char(_) | Type::Name | Type::Unknown | Type::Void | Type::Record => {
                Value::Text(check_text(bytes)?.into())
            }
            _ => Array::receive(self.each(), bytes)?.keep(self.each()),
        })
    }

    /// Writes a value in PostgreSQL's binary format, or `None` for NULL.
    pub fn send(self, value: &Value) -> Option<Vec<u8>> {
        Some(match (self, value) {
            (_, Value::Null) => return None,
            (_, Value::Flag(yes)) => vec![*yes as u8],
            (Type::Numeric(_), Value::Text(_)) => self.number(value).send(),
            (Type::Enum(_) | Type::Char(_), Value::Text(_)) => self.print(value)?.into(),
            (Type::Jsonb | Type::Jsonpath, Value::Text(_)) => ["\u{1}", &self.print(value)?].concat().into(),
            (Type::Array(_), _) => Array::of(value).send(self.each()),
            (Type::Bit(_) | Type::Varbit(_), Value::Text(bytes)) => bits::send(bytes),
            (Type::Interval, _) => Interval::of(value).send(),
            (Type::Timetz(_), Value::Int(number)) => Clock::of(*number).send(),
            (Type::Letter, Value::Text(bytes)) => vec![bytes.first().copied().unwrap_or(0)],
            (_, Value::Text(bytes)) if self.bound().is_some() => ranges::send(bytes)?.to_vec(),
            (_, Value::Text(bytes)) if self.is_reg() => number_in(bytes).to_be_bytes().to_vec(),
            (_, Value::Text(bytes)) => bytes.clone(),
            (Type::Int2, Value::Int(number)) => (*number as i16).to_be_bytes().to_vec(),
            (Type::Int4 | Type::Date | Type::Oid, Value::Int(number)) => (*number as i32).to_be_bytes().to_vec(),
            (Type::Float4, Value::Int(kept)) => (to_float(*kept) as f32).to_be_bytes().to_vec(),
            (Type::Float8, Value::Int(kept)) => to_float(*kept).to_be_bytes().to_vec(),
            (_, Value::Int(number)) => number.to_be_bytes().to_vec(),
        })
    }

    /// The number that a value of a `numeric` type or an integer is
    pub fn number(self, value: &Value) -> Numeric {
        let places = if let Type::Numeric(Some((_, scale))) = self { Some(i32::from(scale).max(0)) } else { None };
        match value {
            Value::Text(kept) => numeric::read(kept, places),
            Value::Int(number) => Numeric::from(i128::from(*number)),
            _ => Numeric::from(0),
        }
    }

    /// The value of a `numeric` type for a number, which is rounded to the digits that the type has.
    pub fn keep(self, number: Numeric) -> Result<Value, Error> {
        match self {
            Type::Numeric(Some((precision, scale))) => number.fit(precision, scale),
            _ => Ok(number.keep()),
        }
    }

    /// Whether two values can be equal and still print differently, as 1.0 and 1.00 do, or 1 month and 30 days. Then all that sorts values or
    /// looks for equal ones has to go by what [`Type::bare`] gives.
    pub fn has_twins(self) -> bool {
        matches!(self.each(), NUMERIC | Type::Char(None) | Type::Interval | Type::Jsonb | Type::NumRange)
    }

    /// Which expression values need a comparison key even before they reach a table
    pub fn needs_key(self) -> bool {
        self.is_float() || self.has_twins() || matches!(self, Type::Composite(_))
    }

    /// The part of a value that counts when it is compared
    fn part(self, kept: &[u8]) -> &[u8] {
        match self {
            NUMERIC => numeric::bare(kept),
            Type::Char(None) => without_blanks(kept),
            Type::Interval => interval::bare(kept),
            Type::NumRange | Type::Jsonb => array::bare(kept),
            Type::Array(_) if self.has_twins() => array::bare(kept),
            _ => kept,
        }
    }

    /// What a value is compared by, which is the value itself for a type without twins
    pub fn bare(self, value: &Value) -> Value {
        match value {
            Value::Int(-1) if self.is_float() => Value::Int(0),
            Value::Text(record) if matches!(self, Type::Composite(_)) => {
                super::composite::key_of(record).map_or_else(|| copy_value(value), Value::Text)
            }
            Value::Text(kept) if self.has_twins() => Value::Text(self.part(kept).to_vec()),
            _ => copy_value(value),
        }
    }

    /// Compares two values of the type like the engine, which says 0 for less, 1 for equal and 2 for greater.
    pub fn compare(self, one: &Value, other: &Value) -> u8 {
        if matches!(self, Type::Composite(_)) {
            return compare(&self.bare(one), &self.bare(other));
        }
        match (one, other) {
            (Value::Int(-1), Value::Int(0)) | (Value::Int(0), Value::Int(-1)) if self.is_float() => 1,
            (Value::Text(one), Value::Text(other)) if self.has_twins() => {
                (self.part(one).cmp(self.part(other)) as i8 + 1) as u8
            }
            _ => compare(one, other),
        }
    }

    /// Checks a value that is on its way into a column of this type, or that a calculation gave, and gives
    /// it as it is kept. Spaces past the end of a `varchar(n)` or a `char(n)` are cut and anything else there is
    /// refused, while a `name` and a `"char"` are always cut, and a `time(n)` or a `timestamp(n)` is rounded.
    pub fn fits(self, value: Value) -> Result<Value, Error> {
        let value = match (self.places(), value) {
            (places, Value::Int(number)) if matches!(self, Type::Timetz(_)) => {
                Value::Int(Clock::of(number).keep(places)?)
            }
            (Some(places), Value::Int(number)) if !self.is_infinite(number) => Value::Int(time::round(number, places)),
            (_, value) => value,
        };
        match (self, &value) {
            (_, Value::Int(number)) if !self.range().contains(number) && !self.is_infinite(*number) => {
                Err(self.out_of_range())
            }
            (Type::Float4, Value::Int(kept)) => Ok(Value::Int(from_float(float::narrow(to_float(*kept))?))),
            (Type::Varchar(Some(most)) | Type::Char(Some(most)), Value::Text(bytes)) => {
                if bytes[end_of(bytes, most)..].iter().any(|byte| *byte != b' ') {
                    return Err(Error::new("22001", format!("value too long for type {self}")));
                }
                Ok(self.cut(value))
            }
            (Type::Bit(Some(length)), Value::Text(bits)) if bits.len() != length as usize => {
                Err(Error::new("22026", format!("bit string length {} does not match type {self}", bits.len())))
            }
            (Type::Varbit(Some(length)), Value::Text(bits)) if bits.len() > length as usize => {
                Err(Error::new("22001", format!("bit string too long for type {self}")))
            }
            (Type::Name, _) => Ok(self.cut(value)),
            (Type::Letter, Value::Text(text)) => Ok(Value::Text(letter(text)?)),
            _ => Ok(value),
        }
    }

    /// What an explicit cast to `varchar(n)` or `char(n)` does: it cuts all that is past the end, where `fits` refuses
    /// it. So `'abcd'::varchar(3)` is this for the text `abcd`.
    pub fn cut(self, value: Value) -> Value {
        match (self, value) {
            (Type::Varchar(Some(most)) | Type::Char(Some(most)), Value::Text(mut bytes)) => {
                bytes.truncate(end_of(&bytes, most));
                if let Type::Char(_) = self {
                    bytes.truncate(without_blanks(&bytes).len());
                }
                Value::Text(bytes)
            }
            (Type::Bit(Some(length)), Value::Text(mut bits)) => {
                bits.resize(length as usize, b'0');
                Value::Text(bits)
            }
            (Type::Varbit(Some(length)), Value::Text(mut bits)) => {
                bits.truncate(length as usize);
                Value::Text(bits)
            }
            (Type::Name, Value::Text(mut bytes)) => {
                // The longest one of at most 63 bytes that ends where a character does
                let end = (0..64).rev().find(|end| bytes.get(*end).is_none_or(|byte| byte & 0xc0 != 0x80));
                bytes.truncate(end.unwrap_or(0));
                Value::Text(bytes)
            }
            (_, value) => value,
        }
    }
}

/// The type as SQL writes it, with the length of a varchar or a char and the digits of a numeric or a timestamp
impl fmt::Display for Type {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let (Some(places), Some((word, rest))) = (self.places(), self.name().split_once(' ')) {
            return write!(out, "{word}({places}) {rest}");
        }
        match self {
            Type::Bit(None) => out.write_str("\"bit\""),
            Type::Bit(Some(most)) | Type::Varbit(Some(most)) | Type::Varchar(Some(most)) | Type::Char(Some(most)) => {
                write!(out, "{}({most})", self.name())
            }
            // A `character` alone has a length of 1.
            Type::Char(None) => out.write_str("bpchar"),
            Type::Array(_) if !self.is_vector() => write!(out, "{}[]", self.each()),
            Type::Numeric(Some((precision, scale))) => write!(out, "{}({precision},{scale})", self.name()),
            _ => out.write_str(self.name()),
        }
    }
}

/// What a `"char"` keeps of a text: its first byte, which three octal digits behind a `\` can stand for
fn letter(text: &[u8]) -> Result<Vec<u8>, Error> {
    let byte = match text {
        [b'\\', digits @ ..] if digits.len() == 3 && digits.iter().all(|digit| (b'0'..b'8').contains(digit)) => {
            digits.iter().fold(0, |byte, digit| byte * 8 + u32::from(digit - b'0')) as u8
        }
        _ => text.first().copied().unwrap_or(0),
    };
    match byte {
        0 => Ok(Vec::new()),
        _ if byte.is_ascii() => Ok(vec![byte]),
        _ => Err(Error::unsupported("a \"char\" that isn't an ASCII character")),
    }
}

/// The value of a type such as `regclass`, for a number and what is shown of it
pub fn named_number(number: u32, name: &str) -> Value {
    Value::Text([&number.to_be_bytes(), name.as_bytes()].concat())
}

/// The number in such a value
pub fn number_in(kept: &[u8]) -> u32 {
    kept.first_chunk().map_or(0, |bytes| u32::from_be_bytes(*bytes))
}

fn name_in(kept: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(kept.get(4..).unwrap_or_default())
}

/// C's idea of a space, which has one more than Rust's
pub const BLANKS: [char; 6] = [' ', '\t', '\n', '\r', '\x0b', '\x0c'];

/// Without the spaces around
fn trim(text: &str) -> &str {
    text.trim_matches(BLANKS)
}

/// The beginning of a word is enough, if no other word begins so.
pub fn parse_bool(text: &str) -> Option<bool> {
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

fn without_blanks(text: &[u8]) -> &[u8] {
    &text[..text.iter().rposition(|byte| *byte != b' ').map_or(0, |last| last + 1)]
}

fn exactly<const N: usize>(bytes: &[u8]) -> Result<[u8; N], Error> {
    bytes.try_into().map_err(|_| match bytes.len() < N {
        true => too_short(),
        false => Error::new("22P03", "incorrect binary data format"),
    })
}

fn too_short() -> Error {
    Error::new("08P01", "insufficient data left in message")
}

/// PostgreSQL's two ways to write bytes: `\x` and hexadecimal digits, or the bytes as they are, with `\\` and `\ooo`.
fn parse_bytes(text: &str) -> Result<Vec<u8>, Error> {
    match text.strip_prefix("\\x") {
        Some(digits) => from_hex(digits),
        None => unescape(text),
    }
}

pub fn from_hex(digits: &str) -> Result<Vec<u8>, Error> {
    let wrong = |digit: char| Error::new("22023", format!("invalid hexadecimal digit: \"{digit}\""));
    let odd = || Error::new("22023", "invalid hexadecimal data: odd number of digits");
    let mut bytes = Vec::with_capacity(digits.len() / 2);
    let mut digits = digits.chars();
    // Spaces may stand between two bytes, and not inside of one.
    while let Some(high) = digits.find(|next| !matches!(next, ' ' | '\n' | '\t' | '\r')) {
        let high = high.to_digit(16).ok_or_else(|| wrong(high))?;
        let low = digits.next().ok_or_else(odd)?;
        bytes.push((high << 4 | low.to_digit(16).ok_or_else(|| wrong(low))?) as u8);
    }
    Ok(bytes)
}

pub fn unescape(text: &str) -> Result<Vec<u8>, Error> {
    let mut text = text.as_bytes();
    let mut bytes = Vec::with_capacity(text.len());
    loop {
        let (byte, rest) = match text {
            [] => return Ok(bytes),
            [b'\\', b'\\', rest @ ..] => (b'\\', rest),
            [b'\\', a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', rest @ ..] => {
                ((a - b'0') << 6 | (b - b'0') << 3 | (c - b'0'), rest)
            }
            [b'\\', ..] => return Err(Error::new("22P02", "invalid input syntax for type bytea")),
            [byte, rest @ ..] => (*byte, rest),
        };
        bytes.push(byte);
        text = rest;
    }
}

/// 32 hexadecimal digits, perhaps with a dash after any four of them, and perhaps in braces
fn parse_uuid(text: &str) -> Option<Vec<u8>> {
    let inner = match text.strip_prefix('{') {
        Some(rest) => rest.strip_suffix('}')?,
        None => text,
    };
    let digit = |byte: u8| (byte as char).to_digit(16);
    let mut rest = inner.as_bytes();
    let mut bytes = Vec::with_capacity(16);
    while bytes.len() < 16 {
        let [high, low, after @ ..] = rest else { return None };
        bytes.push((digit(*high)? << 4 | digit(*low)?) as u8);
        rest = match after {
            [b'-', after @ ..] if bytes.len() % 2 == 0 && bytes.len() < 16 => after,
            _ => after,
        };
    }
    rest.is_empty().then_some(bytes)
}

fn print_uuid(bytes: &[u8]) -> String {
    let mut text = hex(bytes);
    for at in [8, 13, 18, 23] {
        text.insert(at, '-');
    }
    text
}

pub fn hex(bytes: &[u8]) -> String {
    let halves = bytes.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    halves.map(|half| b"0123456789abcdef"[half as usize] as char).collect()
}

#[cfg(test)]
mod tests;
