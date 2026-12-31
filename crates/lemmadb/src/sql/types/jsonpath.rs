//! SQL/JSON paths rooted at the input document. The stored value is the canonical
//! spelling, so text, binary parameters and table values use the same parser.

use super::array::Array;
use super::json::{self, Kept, Node};
use super::{Type, check_text};
use crate::store::Limits;
use crate::{Error, Value};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KindOfPath {
    Operator,
    Exists,
    First,
    Array,
    Rows,
}

enum Step {
    Member(Option<String>),
    All,
    Index(String),
    Last(Option<(char, String)>),
}

struct Path {
    strict: bool,
    steps: Vec<Step>,
}

// Limit both parsing work and the stack of pending array or object entries.
const MOST_BYTES: usize = 64 << 10;
const MOST_STEPS: usize = 1000;

fn syntax(rest: &str) -> Error {
    match rest.chars().next() {
        None => Error::new("42601", "syntax error at end of jsonpath input"),
        Some(c) => Error::new("42601", format!("syntax error at or near \"{c}\" of jsonpath input")),
    }
}

fn unsupported() -> Error {
    Error::unsupported("this JSON path expression")
}

fn blank(text: &str) -> &str {
    text.trim_start_matches([' ', '\n', '\r', '\t'])
}

fn consume(rest: &mut &str, token: &str) -> bool {
    let Some(end) = rest.get(..token.len()) else { return false };
    if !end.eq_ignore_ascii_case(token) {
        return false;
    }
    *rest = blank(&rest[token.len()..]);
    true
}

fn digits(rest: &mut &str) -> Result<String, Error> {
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return Err(if rest.is_empty() || rest.starts_with(']') { syntax(rest) } else { unsupported() });
    }
    let (token, after) = rest.split_at(n);
    if token.starts_with('0') && token.len() > 1 {
        if token.len() > 2 {
            return Err(syntax(""));
        }
        return Err(Error::new(
            "42601",
            format!("trailing junk after numeric literal at or near \"{token}\" of jsonpath input"),
        ));
    }
    let value = token.to_owned();
    *rest = blank(after);
    Ok(value)
}

fn subscript(rest: &mut &str) -> Result<Step, Error> {
    let step = if consume(rest, "*") {
        Step::All
    } else if consume(rest, "last") {
        let offset = if consume(rest, "-") {
            Some(('-', digits(rest)?))
        } else if consume(rest, "+") {
            Some(('+', digits(rest)?))
        } else {
            None
        };
        Step::Last(offset)
    } else {
        let negative = consume(rest, "-");
        if !negative {
            consume(rest, "+");
        }
        let n = digits(rest)?;
        Step::Index(if negative && n != "0" { format!("-{n}") } else { n })
    };
    if !consume(rest, "]") {
        return Err(if rest.is_empty() { syntax(rest) } else { unsupported() });
    }
    Ok(step)
}

fn member(rest: &mut &str) -> Result<Step, Error> {
    if consume(rest, "*") {
        return Ok(Step::Member(None));
    }
    let key = if rest.starts_with('"') {
        let mut chars = rest.char_indices().skip(1);
        let end = loop {
            match chars.next() {
                Some((at, '"')) => break at + 1,
                Some((_, '\\')) => {
                    chars.next();
                }
                Some(_) => {}
                None => return Err(Error::new("42601", "unterminated quoted string at end of jsonpath input")),
            }
        };
        let Value::Text(value) = json::parse(&rest[..end]).map_err(|_| unsupported())? else {
            return Err(unsupported());
        };
        *rest = blank(&rest[end..]);
        check_text(Kept::of(&value).string().ok_or_else(unsupported)?)?.to_string()
    } else {
        let n = rest.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_' || !c.is_ascii()).count();
        if n == 0 {
            return Err(if rest.is_empty() { syntax(rest) } else { unsupported() });
        }
        let key = rest[..n].to_string();
        *rest = blank(&rest[n..]);
        key
    };
    Ok(Step::Member(Some(key)))
}

impl Path {
    fn read(text: &str) -> Result<Self, Error> {
        if text.len() > MOST_BYTES {
            return Err(Error::new("54000", "JSON path is too long"));
        }
        let mut rest = blank(text);
        if rest.is_empty() {
            return Err(Error::new("22P02", format!("invalid input syntax for type jsonpath: \"{text}\"")));
        }
        let strict = consume(&mut rest, "strict");
        if !strict {
            consume(&mut rest, "lax");
        }
        if !consume(&mut rest, "$") {
            return Err(if rest.chars().all(char::is_alphabetic) && !["true", "false", "null"].contains(&rest) {
                syntax("")
            } else {
                unsupported()
            });
        }
        let mut steps = Vec::new();
        while !rest.is_empty() {
            if steps.len() >= MOST_STEPS {
                return Err(Error::new("54000", "too many steps in JSON path"));
            }
            let step = if let Some(after_dot) = rest.strip_prefix('.') {
                rest = blank(after_dot);
                let n = rest.bytes().take_while(u8::is_ascii_digit).count();
                if n != 0 {
                    let prefix = if rest.len() == after_dot.len() { "." } else { "" };
                    let suffix = rest[n..].chars().next().filter(|c| c.is_alphabetic() || *c == '_');
                    let reason = if suffix.is_some() { "trailing junk after numeric literal" } else { "syntax error" };
                    let token = &rest[..n + suffix.map_or(0, char::len_utf8)];
                    return Err(Error::new(
                        "42601",
                        format!("{reason} at or near \"{prefix}{token}\" of jsonpath input"),
                    ));
                }
                member(&mut rest)?
            } else if consume(&mut rest, "[") {
                subscript(&mut rest)?
            } else {
                return Err(unsupported());
            };
            steps.push(step);
        }
        Ok(Self { strict, steps })
    }
}

pub fn parse(text: &str) -> Result<Value, Error> {
    let path = Path::read(text)?;
    let mut out = if path.strict { "strict $" } else { "$" }.to_string();
    for step in path.steps {
        match step {
            Step::Member(None) => out.push_str(".*"),
            Step::Member(Some(key)) => {
                out.push('.');
                json::quote(&key, &mut out);
            }
            Step::All => out.push_str("[*]"),
            Step::Index(n) => write!(out, "[{n}]").unwrap(),
            Step::Last(None) => out.push_str("[last]"),
            Step::Last(Some((sign, n))) => write!(out, "[last {sign} {n}]").unwrap(),
        }
    }
    if out.len() > MOST_BYTES {
        return Err(Error::new("54000", "JSON path is too long"));
    }
    Ok(Value::Text(out.into()))
}

impl Step {
    fn index(&self, count: usize) -> Result<Option<usize>, Error> {
        // A subscript can be arbitrarily large in the path. Check its integer
        // range only when a value reaches this step.
        let outside = || Error::new("22033", "jsonpath array subscript is out of integer range");
        let number = |n: &str| n.parse::<i64>().map(i128::from).map_err(|_| outside());
        let last = count as i128 - 1;
        let n = match self {
            Self::Index(n) => number(n)?,
            Self::Last(None) => last,
            Self::Last(Some(('-', n))) => last - number(n)?,
            Self::Last(Some((_, n))) => last + number(n)?,
            _ => return Err(unsupported()),
        };
        if i32::try_from(n).is_err() {
            return Err(outside());
        }
        Ok((0..=last).contains(&n).then_some(n as usize))
    }
}

/// Visit one child at a time. Pending siblings occupy one frame per step,
/// even for a wide array. A lax member access unwraps just one array level.
enum Task<'a> {
    Visit(Kept<'a>, usize),
    Children(Kept<'a>, usize, usize, Children),
}

#[derive(Clone, Copy)]
enum Children {
    Members,
    Elements,
    Unwrap,
}

impl Path {
    fn walk<'a>(
        &self,
        root: Kept<'a>,
        limits: &Limits,
        mut emit: impl FnMut(Kept<'a>) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let mut stack = vec![Task::Visit(root, 0)];
        while let Some(task) = stack.pop() {
            limits.check()?;
            let (value, at, unwrapped) = match task {
                Task::Visit(value, at) => (value, at, false),
                Task::Children(mut cursor, left, at, children) => {
                    if left == 0 {
                        continue;
                    }
                    if matches!(children, Children::Members) {
                        cursor.step();
                    }
                    let Some(value) = cursor.take_checked(Some(limits))? else { return Err(unsupported()) };
                    if left > 1 {
                        stack.push(Task::Children(cursor, left - 1, at, children));
                    }
                    (value, at, matches!(children, Children::Unwrap))
                }
            };
            let Some(step) = self.steps.get(at) else {
                if !emit(value)? {
                    break;
                }
                continue;
            };
            let mut cursor = value;
            let node = cursor.step().ok_or_else(unsupported)?;
            let next = match (step, node) {
                (Step::Member(None), Node::Object(n)) => {
                    stack.push(Task::Children(cursor, n, at + 1, Children::Members));
                    continue;
                }
                (Step::Member(Some(key)), Node::Object(n)) => {
                    let mut found = None;
                    for _ in 0..n {
                        limits.check()?;
                        let Some(Node::String(name)) = cursor.step() else { return Err(unsupported()) };
                        let item = cursor.take_checked(Some(limits))?;
                        if name == key.as_bytes() {
                            found = item;
                            break;
                        }
                    }
                    if found.is_none() && self.strict {
                        return Err(Error::new("2203A", format!("JSON object does not contain key \"{key}\"")));
                    }
                    found
                }
                (Step::Member(_), Node::Array(n)) if !self.strict && !unwrapped => {
                    stack.push(Task::Children(cursor, n, at, Children::Unwrap));
                    continue;
                }
                (Step::Member(_), _) if !self.strict => None,
                (Step::Member(None), _) => {
                    return Err(Error::new(
                        "2203C",
                        "jsonpath wildcard member accessor can only be applied to an object",
                    ));
                }
                (Step::Member(Some(_)), _) => {
                    return Err(Error::new("2203A", "jsonpath member accessor can only be applied to an object"));
                }
                (Step::All, Node::Array(n)) => {
                    stack.push(Task::Children(cursor, n, at + 1, Children::Elements));
                    continue;
                }
                (Step::All, _) if self.strict => {
                    return Err(Error::new(
                        "22039",
                        "jsonpath wildcard array accessor can only be applied to an array",
                    ));
                }
                (Step::All, _) => Some(value),
                (_, Node::Array(n)) => {
                    if let Some(place) = step.index(n)? {
                        for _ in 0..place {
                            limits.check()?;
                            cursor.take_checked(Some(limits))?;
                        }
                        cursor.take_checked(Some(limits))?
                    } else if self.strict {
                        return Err(Error::new("22033", "jsonpath array subscript is out of bounds"));
                    } else {
                        None
                    }
                }
                _ if self.strict => {
                    return Err(Error::new("22039", "jsonpath array accessor can only be applied to an array"));
                }
                _ => step.index(1)?.map(|_| value),
            };
            if let Some(next) = next {
                stack.push(Task::Visit(next, at + 1));
            }
        }
        Ok(())
    }
}

impl KindOfPath {
    pub fn query(self, root: Kept, args: &[Value], limits: &Limits) -> Result<Value, Error> {
        let [Value::Text(source), more @ ..] = args else { return Err(unsupported()) };
        let path = Path::read(check_text(source)?)?;
        if let Some(Value::Text(vars)) = more.first()
            && !matches!(Kept::of(vars).step(), Some(Node::Object(_)))
        {
            return Err(Error::new("22023", "\"vars\" argument is not an object")
                .detail("Jsonpath parameters should be encoded as key-value pairs of \"vars\" object."));
        }
        let silent = self == Self::Operator || matches!(more.get(1), Some(Value::Flag(true)));
        let exists = matches!(self, Self::Exists | Self::Operator);
        let one = exists || self == Self::First;
        let mut values = Vec::new();
        let result = path.walk(root, limits, |value| {
            if !one || values.is_empty() {
                if values.len() >= 2_000_000 {
                    return Err(Error::new("54000", "too many matches in JSON path"));
                }
                values.push(value);
            }
            Ok(!one || path.strict)
        });
        if let Err(error) = result {
            if !silent || !matches!(error.code, "2203A" | "2203C" | "22039" | "22033") {
                return Err(error);
            }
            if exists {
                return Ok(Value::Null);
            }
        }
        match self {
            Self::Operator | Self::Exists => Ok(Value::Flag(!values.is_empty())),
            Self::First => Ok(values.first().map_or(Value::Null, |v| v.keep())),
            Self::Array => json::made(false, values.into_iter().map(|v| (&[][..], v))),
            Self::Rows => Ok(Array::list(values.into_iter().map(Kept::keep))?.keep(Type::Jsonb)),
        }
    }
}
