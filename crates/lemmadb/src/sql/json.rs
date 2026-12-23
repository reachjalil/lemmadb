//! What operators and functions do with JSON. Most of it is the same for both types.

use super::eval::internal;
use super::types::array::Array;
use super::types::json::{Entries, Kept, Node, Part, made, place_in};
use super::types::{BLANKS, Type, check_text};
use crate::store::Limits;
use crate::{Error, Value};
use std::borrow::Cow;
use std::slice;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// `->`, or `->>` if the flag is set, which gives a text
    Get(bool),
    /// `#>`, or `#>>`
    Follow(bool),
    /// `j['a'][0]`
    Subscript,
    /// `?`
    Has,
    /// `?|`, or `?&` if the flag is set
    HasSome(bool),
    /// `@>`
    Contains,
    /// `||`
    Join,
    /// `-`, of a key or a place
    Remove,
    /// `-`, of all keys in an array
    RemoveSome,
    /// `#-`
    RemoveAt,
}

/// What is put together from the texts of some values, where NULL is one too
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// `[1, null]`
    Array,
    /// `{"a" : 1}`, from a key and a value in turns
    Object,
    /// `"a" : 1`, which is one entry of an object
    Pair,
    /// `{"a":1}`, the row of a table, or NULL if the first argument is false. With the flag it has a line for each
    /// column.
    Row(bool),
}

impl Shape {
    /// The text of it. The type matters only for the errors.
    pub fn call(self, kind: Type, args: &[Value]) -> Result<Value, Error> {
        let (args, [open, between, colon, close]) = match (self, args) {
            (Shape::Row(_), [Value::Flag(false), ..]) => return Ok(Value::Null),
            (Shape::Row(has_lines), args) => (&args[1..], ["{", if has_lines { ",\n " } else { "," }, ":", "}"]),
            (Shape::Array, args) => (args, ["[", ", ", "", "]"]),
            (Shape::Object, args) => (args, ["{", ", ", " : ", "}"]),
            (Shape::Pair, args) => (args, ["", "", " : ", ""]),
        };
        let mut text = open.to_string();
        for (place, entry) in args.chunks(if self == Shape::Array { 1 } else { 2 }).enumerate() {
            text += if place > 0 { between } else { "" };
            if let [key, _] = entry {
                let Value::Text(key) = key else { return Err(self.no_key(kind, 2 * place + 1)) };
                let key = check_text(key)?;
                // A key is written like a value, but always as a string.
                let mark = if key.starts_with('"') { "" } else { "\"" };
                text.extend([mark, key, mark, colon]);
            }
            text += if let Some(Value::Text(value)) = entry.last() { check_text(value)? } else { "null" };
        }
        Ok(Value::Text((text + close).into()))
    }

    fn no_key(self, kind: Type, place: usize) -> Error {
        match (kind, self) {
            (Type::Json, _) => Error::new("22004", "null value not allowed for object key"),
            (_, Shape::Pair) => wrong("field name must not be null"),
            _ => wrong(&format!("argument {place}: key must not be null")),
        }
    }
}

fn wrong(message: &str) -> Error {
    Error::new("22023", message)
}

fn is_scalar(it: Part) -> bool {
    !matches!(it.sort(), "array" | "object")
}

/// The texts in an array. None of these operators looks at a NULL.
fn texts(list: &Value) -> Vec<Vec<u8>> {
    let texts = Array::of(list).entries.into_iter();
    texts.filter_map(|text| if let Value::Text(text) = text { Some(text) } else { None }).collect()
}

impl Act {
    /// What it gives for a value of one of the types and the other arguments
    pub fn call(self, kind: Type, args: &[Value], limits: &Limits) -> Result<Value, Error> {
        let [Value::Text(kept), more @ ..] = args else { return Err(internal("JSON has another form")) };
        let it = Part::of(kind, kept)?;
        let found = match (self, more) {
            (Act::Get(_), [Value::Text(key)]) => it.get(key)?,
            // Here PostgreSQL takes a `jsonb` that is neither an array nor an object for an array of it.
            (Act::Get(_), [Value::Int(0 | -1)]) if kind == Type::Jsonb && is_scalar(it) => Some(it),
            (Act::Get(_), [Value::Int(place)]) => it.entry(*place)?,
            (Act::Follow(_), [path]) => follow(it, &Array::of(path).entries)?,
            (Act::Subscript, path) => follow(it, path)?,
            _ => return self.on_jsonb(it, more, limits),
        };
        let Some(found) = found else { return Ok(Value::Null) };
        if let Act::Get(true) | Act::Follow(true) = self { found.text() } else { Ok(found.keep()) }
    }

    /// The same for what a `json` doesn't have
    fn on_jsonb(self, it: Part, more: &[Value], limits: &Limits) -> Result<Value, Error> {
        Ok(match (self, more) {
            (Act::Has, [Value::Text(key)]) => Value::Flag(has(it, key)?),
            (Act::HasSome(all), [keys]) => {
                for key in texts(keys) {
                    if has(it, &key)? != all {
                        return Ok(Value::Flag(!all));
                    }
                }
                Value::Flag(all)
            }
            (Act::Contains, [Value::Text(other)]) => {
                let other = Part::of(Type::Jsonb, other)?;
                let is_there = match (it, other) {
                    // An array can also have what stands alone.
                    _ if it.sort() == "array" && is_scalar(other) => {
                        it.entries(true)?.iter().any(|(_, entry)| *entry == other)
                    }
                    (Part::Kept(it), Part::Kept(other)) => contains(it, other, limits),
                    _ => false,
                };
                limits.check()?;
                Value::Flag(is_there)
            }
            (Act::Join, [Value::Text(other)]) => joined(it, Part::of(Type::Jsonb, other)?)?,
            (Act::Remove | Act::RemoveSome, _) if is_scalar(it) => return Err(wrong("cannot delete from scalar")),
            (Act::Remove, [Value::Int(_)]) if it.sort() == "object" => {
                return Err(wrong("cannot delete from object using integer index"));
            }
            (Act::Remove, [Value::Int(place)]) => {
                let mut entries = it.entries(true)?;
                place_in(entries.len(), *place).map(|place| entries.remove(place));
                made(entries, false)?
            }
            (Act::Remove, [Value::Text(key)]) => without(it, slice::from_ref(key))?,
            (Act::RemoveSome, [keys]) => without(it, &texts(keys))?,
            (Act::RemoveAt, [path]) => {
                let path = Array::of(path);
                if path.bounds.len() > 1 {
                    return Err(Error::new("2202E", "wrong number of array subscripts"));
                }
                if is_scalar(it) {
                    return Err(wrong("cannot delete path in scalar"));
                }
                let is_done = path.entries.is_empty() || it.entries(true)?.is_empty();
                if is_done { it.keep() } else { changed(it, &path.entries)? }
            }
            _ => return Err(internal("JSON got other arguments")),
        })
    }
}

/// Whether a value has this key, or this text among its entries, or is this text
fn has(it: Part, key: &[u8]) -> Result<bool, Error> {
    Ok(match it.sort() {
        "object" => it.get(key)?.is_some(),
        "array" => it.entries(true)?.iter().any(|(_, entry)| entry.string() == Some(key)),
        _ => it.string() == Some(key),
    })
}

/// An object without these keys, or an array without these texts
fn without(it: Part, keys: &[Vec<u8>]) -> Result<Value, Error> {
    let is_object = it.sort() == "object";
    let mut entries = it.entries(true)?;
    entries.retain(|(key, value)| {
        let own = if is_object { Some(&key[..]) } else { value.string() };
        !keys.iter().any(|key| own == Some(key))
    });
    made(entries, is_object)
}

/// The same value without what stands at a path
fn changed(it: Part, path: &[Value]) -> Result<Value, Error> {
    // What the path leads through, and which entry of each one it takes
    let mut outer = Vec::new();
    let mut next = it;
    for (step, level) in path.iter().zip(1..) {
        let Value::Text(step) = step else {
            return Err(Error::new("22004", format!("path element at position {level} is null")));
        };
        let (sort, entries) = (next.sort(), next.entries(true)?);
        let place = match sort {
            "object" => entries.iter().position(|(key, _)| **key == **step),
            "array" => {
                let text = String::from_utf8_lossy(step);
                let message = format!("path element at position {level} is not an integer: \"{text}\"");
                place_in(entries.len(), place_of(step).ok_or_else(|| Error::new("22P02", message))?)
            }
            _ => None,
        };
        let Some(place) = place else { return Ok(it.keep()) };
        next = entries[place].1;
        outer.push((entries, sort == "object", place));
    }
    let mut inner = None;
    while let Some((entries, is_object, place)) = outer.pop() {
        let mut entries: Entries = entries;
        match &inner {
            Some(Value::Text(kept)) => entries[place].1 = Part::Kept(Kept::of(kept)),
            _ => drop(entries.remove(place)),
        }
        inner = Some(made(entries, is_object)?);
    }
    Ok(inner.unwrap_or_else(|| it.keep()))
}

/// What stands at a path of keys and of places
fn follow<'a>(mut it: Part<'a>, path: &[Value]) -> Result<Option<Part<'a>>, Error> {
    for step in path {
        let next = match (step, it.sort()) {
            (Value::Text(key), "object") => it.get(key)?,
            (Value::Text(place), "array") => match place_of(place) {
                Some(place) => it.entry(place)?,
                None => None,
            },
            _ => None,
        };
        let Some(next) = next else { return Ok(None) };
        it = next;
    }
    Ok(Some(it))
}

/// The place in an array that a text names
fn place_of(text: &[u8]) -> Option<i64> {
    let number: i32 = str::from_utf8(text).ok()?.trim_start_matches(BLANKS).parse().ok()?;
    Some(number.into())
}

/// Whether one value has all that is in another one. If the time for that is over it says no, and the caller has to look.
fn contains(it: Kept, other: Kept, limits: &Limits) -> bool {
    let (mut own, mut wanted) = (it, other);
    let is_object = match (own.step(), wanted.step()) {
        (Some(Node::Array(_)), Some(Node::Array(_))) => false,
        (Some(Node::Object(_)), Some(Node::Object(_))) => true,
        _ => return it == other,
    };
    let all = own;
    while let Some(next) = wanted.take() {
        if limits.check().is_err() {
            return false;
        }
        if is_object {
            // The keys of both are in the same order, so the search goes on where the last one was.
            while own.take().is_some_and(|key| key != next) {
                own.take();
            }
            let (Some(entry), Some(value)) = (own.take(), wanted.take()) else { return false };
            if !contains(entry, value, limits) {
                return false;
            }
        } else {
            own = all;
            loop {
                let Some(entry) = own.take() else { return false };
                if contains(entry, next, limits) {
                    break;
                }
            }
        }
    }
    true
}

/// `||`: an object with the pairs of both, or an array with the entries of both
fn joined(one: Part, other: Part) -> Result<Value, Error> {
    let are_objects = one.sort() == "object" && other.sort() == "object";
    let mut all = Entries::new();
    for it in [one, other] {
        let has_entries = are_objects || it.sort() == "array";
        all.extend(if has_entries { it.entries(true)? } else { vec![(Cow::default(), it)] });
    }
    made(all, are_objects)
}
