//! Intervals: how they are read, printed, and counted with.

use super::date_reader::clock;
use super::float::{call, whole};
use super::numeric::{self, Numeric};
use super::time::{DAY, FIELD, SECOND, SYNTAX, Style, no_unit, print_clock, print_seconds};
use super::{Math, to_float, trim};
use crate::{Error, Value};

/// How `IntervalStyle` has an interval printed
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) enum Look {
    #[default]
    Postgres,
    Verbose,
    Sql,
    Iso,
}

/// So many months, days and microseconds. They stay apart, since a month has no certain number of days, and a day in
/// which the clocks are changed doesn't have 24 hours.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Interval {
    pub months: i32,
    pub days: i32,
    pub micros: i64,
}

/// How many bytes of a value say how long it is
const LENGTH: usize = 10;

/// The part of a value that counts when it is compared
pub fn bare(kept: &[u8]) -> &[u8] {
    &kept[..LENGTH.min(kept.len())]
}

/// The errors of a field that is too large, and of a whole that is
const WIDE_FIELD: &str = "22015";
const WIDE: &str = "22008";

/// How much one of a unit is
#[derive(Clone, Copy, PartialEq)]
enum Size {
    Months(i64),
    Days(i64),
    Micros(i64),
    /// An interval can't be written with it.
    None,
}

/// The units, how much each is, and what else they are called. PostgreSQL looks only at the first 10 letters.
const UNITS: [(&str, Size, &str); 13] = [
    ("microseconds", Size::Micros(1), "us usec usecs usecond useconds microsecon"),
    ("milliseconds", Size::Micros(1_000), "ms msec msecs msecond mseconds millisecon"),
    ("second", Size::Micros(SECOND), "s sec secs seconds"),
    ("minute", Size::Micros(60 * SECOND), "m min mins minutes"),
    ("hour", Size::Micros(3600 * SECOND), "h hr hrs hours"),
    ("day", Size::Days(1), "d days"),
    ("week", Size::Days(7), "w weeks"),
    ("month", Size::Months(1), "mon mons months"),
    ("quarter", Size::None, "qtr"),
    ("year", Size::Months(12), "y yr yrs years"),
    ("decade", Size::Months(120), "dec decs decades"),
    ("century", Size::Months(1200), "c cent centuries"),
    ("millennium", Size::Months(12_000), "mil mils millennia"),
];

fn unit(name: &str) -> Option<&'static (&'static str, Size, &'static str)> {
    let name = name.get(..10).unwrap_or(name).to_ascii_lowercase();
    UNITS.iter().find(|(first, _, others)| *first == name || others.split(' ').any(|other| other == name))
}

/// The name of a unit that messages and `extract` go by, or the text itself if it is none
pub fn unit_name(name: &str) -> &str {
    unit(name).map_or(name, |(name, ..)| name)
}

/// A word of a text, with the sign in front of it or a blank
type Word<'t> = (char, &'t str);

/// Names of letters, and numbers with all points, colons and lines in them. A name can stand right behind a number, and
/// a number, or a plus, only right behind these names, as in `1d2h`.
fn words(text: &str) -> Result<Vec<Word<'_>>, &'static str> {
    let is_blank = |it: char| it.is_ascii_whitespace() || matches!(it, '@' | ',' | '\x0b');
    let (mut words, mut rest) = (Vec::new(), text.trim_start_matches(is_blank));
    while let Some(first) = rest.chars().next() {
        let sign = if matches!(first, '+' | '-') { first } else { ' ' };
        rest = rest.trim_start_matches(is_blank);
        if sign != ' ' {
            rest = rest[1..].trim_start_matches(is_blank);
        }
        let is_name = rest.starts_with(|it: char| it.is_ascii_alphabetic());
        let is_inside =
            |it: char| if is_name { it.is_ascii_alphabetic() } else { matches!(it, '0'..='9' | '.' | ':' | '-') };
        let (word, after) = rest.split_at(rest.find(|it| !is_inside(it)).unwrap_or(rest.len()));
        let is_short = ["y", "mon", "d", "h", "m", "s", "dec"].iter().any(|short| word.eq_ignore_ascii_case(short));
        let is_wrong = is_name
            && (after.starts_with(['-', '.']) || !is_short && after.starts_with(|it| matches!(it, '0'..='9' | '+')));
        if word.is_empty() || is_wrong || sign != ' ' && !word.starts_with(|it: char| it.is_ascii_digit()) {
            return Err(SYNTAX);
        }
        // An unsigned year-month pair ends before the point. A following fraction has its own unit.
        if sign == ' '
            && let Some((pair, fraction)) = word.split_once('.')
            && pair.contains('-')
        {
            words.push((sign, pair));
            if !fraction.is_empty() {
                words.push((sign, &word[pair.len()..]));
            }
        } else {
            words.push((sign, word));
        }
        rest = after.trim_start_matches(is_blank);
    }
    Ok(words)
}

/// What the fields of a text come to. The years, the months, the days and the microseconds each have to fit.
#[derive(Default)]
struct Sum {
    years: i64,
    months: i64,
    days: i64,
    micros: i64,
    /// The units that were there. Each can only come once.
    seen: Vec<&'static str>,
}

impl Sum {
    /// Adds a number such as `-1.5` of a unit.
    fn add(&mut self, (sign, number): Word, size: Size) -> Result<(), &'static str> {
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let is_number = |it: &str| it.bytes().all(|byte| byte.is_ascii_digit());
        if !is_number(whole) || !is_number(fraction) || whole.len() + fraction.len() == 0 {
            return Err(SYNTAX);
        }
        let sign = if sign == '-' { "-" } else { "" };
        let whole: i64 = format!("{sign}0{whole}").parse().map_err(|_| WIDE_FIELD)?;
        let fraction: f64 = format!("{sign}0.{fraction}").parse().map_err(|_| SYNTAX)?;
        self.count(whole, fraction, size)
    }

    /// Adds so many of a unit. What is behind the point goes to the smaller ones.
    fn count(&mut self, whole: i64, fraction: f64, size: Size) -> Result<(), &'static str> {
        match size {
            Size::Months(1) => {
                self.months = self.months.saturating_add(whole);
                self.add_days(fraction * 30.0)?;
            }
            Size::Months(size) => {
                self.years = self.years.saturating_add(whole.saturating_mul(size / 12));
                self.months += (fraction * size as f64).round_ties_even() as i64;
            }
            Size::Days(size) => {
                self.days = self.days.saturating_add(whole.saturating_mul(size));
                self.add_days(fraction * size as f64)?;
            }
            Size::Micros(size) => {
                let micros = whole.checked_mul(size).and_then(|micros| self.micros.checked_add(micros));
                self.micros =
                    micros.and_then(|it| it.checked_add(nearest(fraction * size as f64))).ok_or(WIDE_FIELD)?;
            }
            Size::None => return Err(SYNTAX),
        }
        let fits = [self.years, self.months, self.days].iter().all(|it| i32::try_from(*it).is_ok());
        if fits { Ok(()) } else { Err(WIDE_FIELD) }
    }

    fn add_days(&mut self, days: f64) -> Result<(), &'static str> {
        let micros = nearest((days - days.trunc()) * DAY as f64);
        self.days = self.days.checked_add(days.trunc() as i64).ok_or(WIDE_FIELD)?;
        self.micros = self.micros.checked_add(micros).ok_or(WIDE_FIELD)?;
        Ok(())
    }

    /// Takes a clock such as `02:03:04.5`. As in PostgreSQL, nothing stays of the part of a day behind it, as in `1:00 0.5 days`.
    fn add_clock(&mut self, (sign, text): Word) -> Result<(), &'static str> {
        let (hour, rest) = clock(text).map_err(|code| if code == FIELD { WIDE_FIELD } else { code })?;
        let micros = hour.checked_mul(3600 * SECOND).and_then(|micros| micros.checked_add(rest)).ok_or(WIDE_FIELD)?;
        self.micros = if sign == '-' { -micros } else { micros };
        self.see(&["hour", "minute", "second", "milliseconds", "microseconds"])
    }

    /// Adds years and months such as `1-2`.
    fn add_years(&mut self, (sign, text): Word) -> Result<(), &'static str> {
        let (years, months) = text.split_once('-').filter(|_| !text.contains('.')).ok_or(SYNTAX)?;
        self.add((sign, years), Size::Months(12))?;
        self.add((sign, months), Size::Months(1))?;
        let is_wide = self.months.abs() > 11 || i32::try_from(self.years * 12 + self.months).is_err();
        if is_wide { Err(WIDE_FIELD) } else { self.see(&["month"]) }
    }

    fn see(&mut self, units: &[&'static str]) -> Result<(), &'static str> {
        let is_there = units.iter().any(|unit| self.seen.contains(unit));
        self.seen.extend(units);
        if is_there { Err(SYNTAX) } else { Ok(()) }
    }

    fn finish(self) -> Result<Interval, &'static str> {
        let months = i32::try_from(self.years * 12 + self.months).map_err(|_| WIDE)?;
        let days = i32::try_from(self.days).map_err(|_| WIDE_FIELD)?;
        Ok(Interval { months, days, micros: self.micros })
    }
}

/// The nearest whole number, and the one that is nearer to zero if two are as near
fn nearest(number: f64) -> i64 {
    let rest = number - number.trunc();
    number.trunc() as i64 + i64::from(rest > 0.5) - i64::from(rest < -0.5)
}

/// Reads a text such as `1 day 02:03:04`, `1-2`, `@ 1.5 hours ago` or `P1DT2H`. An error is only its code.
fn read(text: &str, look: Look) -> Result<Interval, &'static str> {
    match trim(text).to_ascii_lowercase().as_str() {
        "infinity" | "+infinity" => return Ok(Interval::LAST),
        "-infinity" => return Ok(Interval::FIRST),
        _ => {}
    }
    if let Some(text) = text.strip_prefix('P') {
        return read_iso(text);
    }
    let mut words = words(text)?;
    let is_ago = words.pop_if(|(_, word)| word.eq_ignore_ascii_case("ago")).is_some();
    // To the SQL standard, a line in front of everything is for everything.
    let is_behind = |(sign, _): &&mut Word| *sign == ' ';
    if look == Look::Sql
        && words.first().is_some_and(|it| it.0 == '-')
        && words.iter().filter(|it| it.0 != ' ').count() == 1
    {
        words.iter_mut().filter(is_behind).for_each(|it| it.0 = '-');
    }
    let mut sum = Sum::default();
    // A number that has no unit counts seconds at the end, and days in front of a clock.
    let mut size = (!is_ago).then_some(("second", Size::Micros(SECOND)));
    let mut is_named = false;
    for word in words.iter().rev() {
        if word.1.starts_with(|it: char| it.is_ascii_alphabetic()) {
            let (name, found, _) = unit(word.1).filter(|_| !is_named).ok_or(SYNTAX)?;
            (size, is_named) = (Some((*name, *found)), true);
        } else if word.1.contains(':') && !is_named {
            sum.add_clock(*word)?;
            size = Some(("day", Size::Days(1)));
        } else if word.1.contains('-') && !is_named {
            sum.add_years(*word)?;
            size = None;
        } else {
            let (name, size) = size.take().ok_or(SYNTAX)?;
            sum.add(*word, size)?;
            sum.see(&[name])?;
            // Seconds with a fraction have these in them.
            if name == "second" && word.1.split_once('.').is_some_and(|it| it.1.contains(|it| it != '0')) {
                sum.see(&["milliseconds", "microseconds"])?;
            }
            is_named = false;
        }
    }
    if words.is_empty() || is_named {
        return Err(SYNTAX);
    }
    if is_ago {
        (sum.years, sum.months, sum.days) = (-sum.years, -sum.months, -sum.days);
        sum.micros = sum.micros.checked_neg().ok_or(WIDE_FIELD)?;
    }
    sum.finish()
}

/// Each side of T can use unit letters, separators or a compact date or clock.
fn read_iso(text: &str) -> Result<Interval, &'static str> {
    if text.is_empty() {
        return Err(SYNTAX);
    }
    let (date, time) = text.split_once('T').unwrap_or((text, ""));
    let mut sum = Sum::default();
    iso_part(&mut sum, date, false)?;
    iso_part(&mut sum, time, true)?;
    sum.finish()
}

/// ISO numbers are read as floats, so the fraction of 2.9 is a little less than 0.9.
fn iso_number(text: &str) -> Result<(f64, &str), &'static str> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let mut rest = digits.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if let Some(after) = rest.strip_prefix(['e', 'E']) {
        let exponent = after.strip_prefix(['+', '-']).unwrap_or(after);
        rest = exponent.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let number: f64 = text[..text.len() - rest.len()].parse().map_err(|_| SYNTAX)?;
    if number.abs() > 1e15 {
        return Err(WIDE_FIELD);
    }
    Ok((number, rest))
}

fn iso_part(sum: &mut Sum, mut text: &str, clock: bool) -> Result<(), &'static str> {
    let (letters, separator) = if clock { ("HMS", ':') } else { ("YMWD", '-') };
    let mut named = false;
    while !text.is_empty() {
        let (value, rest) = iso_number(text)?;
        if rest.is_empty() || rest.starts_with(separator) {
            if named {
                return Err(SYNTAX);
            }
            let whole = text.trim_start_matches('-').bytes().take_while(u8::is_ascii_digit).count();
            return iso_fields(sum, value, rest, clock, whole);
        }
        let letter = rest.get(..1).filter(|s| letters.contains(*s)).ok_or(SYNTAX)?;
        let name = if !clock && letter == "M" { "mon" } else { letter };
        let (_, size, _) = unit(name).ok_or(SYNTAX)?;
        sum.count(value as i64, value.fract(), *size)?;
        text = &rest[1..];
        named = true;
    }
    Ok(())
}

fn iso_fields(sum: &mut Sum, mut value: f64, mut rest: &str, clock: bool, width: usize) -> Result<(), &'static str> {
    let (units, separator, compact) = if clock {
        ([Size::Micros(3600 * SECOND), Size::Micros(60 * SECOND), Size::Micros(SECOND)], ':', 6)
    } else {
        ([Size::Months(12), Size::Months(1), Size::Days(1)], '-', 8)
    };
    if width == compact && rest.is_empty() {
        let whole = value as i64;
        sum.count(whole / 10000, 0.0, units[0])?;
        sum.count(whole / 100 % 100, 0.0, units[1])?;
        // For a compact clock PostgreSQL applies the fraction to microseconds.
        sum.count(whole % 100, if clock { 0.0 } else { value.fract() }, units[2])?;
        if clock {
            sum.count(0, value.fract(), Size::Micros(1))?;
        }
        return Ok(());
    }
    for size in units {
        sum.count(value as i64, value.fract(), size)?;
        if rest.is_empty() {
            return Ok(());
        }
        (value, rest) = iso_number(rest.strip_prefix(separator).ok_or(SYNTAX)?)?;
    }
    Err(SYNTAX)
}

impl Interval {
    /// How `infinity` and `-infinity` are kept, also in the binary format
    const LAST: Interval = Interval { months: i32::MAX, days: i32::MAX, micros: i64::MAX };
    const FIRST: Interval = Interval { months: i32::MIN, days: i32::MIN, micros: i64::MIN };

    /// `infinity`, or `-infinity`
    pub fn endless(is_later: bool) -> Interval {
        if is_later { Interval::LAST } else { Interval::FIRST }
    }

    pub(crate) fn parse(text: &str, style: Style) -> Result<Interval, Error> {
        read(text, style.look).map_err(|code| match code {
            SYNTAX => Error::new(code, format!("invalid input syntax for type interval: \"{text}\"")),
            WIDE_FIELD => Error::new(code, format!("interval field value out of range: \"{text}\"")),
            _ => out_of_range(),
        })
    }

    /// Whether it is `infinity` or `-infinity`
    pub fn is_infinite(self) -> bool {
        self == Interval::LAST || self == Interval::FIRST
    }

    /// The length by which PostgreSQL compares: a month has 30 days here, and a day 24 hours.
    fn length(self) -> i128 {
        (i128::from(self.months) * 30 + i128::from(self.days)) * i128::from(DAY) + i128::from(self.micros)
    }

    /// The length first, with its sign flipped so that the bytes have the order of the numbers. Behind it stands what
    /// tells apart those that are as long, as 1 month and 30 days are.
    pub fn keep(self) -> Value {
        let mut kept = (self.length() + (1 << 79)).to_be_bytes()[6..].to_vec();
        kept.extend([self.months.to_be_bytes(), self.days.to_be_bytes()].concat());
        Value::Text(kept)
    }

    /// The interval that a value stands for, or an empty one if it stands for none
    pub fn of(value: &Value) -> Interval {
        let (length, rest) = match value {
            Value::Text(kept) if kept.len() == LENGTH + 8 => kept.split_at(LENGTH),
            _ => return Interval::default(),
        };
        let number = |bytes: &[u8]| bytes.iter().fold(0_i128, |number, byte| number << 8 | i128::from(*byte));
        let part = Interval { months: number(&rest[..4]) as i32, days: number(&rest[4..]) as i32, micros: 0 };
        Interval { micros: (number(length) - (1 << 79) - part.length()) as i64, ..part }
    }

    /// Reads PostgreSQL's binary format.
    pub fn receive(bytes: [u8; 16]) -> Interval {
        let bits = u128::from_be_bytes(bytes);
        Interval { micros: (bits >> 64) as i64, days: (bits >> 32) as i32, months: bits as i32 }
    }

    pub fn send(self) -> Vec<u8> {
        [&self.micros.to_be_bytes()[..], &self.days.to_be_bytes(), &self.months.to_be_bytes()].concat()
    }

    pub(crate) fn print(self, look: Look) -> String {
        if self.is_infinite() {
            return if self == Interval::LAST { "infinity" } else { "-infinity" }.to_string();
        }
        match look {
            Look::Postgres => self.print_postgres(),
            Look::Verbose => self.print_verbose(),
            Look::Sql => self.print_sql(),
            Look::Iso => self.print_iso(),
        }
    }

    /// The years, months, days, hours and minutes, and the microseconds that are left
    fn parts(self) -> [i64; 6] {
        let minutes = self.micros / (60 * SECOND);
        let [years, months] = [self.months / 12, self.months % 12].map(i64::from);
        [years, months, self.days.into(), minutes / 60, minutes % 60, self.micros % (60 * SECOND)]
    }

    /// `1 year 2 mons -3 days +04:05:06`. A plus shows that a part behind a negative one isn't negative too.
    fn print_postgres(self) -> String {
        let [years, months, days, ..] = self.parts();
        let (mut parts, mut was_negative) = (Vec::new(), false);
        for (count, name) in [(years, "year"), (months, "mon"), (days, "day")] {
            if count != 0 {
                let plus = if was_negative && count > 0 { "+" } else { "" };
                parts.push(format!("{plus}{count} {name}{}", if count == 1 { "" } else { "s" }));
                was_negative = count < 0;
            }
        }
        if self.micros != 0 || parts.is_empty() {
            let plus = if was_negative { "+" } else { "" };
            let sign = if self.micros < 0 { "-" } else { plus };
            parts.push(format!("{sign}{}", print_clock(self.micros.unsigned_abs(), 2)));
        }
        parts.join(" ")
    }

    /// `@ 1 year 2 mons ago`. The first part decides about `ago`, and a line is in front of what goes the other way.
    fn print_verbose(self) -> String {
        let parts = self.parts();
        let Some(first) = parts.into_iter().find(|it| *it != 0).map(i64::signum) else { return "@ 0".to_string() };
        let mut text = "@".to_string();
        for (part, name) in parts.into_iter().zip(["year", "mon", "day", "hour", "min"]).filter(|it| it.0 != 0) {
            let count = part * first;
            text += &format!(" {count} {name}{}", if count == 1 { "" } else { "s" });
        }
        let micros = parts[5] * first;
        if micros != 0 {
            let (sign, end) = (if micros < 0 { "-" } else { "" }, if micros.abs() == SECOND { "" } else { "s" });
            text += &format!(" {sign}{} sec{end}", print_seconds(micros.unsigned_abs(), 1));
        }
        if first < 0 { text + " ago" } else { text }
    }

    /// `1-2`, `3 4:05:06`, or `+1-2 -3 +4:05:06` where the standard has no way to write it
    fn print_sql(self) -> String {
        let months = self.months.unsigned_abs();
        let years = format!("{}-{}", months / 12, months % 12);
        let (days, time) = (self.days.unsigned_abs(), print_clock(self.micros.unsigned_abs(), 1));
        let signs = [self.months.into(), self.days.into(), self.micros].map(i64::signum);
        let sign = if signs.contains(&-1) { "-" } else { "" };
        if sign == "-" && signs.contains(&1) || signs[0] != 0 && signs[1..] != [0, 0] {
            let [a, b, c] = signs.map(|sign| if sign < 0 { "-" } else { "+" });
            return format!("{a}{years} {b}{days} {c}{time}");
        }
        match signs {
            [0, 0, 0] => "0".to_string(),
            [0, 0, _] => format!("{sign}{time}"),
            [0, ..] => format!("{sign}{days} {time}"),
            _ => format!("{sign}{years}"),
        }
    }

    /// `P1Y2M3DT4H5M6S`
    fn print_iso(self) -> String {
        let (mut text, parts) = ("P".to_string(), self.parts());
        for (at, (part, letter)) in parts.into_iter().zip(["Y", "M", "D", "H", "M", "S"]).enumerate() {
            if at == 3 && parts[3..] != [0, 0, 0] {
                text += "T";
            }
            let sign = if part < 0 { "-" } else { "" };
            match part.unsigned_abs() {
                0 => {}
                micros if at == 5 => text += &format!("{sign}{}S", print_seconds(micros, 1)),
                count => text += &format!("{sign}{count}{letter}"),
            }
        }
        if text == "P" { "PT0S".to_string() } else { text }
    }
}

fn out_of_range() -> Error {
    Error::new(WIDE, "interval out of range")
}

/// An interval of the three numbers, if there are all of them. The greatest and the least ones stand for infinity.
fn finite(months: Option<i32>, days: Option<i32>, micros: Option<i64>) -> Result<Interval, Error> {
    let found = months.zip(days).zip(micros).map(|((months, days), micros)| Interval { months, days, micros });
    found.filter(|it| !it.is_infinite()).ok_or_else(out_of_range)
}

impl Interval {
    /// `make_interval(years, months, weeks, days, hours, mins, secs)`, where the last ones can be left out
    pub fn made(numbers: &[i64]) -> Result<Interval, Error> {
        let number = |place: usize| numbers.get(place).copied().unwrap_or(0);
        let seconds = whole(call(Math::Times, to_float(number(6)), 1e6)?);
        let clock = (number(4) * 60 + number(5)) * 60 * SECOND;
        finite(
            i32::try_from(number(0) * 12 + number(1)).ok(),
            i32::try_from(number(2) * 7 + number(3)).ok(),
            seconds.and_then(|micros| micros.checked_add(clock)),
        )
    }

    pub fn plus(self, other: Interval) -> Result<Interval, Error> {
        match (self.is_infinite(), other.is_infinite()) {
            (true, true) if self != other => Err(out_of_range()),
            (true, _) => Ok(self),
            (_, true) => Ok(other),
            _ => finite(
                self.months.checked_add(other.months),
                self.days.checked_add(other.days),
                self.micros.checked_add(other.micros),
            ),
        }
    }

    pub fn minus(self, other: Interval) -> Result<Interval, Error> {
        if self.is_infinite() || other.is_infinite() {
            return self.plus(other.negated()?);
        }
        finite(
            self.months.checked_sub(other.months),
            self.days.checked_sub(other.days),
            self.micros.checked_sub(other.micros),
        )
    }

    pub fn negated(self) -> Result<Interval, Error> {
        match self {
            Interval::FIRST => Ok(Interval::LAST),
            Interval::LAST => Ok(Interval::FIRST),
            _ => finite(self.months.checked_neg(), self.days.checked_neg(), self.micros.checked_neg()),
        }
    }

    /// So many times as long, or the part of it that this divides it into. What is behind the point of the months goes
    /// to the days, and that of the days to the time, with PostgreSQL's way to round.
    pub fn times(self, by: f64, divides: bool) -> Result<Interval, Error> {
        if divides && by == 0.0 {
            return Err(Error::new("22012", "division by zero"));
        }
        if self.is_infinite() || by.is_nan() || by.is_infinite() && !divides {
            let sign = self.length().signum() as f64 * if by == 0.0 { 0.0 } else { by.signum() };
            let is_unclear = by.is_nan() || divides && by.is_infinite() || sign == 0.0;
            return if is_unclear { Err(out_of_range()) } else { Ok(Interval::endless(sign > 0.0)) };
        }
        let of = |number: f64| if divides { number / by } else { number * by };
        let cut = |number: f64| (number.trunc().abs() <= 2_147_483_648.0).then_some(number as i64);
        let rounded = |number: f64| (number * 1e6).round_ties_even() / 1e6;
        let (months, days) = (of(self.months.into()), of(self.days.into()));
        let (whole_months, whole_days) = cut(months).zip(cut(days)).ok_or_else(out_of_range)?;

        let more_days = rounded((months - whole_months as f64) * 30.0);
        let mut seconds = rounded((days - whole_days as f64 + more_days - more_days.trunc()) * 86_400.0);
        // Rounding can make a whole day of them, and both rests together can be more than one.
        let days = whole_days + more_days as i64 + (seconds / 86_400.0) as i64;
        seconds %= 86_400.0;
        let micros = whole(of(self.micros as f64) + seconds * 1e6);
        finite(i32::try_from(whole_months).ok(), i32::try_from(days).ok(), micros)
    }

    /// The same length with whole months of 30 days, or whole days of 24 hours, or both, where all parts go the same way:
    /// `justify_days`, `justify_hours` and `justify_interval`
    pub fn justified(self, days: bool, hours: bool) -> Result<Interval, Error> {
        if self.is_infinite() {
            return Ok(self);
        }
        let (day, month) = (i128::from(DAY), 30 * i128::from(DAY));
        let (months, rest) = (i128::from(self.months) * month, i128::from(self.days) * day);
        let micros = i128::from(self.micros);
        let (months, days, micros) = match (days, hours) {
            (true, true) => {
                let all = months + rest + micros;
                (all / month, all % month / day, all % day)
            }
            (true, false) => ((months + rest) / month, (months + rest) % month / day, micros),
            _ => (months / month, (rest + micros) / day, (rest + micros) % day),
        };
        finite(i32::try_from(months).ok(), i32::try_from(days).ok(), i64::try_from(micros).ok())
    }

    /// `date_trunc(name, interval)`, which leaves out all that is smaller than this unit
    pub fn begin(self, name: &str) -> Result<Interval, Error> {
        let months = |size: i32| Interval { months: self.months / size * size, ..Interval::default() };
        let micros = |size: i64| Interval { micros: self.micros / size * size, ..self };
        let begin = match unit(name).map(|it| (it.0, it.1)) {
            Some(("week", _)) => {
                return Err(no_unit(true, name, "interval").detail("Months usually have fractional weeks."));
            }
            Some(("quarter", _)) => months(3),
            Some((_, Size::Months(size))) => months(size as i32),
            Some((_, Size::Days(_))) => Interval { micros: 0, ..self },
            Some((_, Size::Micros(size))) => micros(size),
            _ => return Err(no_unit(name.starts_with("timezone"), name, "interval")),
        };
        Ok(if self.is_infinite() { self } else { begin })
    }

    /// A part that is a whole number
    fn part(self, name: &str) -> Result<i64, Error> {
        let [years, months, days, hours, minutes, micros] = self.parts();
        Ok(match unit_name(name) {
            "microseconds" => micros,
            "minute" => minutes,
            "hour" => hours,
            "day" => days,
            "week" => days / 7,
            "month" => months,
            "quarter" => months / 3 + if self.months < 0 { -1 } else { 1 },
            "year" => years,
            "decade" => years / 10,
            "century" => years / 100,
            "millennium" => years / 1000,
            "dow" | "isodow" | "doy" | "isoyear" | "julian" => return Err(no_unit(true, name, "interval")),
            unit => return Err(no_unit(unit.starts_with("timezone"), name, "interval")),
        })
    }

    /// Of `infinity`, only the parts that grow with it are known: the number, or `None` for NULL.
    fn endless_part(self, name: &str) -> Option<f64> {
        let grows = ["hour", "day", "year", "decade", "century", "millennium", "epoch"].contains(&unit_name(name));
        grows.then_some(if self == Interval::LAST { f64::INFINITY } else { f64::NEG_INFINITY })
    }

    /// `date_part(name, interval)`, or `None` for NULL. A year has 365.25 days here.
    pub fn date_part(self, name: &str) -> Result<Option<f64>, Error> {
        let [years, months, days, .., micros] = self.parts().map(|part| part as f64);
        let (second, fraction) = ((micros / 1e6).trunc(), micros % 1e6);
        let number = match unit_name(name) {
            "milliseconds" => second * 1e3 + fraction / 1e3,
            "second" => second + fraction / 1e6,
            "epoch" => self.micros as f64 / 1e6 + 31_557_600.0 * years + 2_592_000.0 * months + 86_400.0 * days,
            _ => self.part(name)? as f64,
        };
        Ok(if self.is_infinite() { self.endless_part(name) } else { Some(number) })
    }

    /// `extract(name FROM interval)`, or `None` for NULL
    pub fn extract(self, name: &str) -> Result<Option<Numeric>, Error> {
        let [years, months, days, .., micros] = self.parts().map(i128::from);
        // How many digits are behind the point, and the part in units of the last one
        let (places, units) = match unit_name(name) {
            "milliseconds" => (3, micros),
            "second" => (6, micros),
            "epoch" => {
                let days = i128::from(DAY) * (months * 30 + days);
                (6, years * 31_557_600 * i128::from(SECOND) + days + i128::from(self.micros))
            }
            _ => (0, self.part(name)?.into()),
        };
        let endless = || self.endless_part(name).map(Numeric::Other);
        Ok(if self.is_infinite() { endless() } else { Some(numeric::of_units(units, places)) })
    }
}
