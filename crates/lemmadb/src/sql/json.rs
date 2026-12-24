//! What operators and functions do with JSON. Most of it is the same for both types.

use super::eval::{check_size, internal};
use super::types::array::Array;
use super::types::json::{Entries, Kept, Node, Part, find, made, place_in, place_of, quote, without_nulls};
use super::types::{Style, Type, check_text};
use crate::store::Limits;
use crate::{Error, Value};
use std::borrow::Cow;
use std::collections::HashSet;
use std::slice;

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
        matches!(self, Act::Elements(_) | Act::Each(..) | Act::Keys | Act::Records)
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
            (Act::Length, _) if it.sort() == "array" => Value::Int(it.count()? as i64),
            (Act::Length, _) if it.sort() == "object" => return Err(wrong("cannot get array length of a non-array")),
            (Act::Length, _) => return Err(wrong("cannot get array length of a scalar")),
            (Act::Strip, Part::Text(text)) => {
                Value::Text(without_nulls(text, matches!(more, [Value::Flag(true)]))?.into())
            }
            (Act::Strip, Part::Kept(it)) => {
                kind.parse(&without_nulls(&it.print(false), matches!(more, [Value::Flag(true)]))?)?
            }
            (Act::Pretty, Part::Kept(it)) => {
                let text = it.print(true);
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
            (Act::RemoveAt, [path]) => changed(it, path, Change::Remove, limits)?,
            (Act::Set, [path, Value::Text(new), flag @ ..]) => {
                changed(it, path, Change::Set(Kept::of(new), !matches!(flag, [Value::Flag(false)])), limits)?
            }
            (Act::Insert, [path, Value::Text(new), flag @ ..]) => {
                changed(it, path, Change::Insert(Kept::of(new), matches!(flag, [Value::Flag(true)])), limits)?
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
    let is_array = it.is_array();
    it.string() == Some(key)
        || it.each().any(|(own, entry)| if is_array { entry.string() == Some(key) } else { own == key })
}

/// An object without these keys, or an array without these texts
fn without(it: Part, keys: &[Vec<u8>]) -> Result<Value, Error> {
    let is_object = it.sort() == "object";
    let keys: HashSet<&[u8]> = keys.iter().map(|key| &key[..]).collect();
    let mut entries = it.entries(true)?;
    entries.retain(|(key, value)| {
        let own = if is_object { Some(&key[..]) } else { value.string() };
        own.is_none_or(|own| !keys.contains(own))
    });
    made(entries, is_object)
}

/// The same value with a change at a path. Each level of it can be as large as the whole.
fn changed(it: Part, path: &Value, change: Change, limits: &Limits) -> Result<Value, Error> {
    let path = Array::of(path);
    if path.bounds.len() > 1 {
        return Err(Error::new("2202E", "wrong number of array subscripts"));
    }
    if is_scalar(it) {
        let what = if matches!(change, Change::Remove) { "delete" } else { "set" };
        return Err(wrong(&format!("cannot {what} path in scalar")));
    }
    let adds = matches!(change, Change::Set(_, true) | Change::Insert(..));
    if !adds && it.entries(true)?.is_empty() {
        return Ok(it.keep());
    }
    // What the path leads through, and which entry of each one it takes
    let mut outer = Vec::new();
    let mut next = it;
    for (step, level) in path.entries.iter().zip(1..) {
        limits.check()?;
        let Value::Text(step) = step else {
            return Err(Error::new("22004", format!("path element at position {level} is null")));
        };
        if is_scalar(next) {
            break;
        }
        let (is_object, entries) = (next.sort() == "object", next.entries(true)?);
        let found = place_at(&entries, is_object, step, level)?;
        if level < path.entries.len() {
            let Ok(place) = found else { break };
            next = entries[place].1;
            outer.push((entries, is_object, place));
            continue;
        }
        let Some(entries) = change.done(entries, is_object, step, found)? else { break };
        let mut inner = made(entries, is_object)?;
        while let Some((entries, is_object, place)) = outer.pop() {
            limits.check()?;
            let Value::Text(kept) = &inner else { break };
            let mut entries: Entries = entries;
            entries[place].1 = Part::Kept(Kept::of(kept));
            inner = made(entries, is_object)?;
        }
        return Ok(inner);
    }
    Ok(it.keep())
}

/// The place that a step of a path names, or as an error the one where something new would go
fn place_at(entries: &Entries, is_object: bool, step: &[u8], level: usize) -> Result<Result<usize, usize>, Error> {
    if is_object {
        return Ok(entries.iter().position(|(key, _)| **key == *step).ok_or(entries.len()));
    }
    let text = String::from_utf8_lossy(step);
    let message = format!("path element at position {level} is not an integer: \"{text}\"");
    let place = place_of(step).ok_or_else(|| Error::new("22P02", message))?;
    Ok(place_in(entries.len(), place).ok_or(if place < 0 { 0 } else { entries.len() }))
}

impl<'a> Change<'a> {
    /// The entries after the change, or `None` if there is nothing to do
    fn done(
        self,
        mut entries: Entries<'a>,
        is_object: bool,
        step: &'a [u8],
        found: Result<usize, usize>,
    ) -> Result<Option<Entries<'a>>, Error> {
        let key = if is_object { Cow::Borrowed(step) } else { Cow::default() };
        match (self, found) {
            (Change::Remove, Ok(place)) => drop(entries.remove(place)),
            (Change::Set(new, _), Ok(place)) => entries[place].1 = Part::Kept(new),
            (Change::Insert(..), Ok(_)) if is_object => {
                let hint = "Try using the function jsonb_set to replace key value.";
                return Err(wrong("cannot replace existing key").hint(hint));
            }
            (Change::Insert(new, is_behind), Ok(place)) => {
                entries.insert(place + usize::from(is_behind), (key, Part::Kept(new)));
            }
            (Change::Set(new, true) | Change::Insert(new, _), Err(place)) => {
                entries.insert(place, (key, Part::Kept(new)));
            }
            (Change::Remove | Change::Set(..), Err(_)) => return Ok(None),
        }
        Ok(Some(entries))
    }
}

/// What stands at a path of keys and of places
fn follow<'a>(it: Part<'a>, path: &[Value], limits: &Limits) -> Result<Option<Part<'a>>, Error> {
    let mut it = match it {
        _ if path.iter().any(|step| matches!(step, Value::Null)) => return Ok(None),
        Part::Text(text) => return Ok(find(text, path, limits)?.map(Part::Text)),
        Part::Kept(it) => it,
    };
    for step in path {
        limits.check()?;
        let next = match step {
            Value::Text(place) if it.is_array() => place_of(place).and_then(|place| it.entry(place)),
            Value::Text(key) => it.each().find(|(own, _)| own == key).map(|(_, value)| value),
            Value::Int(place) => it.entry(*place),
            _ => None,
        };
        let Some(next) = next else { return Ok(None) };
        it = next;
    }
    Ok(Some(Part::Kept(it)))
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
        (Part::Kept(it), ..) if to == Type::Json || to == Type::Jsonb => it.print(false),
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
fn joined(one: Part, other: Part) -> Result<Value, Error> {
    let are_objects = one.sort() == "object" && other.sort() == "object";
    let mut all = Entries::new();
    for it in [one, other] {
        let has_entries = are_objects || it.sort() == "array";
        all.extend(if has_entries { it.entries(true)? } else { vec![(Cow::default(), it)] });
    }
    made(all, are_objects)
}
