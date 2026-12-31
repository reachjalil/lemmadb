//! Reads dates and times in the forms that people and programs write: `2026-12-23 10:00+01`, `20261223T100000Z`,
//! `Wed, 23 Dec 2026 10:00:00 GMT`, `12/23/2026`, `today`.
//!
//! It goes through a text piece by piece. What the numbers of a date mean is clear when all of them are there, since
//! it goes by the others and by DateStyle. The rules are those of appendix B.1 of PostgreSQL's manual.

use super::time::{DAY, DateOrder, FIELD, ORDER, SECOND, SYNTAX, Style, ZONE, date_of, days_of};

const MONTHS: &str = "january february march april may june july august september october november december";
const WEEKDAYS: &str = "sunday monday tuesday wednesday thursday friday saturday";
/// The day 2000-01-01 in the count of days that astronomers use
const JULIAN: i64 = 2_451_545;

/// What a text says, or the SQLSTATE of what is wrong with it
type Read<T> = Result<T, &'static str>;

/// The time zone that a text names
pub(super) enum Said<'a> {
    /// How far ahead of UTC its clocks are
    Ahead(i64),
    Name(&'a str),
}

/// What a text has said so far
struct Reader<'a> {
    style: Style,
    /// The numbers of its date, each with its number of digits
    numbers: Vec<(i64, usize)>,
    /// A month that is named, and a day that a word such as `today` gives alone
    month: Option<i64>,
    day: Option<i64>,
    has_weekday: bool,
    /// The hours, and the microseconds of the rest
    clock: Option<(i64, i64)>,
    is_pm: Option<bool>,
    is_bc: Option<bool>,
    zone: Option<Said<'a>>,
}

/// The day that a text names, the microseconds since it began, and the time zone
pub(super) fn read(text: &str, style: Style) -> Read<(i64, i64, Option<Said<'_>>)> {
    let it = pieces(text, style, None)?;
    Ok((it.day()?, it.since_midnight()?, it.zone))
}

/// The same for a time of day. A date can stand before it, with signs between its parts, and has to if the zone is a
/// place, whose clocks go by the date.
pub(super) fn read_time(text: &str, style: Style) -> Read<(i64, i64, Option<Said<'_>>)> {
    let has_colon = |text: &str| split(text.trim_start(), |it| it.is_ascii_digit()).1.starts_with(':');
    let is_divided =
        |(date, time): &(&str, &str)| date.contains(['-', '/', '.']) && !date.contains(':') && has_colon(time);
    let (date, time) = text.split_once(' ').filter(is_divided).map_or((None, text), |(date, time)| (Some(date), time));
    let today = style.zone.local(style.now).div_euclid(DAY);
    let day = date.map_or(Ok(today), |date| Ok(read(date, style)?.0))?;
    let mut it = pieces(time, style, Some(day))?;
    if date.is_none()
        && let Some(Said::Name(name)) = it.zone
    {
        if let Some((standard, daylight)) = super::zone::seasonal_offsets(name) {
            if standard != daylight {
                return Err(SYNTAX);
            }
            it.zone = Some(Said::Ahead(standard * SECOND));
        } else if style.zone.named(name, style.now).is_ok_and(|zone| zone.needs_date()) {
            return Err(SYNTAX);
        }
    }
    // A time discards the era, but rejects another date after the clock.
    if it.clock.is_none() || it.has_weekday || it.month.is_some() || !it.numbers.is_empty() {
        return Err(SYNTAX);
    }
    Ok((day, it.since_midnight()?, it.zone))
}

/// What the pieces of a text say, where the day may be known before
fn pieces(text: &str, style: Style, day: Option<i64>) -> Read<Reader<'_>> {
    let (numbers, month, clock) = (Vec::new(), None, None);
    let mut it = Reader { style, numbers, month, day, has_weekday: false, clock, is_pm: None, is_bc: None, zone: None };
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        rest = match first {
            '0'..='9' => it.number(rest)?,
            'a'..='z' | 'A'..='Z' => it.word(rest)?,
            '+' | '-' => it.distance(rest)?,
            '.' | '/' => return Err(SYNTAX),
            // Other signs only divide the pieces.
            _ if first.is_ascii() && (first.is_whitespace() || first.is_ascii_punctuation()) => &rest[1..],
            _ => return Err(SYNTAX),
        };
    }
    Ok(it)
}

fn split(text: &str, is_inside: impl Fn(char) -> bool) -> (&str, &str) {
    text.split_at(text.find(|it| !is_inside(it)).unwrap_or(text.len()))
}

/// No text says a thing twice.
fn put<T>(place: &mut Option<T>, value: T) -> Read<()> {
    if place.replace(value).is_some() { Err(SYNTAX) } else { Ok(()) }
}

/// Which of the names a word is. The first three letters are enough.
fn named(names: &str, word: &str) -> Option<i64> {
    let is_short = word.len() == 3 || ["sept", "tues", "thur", "thurs"].contains(&word);
    let place = names.split(' ').position(|name| name == word || is_short && name.starts_with(word));
    place.map(|place| place as i64)
}

impl<'a> Reader<'a> {
    /// Digits: a time, a number of the date, or a date with nothing between its numbers
    fn number(&mut self, text: &'a str) -> Read<&'a str> {
        let (digits, rest) = split(text, |it| it.is_ascii_digit());
        if rest.starts_with(':') || self.has_date() {
            let (time, rest) = split(text, |it| it.is_ascii_digit() || it == ':' || it == '.');
            put(&mut self.clock, read_clock(time)?)?;
            return Ok(rest);
        }
        if let Some(sign) = rest.chars().next().filter(|it| "-/.".contains(*it)) {
            return self.divided(text, sign);
        }
        if digits.len() < 6 {
            return self.part(digits).map(|()| rest);
        }
        if !self.numbers.is_empty() || self.month.is_some() {
            return Err(SYNTAX);
        }
        self.style.order = DateOrder::Ymd;
        let (year, day) = digits.split_at(digits.len() - 4);
        for part in [year, &day[..2], &day[2..]] {
            self.part(part)?;
        }
        Ok(rest)
    }

    fn part(&mut self, digits: &str) -> Read<()> {
        let number = if digits.len() > 9 { None } else { digits.parse().ok() };
        self.numbers.push((number.ok_or(if digits.is_empty() { SYNTAX } else { FIELD })?, digits.len()));
        Ok(())
    }

    /// `2026-12-23`, `23.Dec.2026` or `2026/357`: the parts of a date with a separator that may repeat but stays the same,
    /// without a blank. Behind them nothing of the date is missing.
    fn divided(&mut self, text: &'a str, sign: char) -> Read<&'a str> {
        // PostgreSQL takes `12/23/2026` for the name of a time zone if there is a time or a weekday before it.
        if self.clock.is_some() || self.has_weekday {
            return Err(SYNTAX);
        }
        let mut rest = text;
        for place in 0..3 {
            let (word, next) = split(rest, |it| it.is_ascii_alphabetic());
            let month = named(MONTHS, &word.to_ascii_lowercase()).filter(|_| place == 1);
            rest = if let Some(month) = month {
                put(&mut self.month, month + 1)?;
                // PostgreSQL consumes one separator after the name, even the 2 in 2024-Feb29.
                if next.starts_with(|ch: char| ch.is_ascii_digit()) {
                    rest = &next[1..];
                    continue;
                }
                next
            } else {
                let (digits, next) = split(rest, |it| it.is_ascii_digit());
                self.part(digits)?;
                next
            };
            match rest.strip_prefix(sign) {
                Some(next) if !self.has_date() => rest = next.trim_start_matches(sign),
                None if self.has_date() => return Ok(rest),
                _ => return Err(SYNTAX),
            }
        }
        Err(SYNTAX)
    }

    /// A year and a day of it, as in `2026-357`
    fn is_day_of_year(&self) -> bool {
        self.month.is_none() && matches!(self.numbers[..], [(_, 3..), (1..=366, 3)])
    }

    /// Whether nothing is missing of its date
    fn has_date(&self) -> bool {
        let parts = self.numbers.len() + usize::from(self.month.is_some());
        self.day.is_some() || self.is_day_of_year() || parts > 2
    }

    fn word(&mut self, text: &'a str) -> Read<&'a str> {
        let (word, rest) = split(text, |it| it.is_ascii_alphabetic());
        let word = word.to_ascii_lowercase();
        let has_digit = rest.trim_start().starts_with(|it: char| it.is_ascii_digit());
        if let Some(month) = named(MONTHS, &word) {
            put(&mut self.month, month + 1)?;
            // In `Dec-23-2026` and `2026 Dec-23` nothing is missing behind the numbers either.
            let Some(next) = rest.strip_prefix(['-', '/', '.']) else { return Ok(rest) };
            let rest = self.number(next)?;
            return if self.has_date() { Ok(rest) } else { Err(SYNTAX) };
        }
        if rest.starts_with(['-', '/', '.']) {
            return self.name(text);
        }
        let place = ["yesterday", "today", "tomorrow"].iter().position(|it| *it == word);
        if let Some(place) = place.filter(|_| self.style.now != 0) {
            let today = self.style.zone.local(self.style.now).div_euclid(DAY);
            put(&mut self.day, today + place as i64 - 1)?;
        } else if word == "j" && has_digit {
            let (digits, rest) = split(rest.trim_start(), |it| it.is_ascii_digit());
            put(&mut self.day, numbers(digits, 9, false)?[0] - JULIAN)?;
            return Ok(rest);
        } else if word == "allballs" {
            put(&mut self.clock, (0, 0))?;
            put(&mut self.zone, Said::Ahead(0))?;
        } else if word == "am" || word == "pm" {
            put(&mut self.is_pm, word == "pm")?;
        } else if (word == "ad" || word == "bc") && self.has_date() {
            put(&mut self.is_bc, word == "bc")?;
        } else if named(WEEKDAYS, &word).is_some() {
            self.has_weekday = true;
        } else if word != "at" && word != "on" && !(word == "t" && self.has_date() && has_digit) {
            return self.name(text);
        }
        Ok(rest)
    }

    /// The name of a time zone, as `Europe/Oslo` or `EST5EDT`
    fn name(&mut self, text: &'a str) -> Read<&'a str> {
        let (name, rest) = split(text, |it| it.is_ascii_alphanumeric() || "+-/_.:".contains(it));
        put(&mut self.zone, Said::Name(name))?;
        if self.has_date() || self.clock.is_some() { Ok(rest) } else { Err(SYNTAX) }
    }

    /// `+01`, `-0800` or `+05:30`
    fn distance(&mut self, text: &'a str) -> Read<&'a str> {
        let (digits, rest) = split(text[1..].trim_start(), |it| it.is_ascii_digit() || it == ':');
        let mut parts = numbers(digits.strip_suffix(':').unwrap_or(digits), 9, false)?;
        if digits.len() > 2 && !digits.contains(':') {
            parts = vec![parts[0] / 100, parts[0] % 100];
        }
        parts.resize(parts.len().max(3), 0);
        let [hours, minutes, seconds] = parts[..] else { return Err(SYNTAX) };
        if self.zone.is_some() {
            return Err(SYNTAX);
        }
        if hours > 15 || minutes > 59 || seconds > 59 {
            return Err(ZONE);
        }
        let ahead = ((hours * 60 + minutes) * 60 + seconds) * SECOND;
        self.zone = Some(Said::Ahead(if text.starts_with('-') { -ahead } else { ahead }));
        Ok(rest)
    }

    /// The day that the parts of the date give together
    fn day(&self) -> Read<i64> {
        if let Some(day) = self.day {
            let is_alone = self.numbers.is_empty() && self.month.is_none() && self.is_bc.is_none();
            return if is_alone { Ok(day) } else { Err(SYNTAX) };
        }
        let order = self.style.order;
        let (year, month, day) = match (self.month, &self.numbers[..]) {
            // Beside the name of a month, the longer number is the year.
            (Some(month), [a, b]) if a.1 > 2 || b.1 < 3 && order == DateOrder::Ymd => (a, month, b.0),
            (Some(month), [a, b]) => (b, month, a.0),
            (None, [a, b, c]) if a.1 > 2 || order == DateOrder::Ymd => (a, b.0, c.0),
            (None, [a, b, c]) if order == DateOrder::Dmy => (c, b.0, a.0),
            (None, [a, b, c]) => (c, a.0, b.0),
            (None, [year, day]) if self.is_day_of_year() => (year, 1, day.0),
            _ => return Err(SYNTAX),
        };
        let year = match *year {
            // The year before 1 is 1 BC, and it is 0 here.
            (0, 3..) => return Err(FIELD),
            (year, _) if self.is_bc == Some(true) => 1 - year,
            (year, ..=2) => year + if year < 70 { 2000 } else { 1900 },
            (year, _) => year,
        };
        if month > 12 || day > 31 && !self.is_day_of_year() || month.min(day) < 1 {
            return Err(ORDER);
        }
        let days = days_of(year, month, day);
        // The 366th day of a shorter year is the first one of the next.
        let is_right = self.is_day_of_year() || date_of(days) == (year, month, day);
        if is_right { Ok(days) } else { Err(FIELD) }
    }

    /// The microseconds since the day began
    fn since_midnight(&self) -> Read<i64> {
        let (hour, rest) = self.clock.unwrap_or_default();
        let hour = match self.is_pm {
            Some(_) if hour > 12 => return Err(FIELD),
            Some(true) if hour < 12 => hour + 12,
            Some(false) if hour == 12 => 0,
            _ => hour,
        };
        // 24:00 is the end of the day, and a second 60 is the next minute.
        let micros = hour.min(25) * 3600 * SECOND + rest;
        if micros > DAY { Err(FIELD) } else { Ok(micros) }
    }
}

/// `10:30:45.5`, or `103045.5` or `1030` without colons
fn read_clock(text: &str) -> Read<(i64, i64)> {
    let (digits, rest) = split(text, |it| it.is_ascii_digit());
    match digits.len() {
        4 if rest.is_empty() => clock(&format!("{}:{}", &digits[..2], &digits[2..])),
        6 if rest != "." && !rest.starts_with(':') => {
            clock(&format!("{}:{}:{}{rest}", &digits[..2], &digits[2..4], &digits[4..]))
        }
        _ => clock(text),
    }
}

/// The hours of a clock such as `12:30:45.5`, and the microseconds of the rest. PostgreSQL takes `12:30.5` for minutes
/// and seconds.
pub(super) fn clock(text: &str) -> Read<(i64, i64)> {
    let (clock, fraction) = text.split_once('.').unwrap_or((text, ""));
    let (hour, minute, second) = match numbers(clock, 18, true)?[..] {
        [hour, minute, second] => (hour, minute, second),
        [minute, second] if clock != text => (0, minute, second),
        [hour, minute] => (hour, minute, 0),
        _ => return Err(SYNTAX),
    };
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SYNTAX);
    }
    // PostgreSQL rounds the fraction as a float, so this does too.
    let fraction: f64 = format!("0.{fraction}").parse().map_err(|_| SYNTAX)?;
    if minute > 59 || second > 60 {
        return Err(FIELD);
    }
    Ok((hour, (minute * 60 + second) * SECOND + (fraction * 1e6).round_ties_even() as i64))
}

/// The numbers between colons, each with at most this many digits
fn numbers(text: &str, most: usize, on_clock: bool) -> Read<Vec<i64>> {
    let is_number = |part: &&str| part.len() <= most && part.bytes().all(|byte| byte.is_ascii_digit());
    let field = |(index, part): (usize, &str)| {
        if on_clock && index > 0 && part.is_empty() { Some(0) } else { Some(part).filter(is_number)?.parse().ok() }
    };
    text.splitn(4, ':').enumerate().map(field).collect::<Option<_>>().ok_or(SYNTAX)
}
