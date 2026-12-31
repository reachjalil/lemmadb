//! SQL/JSON paths rooted at the input document. The stored value is the canonical
//! spelling, so text, binary parameters and table values use the same parser.

use super::array::Array;
use super::json::{self, Kept, Node};
use super::{Math, Type, check_text, numeric};
use crate::store::Limits;
use crate::{Error, Value};
use std::fmt::Write;
use std::rc::Rc;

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
    Select(Vec<Selection>),
    Method(Method),
}

struct Selection {
    start: Endpoint,
    end: Option<Endpoint>,
}

enum Endpoint {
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

fn endpoint(rest: &mut &str) -> Result<Endpoint, Error> {
    if rest.starts_with(['*', ',']) {
        return Err(syntax(rest));
    }
    if consume(rest, "last") {
        let offset = if consume(rest, "-") {
            Some(('-', digits(rest)?))
        } else if consume(rest, "+") {
            Some(('+', digits(rest)?))
        } else {
            None
        };
        return Ok(Endpoint::Last(offset));
    }
    let negative = consume(rest, "-");
    if !negative {
        consume(rest, "+");
    }
    let n = digits(rest)?;
    Ok(Endpoint::Index(if negative && n != "0" { format!("-{n}") } else { n }))
}

fn subscript(rest: &mut &str) -> Result<Step, Error> {
    if consume(rest, "*") {
        if !consume(rest, "]") {
            return Err(syntax(rest));
        }
        return Ok(Step::All);
    }
    let mut selections = Vec::new();
    loop {
        let before = *rest;
        let start = endpoint(rest)?;
        let at = before.len() - rest.len();
        let end = if consume(rest, "to") {
            if !before[..at].ends_with([' ', '\r', '\t', '\n'])
                || before[at + 2..].starts_with(|c: char| c.is_alphanumeric())
            {
                return Err(syntax(""));
            }
            Some(endpoint(rest)?)
        } else {
            None
        };
        selections.push(Selection { start, end });
        if consume(rest, "]") {
            break;
        }
        if !consume(rest, ",") {
            return Err(if rest.is_empty() { syntax(rest) } else { unsupported() });
        }
    }
    Ok(Step::Select(selections))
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
        if consume(rest, "(") {
            let method = match key.to_ascii_lowercase().as_str() {
                "type" => Method::Type,
                "size" => Method::Size,
                "abs" => Method::Abs,
                "ceiling" => Method::Ceiling,
                "floor" => Method::Floor,
                _ => return Err(unsupported()),
            };
            if !consume(rest, ")") {
                return Err(unsupported());
            }
            return Ok(Step::Method(method));
        }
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
            Step::Select(entries) => {
                out.push('[');
                for (at, item) in entries.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    item.start.print(&mut out);
                    if let Some(end) = &item.end {
                        out.push_str(" to ");
                        end.print(&mut out);
                    }
                }
                out.push(']');
            }
            Step::Method(method) => write!(out, ".{}()", method.name()).unwrap(),
        }
    }
    if out.len() > MOST_BYTES {
        return Err(Error::new("54000", "JSON path is too long"));
    }
    Ok(Value::Text(out.into()))
}

impl Endpoint {
    fn print(&self, out: &mut String) {
        match self {
            Self::Index(n) => out.push_str(n),
            Self::Last(None) => out.push_str("last"),
            Self::Last(Some((sign, n))) => write!(out, "last {sign} {n}").unwrap(),
        }
    }

    fn index(&self, count: usize) -> Result<i32, Error> {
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
        };
        i32::try_from(n).map_err(|_| outside())
    }
}

impl Selection {
    /// Reject a bad strict range before emitting any of it. Lax endpoints are
    /// clipped before iteration so even the full int4 range visits at most n items.
    fn bounds(&self, n: usize, strict: bool) -> Result<Option<(usize, usize)>, Error> {
        let first = self.start.index(n)?;
        let last = self.end.as_ref().map(|end| end.index(n)).transpose()?.unwrap_or(first);
        if strict && (first < 0 || last < first || last as usize >= n) {
            return Err(Error::new("22033", "jsonpath array subscript is out of bounds"));
        }
        let start = first.max(0) as usize;
        let stop = (i64::from(last) + 1).max(0) as usize;
        Ok(stop.min(n).checked_sub(start).filter(|count| *count > 0).map(|count| (start, count)))
    }
}

#[derive(Clone, Copy)]
enum Method {
    Type,
    Size,
    Abs,
    Ceiling,
    Floor,
}

impl Method {
    fn name(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Size => "size",
            Self::Abs => "abs",
            Self::Ceiling => "ceiling",
            Self::Floor => "floor",
        }
    }

    fn apply(self, mut value: Kept, strict: bool, limits: &Limits) -> Result<Item<'static>, Error> {
        let node = value.step().ok_or_else(unsupported)?;
        let result = match self {
            Self::Type => json::parse(&format!("\"{}\"", node.sort()))?,
            Self::Size => match node {
                Node::Array(n) => json::numeric_value((n as i128).into()),
                _ if !strict => json::numeric_value(1.into()),
                _ => return Err(Error::new("22039", "jsonpath item method .size() can only be applied to an array")),
            },
            _ => {
                let Node::Number(key, places) = node else {
                    return Err(Error::new(
                        "22036",
                        format!("jsonpath item method .{}() can only be applied to a numeric value", self.name()),
                    ));
                };
                let op = match self {
                    Self::Abs => Math::Abs,
                    Self::Ceiling => Math::Ceil,
                    _ => Math::Floor,
                };
                json::numeric_value(numeric::call(op, numeric::read(key, Some(places)), 0.into(), limits)?)
            }
        };
        let Value::Text(bytes) = result else { return Err(unsupported()) };
        Ok(Item::Scalar(bytes.into()))
    }
}

#[derive(Clone)]
enum Item<'a> {
    Input(Kept<'a>),
    Scalar(Rc<[u8]>),
}

impl<'a> Item<'a> {
    fn kept(&self) -> Kept<'_> {
        match self {
            Self::Input(v) => *v,
            Self::Scalar(bytes) => Kept::of(bytes),
        }
    }

    fn container(&self) -> Option<(Node<'a>, Kept<'a>)> {
        let Self::Input(mut cursor) = *self else { return None };
        if !cursor.is_container() {
            return None;
        }
        Some((cursor.step()?, cursor))
    }
}

/// Repeated indexes can revisit a subtree exponentially often even when the
/// final step finds nothing. Count intermediate visits and bytes scanned too.
struct Budget<'a> {
    limits: &'a Limits,
    visits: usize,
    scanned: usize,
}

impl Budget<'_> {
    fn visit(&mut self) -> Result<(), Error> {
        self.limits.check()?;
        self.visits += 1;
        if self.visits > 10_000_000 {
            return Err(Error::new("54000", "too many JSON path steps during evaluation"));
        }
        Ok(())
    }

    fn take<'a>(&mut self, cursor: &mut Kept<'a>) -> Result<Kept<'a>, Error> {
        self.visit()?;
        let item = cursor.take_checked(Some(self.limits))?.ok_or_else(unsupported)?;
        self.scan(item.bytes_len())?;
        Ok(item)
    }

    fn scan(&mut self, bytes: usize) -> Result<(), Error> {
        self.scanned += bytes;
        if self.scanned > 1 << 30 {
            return Err(Error::new("54000", "JSON path scanned too many bytes"));
        }
        Ok(())
    }
}

/// Visit one child at a time. Pending siblings occupy one frame per step,
/// even for a wide array. A lax member access unwraps just one array level.
enum Task<'a> {
    Visit(Item<'a>, usize),
    Selection(Item<'a>, usize, usize),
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
        mut emit: impl FnMut(Item<'a>) -> Result<bool, Error>,
    ) -> Result<(), Error> {
        let mut stack = vec![Task::Visit(Item::Input(root), 0)];
        let mut work = Budget { limits, visits: 0, scanned: 0 };
        while let Some(task) = stack.pop() {
            work.visit()?;
            let (value, at, unwrapped) = match task {
                Task::Visit(value, at) => (value, at, false),
                Task::Selection(value, at, index) => {
                    let Step::Select(items) = &self.steps[at] else { return Err(unsupported()) };
                    let array = match value.container() {
                        Some((Node::Array(n), cursor)) => Some((n, cursor)),
                        _ if self.strict => {
                            return Err(Error::new("22039", "jsonpath array accessor can only be applied to an array"));
                        }
                        _ => None,
                    };
                    if index + 1 < items.len() {
                        stack.push(Task::Selection(value.clone(), at, index + 1));
                    }
                    let n = array.map_or(1, |(n, _)| n);
                    let Some((start, count)) = items[index].bounds(n, self.strict)? else { continue };
                    if let Some((_, mut cursor)) = array {
                        for _ in 0..start {
                            work.take(&mut cursor)?;
                        }
                        stack.push(Task::Children(cursor, count, at + 1, Children::Elements));
                    } else {
                        stack.push(Task::Visit(value, at + 1));
                    }
                    continue;
                }
                Task::Children(mut cursor, left, at, children) => {
                    if left == 0 {
                        continue;
                    }
                    if matches!(children, Children::Members) {
                        cursor.step();
                    }
                    let value = Item::Input(work.take(&mut cursor)?);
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
            let next = match (step, value.container()) {
                (Step::Select(_), _) => {
                    stack.push(Task::Selection(value, at, 0));
                    continue;
                }
                (Step::Method(Method::Abs | Method::Floor | Method::Ceiling), Some((Node::Array(n), cursor)))
                    if !self.strict && !unwrapped =>
                {
                    stack.push(Task::Children(cursor, n, at, Children::Unwrap));
                    continue;
                }
                (Step::Method(method), _) => {
                    let input = value.kept();
                    if !input.is_container() {
                        work.scan(input.bytes_len())?;
                    }
                    Some(method.apply(input, self.strict, limits)?)
                }
                (Step::Member(None), Some((Node::Object(n), cursor))) => {
                    stack.push(Task::Children(cursor, n, at + 1, Children::Members));
                    continue;
                }
                (Step::Member(Some(key)), Some((Node::Object(n), mut cursor))) => {
                    let mut found = None;
                    for _ in 0..n {
                        limits.check()?;
                        let Some(Node::String(name)) = cursor.step() else { return Err(unsupported()) };
                        let item = work.take(&mut cursor)?;
                        if name == key.as_bytes() {
                            found = Some(Item::Input(item));
                            break;
                        }
                    }
                    if found.is_none() && self.strict {
                        return Err(Error::new("2203A", format!("JSON object does not contain key \"{key}\"")));
                    }
                    found
                }
                (Step::Member(_), Some((Node::Array(n), cursor))) if !self.strict && !unwrapped => {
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
                (Step::All, Some((Node::Array(n), cursor))) => {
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
        let mut bytes = 0;
        let result = path.walk(root, limits, |value| {
            if !one || values.is_empty() {
                if values.len() >= 2_000_000 {
                    return Err(Error::new("54000", "too many matches in JSON path"));
                }
                bytes += value.kept().bytes_len();
                if bytes > 64 << 20 {
                    return Err(Error::new("54000", "JSON path result is too large"));
                }
                values.push(value);
            }
            Ok(!exists || path.strict)
        });
        if let Err(error) = result {
            if !silent || !matches!(error.code, "2203A" | "2203C" | "22039" | "22033" | "22036") {
                return Err(error);
            }
            if exists {
                return Ok(Value::Null);
            }
        }
        match self {
            Self::Operator | Self::Exists => Ok(Value::Flag(!values.is_empty())),
            Self::First => Ok(values.first().map_or(Value::Null, |v| v.kept().keep())),
            Self::Array => json::made(false, values.iter().map(|v| (&[][..], v.kept()))),
            Self::Rows => Ok(Array::list(values.iter().map(|v| v.kept().keep()))?.keep(Type::Jsonb)),
        }
    }
}
