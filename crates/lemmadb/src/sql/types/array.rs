//! Arrays. Each type has one, and nothing here knows which type it is.
//!
//! An array is kept as bytes that sort as PostgreSQL sorts arrays: each entry behind a byte that says what it is, a
//! zero as their end, how many dimensions there are, their sizes, and their lower bounds. So the entries decide, an
//! array comes before a longer one that begins like it, and a NULL comes after everything else.
//!
//! 1.0 and 1.00 are equal and still print differently. Of such entries only the part that counts is among the others.
//! What tells them apart stands behind the lower bounds, and [`bare`] takes it away.

use super::{BLANKS, Style, Type, exactly, too_short};
use crate::{Error, Value};

/// PostgreSQL has no more dimensions either.
pub const DEEPEST: usize = 6;

/// The most entries of an array. PostgreSQL has room for more, but each of them takes 24 bytes while something is done
/// with the array.
const MOST: usize = 2_000_000;

/// What an entry begins with, and what stands behind the last one
const END: u8 = 0;
const FLAG: u8 = 1;
const INT: u8 = 2;
const TEXT: u8 = 3;
const NULL: u8 = 4;

/// An array in its parts
#[derive(Default)]
pub struct Array {
    /// The size and the lower bound of each dimension. An array without entries has none.
    pub bounds: Vec<(i32, i32)>,
    /// The last dimension goes on first.
    pub entries: Vec<Value>,
}

fn too_large() -> Error {
    Error::new("54000", format!("array size exceeds the maximum allowed ({MOST})"))
}

/// How many entries dimensions with these sizes and lower bounds have, if an array can have so many.
pub fn room(bounds: &[(i32, i32)]) -> Result<usize, Error> {
    if bounds.len() > DEEPEST {
        return Err(Error::new("54000", too_deep(bounds.len())));
    }
    let mut count = usize::from(!bounds.is_empty());
    for (size, _) in bounds {
        let all = usize::try_from(*size).ok().and_then(|size| count.checked_mul(size));
        count = all.filter(|all| *all <= MOST).ok_or_else(too_large)?;
    }
    match bounds.iter().find(|(size, first)| first.checked_add(*size).is_none()) {
        Some((_, first)) if count > 0 => Err(Error::new("54000", format!("array lower bound is too large: {first}"))),
        _ => Ok(count),
    }
}

// ---- As it is kept

/// Takes so many bytes from the front.
fn front<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    let (front, after) = rest.split_first_chunk()?;
    *rest = after;
    Some(*front)
}

/// Adds a text so that others can follow and the order stays right: its end is two zeros, and a zero in it has 255 behind
/// it.
fn put_text(kept: &mut Vec<u8>, text: &[u8]) {
    for byte in text {
        kept.push(*byte);
        if *byte == 0 {
            kept.push(255);
        }
    }
    kept.extend([0, 0]);
}

fn take_text(rest: &mut &[u8]) -> Option<Vec<u8>> {
    let mut text = Vec::new();
    loop {
        let end = rest.iter().position(|byte| *byte == 0)?;
        text.extend(&rest[..end]);
        *rest = &rest[end + 1..];
        match front(rest)? {
            [0] => return Some(text),
            [255] => text.push(0),
            _ => return None,
        }
    }
}

fn read(mut rest: &[u8]) -> Option<Array> {
    let mut entries = Vec::new();
    loop {
        entries.push(match front(&mut rest)? {
            [END] => break,
            [FLAG] => Value::Flag(front(&mut rest)? == [1]),
            [INT] => Value::Int(i64::from_be_bytes(front(&mut rest)?) ^ i64::MIN),
            [TEXT] => Value::Text(take_text(&mut rest)?),
            [NULL] => Value::Null,
            _ => return None,
        });
    }
    let [count] = front(&mut rest)?;
    let mut number = || front(&mut rest).map(i32::from_be_bytes);
    let sizes = (0..count).map(|_| number()).collect::<Option<Vec<_>>>()?;
    let bounds = sizes.into_iter().map(|size| Some((size, number()? ^ i32::MIN))).collect::<Option<Vec<_>>>()?;
    for entry in &mut entries {
        if let Value::Text(text) = entry
            && !rest.is_empty()
        {
            text.extend(take_text(&mut rest)?);
        }
    }
    (room(&bounds) == Ok(entries.len())).then_some(Array { bounds, entries })
}

/// The part of an array that counts when it is compared, if its entries are of a type with twins
pub fn bare(kept: &[u8]) -> &[u8] {
    let (front, size) = kept.split_last_chunk().unwrap_or((kept, &[0; 4]));
    &front[..front.len().saturating_sub(u32::from_be_bytes(*size) as usize)]
}

impl Array {
    /// An array with these bounds, if one can be so large. It is empty if one of its dimensions is.
    pub fn new(bounds: Vec<(i32, i32)>, entries: Vec<Value>) -> Result<Array, Error> {
        Ok(if room(&bounds)? == 0 { Array::default() } else { Array { bounds, entries } })
    }

    /// An array of one dimension. It doesn't ask for more entries than it can have.
    pub fn list(entries: impl IntoIterator<Item = Value>) -> Result<Array, Error> {
        let entries: Vec<Value> = entries.into_iter().take(MOST + 1).collect();
        Array::new(vec![(entries.len() as i32, 1)], entries)
    }

    /// An `int2vector` or an `oidvector`, whose first entry has the number 0
    pub fn vector(entries: Vec<Value>) -> Result<Array, Error> {
        let Array { mut bounds, entries } = Array::list(entries)?;
        bounds.iter_mut().for_each(|(_, first)| *first = 0);
        Ok(Array { bounds, entries })
    }

    /// The parts of a value. A caller of the library can bring bytes that are no array, and these are an empty one.
    pub fn of(value: &Value) -> Array {
        if let Value::Text(kept) = value { read(kept).unwrap_or_default() } else { Array::default() }
    }

    /// The value that it is kept as, if its entries are of this type
    pub fn keep(&self, kind: Type) -> Value {
        let has_twins = kind.has_twins();
        let (mut kept, mut shown) = (Vec::new(), Vec::new());
        for entry in &self.entries {
            match entry {
                Value::Null => kept.push(NULL),
                Value::Flag(it) => kept.extend([FLAG, (*it).into()]),
                Value::Int(it) => {
                    kept.push(INT);
                    let key = if kind.is_float() && *it == -1 { 0 } else { *it };
                    kept.extend((key ^ i64::MIN).to_be_bytes());
                }
                Value::Text(text) => {
                    let part = kind.part(text);
                    kept.push(TEXT);
                    put_text(&mut kept, part);
                    if has_twins {
                        put_text(&mut shown, &text[part.len()..]);
                    }
                }
            }
        }
        kept.extend([END, self.bounds.len() as u8]);
        kept.extend(self.bounds.iter().flat_map(|(size, _)| size.to_be_bytes()));
        kept.extend(self.bounds.iter().flat_map(|(_, first)| (first ^ i32::MIN).to_be_bytes()));
        if has_twins {
            let size = shown.len() as u32;
            kept.extend(shown);
            kept.extend(size.to_be_bytes());
        }
        Value::Text(kept)
    }

    /// The same with another value for each entry that isn't NULL
    pub fn map(self, change: impl Fn(&Value) -> Result<Value, Error>) -> Result<Array, Error> {
        let change = |entry| if let Value::Null = entry { Ok(entry) } else { change(&entry) };
        Ok(Array { entries: self.entries.into_iter().map(change).collect::<Result<_, _>>()?, ..self })
    }

    // ---- As a text

    /// The bounds, such as `[1:2][0:3]`
    pub fn dims(&self) -> String {
        self.bounds.iter().map(|(size, first)| format!("[{first}:{}]", first + size - 1)).collect()
    }

    pub(super) fn print(&self, kind: Type, style: Style) -> String {
        let is_plain = self.bounds.iter().all(|(_, first)| *first == 1);
        let dims = if is_plain { String::new() } else { self.dims() + "=" };
        dims + &self.nested(["{", "}"], |entry| kind.print_in(entry, style).map_or("NULL".to_string(), quoted))
    }

    /// The entries with a comma between them, and these brackets around each dimension
    pub(super) fn nested(&self, [open, close]: [&str; 2], show: impl Fn(&Value) -> String) -> String {
        if self.entries.is_empty() {
            return [open, close].concat();
        }
        let mut text = String::new();
        // How many entries stand between two brackets of each dimension
        let sizes = |place: usize| self.bounds[place..].iter().map(|(size, _)| *size as usize).product();
        let steps: Vec<usize> = (0..self.bounds.len()).map(sizes).collect();
        let count = |place: usize| steps.iter().filter(|step| place.is_multiple_of(**step)).count();
        for (place, entry) in self.entries.iter().enumerate() {
            text += if place > 0 { "," } else { "" };
            text += &open.repeat(count(place));
            text += &show(entry);
            text += &close.repeat(count(place + 1));
        }
        text
    }

    // ---- In PostgreSQL's binary format

    pub fn send(&self, kind: Type) -> Vec<u8> {
        let has_null = self.entries.iter().any(|entry| matches!(entry, Value::Null));
        let head = [self.bounds.len() as i32, has_null.into(), kind.oid() as i32];
        let bounds = self.bounds.iter().flat_map(|(size, first)| [*size, *first]);
        let mut bytes: Vec<u8> = head.into_iter().chain(bounds).flat_map(i32::to_be_bytes).collect();
        for entry in &self.entries {
            let entry = kind.send(entry);
            bytes.extend(entry.as_ref().map_or(-1, |entry| entry.len() as i32).to_be_bytes());
            bytes.extend(entry.unwrap_or_default());
        }
        bytes
    }

    pub fn receive(kind: Type, mut rest: &[u8]) -> Result<Array, Error> {
        let number = |rest: &mut &[u8]| front(rest).map(i32::from_be_bytes).ok_or_else(too_short);
        let wrong = |code, message: String| Err(Error::new(code, message));
        let count = match number(&mut rest)? {
            count @ ..0 => return wrong("22P03", format!("invalid number of dimensions: {count}")),
            count if count > DEEPEST as i32 => return wrong("54000", too_deep(count as usize)),
            count => count,
        };
        if !(0..=1).contains(&number(&mut rest)?) {
            return wrong("22P03", "invalid array flags".to_string());
        }
        let oid = number(&mut rest)? as u32;
        if oid != kind.oid() {
            let name = Type::from_oid(oid).map_or("-", Type::name);
            let types = format!("{oid} ({name}) instead of expected {} ({})", kind.oid(), kind.name());
            return wrong("42804", format!("binary data has array element type {types}"));
        }
        let bounds =
            (0..count).map(|_| Ok((number(&mut rest)?, number(&mut rest)?))).collect::<Result<Vec<_>, Error>>()?;
        let mut entries = Vec::new();
        for place in 1..=room(&bounds)? {
            let size = number(&mut rest)?;
            if size == -1 {
                entries.push(Value::Null);
                continue;
            }
            let split = usize::try_from(size).ok().and_then(|size| rest.split_at_checked(size));
            let Some((entry, after)) = split else {
                return wrong("22P03", "insufficient data left in message".to_string());
            };
            rest = after;
            entries.push(kind.receive(entry).map_err(|error| match &error.message[..] {
                "incorrect binary data format" => {
                    Error::new("22P03", format!("improper binary format in array element {place}"))
                }
                _ => error,
            })?);
        }
        exactly::<0>(rest)?;
        Array::new(bounds, entries)
    }
}

pub fn too_deep(count: usize) -> String {
    format!("number of array dimensions ({count}) exceeds the maximum allowed ({DEEPEST})")
}

/// An entry in quotes, if it could be taken for something else without them
fn quoted(entry: String) -> String {
    let is_special = |letter| matches!(letter, '"' | '\\' | '{' | '}' | ',') || BLANKS.contains(&letter);
    if !entry.is_empty() && !entry.contains(is_special) && !entry.eq_ignore_ascii_case("null") {
        return entry;
    }
    format!("\"{}\"", entry.replace('\\', "\\\\").replace('"', "\\\""))
}

// ---- Reading a text

/// The text of an array, while it is read
struct Reader<'a> {
    text: &'a str,
    rest: &'a str,
    kind: Type,
    style: Style,
    /// How large each dimension is, as soon as the brackets in front or the first closing brace have said it
    sizes: [Option<i32>; DEEPEST],
    /// The lower bounds in the brackets in front
    firsts: Vec<i32>,
    /// In how many braces the entries stand, as soon as that is known
    deepest: Option<usize>,
    entries: Vec<Value>,
}

/// Reads an array of values of this type, such as `{1,NULL}` or `[0:1]={1,2}`.
pub(super) fn parse(kind: Type, text: &str, style: Style) -> Result<Array, Error> {
    let (sizes, firsts, entries) = ([None; DEEPEST], Vec::new(), Vec::new());
    let mut reader = Reader { text, rest: text, kind, style, sizes, firsts, deepest: None, entries };
    reader.brackets()?;
    reader.braces(1)?;
    if !reader.skip().is_empty() {
        return Err(reader.wrong("Junk after closing right brace."));
    }
    if reader.entries.is_empty() {
        return Ok(Array::default());
    }
    let firsts = reader.firsts.into_iter().chain([1; DEEPEST]);
    let bounds = reader.sizes.into_iter().flatten().zip(firsts).collect();
    Ok(Array { bounds, entries: reader.entries })
}

impl<'a> Reader<'a> {
    fn wrong(&self, detail: &str) -> Error {
        Error::new("22P02", format!("malformed array literal: \"{}\"", self.text)).detail(detail)
    }

    /// The braces and what is in them don't fit to each other.
    fn misfit(&self) -> Error {
        self.wrong(match self.firsts[..] {
            [] => "Multidimensional arrays must have sub-arrays with matching dimensions.",
            _ => "Specified array dimensions do not match array contents.",
        })
    }

    /// The rest without the blanks in front of it
    fn skip(&mut self) -> &'a str {
        self.rest = self.rest.trim_start_matches(BLANKS);
        self.rest
    }

    fn eat(&mut self, sign: char) -> bool {
        let rest = self.rest.strip_prefix(sign);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    /// The sizes and the lower bounds, if there are some, and the first brace
    fn brackets(&mut self) -> Result<(), Error> {
        while self.skip().starts_with('[') {
            self.rest = &self.rest[1..];
            let place = self.firsts.len();
            if place == DEEPEST {
                return Err(too_many());
            }
            let none = "\"[\" must introduce explicitly-specified array dimensions.";
            let mut last = self.bound()?.ok_or_else(|| self.wrong(none))?;
            let mut first = 1;
            if self.eat(':') {
                first = last;
                last = self.bound()?.ok_or_else(|| self.wrong("Missing array dimension value."))?;
            }
            if !self.eat(']') {
                return Err(self.wrong("Missing \"]\" after array dimensions."));
            }
            if last < first {
                return Err(Error::new("2202E", "upper bound cannot be less than lower bound"));
            }
            if last == i32::MAX {
                return Err(Error::new("54000", format!("array upper bound is too large: {last}")));
            }
            self.sizes[place] =
                Some(last.checked_sub(first).and_then(|size| size.checked_add(1)).ok_or_else(too_large)?);
            self.firsts.push(first);
            self.deepest = Some(place + 1);
        }
        let has_sign = self.firsts.is_empty() || self.eat('=');
        self.skip();
        if self.eat('{') {
            return if has_sign { Ok(()) } else { Err(self.wrong("Missing \"=\" after array dimensions.")) };
        }
        Err(self.wrong(match (self.firsts.is_empty(), has_sign) {
            (true, _) => "Array value must start with \"{\" or dimension information.",
            (_, true) => "Array contents must start with \"{\".",
            _ => "Missing \"=\" after array dimensions.",
        }))
    }

    /// A number in the brackets, if one comes next
    fn bound(&mut self) -> Result<Option<i32>, Error> {
        let digits = self.rest.strip_prefix(['-', '+']).unwrap_or(self.rest);
        let after = digits.trim_start_matches(|next: char| next.is_ascii_digit());
        if after.len() == digits.len() {
            return Ok(None);
        }
        let number = &self.rest[..self.rest.len() - after.len()];
        self.rest = after;
        number.parse().map(Some).map_err(|_| Error::new("54000", "array bound is out of integer range"))
    }

    /// What stands behind so many open braces, up to the one that closes the last of them
    fn braces(&mut self, depth: usize) -> Result<(), Error> {
        let mut count = 0;
        // Whether a part has just ended, so that a comma or a brace has to follow
        let mut is_done = false;
        loop {
            let sign = self.skip().chars().next().unwrap_or(' ');
            match sign {
                '}' if is_done || count == 0 => break,
                ',' if is_done => is_done = false,
                '}' | ',' => return Err(self.wrong(&format!("Unexpected \"{sign}\" character."))),
                '{' if is_done => return Err(self.wrong("Unexpected \"{\" character.")),
                '{' if self.deepest.is_some_and(|deepest| depth >= deepest) => return Err(self.misfit()),
                '{' if depth == DEEPEST => return Err(too_many()),
                '{' => {
                    self.rest = &self.rest[1..];
                    self.braces(depth + 1)?;
                    (count, is_done) = (count + 1, true);
                    continue;
                }
                _ => {
                    let entry = self.entry()?;
                    if is_done {
                        return Err(self.wrong("Unexpected array element."));
                    }
                    let value = entry.map(|entry| self.kind.parse_in(&entry, self.style)).transpose()?;
                    if *self.deepest.get_or_insert(depth) != depth {
                        return Err(self.misfit());
                    }
                    if self.entries.len() == MOST {
                        return Err(too_large());
                    }
                    self.entries.push(value.unwrap_or(Value::Null));
                    (count, is_done) = (count + 1, true);
                    continue;
                }
            }
            self.rest = &self.rest[1..];
        }
        self.rest = &self.rest[1..];
        let is_right = count > 0 || *self.deepest.get_or_insert(depth) == depth;
        if !is_right || *self.sizes[depth - 1].get_or_insert(count) != count {
            return Err(self.misfit());
        }
        Ok(())
    }

    /// The text of the entry that comes next, or `None` for a NULL
    fn entry(&mut self) -> Result<Option<String>, Error> {
        let end = "Unexpected end of input.";
        let is_quoted = self.eat('"');
        // An entry without quotes ends with its last character that isn't a blank, or has a `\` in front of it.
        let (mut entry, mut size, mut is_plain) = (String::new(), 0, !is_quoted);
        let mut letters = self.rest.chars();
        loop {
            self.rest = letters.as_str();
            match letters.next().ok_or_else(|| self.wrong(end))? {
                '\\' => {
                    entry.push(letters.next().ok_or_else(|| self.wrong(end))?);
                    (size, is_plain) = (entry.len(), false);
                }
                '"' if is_quoted => {
                    self.rest = letters.as_str();
                    break;
                }
                ',' | '{' | '}' if !is_quoted => break,
                '"' => return Err(self.wrong("Incorrectly quoted array element.")),
                letter => {
                    entry.push(letter);
                    size = if is_quoted || !BLANKS.contains(&letter) { entry.len() } else { size };
                }
            }
        }
        match self.skip().chars().next() {
            None => return Err(self.wrong(end)),
            Some(',' | '{' | '}') => {}
            _ => return Err(self.wrong("Incorrectly quoted array element.")),
        }
        entry.truncate(size);
        Ok(Some(entry).filter(|entry| !is_plain || !entry.eq_ignore_ascii_case("null")))
    }
}

fn too_many() -> Error {
    Error::new("54000", format!("number of array dimensions exceeds the maximum allowed ({DEEPEST})"))
}
