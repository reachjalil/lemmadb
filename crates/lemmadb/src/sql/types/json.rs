//! JSON, as text and as it is kept. A `json` is the text that somebody wrote, and a `jsonb` is what that says.
//!
//! A `jsonb` is kept as bytes that sort as PostgreSQL sorts such values. Each one begins with a byte that says what it
//! is. A string ends with a zero, which no text has in it. A number has the bytes that [`numeric`] compares it by. An
//! array and an object say how many entries they have before these come, and an object has a string before each value.
//! Its keys stand there once and in PostgreSQL's order, the shorter ones first.
//!
//! 1.0 and 1.00 are equal and still print differently. What tells them apart stands behind all this: how many digits
//! each number has behind the point, if any has some, and how many bytes that takes. [`array::bare`] takes it away.

use super::array::Array;
use super::{BLANKS, Style, Type, array, check_text, numeric};
use crate::store::Limits;
use crate::{Error, Value};
use std::borrow::Cow;
use std::ffi::CStr;
use std::{iter, mem};

/// What a value begins with. PostgreSQL sorts an empty array before all others if it is the whole value.
const ALONE: u8 = 1;
const NULL: u8 = 2;
const STRING: u8 = 3;
const NUMBER: u8 = 4;
const FALSE: u8 = 5;
const TRUE: u8 = 6;
const ARRAY: u8 = 7;
const OBJECT: u8 = 8;

/// How deep arrays and objects can stand in each other. PostgreSQL goes by its stack, which is full some thousands
/// deeper.
const DEEPEST: usize = 1000;

/// The most bytes of a `jsonb`, which are as many as any other value can have
const LARGEST: usize = 64 << 20;

// ---- Reading a text

/// What can come next in a text
#[derive(Clone, Copy)]
enum Place {
    Value,
    /// An entry of an array, or its end
    First,
    /// Behind an entry
    Entry,
    /// A key of an object, or its end
    FirstKey,
    Key,
    Colon,
    /// Behind a key and its value
    Pair,
    End,
}

/// Reads a text token by token, and sees to it that each has its place there.
struct Reader<'a> {
    text: &'a str,
    /// Where the last token ends
    at: usize,
    place: Place,
    /// The brackets that are open
    open: Vec<u8>,
    /// What the last string says. A `json` can have escapes that stand for no text, and nobody asks for that while it is
    /// only checked.
    word: Option<Vec<u8>>,
}

/// A token of a number: whether it is one, and how long that is
fn number(text: &[u8]) -> (bool, usize) {
    let digits = |from: usize| from + text[from..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    let is = |at: usize, signs: &[u8]| text.get(at).is_some_and(|byte| signs.contains(byte));
    let first = usize::from(is(0, b"-"));
    let mut end = if is(first, b"0") { first + 1 } else { digits(first) };
    let mut is_number = end > first;
    if is(end, b".") {
        let first = end + 1;
        end = digits(first);
        is_number &= end > first;
    }
    if is(end, b"eE") {
        let first = end + 1 + usize::from(is(end + 1, b"+-"));
        end = digits(first);
        is_number &= end > first;
    }
    (is_number, end)
}

impl<'a> Reader<'a> {
    fn new(text: &'a str, has_words: bool) -> Reader<'a> {
        Reader { text, at: 0, place: Place::Value, open: Vec::new(), word: has_words.then(Vec::new) }
    }

    /// PostgreSQL's error for what ends here, with the end of the line up to there
    fn wrong(&self, detail: &str) -> Error {
        let (before, after) = self.text.split_at(self.at);
        let line = before.rfind('\n').map_or(0, |at| at + 1);
        let mut start = line.max(self.at.saturating_sub(49));
        while !before.is_char_boundary(start) {
            start += 1;
        }
        let (dots, start) = if start > line + 3 { ("...", start) } else { ("", line) };
        let more = if after.is_empty() || after.starts_with(['\n', '\r']) { "" } else { "..." };
        let number = before.matches('\n').count() + 1;
        let context = format!("JSON data, line {number}: {dots}{}{more}", &before[start..]);
        Error::new("22P02", "invalid input syntax for type json").detail(detail).context(context)
    }

    fn no_token(&self, start: usize) -> Error {
        self.wrong(&format!("Token \"{}\" is invalid.", &self.text[start..self.at]))
    }

    /// The next token. At the end of the text it is empty.
    fn step(&mut self) -> Result<&'a str, Error> {
        use Place::{Colon, End, Entry, First, FirstKey, Key, Pair, Value};
        let bytes = self.text.as_bytes();
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = bytes.get(self.at) {
            self.at += 1;
        }
        let (start, sign) = (self.at, bytes.get(self.at).copied().unwrap_or(0));
        match sign {
            0 => {}
            b'{' | b'}' | b'[' | b']' | b',' | b':' => self.at += 1,
            b'"' => self.string()?,
            _ => self.plain()?,
        }
        let token = &self.text[start..self.at];
        self.place = match (self.place, sign) {
            (End, 0) => End,
            (_, 0) => return Err(self.wrong("The input string ended unexpectedly.")),
            (Value | First, b'{' | b'[') if self.open.len() == DEEPEST => return Err(too_deep()),
            (Value | First, b'{' | b'[') => {
                self.open.push(sign);
                if sign == b'{' { FirstKey } else { First }
            }
            (First | Entry, b']') | (FirstKey | Pair, b'}') => {
                self.open.pop();
                self.behind()
            }
            (FirstKey | Key, b'"') => Colon,
            (Colon, b':') | (Entry, b',') => Value,
            (Pair, b',') => Key,
            (Value | First, b'"' | b'-' | b'0'..=b'9' | b'a'..=b'z') => self.behind(),
            (place, _) => {
                let wanted = match place {
                    Value | First => "JSON value",
                    Entry => "\",\" or \"]\"",
                    FirstKey => "string or \"}\"",
                    Key => "string",
                    Colon => "\":\"",
                    Pair => "\",\" or \"}\"",
                    End => "end of input",
                };
                return Err(self.wrong(&format!("Expected {wanted}, but found \"{token}\".")));
            }
        };
        Ok(token)
    }

    /// The place behind a value
    fn behind(&self) -> Place {
        match self.open.last() {
            None => Place::End,
            Some(b'{') => Place::Pair,
            Some(_) => Place::Entry,
        }
    }

    /// A number, true, false or null. All letters and digits that follow belong to the same token.
    fn plain(&mut self) -> Result<(), Error> {
        let (start, rest) = (self.at, &self.text.as_bytes()[self.at..]);
        let (is_number, size) = if matches!(rest[0], b'-' | b'0'..=b'9') { number(rest) } else { (false, 0) };
        let is_more = |byte: &&u8| byte.is_ascii_alphanumeric() || **byte == b'_' || !byte.is_ascii();
        let more = rest[size..].iter().take_while(is_more).count();
        self.at += (size + more).max(1);
        let is_word = matches!(&self.text[start..self.at], "true" | "false" | "null");
        if is_number && more == 0 || is_word { Ok(()) } else { Err(self.no_token(start)) }
    }

    /// A string, up to the quote at its end
    fn string(&mut self) -> Result<(), Error> {
        const HALF: &str = "Unicode low surrogate must follow a high surrogate.";
        let start = self.at;
        let mut word = self.word.take();
        if let Some(word) = &mut word {
            word.clear();
        }
        // A character that has no room in four digits is written as two halves, and this is the first one.
        let mut half = None;
        self.at += 1;
        loop {
            let rest = &self.text[self.at..];
            let size = rest.bytes().position(|byte| matches!(byte, b'"' | b'\\' | ..b' ')).unwrap_or(rest.len());
            if size > 0 && half.is_some() {
                self.at += rest.chars().next().map_or(0, char::len_utf8);
                return Err(self.wrong(HALF));
            }
            self.at += size;
            if let Some(word) = &mut word {
                word.extend(&rest.as_bytes()[..size]);
            }
            let code = match rest.as_bytes().get(size) {
                None => return Err(self.no_token(start)),
                Some(b'"') => {
                    self.at += 1;
                    None
                }
                Some(b'\\') => Some(self.escape(start)?),
                Some(byte) => return Err(self.wrong(&format!("Character with value 0x{byte:02x} must be escaped."))),
            };
            let Some(word) = &mut word else {
                if code.is_none() {
                    return Ok(());
                }
                continue;
            };
            let code = match (half.take(), code) {
                (None, None) => break,
                (None, Some(first @ 0xd800..=0xdbff)) => {
                    half = Some(first);
                    continue;
                }
                (Some(_), Some(0xd800..=0xdbff)) => {
                    return Err(self.wrong("Unicode high surrogate must not follow a high surrogate."));
                }
                (Some(first), Some(second @ 0xdc00..=0xdfff)) => 0x10000 + ((first - 0xd800) << 10) + second - 0xdc00,
                (None, Some(0)) => {
                    let error = self.wrong("\\u0000 cannot be converted to text.");
                    return Err(Error {
                        code: "22P05",
                        message: "unsupported Unicode escape sequence".to_string(),
                        ..error
                    });
                }
                (None, Some(code)) => code,
                (Some(_), _) => return Err(self.wrong(HALF)),
            };
            let letter = char::from_u32(code).ok_or_else(|| self.wrong(HALF))?;
            word.extend(letter.encode_utf8(&mut [0; 4]).as_bytes());
        }
        self.word = word;
        Ok(())
    }

    /// The number that an escape stands for, in a string that begins at `start`
    fn escape(&mut self, start: usize) -> Result<u32, Error> {
        let mut letters = self.text[self.at + 1..].chars();
        let mut next = |reader: &mut Self| match letters.next() {
            Some(letter) => {
                reader.at += letter.len_utf8();
                Ok(letter)
            }
            None => Err(reader.no_token(start)),
        };
        self.at += 1;
        let letter = match next(self)? {
            sign @ ('"' | '\\' | '/') => sign,
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let mut code = 0;
                for _ in 0..4 {
                    let digit = next(self)?.to_digit(16);
                    let wrong = || self.wrong("\"\\u\" must be followed by four hexadecimal digits.");
                    code = 16 * code + digit.ok_or_else(wrong)?;
                }
                return Ok(code);
            }
            other => return Err(self.wrong(&format!("Escape sequence \"\\{other}\" is invalid."))),
        };
        Ok(letter.into())
    }
}

fn too_deep() -> Error {
    let detail = format!("A JSON value can be {DEEPEST} levels deep in LemmaDB.");
    Error::new("54001", "stack depth limit exceeded").detail(detail)
}

/// Sees to it that a text is JSON.
pub fn check(text: &str) -> Result<(), Error> {
    let mut reader = Reader::new(text, false);
    while !reader.step()?.is_empty() {}
    Ok(())
}

// ---- As it is kept

/// Where something stands while a value is made: in its bytes, and among the places of its numbers
type At = (usize, usize);

/// A pair of an object: where its key, its value, and what follows it begin
type Pair = [At; 3];

/// A `jsonb` that is being made
#[derive(Default)]
struct Image {
    bytes: Vec<u8>,
    /// How many digits each number has behind the point, in two bytes
    places: Vec<u8>,
    /// How many digits all numbers have when they are printed. 1e100000 takes five bytes here.
    digits: usize,
    /// Where the objects begin and end whose pairs aren't in order yet, and how these have to stand
    moves: Vec<(At, At, Vec<Pair>)>,
}

impl Image {
    fn at(&self) -> At {
        (self.bytes.len(), self.places.len())
    }

    /// An array or an object with so many entries, which come next
    fn begin(&mut self, tag: u8, count: usize) {
        self.bytes.push(tag);
        self.bytes.extend((count as u32).to_be_bytes());
    }

    /// Adds the value that comes next. What is open stands in a list, since the stack of a thread has less room.
    fn read(&mut self, reader: &mut Reader) -> Result<(), Error> {
        // Where an array or an object begins, how many entries it has so far, and where the keys and values of an object
        // begin
        let mut open: Vec<(At, usize, Vec<At>)> = Vec::new();
        loop {
            let (at, token) = (self.at(), reader.step()?);
            match (token, open.last_mut()) {
                ("," | ":", _) => continue,
                ("]" | "}", Some((start, count, starts))) => {
                    let (start, starts) = (*start, mem::take(starts));
                    let count = if token == "}" { self.sort(start, &starts) } else { *count };
                    self.set_count(start.0, count);
                    open.pop();
                }
                (_, outer) => {
                    if let Some((start, count, starts)) = outer {
                        *count += 1;
                        starts.extend((self.bytes[start.0] == OBJECT).then_some(at));
                    }
                    if let "[" | "{" = token {
                        self.begin(if token == "{" { OBJECT } else { ARRAY }, 0);
                        open.push((at, 0, Vec::new()));
                    } else {
                        self.scalar(reader, token)?;
                    }
                }
            }
            self.check_size()?;
            if open.is_empty() {
                return Ok(());
            }
        }
    }

    /// Adds a string, a number, true, false or null.
    fn scalar(&mut self, reader: &Reader, token: &str) -> Result<(), Error> {
        match token.as_bytes().first() {
            Some(b'"') => self.string(reader.word.as_deref().unwrap_or_default()),
            Some(b'n') => self.bytes.push(NULL),
            Some(b't') => self.bytes.push(TRUE),
            Some(b'f') => self.bytes.push(FALSE),
            _ => {
                let number = numeric::parse(token).unwrap_or_else(|| Err(reader.wrong("")))?;
                self.add_number(number);
            }
        }
        Ok(())
    }

    fn add_number(&mut self, number: numeric::Numeric) {
        if let Value::Text(kept) = number.keep() {
            let (key, places) = kept.split_at(numeric::bare(&kept).len());
            self.bytes.push(NUMBER);
            self.bytes.extend(key);
            self.number(key, u16::from_be_bytes([places[0], places[1]]));
        }
    }

    fn pad(&mut self, count: usize) -> Result<(), Error> {
        let size = self.bytes.len() + count;
        if size > LARGEST {
            return Err(Error::new("54000", "a jsonb can't have more than 64 MiB in LemmaDB"));
        }
        self.bytes.resize(size, NULL);
        Ok(())
    }

    /// Adds a string, or a key.
    fn string(&mut self, text: &[u8]) {
        self.bytes.push(STRING);
        self.bytes.extend(text);
        self.bytes.push(0);
    }

    /// Counts the digits of a number that has been added.
    fn number(&mut self, key: &[u8], places: u16) {
        self.places.extend(places.to_be_bytes());
        self.digits += numeric::digits(key) + usize::from(places);
    }

    fn check_size(&self) -> Result<(), Error> {
        let error = || Error::new("54000", "a jsonb can't have more than 64 MiB in LemmaDB");
        if self.bytes.len().max(self.digits) > LARGEST { Err(error()) } else { Ok(()) }
    }

    /// How many keys an object has whose keys and values begin at these places. Of two equal keys the last one counts.
    fn sort(&mut self, start: At, starts: &[At]) -> usize {
        let end = self.at();
        let next = |place: usize| starts.get(place).copied().unwrap_or(end);
        let mut pairs: Vec<Pair> =
            (0..starts.len()).step_by(2).map(|at| [next(at), next(at + 1), next(at + 2)]).collect();
        // A shorter key comes before a longer one.
        let key = |[key, value, _]: &Pair| (value.0 - key.0, &self.bytes[key.0..value.0]);
        if pairs.is_sorted_by(|one, other| key(one) < key(other)) {
            return pairs.len();
        }
        pairs.sort_by(|one, other| key(one).cmp(&key(other)));
        pairs.dedup_by(|next, last| {
            let is_same = key(next) == key(last);
            if is_same {
                *last = *next;
            }
            is_same
        });
        let count = pairs.len();
        self.moves.push((start, end, pairs));
        count
    }

    /// Adds what another one has between two places, with the pairs of each object in it in their order.
    fn copy(&mut self, from: &Image, mut at: At, end: At) {
        let add = |image: &mut Image, at: At, end: At| {
            image.bytes.extend(&from.bytes[at.0..end.0]);
            image.places.extend(&from.places[at.1..end.1]);
        };
        loop {
            let next = from.moves.partition_point(|(start, ..)| *start < at);
            let Some((start, last, pairs)) = from.moves.get(next).filter(|(start, ..)| *start < end) else { break };
            add(self, at, *start);
            self.begin(OBJECT, pairs.len());
            for [key, _, end] in pairs {
                self.copy(from, *key, *end);
            }
            at = *last;
        }
        add(self, at, end);
    }

    /// Adds a value that is there already, inside of so many arrays and objects.
    fn add(&mut self, mut value: Kept, around: usize) -> Result<(), Error> {
        let start = self.bytes.len();
        self.bytes.extend(value.bytes);
        if self.bytes.get(start) == Some(&ALONE) {
            self.bytes[start] = ARRAY;
        }
        // How many values are still to come on each level
        let mut left = vec![1];
        while let Some(node) = value.step() {
            *left.last_mut().unwrap_or(&mut 0) -= 1;
            match node {
                Node::Number(key, places) => self.number(key, places as u16),
                Node::Array(count) => left.push(count as u64),
                Node::Object(count) => left.push(2 * count as u64),
                _ => {}
            }
            if left.len() + around > DEEPEST + 1 {
                return Err(too_deep());
            }
            while left.last() == Some(&0) {
                left.pop();
            }
        }
        self.check_size()
    }

    /// Adds what another value has up to some place, or from there on.
    fn run(&mut self, mut nodes: Kept) -> Result<(), Error> {
        self.bytes.extend(nodes.bytes);
        while let Some(node) = nodes.step() {
            if let Node::Number(key, places) = node {
                self.number(key, places as u16);
            }
        }
        self.check_size()
    }

    /// Says how many entries the array or the object has that begins at this place.
    fn set_count(&mut self, at: usize, count: usize) {
        self.bytes[at] = if self.bytes[at] == OBJECT { OBJECT } else { ARRAY };
        self.bytes[at + 1..][..4].copy_from_slice(&(count as u32).to_be_bytes());
    }

    /// The value that it is kept as
    fn keep(mut self) -> Value {
        if !self.moves.is_empty() {
            // An object is on the list behind those that stand in it, and has to come before them.
            self.moves.sort_unstable_by_key(|(start, ..)| *start);
            let mut sorted = Image::default();
            sorted.copy(&self, (0, 0), self.at());
            self = sorted;
        }
        Kept { bytes: &self.bytes, places: &self.places }.keep()
    }
}

/// Reads a `jsonb` from a text.
pub fn parse(text: &str) -> Result<Value, Error> {
    let mut reader = Reader::new(text, true);
    let mut image = Image::default();
    image.read(&mut reader)?;
    // This is the end, or an error.
    reader.step()?;
    Ok(image.keep())
}

/// Keep a path method's result directly, including its decimal places.
pub(super) fn numeric_value(number: numeric::Numeric) -> Value {
    let mut image = Image::default();
    image.add_number(number);
    image.keep()
}

/// A `jsonb` or a part of one, from which one value after the other is taken
#[derive(Clone, Copy)]
pub struct Kept<'a> {
    bytes: &'a [u8],
    places: &'a [u8],
}

/// 1.0 and 1.00 are equal.
impl PartialEq for Kept<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.bytes == other.bytes
    }
}

/// A value of a `jsonb`. Of an array and an object it only says how many entries come next.
#[derive(PartialEq)]
pub enum Node<'a> {
    Null,
    Bool(bool),
    String(&'a [u8]),
    /// What it is compared by, and how many digits it has behind the point
    Number(&'a [u8], i32),
    Array(usize),
    Object(usize),
}

impl Node<'_> {
    /// What `jsonb_typeof` calls it
    pub fn sort(&self) -> &'static str {
        match self {
            Node::Null => "null",
            Node::Bool(_) => "boolean",
            Node::String(_) => "string",
            Node::Number(..) => "number",
            Node::Array(_) => "array",
            Node::Object(_) => "object",
        }
    }
}

impl<'a> Kept<'a> {
    pub fn of(kept: &'a [u8]) -> Kept<'a> {
        let bytes = array::bare(kept);
        Kept { bytes, places: kept[bytes.len()..].split_last_chunk::<4>().map_or(&[], |(places, _)| places) }
    }

    pub(super) fn is_container(self) -> bool {
        matches!(self.bytes.first(), Some(&(ALONE | ARRAY | OBJECT)))
    }

    pub(super) fn bytes_len(self) -> usize {
        self.bytes.len() + self.places.len()
    }

    pub fn keep(self) -> Value {
        let places = if self.places.iter().all(|byte| *byte == 0) { &[] } else { self.places };
        let size = (places.len() as u32).to_be_bytes();
        let mut kept = [self.bytes, places, &size].concat();
        if self.bytes == [ARRAY, 0, 0, 0, 0] {
            kept[0] = ALONE;
        }
        Value::Text(kept)
    }

    /// What stands next. A caller of the library can bring bytes that are no `jsonb`, and there it can be nothing.
    pub fn step(&mut self) -> Option<Node<'a>> {
        let (tag, rest) = self.bytes.split_first()?;
        let (node, size) = match *tag {
            NULL => (Node::Null, 0),
            FALSE | TRUE => (Node::Bool(*tag == TRUE), 0),
            STRING => {
                let text = CStr::from_bytes_until_nul(rest).ok()?.to_bytes();
                (Node::String(text), text.len() + 1)
            }
            NUMBER => {
                let size = numeric::size(rest)?;
                let (places, rest_of_them) = self.places.split_first_chunk().unwrap_or((&[0; 2], &[]));
                self.places = rest_of_them;
                (Node::Number(&rest[..size], u16::from_be_bytes(*places).into()), size)
            }
            ALONE | ARRAY | OBJECT => {
                let count = u32::from_be_bytes(*rest.first_chunk()?) as usize;
                (if *tag == OBJECT { Node::Object(count) } else { Node::Array(count) }, 4)
            }
            _ => return None,
        };
        self.bytes = &rest[size..];
        Some(node)
    }

    /// The text that it is, if it is one
    pub fn string(mut self) -> Option<&'a [u8]> {
        if let Some(Node::String(text)) = self.step() { Some(text) } else { None }
    }

    /// The next value, with all that stands in it
    pub fn take(&mut self) -> Option<Kept<'a>> {
        self.take_checked(None).ok().flatten()
    }

    /// A path can step over a large nested value before it reaches the next sibling.
    pub(super) fn take_checked(&mut self, limits: Option<&Limits>) -> Result<Option<Kept<'a>>, Error> {
        let (start, mut left) = (*self, 1);
        let mut visited = 0;
        while left > 0 {
            if let Some(limits) = limits {
                checkpoint(&mut visited, limits)?;
            }
            let Some(node) = self.step() else { return Ok(None) };
            left += match node {
                Node::Array(count) => count as u64,
                Node::Object(count) => 2 * count as u64,
                _ => 0,
            };
            left -= 1;
        }
        let bytes = &start.bytes[..start.bytes.len() - self.bytes.len()];
        Ok(Some(Kept { bytes, places: &start.places[..start.places.len() - self.places.len()] }))
    }

    /// The entries of an array, or of an object with their keys. In an array the keys are empty.
    pub fn each(mut self) -> impl Iterator<Item = (&'a [u8], Kept<'a>)> {
        let is_object = self.bytes.first() == Some(&OBJECT);
        (0..self.enter()).map_while(move |_| {
            let mut key: &[u8] = &[];
            if is_object {
                let Some(Node::String(own)) = self.step() else { return None };
                key = own;
            }
            Some((key, self.take()?))
        })
    }

    pub fn is_array(self) -> bool {
        matches!(self.bytes.first(), Some(&(ALONE | ARRAY)))
    }

    /// Goes into an array or an object, and says how many entries it has.
    pub fn enter(&mut self) -> usize {
        match self.step() {
            Some(Node::Array(count) | Node::Object(count)) => count,
            _ => 0,
        }
    }

    /// In an object with so many pairs, goes on to the one with this key, and says whether it is there. If not, this
    /// stops where the pair would be.
    pub fn seek_key(&mut self, key: &[u8], count: usize) -> bool {
        for _ in 0..count {
            let pair = *self;
            let Some(Node::String(own)) = self.step() else { return false };
            let order = (own.len(), own).cmp(&(key.len(), key));
            if order.is_ge() {
                *self = pair;
                return order.is_eq();
            }
            self.take();
        }
        false
    }

    /// The same in an array with so many entries. A place before the first one or behind the last one isn't there.
    pub fn seek_place(&mut self, place: i64, count: usize) -> bool {
        let found = place_in(count, place);
        for _ in 0..found.unwrap_or(if place < 0 { 0 } else { count }) {
            self.take();
        }
        found.is_some()
    }

    /// The same value with something new, or nothing, between two places. These are named by what comes from there on, and
    /// so is the array or object around them. That is on this level, and it has so many entries then.
    pub fn splice(
        self,
        [from, to]: [Kept; 2],
        key: Option<&[u8]>,
        new: Option<Kept>,
        outer: Kept,
        level: usize,
        count: usize,
    ) -> Result<Value, Error> {
        let before = |rest: Kept| self.bytes.len() - rest.bytes.len();
        let mut image = Image::default();
        image.run(Kept { bytes: &self.bytes[..before(from)], ..self })?;
        image.set_count(before(outer), count);
        if let Some(key) = key {
            image.string(key);
        }
        if let Some(new) = new {
            image.add(new, level)?;
        }
        image.run(to)?;
        Ok(image.keep())
    }

    pub fn null() -> Self {
        Self { bytes: &[NULL], places: &[] }
    }

    /// Walk the existing path once. At the first absent key, build the missing suffix inside the new value.
    pub fn assigned(self, path: &[&[u8]], value: Kept) -> Result<Value, Error> {
        if path.len() > DEEPEST {
            return Err(too_deep());
        }
        let mut rest = self;
        for (depth, &step) in path.iter().enumerate() {
            let outer = rest;
            let (object, count, exists, gap) = match rest.step() {
                Some(Node::Object(n)) => (true, n, rest.seek_key(step, n), 0),
                Some(Node::Array(n)) => {
                    let i = place_of(step).ok_or_else(|| {
                        Error::new(
                            "22P02",
                            format!(
                                "path element at position {} is not an integer: \"{}\"",
                                depth + 1,
                                String::from_utf8_lossy(step)
                            ),
                        )
                    })?;
                    if i < -(n as i64) {
                        return Err(out_of_range(i, depth + 1));
                    }
                    (false, n, rest.seek_place(i, n), (i.max(0) as usize).saturating_sub(n))
                }
                _ => {
                    return Err(Error::new("22023", "cannot replace existing key")
                        .detail("The path assumes key is a composite object, but it is a scalar value."));
                }
            };
            if object && exists {
                rest.step();
            }
            if exists && depth + 1 < path.len() {
                continue;
            }
            let mut image = Image::default();
            let before = |it: Kept| self.bytes.len() - it.bytes.len();
            image.run(Kept { bytes: &self.bytes[..before(rest)], ..self })?;
            if exists {
                rest.take();
            } else {
                image.set_count(before(outer), count + gap + 1);
                if object {
                    image.string(step);
                } else {
                    image.pad(gap)?;
                }
            }
            for key in &path[depth + 1..] {
                if let Some(n) = place_of(key) {
                    // In a new subtree a negative index creates a single entry without padding.
                    let n = n.max(0);
                    image.begin(ARRAY, n as usize + 1);
                    image.pad(n as usize)?;
                } else {
                    image.begin(OBJECT, 1);
                    image.string(key);
                }
            }
            image.add(value, path.len())?;
            image.run(rest)?;
            return Ok(image.keep());
        }
        Ok(self.keep())
    }

    /// The text that PostgreSQL shows, or the one of `jsonb_pretty`, which has a line for each entry. With all its blanks
    /// that one can get too large, and then this stops.
    pub fn print(self, has_lines: bool) -> String {
        self.print_checked(has_lines, None).expect("printing without a deadline")
    }

    pub fn print_checked(mut self, has_lines: bool, limits: Option<&Limits>) -> Result<String, Error> {
        let mut visited = 0;
        let mut out = String::new();
        let line = |out: &mut String, depth: usize| {
            if has_lines {
                out.push('\n');
                out.extend(iter::repeat_n("    ", depth));
            }
        };
        // The arrays and objects that are open: how many keys and values each still has, and the sign at its end
        let mut open: Vec<(usize, char)> = Vec::new();
        while let Some(node) = self.step().filter(|_| !has_lines || out.len() <= LARGEST) {
            if let Some(limits) = limits {
                checkpoint(&mut visited, limits)?;
            }
            let before = open.len();
            match node {
                Node::Null => out += "null",
                Node::Bool(is) => out += if is { "true" } else { "false" },
                Node::String(text) => quote(&String::from_utf8_lossy(text), &mut out),
                Node::Number(key, places) => out += &numeric::read(key, Some(places)).to_string(),
                Node::Array(count) => {
                    out.push('[');
                    open.push((count, ']'));
                }
                Node::Object(count) => {
                    out.push('{');
                    open.push((2 * count, '}'));
                }
            }
            while let Some((0, end)) = open.last().copied() {
                open.pop();
                line(&mut out, open.len());
                out.push(end);
            }
            let depth = open.len();
            let Some((left, end)) = open.last_mut() else { break };
            if *end == '}' && *left % 2 == 1 {
                out += ": ";
            } else {
                // Before the first one there is no comma.
                out += if depth > before {
                    ""
                } else if has_lines {
                    ","
                } else {
                    ", "
                };
                line(&mut out, depth);
            }
            *left -= 1;
        }
        Ok(out)
    }
}

/// An array of these entries, or an object of these pairs, whose keys have to be in their order
pub fn made<'a>(is_object: bool, entries: impl Iterator<Item = (&'a [u8], Kept<'a>)>) -> Result<Value, Error> {
    let (mut image, mut count) = (Image::default(), 0);
    image.begin(if is_object { OBJECT } else { ARRAY }, 0);
    for (key, value) in entries {
        if is_object {
            image.string(key);
        }
        image.add(value, 1)?;
        count += 1;
    }
    image.set_count(0, count);
    Ok(image.keep())
}

// ---- What both types have

/// A value of either type, or a part of one
#[derive(Clone, Copy, PartialEq)]
pub enum Part<'a> {
    /// Of a `json`, as it stands in its text
    Text(&'a str),
    Kept(Kept<'a>),
}

/// What stands in an array or an object. In an array the keys are empty.
pub type Entries<'a> = Vec<(Cow<'a, [u8]>, Part<'a>)>;

impl<'a> Part<'a> {
    /// A whole value of this type
    pub fn of(kind: Type, kept: &'a [u8]) -> Result<Part<'a>, Error> {
        Ok(if kind == Type::Json {
            Part::Text(check_text(kept)?.trim_matches(BLANKS))
        } else {
            Part::Kept(Kept::of(kept))
        })
    }

    /// What `jsonb_typeof` calls it
    pub fn sort(self) -> &'static str {
        match self {
            Part::Kept(mut it) => it.step().map_or("null", |node| node.sort()),
            Part::Text(text) => match text.as_bytes().first() {
                Some(b'{') => "object",
                Some(b'[') => "array",
                Some(b'"') => "string",
                Some(b't' | b'f') => "boolean",
                Some(b'n') | None => "null",
                _ => "number",
            },
        }
    }

    /// The value as the type has it
    pub fn keep(self) -> Value {
        match self {
            Part::Text(text) => Value::Text(text.into()),
            Part::Kept(it) => it.keep(),
        }
    }

    /// The text that `->>` gives. For a null it is a NULL.
    pub fn text(self) -> Result<Value, Error> {
        Ok(match (self, self.sort()) {
            (_, "null") => Value::Null,
            (Part::Kept(it), "string") => Value::Text(it.string().unwrap_or_default().into()),
            (Part::Kept(it), _) => Value::Text(it.print(false).into()),
            (Part::Text(text), "string") => {
                let mut reader = Reader::new(text, true);
                reader.step()?;
                Value::Text(reader.word.unwrap_or_default())
            }
            (Part::Text(text), _) => Value::Text(text.into()),
        })
    }

    /// Its entries, if an array has room for so many. PostgreSQL only looks at the escapes of a `json` where it needs a text
    /// of it.
    pub fn entries(self, has_words: bool) -> Result<Entries<'a>, Error> {
        let has_room = |count: usize| array::room(&[(count as i32, 1)]);
        let text = match self {
            Part::Kept(mut it) => {
                let entries = it.each().map(|(key, value)| (key.into(), Part::Kept(value)));
                return has_room(it.enter()).map(|_| entries.collect());
            }
            Part::Text(text) => text,
        };
        let (mut entries, mut reader) = (Vec::new(), Reader::new(text, has_words));
        let (mut key, mut start) = (Vec::new(), 0);
        loop {
            let (is_outer, before) = (reader.open.len() == 1, reader.place);
            let token = reader.step()?;
            if is_outer && matches!(before, Place::Value | Place::First) {
                start = reader.at - token.len();
            }
            match reader.place {
                Place::End if token.is_empty() => return Ok(entries),
                Place::Colon if is_outer => key = reader.word.clone().unwrap_or_default(),
                // Here a value has just ended.
                Place::Entry | Place::Pair if reader.open.len() == 1 => {
                    entries.push((mem::take(&mut key).into(), Part::Text(&text[start..reader.at])));
                    has_room(entries.len())?;
                }
                _ => {}
            }
        }
    }

    /// The text that it is, if it is one in a `jsonb`
    pub fn string(self) -> Option<&'a [u8]> {
        if let Part::Kept(it) = self { it.string() } else { None }
    }
}

// Checking only between path steps leaves a whole array scan or a cast uninterruptible.
fn checkpoint(visited: &mut usize, limits: &Limits) -> Result<(), Error> {
    *visited += 1;
    if *visited == 1024 {
        *visited = 0;
        limits.check()?;
    }
    Ok(())
}

/// How many entries the array has with which a text begins
pub fn count(text: &str, limits: &Limits) -> Result<usize, Error> {
    let mut visited = 0;
    let (mut reader, mut count) = (Reader::new(text, false), 0);
    reader.step()?;
    while !reader.open.is_empty() {
        checkpoint(&mut visited, limits)?;
        reader.step()?;
        // Behind an entry, and not inside of one
        count += usize::from(reader.open.len() == 1 && matches!(reader.place, Place::Entry));
    }
    Ok(count)
}

/// For json, PostgreSQL resolves a negative index once at the first array long enough at that depth.
/// This includes arrays outside the selected path. A jsonb lookup instead follows the path directly.
fn resolve(step: &Value, text: &str, limits: &Limits) -> Result<Option<i64>, Error> {
    let place = match step {
        Value::Int(place) => Some(*place),
        Value::Text(text) => place_of(text),
        _ => None,
    };
    match place {
        Some(place) if place < 0 => {
            limits.check()?;
            Ok(place_in(count(text, limits)?, place).map(|index| index as i64))
        }
        _ => Ok(place.or(Some(-1))),
    }
}

/// The part of a `json` to which a path leads. PostgreSQL reads all of the text for that, with each escape. If a key is
/// there twice, the last part counts to which the whole path leads.
pub fn find<'a>(text: &'a str, path: &[Value], limits: &Limits) -> Result<Option<&'a str>, Error> {
    let (mut reader, mut found) = (Reader::new(text, true), None);
    // Of each array on the path that is open: how many entries come before the one where the path goes on. An object
    // has a number here too.
    let mut ahead: Vec<i64> = Vec::new();
    let mut indexes = Vec::new();
    // Whether the path goes on behind the last key, and where the part begins that is being read
    let (mut is_key, mut start) = (false, None);
    let mut visited = 0;
    loop {
        checkpoint(&mut visited, limits)?;
        let (place, depth) = (reader.place, reader.open.len());
        let token = reader.step()?;
        if token.is_empty() {
            return Ok(found);
        }
        let at = reader.at - token.len();
        if token == "[" && depth < path.len() {
            if depth >= indexes.len() {
                indexes.resize(depth + 1, None);
            }
            if indexes[depth].is_none() {
                indexes[depth] = resolve(&path[depth], &text[at..], limits)?;
            }
        }
        if depth == ahead.len() && matches!(place, Place::Value | Place::First) && token != "]" {
            // A value begins, and all that is around it is on the path.
            let is_next = match ahead.last_mut() {
                Some(left) if reader.open[depth - 1] == b'[' => mem::replace(left, *left - 1) == 0,
                Some(_) => is_key,
                None => true,
            };
            match (path.get(depth), token) {
                _ if !is_next => {}
                (None, _) => start = Some(at),
                (Some(_), "[") => {
                    limits.check()?;
                    ahead.push(indexes[depth].unwrap_or(-1));
                }
                (Some(_), "{") => ahead.push(0),
                _ => {}
            }
        }
        let depth = reader.open.len();
        match (reader.place, &reader.word) {
            (Place::Colon, Some(word)) if depth == ahead.len() => {
                is_key = matches!(&path[depth - 1], Value::Text(key) if key == word);
            }
            // A value has just ended.
            (Place::Entry | Place::Pair | Place::End, _) if depth <= path.len() => {
                ahead.truncate(depth);
                found = start.take().map(|start| &text[start..reader.at]).or(found);
            }
            _ => {}
        }
    }
}

/// The place in an array that a text names
pub fn place_of(text: &[u8]) -> Option<i64> {
    let number: i32 = str::from_utf8(text).ok()?.trim_start_matches(BLANKS).parse().ok()?;
    Some(number.into())
}

/// The place in an array with so many entries. The first one is at 0, and the last one at -1.
pub fn place_in(count: usize, place: i64) -> Option<usize> {
    let place = if place < 0 { count as i64 + place } else { place };
    usize::try_from(place).ok().filter(|place| *place < count)
}

/// Writes a text as JSON does.
pub fn quote(text: &str, out: &mut String) {
    out.push('"');
    for letter in text.chars() {
        match letter {
            '"' | '\\' => out.extend(['\\', letter]),
            '\x08' => *out += "\\b",
            '\x0c' => *out += "\\f",
            '\n' => *out += "\\n",
            '\r' => *out += "\\r",
            '\t' => *out += "\\t",
            '\0'..' ' => *out += &format!("\\u{:04x}", letter as u32),
            _ => out.push(letter),
        }
    }
    out.push('"');
}

/// A JSON text without blanks, and without each pair whose value is null. With the flag the nulls in arrays go too.
pub fn without_nulls(text: &str, also_in_arrays: bool) -> Result<String, Error> {
    let (mut reader, mut out) = (Reader::new(text, true), String::new());
    // Where the last key begins, with the comma before it
    let mut start = 0;
    loop {
        let token = reader.step()?;
        let is_in = |bracket: u8| reader.open.last() == Some(&bracket);
        match token {
            "" => return Ok(out),
            "," => continue,
            "null" if is_in(b'[') && also_in_arrays => continue,
            "null" if is_in(b'{') => {
                out.truncate(start);
                continue;
            }
            ":" | "}" | "]" => {
                out += token;
                continue;
            }
            _ => {}
        }
        if let Place::Colon = reader.place {
            start = out.len();
        }
        out += if out.is_empty() || out.ends_with(['{', '[', ':']) { "" } else { "," };
        match &reader.word {
            Some(word) if token.starts_with('"') => quote(&String::from_utf8_lossy(word), &mut out),
            _ => out += token,
        }
    }
}

/// A value of any type as JSON has it
pub(crate) fn write(kind: Type, value: &Value, style: Style) -> String {
    if let (Type::Array(_), Value::Text(_)) = (kind, value) {
        return Array::of(value).nested(["[", "]"], |entry| write(kind.each(), entry, style));
    }
    let Some(text) = kind.print_in(value, style) else { return "null".to_string() };
    let is_plain = |text: &str| text.trim_start_matches('-').starts_with(|first: char| first.is_ascii_digit());
    let mut quoted = String::with_capacity(text.len() + 2);
    match kind {
        Type::Bool => return if text == "t" { "true" } else { "false" }.to_string(),
        Type::Json | Type::Jsonb => return text,
        // NaN and Infinity are strings.
        _ if kind.is_number() && is_plain(&text) => return text,
        Type::Timestamp(_) | Type::Timestamptz(_) => quote(&with_letter(text), &mut quoted),
        _ => quote(&text, &mut quoted),
    }
    quoted
}

/// A time as JSON has it, with a `T` between the day and the hour, and with the minutes of its zone
fn with_letter(text: String) -> String {
    let Some((day, time)) = text.split_once(' ') else { return text };
    let (time, era) = time.split_at(time.find(' ').unwrap_or(time.len()));
    let is_short = time.len() > 3 && time[time.len() - 3..].starts_with(['+', '-']);
    format!("{day}T{time}{}{era}", if is_short { ":00" } else { "" })
}

fn out_of_range(n: i64, level: usize) -> Error {
    Error::new("22023", format!("path element at position {level} is out of range: {n}"))
}
