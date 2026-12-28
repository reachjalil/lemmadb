//! Patterns compile to a graph. At a given character only the earliest start reaching each state matters.
//! This also bounds the work on nested repetitions and empty alternatives.
use super::eval::check_size;
use super::types::check_text;
use crate::{Error, Value, store::Limits};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Match(bool),
    Similar,
    Count,
    Replace,
    First,
    Substring,
}

struct Pattern {
    graph: Vec<Vec<(Test, usize)>>,
    start: usize,
    end: usize,
    fold: bool,
    similar: bool,
    groups: bool,
}

enum Test {
    Jump,
    Start,
    End,
    Any,
    Literal(char),
    Set(bool, Vec<Item>),
}
enum Item {
    Between(char, char),
    Class(String),
}

fn error(why: &str) -> Error {
    Error::new("2201B", format!("invalid regular expression: {why}"))
}
fn unsupported() -> Error {
    Error::unsupported("this regular expression")
}
fn fold(c: char, yes: bool) -> char {
    if yes { c.to_ascii_lowercase() } else { c }
}

impl Item {
    fn accepts(&self, c: char, insensitive: bool) -> bool {
        match self {
            Item::Between(a, b) => {
                (*a..=*b).contains(&c)
                    || insensitive
                        && ((*a..=*b).contains(&c.to_ascii_lowercase()) || (*a..=*b).contains(&c.to_ascii_uppercase()))
            }
            Item::Class(name) => match name.as_str() {
                "digit" => c.is_ascii_digit(),
                "alnum" => c.is_ascii_alphanumeric(),
                "alpha" => c.is_ascii_alphabetic(),
                "lower" => c.is_ascii_lowercase() || insensitive && c.is_ascii_uppercase(),
                "upper" => c.is_ascii_uppercase() || insensitive && c.is_ascii_lowercase(),
                "space" => c.is_ascii_whitespace() || c == '\x0b',
                "blank" => matches!(c, ' ' | '\t'),
                "punct" => c.is_ascii_punctuation(),
                "cntrl" => c.is_ascii_control(),
                "xdigit" => c.is_ascii_hexdigit(),
                "graph" => c.is_ascii_graphic(),
                "print" => c == ' ' || c.is_ascii_graphic(),
                "word" => c.is_ascii_alphanumeric() || c == '_',
                _ => false,
            },
        }
    }
}

type Letters<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn set(chars: &mut Letters<'_>) -> Result<Test, Error> {
    let neg = chars.next_if_eq(&'^').is_some();
    let mut choices = vec![];
    let missing = || error("brackets [] not balanced");
    loop {
        let c = chars.next().ok_or_else(missing)?;
        if c == ']' && !choices.is_empty() {
            return Ok(Test::Set(neg, choices));
        }
        if c == '[' && chars.next_if_eq(&':').is_some() {
            let name: String = chars.by_ref().take_while(|c| *c != ':').collect();
            if chars.next() != Some(']') {
                return Err(missing());
            }
            if !matches!(
                name.as_str(),
                "digit"
                    | "alnum"
                    | "alpha"
                    | "lower"
                    | "upper"
                    | "space"
                    | "blank"
                    | "punct"
                    | "cntrl"
                    | "xdigit"
                    | "graph"
                    | "print"
                    | "word"
            ) {
                return Err(error("invalid character class"));
            }
            choices.push(Item::Class(name));
            continue;
        }
        if c == '\\' || c == '[' && matches!(chars.peek(), Some('=' | '.')) {
            return Err(unsupported());
        }
        let end = if chars.peek() == Some(&'-') && chars.clone().nth(1) != Some(']') {
            chars.next();
            chars.next().ok_or_else(missing)?
        } else {
            c
        };
        if c > end {
            return Err(error("invalid character range"));
        }
        choices.push(Item::Between(c, end));
    }
}

impl Pattern {
    fn node(&mut self) -> usize {
        self.graph.push(vec![]);
        self.graph.len() - 1
    }
    fn jump(&mut self, a: usize, b: usize) {
        self.graph[a].push((Test::Jump, b));
    }

    fn compile(regex: &str, fold: bool, similar: bool) -> Result<Self, Error> {
        if regex.len() > 16384 {
            return Err(unsupported());
        }
        let mut p = Self { graph: vec![], start: 0, end: 0, fold, similar, groups: false };
        let mut letters = regex.chars().peekable();
        (p.start, p.end) = p.expr(&mut letters, 0)?;
        if letters.next().is_some() {
            return Err(error("parentheses () not balanced"));
        }
        Ok(p)
    }

    fn expr(&mut self, chars: &mut Letters<'_>, depth: u32) -> Result<(usize, usize), Error> {
        if depth >= 64 {
            return Err(unsupported());
        }
        let (start, end) = (self.node(), self.node());
        loop {
            let mut cursor = self.node();
            self.jump(start, cursor);
            while let Some(c) = chars.next_if(|c| !matches!(c, ')' | '|')) {
                let (first, last) = if c == '(' {
                    self.groups = true;
                    if chars.peek() == Some(&'?') {
                        return Err(unsupported());
                    }
                    let pair = self.expr(chars, depth + 1)?;
                    if chars.next() != Some(')') {
                        return Err(error("parentheses () not balanced"));
                    }
                    pair
                } else {
                    let test = match c {
                        '^' if !self.similar => Test::Start,
                        '$' if !self.similar => Test::End,
                        '.' if !self.similar => Test::Any,
                        '_' | '%' if self.similar => Test::Any,
                        '[' => set(chars)?,
                        '\\' => match chars.next() {
                            Some(ch) if ch.is_ascii_punctuation() => Test::Literal(ch),
                            Some(_) => return Err(unsupported()),
                            None => return Err(error("invalid escape \\ sequence")),
                        },
                        '*' | '+' | '?' => return Err(error("quantifier operand invalid")),
                        '{' | '}' => return Err(unsupported()),
                        _ => Test::Literal(c),
                    };
                    let (a, b) = (self.node(), self.node());
                    self.graph[a].push((test, b));
                    (a, b)
                };
                self.jump(cursor, first);
                let repeat = if self.similar && c == '%' {
                    Some('*')
                } else {
                    chars.next_if(|ch| matches!(ch, '+' | '*' | '?'))
                };
                if repeat.is_some() && chars.peek() == Some(&'?') {
                    return Err(unsupported());
                }
                if matches!(repeat, Some('*' | '?')) {
                    self.jump(cursor, last);
                }
                if matches!(repeat, Some('*' | '+')) {
                    self.jump(last, first);
                }
                cursor = last;
            }
            self.jump(cursor, end);
            if chars.next_if_eq(&'|').is_none() {
                break;
            }
        }
        Ok((start, end))
    }

    fn find(&self, text: &str, from: usize, limits: &Limits) -> Result<Option<(usize, usize)>, Error> {
        let mut live = vec![(self.start, from)];
        let mut next = vec![];
        let mut seen = vec![usize::MAX; self.graph.len()];
        let mut best = None;
        for (offset, c) in text[from..].char_indices().map(|(i, c)| (i + from, Some(c))).chain([(text.len(), None)]) {
            limits.check()?;
            // Process starts in order. An epsilon edge consumes no input, so it goes back on this stack.
            live.reverse();
            while let Some((state, start)) = live.pop() {
                if seen[state] == offset {
                    continue;
                }
                seen[state] = offset;
                if state == self.end && (!self.similar || c.is_none()) && best.is_none_or(|(at, _)| start <= at) {
                    best = Some((start, offset));
                }
                for (test, dest) in &self.graph[state] {
                    let yes = match test {
                        Test::Jump => true,
                        Test::Start => offset == 0,
                        Test::End => c.is_none(),
                        Test::Literal(wanted) => c.is_some_and(|x| fold(x, self.fold) == fold(*wanted, self.fold)),
                        Test::Any => c.is_some(),
                        Test::Set(neg, items) => {
                            c.is_some_and(|x| items.iter().any(|item| item.accepts(x, self.fold)) != *neg)
                        }
                    };
                    if yes {
                        if matches!(test, Test::Jump | Test::Start | Test::End) {
                            live.push((*dest, start));
                        } else {
                            next.push((*dest, start));
                        }
                    }
                }
            }
            if let Some((at, _)) = best {
                next.retain(|(_, start)| *start <= at);
            } else if !self.similar
                && let Some(ch) = c
            {
                next.push((self.start, offset + ch.len_utf8()));
            }
            if next.is_empty() {
                break;
            }
            std::mem::swap(&mut live, &mut next);
        }
        Ok(best)
    }
}

impl Action {
    pub fn apply(self, text: &str, pattern: &str, rest: &[Value], limits: &Limits) -> Result<Value, Error> {
        let string = |i| match rest.get(i) {
            Some(Value::Text(bytes)) => check_text(bytes),
            _ => Ok(""),
        };
        let flags = string(1)?;
        if !flags.chars().all(|c| matches!(c, 'i' | 'c' | 'g')) {
            return Err(unsupported());
        }
        let replacement = string(0)?;
        if replacement.contains('\\') {
            return Err(unsupported());
        }
        let fold = self == Self::Match(true) || flags.chars().rev().find(|c| matches!(c, 'i' | 'c')) == Some('i');
        let graph = Pattern::compile(pattern, fold, self == Self::Similar)?;
        if self == Self::Substring && graph.groups {
            return Err(unsupported());
        }
        let mut search = 0;
        let mut copied = 0;
        let mut count = 0;
        let mut out = String::new();
        while let Some((a, b)) = graph.find(text, search, limits)? {
            match self {
                Self::Match(_) | Self::Similar => return Ok(Value::Flag(true)),
                Self::First | Self::Substring => return Ok(Value::Text(text[a..b].into())),
                Self::Count => count += 1,
                Self::Replace => {
                    check_size(out.len() + a - copied + replacement.len())?;
                    out.push_str(&text[copied..a]);
                    out.push_str(replacement);
                    copied = b;
                    if !flags.contains('g') {
                        break;
                    }
                }
            }
            search = if a != b {
                b
            } else if let Some(c) = text[b..].chars().next() {
                b + c.len_utf8()
            } else {
                break;
            };
        }
        Ok(match self {
            Self::Match(_) | Self::Similar => Value::Flag(false),
            Self::First | Self::Substring => Value::Null,
            Self::Count => Value::Int(count),
            Self::Replace => {
                out.push_str(&text[copied..]);
                Value::Text(out.into())
            }
        })
    }
}
