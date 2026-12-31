//! What operators and functions do with JSON. Most of it is the same for both types.

use super::eval::{check_size, internal};
use super::types::array::Array;
use super::types::json::{Kept, Node, Part, count, find, made, place_in, place_of, quote, without_nulls};
use super::types::jsonpath::KindOfPath;
use super::types::{Style, Type, check_text};
use crate::store::Limits;
use crate::{Error, Value};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::{iter, slice};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// `->`, or `->>` if the flag is set, which gives a text
    Get(bool),
    /// `#>`, or `#>>`
    Follow(bool),
    /// `j['a'][0]` and `json_extract_path`, or `json_extract_path_text`
    Subscript(bool),
    /// `?`
    Has,
    Path(KindOfPath),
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
    /// `jsonb_set`
    Set,
    /// `jsonb_insert`
    Insert,
    /// `json_typeof`
    Sort,
    /// `json_array_length`
    Length,
    /// `json_strip_nulls`
    Strip,
    /// `jsonb_pretty`
    Pretty,
    /// `json_array_elements`, or `json_array_elements_text`
    Elements(bool),
    /// The keys that `json_each` gives if the first flag is set, or else the values. The second flag is for
    /// `json_each_text`.
    Each(bool, bool),
    /// `json_object_keys`
    Keys,
    /// `json_to_record`, which gives the object as it is
    Record,
    /// `json_to_recordset`
    Records,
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

// The subscript expressions and right hand sides all see the old row. Apply the changes in order.
pub(super) fn assign(args: &[Value], limits: &Limits) -> Result<Value, Error> {
    let [original, edits @ ..] = args else { return Err(internal("no JSON assignment target")) };
    let mut value = lemmadb_core::lemma_row::copy_value(original);
    for edit in edits.as_chunks::<3>().0 {
        limits.check()?;
        let [Value::Flag(array), path, new] = edit else { return Err(internal("invalid JSON assignment")) };
        let root = match value {
            Value::Null => Type::Jsonb.parse(if *array { "[]" } else { "{}" })?,
            _ => value,
        };
        let Value::Text(bytes) = &root else { return Err(internal("invalid JSON assignment target")) };
        let path = Array::of(path);
        let steps = path
            .entries
            .iter()
            .map(|step| match step {
                Value::Text(key) => Ok(key.as_slice()),
                _ => Err(Error::new("22004", "jsonb subscript in assignment must not be null")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let replacement = if let Value::Text(bytes) = new { Kept::of(bytes) } else { Kept::null() };
        value = Kept::of(bytes).assigned(&steps, replacement)?;
    }
    Ok(value)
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
    /// Whether it gives an array whose entries are rows
    pub fn has_rows(self) -> bool {
        matches!(self, Act::Path(KindOfPath::Rows) | Act::Elements(_) | Act::Each(..) | Act::Keys | Act::Records)
    }

    /// What it gives for a value of one of the types and the other arguments
    pub fn call(self, kind: Type, args: &[Value], limits: &Limits) -> Result<Value, Error> {
        let [Value::Text(kept), more @ ..] = args else { return Err(internal("JSON has another form")) };
        let it = Part::of(kind, kept)?;
        let found = match (self, more) {
            // Here PostgreSQL takes a `jsonb` that is neither an array nor an object for an array of it.
            (Act::Get(_), [Value::Int(0 | -1)]) if kind == Type::Jsonb && is_scalar(it) => Some(it),
            (Act::Get(_), [Value::Int(_)]) => follow(it, more, limits)?,
            // A text is only a key here, and in a path it can be a place too.
            (Act::Get(_), _) => follow(it, more, limits)?.filter(|_| it.sort() == "object"),
            (Act::Follow(_), [path]) => follow(it, &Array::of(path).entries, limits)?,
            (Act::Subscript(_), path) => follow(it, path, limits)?,
            (Act::Path(what), _) => return what.query(Kept::of(kept), more, limits),
            _ if self.has_rows() => return self.rows(kind, it),
            _ => return self.on_whole(kind, it, more, limits),
        };
        let Some(found) = found else { return Ok(Value::Null) };
        let is_text = matches!(self, Act::Get(true) | Act::Follow(true) | Act::Subscript(true));
        if is_text { found.text() } else { Ok(found.keep()) }
    }

    /// The same for functions that look at all of a value
    fn on_whole(self, kind: Type, it: Part, more: &[Value], limits: &Limits) -> Result<Value, Error> {
        Ok(match (self, it) {
            (Act::Sort, _) => Value::Text(it.sort().into()),
            (Act::Length, Part::Text(text)) if it.sort() == "array" => Value::Int(count(text, limits)? as i64),
            (Act::Length, Part::Kept(mut it)) if it.is_array() => Value::Int(it.enter() as i64),
            (Act::Length, _) if it.sort() == "object" => return Err(wrong("cannot get array length of a non-array")),
            (Act::Length, _) => return Err(wrong("cannot get array length of a scalar")),
            (Act::Strip, Part::Text(text)) => {
                Value::Text(without_nulls(text, matches!(more, [Value::Flag(true)]))?.into())
            }
            (Act::Strip, Part::Kept(it)) => kind
                .parse(&without_nulls(&it.print_checked(false, Some(limits))?, matches!(more, [Value::Flag(true)]))?)?,
            (Act::Pretty, Part::Kept(it)) => {
                let text = it.print_checked(true, Some(limits))?;
                check_size(text.len())?;
                Value::Text(text.into())
            }
            (Act::Record, _) => match self.no_rows(kind, it.sort()) {
                Some(message) => return Err(wrong(&message)),
                None => it.keep(),
            },
            (_, Part::Kept(it)) => return self.on_jsonb(it, more, limits),
            _ => return Err(internal("JSON got other arguments")),
        })
    }

    /// The rows that a function in FROM gives, as an array
    fn rows(self, kind: Type, it: Part) -> Result<Value, Error> {
        if let Some(message) = self.no_rows(kind, it.sort()) {
            return Err(wrong(&message));
        }
        let mut rows = Vec::new();
        // PostgreSQL doesn't look at the escapes in an array that stays JSON.
        for (key, entry) in it.entries(self != Act::Elements(false))? {
            rows.push(match self {
                Act::Keys | Act::Each(true, _) => Value::Text(key.into()),
                Act::Elements(true) | Act::Each(_, true) => entry.text()?,
                _ => entry.keep(),
            });
        }
        let has_json = matches!(self, Act::Elements(false) | Act::Each(false, false) | Act::Records);
        Ok(Array::list(rows)?.keep(if has_json { kind } else { Type::Text }))
    }

    /// PostgreSQL's words for a value that this can't make rows of
    fn no_rows(self, kind: Type, sort: &str) -> Option<String> {
        let one = match sort {
            "object" => "an object",
            "array" => "an array",
            _ => "a scalar",
        };
        let (name, is_jsonb) = (kind.name(), kind == Type::Jsonb);
        let text = |is_text| if is_text { "_text" } else { "" };
        Some(match (self, sort) {
            (Act::Elements(_) | Act::Records, "array") | (Act::Each(..) | Act::Keys | Act::Record, "object") => {
                return None;
            }
            (Act::Elements(_), _) if is_jsonb => format!("cannot extract elements from {one}"),
            (Act::Elements(is_text), _) => {
                let one = if sort == "object" { "a non-array" } else { one };
                format!("cannot call json_array_elements{} on {one}", text(is_text))
            }
            (Act::Records, _) if is_jsonb => "cannot call jsonb_to_recordset on a non-array".to_string(),
            (Act::Records, _) => format!("cannot call json_to_recordset on {one}"),
            (Act::Record, _) => format!("cannot call populate_composite on {one}"),
            (Act::Each(_, is_text), _) if is_jsonb => {
                format!("cannot call jsonb_each{} on a non-object", text(is_text))
            }
            (Act::Each(..), "array") => "cannot deconstruct an array as an object".to_string(),
            (Act::Each(..), _) => "cannot deconstruct a scalar".to_string(),
            _ => format!("cannot call {name}_object_keys on {one}"),
        })
    }

    /// The same for what a `json` doesn't have
    fn on_jsonb(self, kept: Kept, more: &[Value], limits: &Limits) -> Result<Value, Error> {
        let it = Part::Kept(kept);
        Ok(match (self, more) {
            (Act::Has, [Value::Text(key)]) => Value::Flag(has(kept, key)),
            (Act::HasSome(all), [keys]) => {
                for key in texts(keys) {
                    limits.check()?;
                    if has(kept, &key) != all {
                        return Ok(Value::Flag(!all));
                    }
                }
                Value::Flag(all)
            }
            (Act::Contains, [Value::Text(other)]) => {
                let other = Kept::of(other);
                // An array can also have what stands alone.
                let is_there = if kept.is_array() && is_scalar(Part::Kept(other)) {
                    kept.each().any(|(_, entry)| entry == other)
                } else {
                    contains(kept, other, limits)
                };
                limits.check()?;
                Value::Flag(is_there)
            }
            (Act::Join, [Value::Text(other)]) => joined(kept, Kept::of(other))?,
            (Act::Remove | Act::RemoveSome, _) if is_scalar(it) => return Err(wrong("cannot delete from scalar")),
            (Act::Remove, [Value::Int(_)]) if it.sort() == "object" => {
                return Err(wrong("cannot delete from object using integer index"));
            }
            (Act::Remove, [Value::Int(place)]) => {
                let gone = place_in({ kept }.enter(), *place);
                made(false, kept.each().enumerate().filter(|(at, _)| Some(*at) != gone).map(|(_, entry)| entry))?
            }
            (Act::Remove, [Value::Text(key)]) => without(kept, slice::from_ref(key))?,
            (Act::RemoveSome, [keys]) => without(kept, &texts(keys))?,
            (Act::RemoveAt, [path]) => changed(kept, path, Change::Remove)?,
            (Act::Set, [path, Value::Text(new), flag @ ..]) => {
                changed(kept, path, Change::Set(Kept::of(new), !matches!(flag, [Value::Flag(false)])))?
            }
            (Act::Insert, [path, Value::Text(new), flag @ ..]) => {
                changed(kept, path, Change::Insert(Kept::of(new), matches!(flag, [Value::Flag(true)])))?
            }
            _ => return Err(internal("JSON got other arguments")),
        })
    }
}

/// What happens at the end of a path
#[derive(Clone, Copy)]
enum Change<'a> {
    Remove,
    /// Another value. With the flag, also where there is none yet
    Set(Kept<'a>, bool),
    /// One more value. In an array it comes before the one that is there, or behind it with the flag.
    Insert(Kept<'a>, bool),
}

/// Whether a `jsonb` has this key, or this text among its entries, or is this text
fn has(it: Kept, key: &[u8]) -> bool {
    let mut rest = it;
    match rest.step() {
        Some(Node::Object(count)) => rest.seek_key(key, count),
        Some(Node::Array(_)) => it.each().any(|(_, entry)| entry.string() == Some(key)),
        node => node == Some(Node::String(key)),
    }
}

/// An object without these keys, or an array without these texts
fn without(it: Kept, keys: &[Vec<u8>]) -> Result<Value, Error> {
    let is_object = !it.is_array();
    let keys: HashSet<&[u8]> = keys.iter().map(|key| &key[..]).collect();
    let stays = |(key, value): &(_, Kept)| {
        let own = if is_object { Some(*key) } else { value.string() };
        own.is_none_or(|own| !keys.contains(own))
    };
    made(is_object, it.each().filter(stays))
}

/// The same value with a change at a path. No array and no object says how large it is, so only the last one on the path
/// changes, and all around it stays.
fn changed(it: Kept, path: &Value, change: Change) -> Result<Value, Error> {
    let path = Array::of(path);
    if path.bounds.len() > 1 {
        return Err(Error::new("2202E", "wrong number of array subscripts"));
    }
    if is_scalar(Part::Kept(it)) {
        let what = if matches!(change, Change::Remove) { "delete" } else { "set" };
        return Err(wrong(&format!("cannot {what} path in scalar")));
    }
    let adds = matches!(change, Change::Set(_, true) | Change::Insert(..));
    if !adds && { it }.enter() == 0 {
        return Ok(it.keep());
    }
    // What comes from the place on that the path has reached
    let mut rest = it;
    for (step, level) in path.entries.iter().zip(1..) {
        let Value::Text(step) = step else {
            return Err(Error::new("22004", format!("path element at position {level} is null")));
        };
        let outer = rest;
        let (is_object, count, is_there) = match rest.step() {
            Some(Node::Object(count)) => (true, count, rest.seek_key(step, count)),
            Some(Node::Array(count)) => (false, count, rest.seek_place(place_at(step, level)?, count)),
            _ => break,
        };
        let entry = rest;
        if is_object && is_there {
            rest.step();
        }
        if level < path.entries.len() {
            if is_there { continue } else { break }
        }
        let mut behind = rest;
        if is_there {
            behind.take();
        }
        let (places, new, count) = match change {
            Change::Remove if is_there => ([entry, behind], None, count - 1),
            Change::Set(new, _) if is_there => ([rest, behind], Some(new), count),
            Change::Insert(..) if is_there && is_object => {
                let hint = "Try using the function jsonb_set to replace key value.";
                return Err(wrong("cannot replace existing key").hint(hint));
            }
            Change::Insert(new, true) => ([behind; 2], Some(new), count + 1),
            Change::Insert(new, false) | Change::Set(new, true) => ([entry; 2], Some(new), count + 1),
            Change::Remove | Change::Set(..) => break,
        };
        let key = (is_object && !is_there).then_some(&step[..]);
        return it.splice(places, key, new, outer, level, count);
    }
    Ok(it.keep())
}

/// The place in an array that a step of a path names
fn place_at(step: &[u8], level: usize) -> Result<i64, Error> {
    let text = String::from_utf8_lossy(step);
    let message = format!("path element at position {level} is not an integer: \"{text}\"");
    place_of(step).ok_or_else(|| Error::new("22P02", message))
}

/// What stands at a path of keys and of places
fn follow<'a>(it: Part<'a>, path: &[Value], limits: &Limits) -> Result<Option<Part<'a>>, Error> {
    let mut rest = match it {
        _ if path.iter().any(|step| matches!(step, Value::Null)) => return Ok(None),
        Part::Text(text) => return Ok(find(text, path, limits)?.map(Part::Text)),
        Part::Kept(it) => it,
    };
    for step in path {
        let is_there = match (rest.step(), step) {
            // The value stands behind its key.
            (Some(Node::Object(count)), Value::Text(key)) => rest.seek_key(key, count) && rest.step().is_some(),
            (Some(Node::Array(count)), Value::Int(place)) => rest.seek_place(*place, count),
            (Some(Node::Array(count)), Value::Text(place)) => {
                place_of(place).is_some_and(|place| rest.seek_place(place, count))
            }
            _ => false,
        };
        if !is_there {
            return Ok(None);
        }
    }
    Ok(rest.take().map(Part::Kept))
}

/// The value of a column in the row that an object stands for
pub fn field(it: Part, key: &Value, to: Type, style: Style, limits: &Limits) -> Result<Value, Error> {
    if it.sort() != "object" {
        let name = if let Part::Text(_) = it { "json" } else { "jsonb" };
        return Err(wrong(&format!("argument of {name}_to_recordset must be an array of objects")));
    }
    let found = follow(it, slice::from_ref(key), limits)?;
    let value = found.map_or(Ok(Value::Null), |part| typed(part, to, style, limits));
    value.map_err(|error| match (&error.hint, key) {
        (Some(place), Value::Text(key)) if error.message == NO_ARRAY => {
            let hint = format!("{place} key \"{}\".", String::from_utf8_lossy(key));
            error.hint(hint)
        }
        _ => error,
    })
}

const NO_ARRAY: &str = "expected JSON array";

/// A part as a value of this type, which is read as any text of it is
fn typed(it: Part, to: Type, style: Style, limits: &Limits) -> Result<Value, Error> {
    let text = match (it, it.sort(), to.element()) {
        (_, "null", _) => return Ok(Value::Null),
        (_, "array", Some(entry)) => return nested(it, entry, style, limits),
        (_, sort, Some(_)) if sort != "string" => {
            return Err(Error::new("22P02", NO_ARRAY).hint("See the value of"));
        }
        (Part::Kept(it), ..) if to == Type::Json || to == Type::Jsonb => it.print_checked(false, Some(limits))?,
        _ => match it.text()? {
            Value::Text(text) => String::from_utf8_lossy(&text).into_owned(),
            _ => String::new(),
        },
    };
    let text = match it {
        // PostgreSQL has read its escapes, and writes it anew.
        Part::Text(_) if it.sort() == "string" && (to == Type::Json || to == Type::Jsonb) => {
            let mut quoted = String::new();
            quote(&text, &mut quoted);
            quoted
        }
        _ => text,
    };
    to.fits(to.parse_in(&text, style)?)
}

/// An array of a JSON one. Its first entries say how many dimensions there are.
fn nested(it: Part, entry: Type, style: Style, limits: &Limits) -> Result<Value, Error> {
    let (mut sizes, mut first) = (Vec::new(), Some(it));
    while let Some(next) = first.filter(|next| next.sort() == "array") {
        limits.check()?;
        let entries = next.entries(true)?;
        sizes.push(entries.len());
        first = entries.first().map(|(_, entry)| *entry);
    }
    let mut entries = Vec::new();
    gather(it, &sizes, "", &mut entries, &|part| typed(part, entry, style, limits), limits)?;
    Ok(Array::new(sizes.iter().map(|size| (*size as i32, 1)).collect(), entries)?.keep(entry))
}

/// Adds the entries of an array whose dimensions have these sizes, and which stands at this place of the whole.
fn gather(
    it: Part,
    sizes: &[usize],
    at: &str,
    out: &mut Vec<Value>,
    read: &dyn Fn(Part) -> Result<Value, Error>,
    limits: &Limits,
) -> Result<(), Error> {
    limits.check()?;
    let entries = it.entries(true)?;
    let fits = entries.len() == sizes[0];
    for (place, (_, part)) in entries.into_iter().enumerate() {
        if sizes.len() == 1 {
            out.push(read(part)?);
        } else if part.sort() == "array" {
            gather(part, &sizes[1..], &format!("{at}[{place}]"), out, read, limits)?;
        } else {
            return Err(Error::new("22P02", NO_ARRAY).hint(format!("See the array element {at}[{place}] of")));
        }
    }
    let detail = "Multidimensional arrays must have sub-arrays with matching dimensions.";
    if fits { Ok(()) } else { Err(Error::new("22P02", "malformed JSON array").detail(detail)) }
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
fn joined(one: Kept, other: Kept) -> Result<Value, Error> {
    let is_object = |it| Part::Kept(it).sort() == "object";
    if !is_object(one) || !is_object(other) {
        return made(false, listed(one).chain(listed(other)));
    }
    let (mut one, mut other) = (one.each().peekable(), other.each().peekable());
    // Both have their keys in order, so the smaller one of the next two comes next. Of two equal keys the second one counts.
    let next = || {
        let order = match (one.peek(), other.peek()) {
            (Some((key, _)), Some((than, _))) => (key.len(), key).cmp(&(than.len(), than)),
            (Some(_), None) => Ordering::Less,
            _ => Ordering::Greater,
        };
        let pair = if order.is_le() { one.next() } else { None };
        if order.is_lt() { pair } else { other.next() }
    };
    made(true, iter::from_fn(next))
}

/// The entries of an array, or what isn't one as the only entry
fn listed<'a>(it: Kept<'a>) -> impl Iterator<Item = (&'a [u8], Kept<'a>)> {
    let (list, alone) = if it.is_array() { (Some(it), None) } else { (None, Some(it)) };
    list.into_iter().flat_map(Kept::each).chain(alone.map(|it| (&[][..], it)))
}
