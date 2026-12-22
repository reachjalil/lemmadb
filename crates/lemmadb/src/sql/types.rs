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

impl Type {
    /// The type with this name in SQL, in lower case, such as `int`, `int8` or `character varying`.
    pub fn named(name: &str) -> Option<Type> {
        let _ = name;
        todo!()
    }

    /// The name that PostgreSQL shows in its messages, such as `character varying`.
    pub fn name(self) -> &'static str {
        todo!()
    }

    /// The number of the type in PostgreSQL's catalog, which drivers go by.
    pub fn oid(self) -> u32 {
        todo!()
    }

    pub fn from_oid(oid: u32) -> Option<Type> {
        let _ = oid;
        todo!()
    }

    /// How many bytes a value has, or -1 if that varies, as the protocol wants it.
    pub fn size(self) -> i16 {
        todo!()
    }

    /// Reads a value from text as PostgreSQL does, or gives its error.
    pub fn parse(self, text: &str) -> Result<Value, Error> {
        let _ = text;
        todo!()
    }

    /// The text that PostgreSQL shows, or `None` for NULL.
    pub fn print(self, value: &Value) -> Option<String> {
        let _ = value;
        todo!()
    }

    /// Reads a value in PostgreSQL's binary format.
    pub fn receive(self, bytes: &[u8]) -> Result<Value, Error> {
        let _ = bytes;
        todo!()
    }

    /// Writes a value in PostgreSQL's binary format, or `None` for NULL.
    pub fn send(self, value: &Value) -> Option<Vec<u8>> {
        let _ = value;
        todo!()
    }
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
