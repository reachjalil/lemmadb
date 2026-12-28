//! Functions that write a value in another way: `format`, `quote_literal`, `encode`, `translate` and the like.

use super::eval::{check_size, padding};
use super::print::quoted_name;
use super::types::{check_text, from_hex, hex, unescape};
use crate::{Error, Value};
use std::borrow::Cow;
use std::collections::HashMap;

fn wrong(message: impl Into<String>) -> Error {
    Error::new("22023", message)
}

/// `format`: the text with a value for each `%s`, `%I` and `%L`. Between those two characters can stand which value it
/// is, as in `%2$s`, and how wide it gets, with a `-` if the blanks come behind it.
pub fn formatted(format: &str, values: &[Value]) -> Result<String, Error> {
    let (mut all, mut rest, mut next) = (String::new(), format, 0);
    while let Some((before, behind)) = rest.split_once('%') {
        all += before;
        if let Some(behind) = behind.strip_prefix('%') {
            all.push('%');
            rest = behind;
            continue;
        }
        let ((mut width, mut behind), mut is_left) = (number(behind)?, false);
        if let (Some(place), Some(others)) = (width, behind.strip_prefix('$')) {
            let zero = || wrong("format specifies argument 0, but arguments are numbered from 1");
            next = place.checked_sub(1).ok_or_else(zero)?;
            (width, behind) = (None, others);
        }
        if width.is_none() {
            is_left = behind.starts_with('-');
            (width, behind) = number(behind.trim_start_matches('-'))?;
            if behind.starts_with('*') && width.is_none() {
                return Err(Error::unsupported("a width from an argument, as in \"%*s\","));
            }
        }
        let mut letters = behind.chars();
        let text = written(letters.next(), values.get(next))?;
        let blanks = padding(" ", width.unwrap_or(0).saturating_sub(text.chars().count()))?;
        check_size(all.len() + blanks.len() + text.len())?;
        all.extend(if is_left { [&text[..], &blanks] } else { [&blanks[..], &text] });
        (rest, next) = (letters.as_str(), next + 1);
    }
    Ok(all + rest)
}

/// The number at the start of a text, and what comes behind it
fn number(text: &str) -> Result<(Option<usize>, &str), Error> {
    let rest = text.trim_start_matches(|next: char| next.is_ascii_digit());
    let digits = &text[..text.len() - rest.len()];
    match digits.parse::<i32>() {
        _ if digits.is_empty() => Ok((None, rest)),
        Ok(number) => Ok((Some(number as usize), rest)),
        Err(_) => Err(Error::new("22003", "number is out of range")),
    }
}

/// A value as the letter of `format` wants it: as it is, as a name, or as a literal
fn written(letter: Option<char>, value: Option<&Value>) -> Result<Cow<'_, str>, Error> {
    let hint = "For a single \"%\" use \"%%\".";
    let text = if let Some(Value::Text(text)) = value { Some(check_text(text)?) } else { None };
    Ok(match (letter, text) {
        (None, _) => return Err(wrong("unterminated format() type specifier").hint(hint)),
        (Some(letter), _) if !"sIL".contains(letter) => {
            return Err(wrong(format!("unrecognized format() type specifier \"{letter}\"")).hint(hint));
        }
        _ if value.is_none() => return Err(wrong("too few arguments for format()")),
        (Some('I'), Some(name)) => quoted_name(name).into(),
        (Some('I'), None) => return Err(Error::new("22004", "null values cannot be formatted as an SQL identifier")),
        (Some('L'), text) => text.map_or("NULL".into(), |text| quoted_text(text).into()),
        (_, text) => text.unwrap_or_default().into(),
    })
}

/// A literal for this text. With a `\` in it, it starts with an E, and so means the same whatever the settings are.
pub fn quoted_text(text: &str) -> String {
    let start = if text.contains('\\') { "E" } else { "" };
    format!("{start}'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

/// Each character that is in `old` becomes the one at the same place in `new`, or goes away if there is none.
pub fn translate(text: &str, old: &str, new: &str) -> Result<String, Error> {
    let (mut news, mut rest, mut all) = (HashMap::new(), new.chars(), String::new());
    for letter in old.chars() {
        // For a character that is there twice the first place counts.
        news.entry(letter).or_insert(rest.next());
    }
    for letter in text.chars() {
        all.extend(news.get(&letter).copied().unwrap_or(Some(letter)));
        check_size(all.len())?;
    }
    Ok(all)
}

/// The pattern as LIKE reads it, with `\` for its own escape character. There is none if `sign` is empty.
pub fn like_escape(pattern: &str, sign: &str) -> Result<String, Error> {
    if sign.chars().count() > 1 {
        let hint = "Escape string must be empty or one character.";
        return Err(Error::new("22025", "invalid escape string").hint(hint));
    }
    let (mut all, mut letters) = (String::new(), pattern.chars());
    while let Some(letter) = letters.next() {
        // What comes behind the sign stands for itself, and so does any `\`.
        let is_sign = sign.starts_with(letter);
        all.extend((is_sign || letter == '\\').then_some('\\'));
        all.extend(if is_sign { letters.next() } else { Some(letter) });
    }
    Ok(all)
}

/// A regular expression as a pattern for LIKE, if it only has characters that stand for themselves, `.` and `.*`,
/// perhaps between `^(` and `)$`. With those psql and many other programs ask the catalog for names.
pub fn simple_pattern(regex: &str) -> Result<String, Error> {
    let refused = || Error::unsupported(format!("the regular expression \"{regex}\""));
    let (start, rest) = regex.strip_prefix('^').map_or(("%", regex), |rest| ("", rest));
    let (end, rest) = rest.strip_suffix('$').map_or(("%", rest), |rest| ("", rest));
    let rest = rest.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')).unwrap_or(rest);
    let (mut pattern, mut letters) = (start.to_string(), rest.chars().peekable());
    while let Some(letter) = letters.next() {
        let own = match letter {
            '.' if letters.next_if_eq(&'*').is_some() => '%',
            '.' => '_',
            '\\' => letters.next().filter(char::is_ascii_punctuation).ok_or_else(refused)?,
            '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '*' | '+' | '?' | '|' => return Err(refused()),
            _ => letter,
        };
        // What stands for itself is marked, so that LIKE takes it so.
        pattern.extend((letter != '.' && matches!(own, '%' | '_' | '\\')).then_some('\\'));
        pattern.push(own);
    }
    Ok(pattern + end)
}

/// What a `bytea` has at a place, or the `bytea` with something new there: a byte, or a bit if `bits` is 1
pub fn at_place(bytes: &[u8], bits: usize, place: i64, new: &[Value]) -> Result<Value, Error> {
    let last = (bytes.len() * 8 / bits) as i64 - 1;
    if !(0..=last).contains(&place) {
        return Err(Error::new("2202E", format!("index {place} out of valid range, 0..{last}")));
    }
    let (at, shift, most) = (place as usize * bits / 8, place as usize * bits % 8, (1 << bits) - 1);
    let [Value::Int(new)] = new else { return Ok(Value::Int(i64::from(bytes[at]) >> shift & most)) };
    if bits == 1 && !(0..=1).contains(new) {
        return Err(wrong("new bit must be 0 or 1"));
    }
    let mut bytes = bytes.to_vec();
    bytes[at] = (i64::from(bytes[at]) & !(most << shift) | (new & most) << shift) as u8;
    Ok(Value::Text(bytes))
}

type Encoding = (&'static str, fn(&[u8]) -> Result<String, Error>, fn(&str) -> Result<Vec<u8>, Error>);

/// The texts that bytes can become: a name, what `encode` does, and what `decode` does
const ENCODINGS: [Encoding; 3] = [
    ("hex", |bytes| Ok(hex(bytes)), from_hex),
    ("base64", |bytes| Ok(base64(bytes)), from_base64),
    ("escape", escape, unescape),
];

pub fn encoding(name: &str) -> Result<&'static Encoding, Error> {
    let found = ENCODINGS.iter().find(|encoding| encoding.0.eq_ignore_ascii_case(name));
    found.ok_or_else(|| {
        wrong(format!("unrecognized encoding: \"{name}\""))
            .hint(r#"Valid encodings are "base32hex", "base64", "base64url", "escape", and "hex"."#)
    })
}

/// Zero and what isn't ASCII become `\ooo`, and `\` becomes two of them.
fn escape(bytes: &[u8]) -> Result<String, Error> {
    let digit = |bits: u8| char::from(b'0' + (bits & 7));
    let mut text = String::new();
    for byte in bytes {
        match byte {
            0 | 0x80.. => text.extend(['\\', digit(byte >> 6), digit(byte >> 3), digit(*byte)]),
            b'\\' => text += "\\\\",
            _ => text.push(char::from(*byte)),
        }
        check_size(text.len())?;
    }
    Ok(text)
}

const DIGITS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64(bytes: &[u8]) -> String {
    let mut text = String::new();
    for line in bytes.chunks(57) {
        for three in line.chunks(3) {
            let bits = (0..3).fold(0, |bits, at| bits << 8 | usize::from(*three.get(at).unwrap_or(&0)));
            for at in 0..4 {
                text += if at > three.len() { "=" } else { &DIGITS[bits >> (18 - 6 * at) & 63..][..1] };
            }
        }
        // A line has 76 digits, as in a mail, and even the last one ends with this if it is full.
        if line.len() == 57 {
            text.push('\n');
        }
    }
    text
}

pub(crate) fn from_base64(text: &str) -> Result<Vec<u8>, Error> {
    let (mut bytes, mut bits, mut place, mut count) = (Vec::new(), 0, 0, 3);
    for sign in text.chars().filter(|sign| !matches!(sign, ' ' | '\n' | '\t' | '\r')) {
        let digit = match DIGITS.find(sign) {
            Some(digit) => digit as u32,
            None if sign == '=' && count < 3 => 0,
            // The first one says how many bytes four digits give. PostgreSQL keeps to that for all behind them too.
            None if sign == '=' && place > 1 => {
                count = place - 1;
                0
            }
            None if sign == '=' => return Err(wrong("unexpected \"=\" while decoding base64 sequence")),
            None => return Err(wrong(format!("invalid symbol \"{sign}\" found while decoding base64 sequence"))),
        };
        (bits, place) = (bits << 6 | digit, place + 1);
        if place == 4 {
            bytes.extend(&bits.to_be_bytes()[1..=count]);
            (bits, place) = (0, 0);
        }
    }
    let hint = "Input data is missing padding, is truncated, or is otherwise corrupted.";
    if place == 0 { Ok(bytes) } else { Err(wrong("invalid base64 end sequence").hint(hint)) }
}
