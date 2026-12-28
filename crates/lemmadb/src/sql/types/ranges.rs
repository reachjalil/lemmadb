//! A range is a pair of cuts. At the same value, the cut before it sorts before the cut after it.
//! A missing cut extends to infinity. An empty range has neither cut and sorts first.
use super::{NUMERIC, Style, Type};
use crate::{Error, Value};
use lemmadb_core::lemma_row::copy_value;
use std::cmp::Ordering::{self, Equal, Greater, Less};

impl Type {
    pub fn bound(self) -> Option<Type> {
        match self {
            Type::Int4Range | Type::Int4MultiRange => Some(Type::Int4),
            Type::Int8Range => Some(Type::Int8),
            Type::DateRange => Some(Type::Date),
            Type::NumRange => Some(NUMERIC),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Make,
    Lower,
    Upper,
    LowerInc,
    UpperInc,
    LowerInf,
    UpperInf,
    Empty,
    Contains,
    Member,
    Adjacent,
    Overlaps,
    Intersection,
    Union,
    Difference,
}

struct Cut {
    value: Value,
    after: bool,
}
struct Span {
    low: Cut,
    high: Cut,
}

impl Cut {
    fn new(kind: Type, value: Value, after: bool) -> Result<Self, Error> {
        // Integers and dates have a successor. Only their inclusive lower and exclusive upper bounds survive.
        if after
            && let Value::Int(n) = value
            && !kind.is_infinite(n)
        {
            let next = n.checked_add(1).ok_or_else(|| kind.out_of_range())?;
            if !kind.range().contains(&next) {
                return Err(kind.out_of_range());
            }
            return Ok(Self { value: Value::Int(next), after: false });
        }
        Ok(Self { value, after })
    }

    fn open(&self) -> bool {
        matches!(self.value, Value::Null)
    }

    fn cmp(&self, other: &Self, low: bool, other_low: bool, kind: Type) -> Ordering {
        match (self.open(), other.open()) {
            (true, true) => other_low.cmp(&low),
            (true, false) => {
                if low {
                    Less
                } else {
                    Greater
                }
            }
            (false, true) => {
                if other_low {
                    Greater
                } else {
                    Less
                }
            }
            _ => kind.compare(&self.value, &other.value).cmp(&1).then_with(|| self.after.cmp(&other.after)),
        }
    }

    fn key(&self, key: &mut Vec<u8>, low: bool) {
        if self.open() {
            key.push(if low { 0 } else { 2 });
            return;
        }
        key.push(1);
        match &self.value {
            Value::Int(n) => key.extend((n ^ i64::MIN).to_be_bytes()),
            Value::Text(bytes) => key.extend(super::numeric::bare(bytes)),
            _ => unreachable!(),
        }
        key.push(u8::from(self.after));
    }
}

impl Span {
    fn new(kind: Type, lo: Value, hi: Value, left: bool, right: bool) -> Result<Option<Self>, Error> {
        if !matches!(lo, Value::Null) && !matches!(hi, Value::Null) {
            match kind.compare(&lo, &hi) {
                2 => {
                    return Err(Error::new(
                        "22000",
                        "range lower bound must be less than or equal to range upper bound",
                    ));
                }
                1 if !(left && right) => return Ok(None),
                _ => {}
            }
        }
        let low = Cut::new(kind, lo, !left)?;
        let high = Cut::new(kind, hi, right)?;
        Ok((low.cmp(&high, true, false, kind) == Less).then_some(Self { low, high }))
    }

    fn binary(&self, kind: Type, bytes: &mut Vec<u8>) {
        let left = if self.low.open() {
            8
        } else if self.low.after {
            0
        } else {
            2
        };
        let right = if self.high.open() {
            16
        } else if self.high.after {
            4
        } else {
            0
        };
        bytes.push(left | right);
        for edge in [&self.low, &self.high] {
            if let Some(data) = kind.send(&edge.value) {
                block(bytes, &data);
            }
        }
    }
}

fn block(bytes: &mut Vec<u8>, data: &[u8]) {
    bytes.extend((data.len() as u32).to_be_bytes());
    bytes.extend(data);
}

fn merge(mut spans: Vec<Span>, kind: Type) -> Vec<Span> {
    spans.sort_by(|a, b| a.low.cmp(&b.low, true, true, kind));
    let mut out: Vec<Span> = Vec::new();
    for item in spans {
        if let Some(prev) = out.last_mut()
            && prev.high.cmp(&item.low, false, true, kind) != Less
        {
            if prev.high.cmp(&item.high, false, false, kind) == Less {
                prev.high = item.high;
            }
        } else {
            out.push(item);
        }
    }
    out
}

// The ordered key ends before the wire image. Numeric scale only lives in the latter.
fn keep(own: Type, spans: Vec<Span>) -> Value {
    let kind = own.bound().expect("range");
    let multi = own == Type::Int4MultiRange;
    let spans = if multi { merge(spans, kind) } else { spans };
    let mut key = vec![];
    let mut wire = vec![];
    if multi {
        wire.extend((spans.len() as u32).to_be_bytes());
    } else if spans.is_empty() {
        wire.push(1);
    }
    for span in spans {
        key.push(1);
        span.low.key(&mut key, true);
        span.high.key(&mut key, false);
        if multi {
            let mut part = Vec::new();
            span.binary(kind, &mut part);
            block(&mut wire, &part);
        } else {
            span.binary(kind, &mut wire);
        }
    }
    key.push(0);
    key.extend(&wire);
    key.extend((wire.len() as u32).to_be_bytes());
    Value::Text(key)
}

pub fn send(bytes: &[u8]) -> Option<&[u8]> {
    let (all, n) = bytes.split_last_chunk()?;
    all.get(all.len().checked_sub(u32::from_be_bytes(*n) as usize)?..)
}

fn bad() -> Error {
    Error::new("22P03", "incorrect binary data format")
}

fn size(rest: &mut &[u8]) -> Result<usize, Error> {
    let (n, tail) = rest.split_first_chunk().ok_or_else(bad)?;
    *rest = tail;
    Ok(u32::from_be_bytes(*n) as usize)
}

fn part<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let n = size(rest)?;
    rest.split_off(..n).ok_or_else(bad)
}

fn read(kind: Type, mut bytes: &[u8]) -> Result<Option<Span>, Error> {
    let flags = *bytes.split_off_first().ok_or_else(bad)?;
    if flags == 1 && bytes.is_empty() {
        return Ok(None);
    }
    if flags & !30 != 0 {
        return Err(bad());
    }
    let mut edge = |mask| if flags & mask != 0 { Ok(Value::Null) } else { kind.receive(part(&mut bytes)?) };
    let (lo, hi) = (edge(8u8)?, edge(16u8)?);
    if !bytes.is_empty() {
        return Err(bad());
    }
    Span::new(kind, lo, hi, flags & 2 != 0, flags & 4 != 0)
}

fn unpack(own: Type, mut bytes: &[u8]) -> Result<Vec<Span>, Error> {
    let kind = own.bound().expect("range");
    let mut spans = vec![];
    if own == Type::Int4MultiRange {
        let count = size(&mut bytes)?;
        for _ in 0..count {
            spans.extend(read(kind, part(&mut bytes)?)?);
        }
        if !bytes.is_empty() {
            return Err(bad());
        }
    } else {
        spans.extend(read(kind, bytes)?);
    }
    Ok(spans)
}

pub fn receive(own: Type, bytes: &[u8]) -> Result<Value, Error> {
    Ok(keep(own, unpack(own, bytes)?))
}

pub fn print(own: Type, bytes: &[u8], style: Style) -> Option<String> {
    let kind = own.bound()?;
    let mut parts = vec![];
    for span in unpack(own, send(bytes)?).ok()? {
        let left = if span.low.open() || span.low.after { '(' } else { '[' };
        let right = if !span.high.open() && span.high.after { ']' } else { ')' };
        let show = |cut: Cut| {
            let text = kind.print_in(&cut.value, style).unwrap_or_default();
            if text.contains(char::is_whitespace) { format!("\"{text}\"") } else { text }
        };
        parts.push(format!("{left}{},{}{right}", show(span.low), show(span.high)));
    }
    if own == Type::Int4MultiRange {
        Some(format!("{{{}}}", parts.join(",")))
    } else {
        Some(parts.pop().unwrap_or_else(|| "empty".into()))
    }
}

fn malformed(text: &str, why: &str) -> Error {
    Error::new("22P02", format!("malformed range literal: \"{text}\"")).detail(why)
}

fn edge(
    kind: Type,
    style: Style,
    text: &str,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Result<Value, Error> {
    let mut quoted = false;
    let mut data = String::new();
    let mut present = false;
    while let Some(&ch) = chars.peek() {
        if !quoted && matches!(ch, ',' | ']' | ')') {
            break;
        }
        chars.next();
        present = true;
        match ch {
            '\\' => data.push(chars.next().ok_or_else(|| malformed(text, "Unexpected end of input."))?),
            '"' if quoted && chars.next_if_eq(&'"').is_some() => data.push('"'),
            '"' => quoted = !quoted,
            _ => data.push(ch),
        }
    }
    if quoted {
        return Err(malformed(text, "Unexpected end of input."));
    }
    if present { kind.parse_in(&data, style) } else { Ok(Value::Null) }
}

fn one(kind: Type, text: &str, style: Style) -> Result<Option<Span>, Error> {
    let raw = text.trim();
    if raw.eq_ignore_ascii_case("empty") {
        return Ok(None);
    }
    let mut chars = raw.chars().peekable();
    let left = match chars.next() {
        Some('[') => true,
        Some('(') => false,
        _ => return Err(malformed(text, "Missing left parenthesis or bracket.")),
    };
    let lo = edge(kind, style, text, &mut chars)?;
    match chars.next() {
        Some(',') => {}
        None => return Err(malformed(text, "Unexpected end of input.")),
        _ => return Err(malformed(text, "Missing comma after lower bound.")),
    }
    let hi = edge(kind, style, text, &mut chars)?;
    let right = match chars.next() {
        Some(']') => true,
        Some(')') => false,
        None => return Err(malformed(text, "Unexpected end of input.")),
        _ => return Err(malformed(text, "Too many commas.")),
    };
    if chars.next().is_some() {
        return Err(malformed(text, "Junk after right parenthesis or bracket."));
    }
    Span::new(kind, lo, hi, left, right)
}

pub fn parse(own: Type, text: &str, style: Style) -> Result<Value, Error> {
    let kind = own.bound().expect("range");
    let mut parts = vec![];
    if own == Type::Int4MultiRange {
        let invalid = || Error::new("22P02", format!("malformed multirange literal: \"{text}\""));
        let mut rest = text.trim().strip_prefix('{').and_then(|s| s.strip_suffix('}')).ok_or_else(invalid)?.trim();
        while !rest.is_empty() {
            let end = if rest.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("empty")) {
                5
            } else {
                rest.find([']', ')']).ok_or_else(invalid)? + 1
            };
            parts.extend(one(kind, &rest[..end], style)?);
            rest = rest[end..].trim_start();
            if rest.is_empty() {
                break;
            }
            rest = rest.strip_prefix(',').ok_or_else(invalid)?.trim_start();
            if rest.is_empty() {
                return Err(invalid());
            }
        }
    } else {
        parts.extend(one(kind, text, style)?);
    }
    Ok(keep(own, parts))
}

impl Action {
    pub fn apply(self, own: Type, args: &[Value]) -> Result<Value, Error> {
        use Action::*;
        let kind = own.bound().expect("range");
        let pack = |span: Option<Span>| Ok(keep(own, span.into_iter().collect()));
        if self == Make {
            let flags = match args.get(2) {
                None => &b"[)"[..],
                Some(Value::Text(text)) => text,
                _ => return Err(Error::new("22000", "range constructor flags argument must not be null")),
            };
            if !matches!(flags, [b'[' | b'(', b']' | b')']) {
                return Err(Error::new("42601", "invalid range bound flags")
                    .hint(r#"Valid values are "[]", "[)", "(]", and "()"."#));
            }
            return pack(Span::new(
                kind,
                copy_value(&args[0]),
                copy_value(&args[1]),
                flags[0] == b'[',
                flags[1] == b']',
            )?);
        }
        if args.iter().any(|a| matches!(a, Value::Null)) {
            return Ok(Value::Null);
        }
        let spans = |v: &Value| match v {
            Value::Text(bytes) => unpack(own, send(bytes).ok_or_else(bad)?),
            _ => Err(bad()),
        };
        let a = spans(&args[0])?;
        let first = a.first();
        let last = a.last();
        let yes = |b| Ok(Value::Flag(b));
        match self {
            Empty => yes(a.is_empty()),
            Lower => Ok(first.map_or(Value::Null, |s| copy_value(&s.low.value))),
            Upper => Ok(last.map_or(Value::Null, |s| copy_value(&s.high.value))),
            LowerInc => yes(first.is_some_and(|s| !s.low.open() && !s.low.after)),
            UpperInc => yes(last.is_some_and(|s| !s.high.open() && s.high.after)),
            LowerInf => yes(first.is_some_and(|s| s.low.open())),
            UpperInf => yes(last.is_some_and(|s| s.high.open())),
            Member => {
                let x = Cut { value: copy_value(&args[1]), after: false };
                yes(a.iter().any(|s| {
                    s.low.cmp(&x, true, true, kind) != Greater && s.high.cmp(&x, false, true, kind) == Greater
                }))
            }
            _ => {
                let mut b = spans(&args[1])?;
                if a.is_empty() || b.is_empty() {
                    return match self {
                        Contains => yes(b.is_empty()),
                        Union => Ok(copy_value(if first.is_none() { &args[1] } else { &args[0] })),
                        Intersection => pack(None),
                        Difference => Ok(copy_value(&args[0])),
                        _ => yes(false),
                    };
                };
                self.combine(own, kind, a.into_iter().next().expect("left range"), b.pop().expect("right range"))
            }
        }
    }

    fn combine(self, own: Type, kind: Type, a: Span, b: Span) -> Result<Value, Error> {
        use Action::*;
        let lo = a.low.cmp(&b.low, true, true, kind);
        let hi = a.high.cmp(&b.high, false, false, kind);
        let gap = a.high.cmp(&b.low, false, true, kind).min(b.high.cmp(&a.low, false, true, kind));
        let out = match self {
            Contains => return Ok(Value::Flag(lo != Greater && hi != Less)),
            Overlaps => return Ok(Value::Flag(gap == Greater)),
            Adjacent => return Ok(Value::Flag(gap == Equal)),
            Union if gap == Less => return Err(Error::new("22000", "result of range union would not be contiguous")),
            Union => Some(Span {
                low: if lo == Greater { b.low } else { a.low },
                high: if hi == Less { b.high } else { a.high },
            }),
            Intersection if gap != Greater => None,
            Intersection => Some(Span {
                low: if lo == Less { b.low } else { a.low },
                high: if hi == Greater { b.high } else { a.high },
            }),
            Difference if gap != Greater => Some(a),
            Difference if lo == Less && hi == Greater => {
                return Err(Error::new("22000", "result of range difference would not be contiguous"));
            }
            Difference if lo == Less => Some(Span { low: a.low, high: b.low }),
            Difference if hi == Greater => Some(Span { low: b.high, high: a.high }),
            Difference => None,
            _ => unreachable!(),
        };
        Ok(keep(own, out.into_iter().collect()))
    }
}
