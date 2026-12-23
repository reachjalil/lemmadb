//! Dates and timestamps: the calendar, and how they are read and printed.
//!
//! ISO dates and dates with a month name are unambiguous.

use super::interval::{Interval, Look, unit_name};
use super::numeric::{self, Numeric};
use super::zone::Zone;
use super::{Math, Type, to_float, trim};
use crate::{Error, Value};
use std::ops::RangeInclusive;

/// How DateStyle orders the fields of a short date.
#[derive(Clone, Copy, Default)]
pub(crate) enum DateOrder {
    #[default]
    Mdy,
    Dmy,
    Ymd,
}

/// What a session says about its dates and times. A definition that is kept is read as nobody's.
#[derive(Clone, Copy, Default)]
pub(crate) struct Style {
    pub order: DateOrder,
    pub zone: Zone,
    pub look: Look,
    /// When its transaction began, and when the client's message came
    pub now: i64,
    pub came: i64,
}

/// The microseconds of a second, and of a day
pub const SECOND: i64 = 1_000_000;
pub const DAY: i64 = 86_400 * SECOND;
/// The day 1970-01-01, where other clocks begin
pub const EPOCH: i64 = -10_957;

/// PostgreSQL's calendar begins with 4714-11-24 BC. A date can be up to 5874897-12-31.
pub const DATES: RangeInclusive<i64> = -2_451_545..=2_145_031_948;
/// The timestamps begin on the same day and end with the year 294276.
pub const MOMENTS: RangeInclusive<i64> = -2_451_545 * DAY..=106_751_983 * DAY - 1;

/// The errors of a text that isn't a date, of a field that is out of range, and of a time zone that is
pub(super) const SYNTAX: &str = "22007";
pub(super) const FIELD: &str = "22008";
const ZONE: &str = "22009";

impl Type {
    /// A date in days, or a timestamp in microseconds
    pub(super) fn parse_time(self, text: &str, style: Style) -> Result<i64, Error> {
        let word = trim(text);
        let (days, micros, zone) = match word.to_ascii_lowercase().as_str() {
            "infinity" | "+infinity" => return Ok(self.infinity()),
            "-infinity" => return Ok(!self.infinity()),
            "epoch" => (EPOCH, 0, "Z"),
            _ => read_moment(word, style.order).map_err(|code| self.wrong_time(code, text))?,
        };
        // No zone is far enough from UTC to bring a time back that is more than a day outside.
        let is_near = |local: &i64| (MOMENTS.start() - DAY..=MOMENTS.end() + DAY).contains(local);
        let local = days.checked_mul(DAY).and_then(|start| start.checked_add(micros)).filter(is_near);
        // PostgreSQL ignores a time zone where the type has none, and a time where it has none. But it reads them.
        let moment = self.moment_of(local.unwrap_or(0), zone, style.zone, text)?;
        let number = match self {
            Type::Date => Some(days),
            Type::Timestamp(_) => local,
            _ => local.and(Some(moment)),
        };
        let number = number.filter(|number| self.range().contains(number));
        number.ok_or_else(|| Error::new(FIELD, format!("{}: \"{text}\"", self.out_of_range().message)))
    }

    /// The moment when the clocks show a time, in the zone that stands behind it in a text or in that of the session
    fn moment_of(self, local: i64, zone: &str, session: Zone, text: &str) -> Result<i64, Error> {
        let wrong = |code| self.wrong_time(code, text);
        match zone.bytes().next() {
            None => Ok(session.moment(local)),
            Some(b'+' | b'-') => Ok(local - read_distance(zone).map_err(wrong)?),
            Some(first) if first.is_ascii_alphabetic() => {
                let (name, rest) = zone.split_once(' ').unwrap_or((zone, ""));
                let found = session.named(&name.to_ascii_lowercase(), session.moment(local));
                // To PostgreSQL, letters alone are no name of a zone unless there is one.
                let is_word = name.bytes().all(|byte| byte.is_ascii_alphabetic() || byte == b'_');
                let zone = found.map_err(|error| if is_word { wrong(SYNTAX) } else { error })?;
                if rest.is_empty() { Ok(zone.moment(local)) } else { Err(wrong(SYNTAX)) }
            }
            Some(_) => Err(wrong(SYNTAX)),
        }
    }

    /// The zone whose clocks show the values of the type. A timestamp has none, and that is the same as UTC.
    fn zone(self, session: Zone) -> Zone {
        if let Type::Timestamptz(_) = self { session } else { Zone::default() }
    }

    /// The day of a value and the microseconds since it began, by the clocks of the session
    fn day_and_clock(self, value: i64, session: Zone) -> (i64, i64) {
        let local = self.zone(session).local(value);
        if self == Type::Date { (value, 0) } else { (local.div_euclid(DAY), local.rem_euclid(DAY)) }
    }

    /// A value of one of the three types as another of them, by what the clocks of the session show
    pub(crate) fn turn(self, to: Type, value: i64, session: Zone) -> Result<i64, Error> {
        if self.plain() == to.plain() {
            return Ok(value);
        }
        let local = if self == Type::Date { midnight(value)? } else { self.zone(session).local(value) };
        Ok(if to == Type::Date { day_of(local) } else { to.zone(session).moment(local) })
    }

    fn wrong_time(self, code: &'static str, text: &str) -> Error {
        let name = if let Type::Timestamp(_) = self { "timestamp" } else { self.name() };
        match code {
            SYNTAX => Error::new(code, format!("invalid input syntax for type {name}: \"{text}\""))
                .hint("LemmaDB reads the ISO form, such as 2024-02-29 or 2024-02-29 12:30:00+01."),
            ZONE => Error::new(code, format!("time zone displacement out of range: \"{text}\"")),
            _ => Error::new(code, format!("date/time field value out of range: \"{text}\"")),
        }
    }

    /// How `infinity` is kept, which is the greatest number of the binary format. The least one has every bit
    /// flipped, and is `-infinity`.
    fn infinity(self) -> i64 {
        if self == Type::Date { i32::MAX.into() } else { i64::MAX }
    }

    /// Whether a date or a timestamp is `infinity` or `-infinity`. Neither is a day of the calendar.
    pub fn is_infinite(self, number: i64) -> bool {
        self.is_time() && (number == self.infinity() || number == !self.infinity())
    }

    pub(super) fn print_time(self, number: i64, session: Zone) -> String {
        if self.is_infinite(number) {
            return if number > 0 { "infinity" } else { "-infinity" }.to_string();
        }
        let (days, clock) = self.day_and_clock(number, session);
        let clock = if self == Type::Date { String::new() } else { format!(" {}", print_clock(clock as u64, 2)) };
        let zone = if let Type::Timestamptz(_) = self { session.shown(number) } else { String::new() };
        let (year, month, day) = date_of(days);
        let (year, era) = if year > 0 { (year, "") } else { (1 - year, " BC") };
        format!("{year:04}-{month:02}-{day:02}{clock}{zone}{era}")
    }
}

/// Rounds microseconds to so many digits of a second. A half goes away from the beginning of 2000, on both sides of it.
pub(super) fn round(micros: i64, places: u8) -> i64 {
    let unit = 10_i64.pow(6 - u32::from(places));
    micros.saturating_add(micros.signum() * (unit / 2)) / unit * unit
}

/// How many days a date is after 2000-01-01. The year before 1, which is 1 BC, is 0 here.
pub fn days_of(year: i64, month: i64, day: i64) -> i64 {
    // Years begin with March here, so that a leap day is the last of its year.
    let year = if month < 3 { year - 1 } else { year };
    let month = (month + 9) % 12;
    let leap_days = year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    365 * year + leap_days + (153 * month + 2) / 5 + day - 730_426
}

/// The year, the month and the day of the date that is this many days after 2000-01-01
pub fn date_of(days: i64) -> (i64, i64, i64) {
    // The calendar repeats itself after 400 years, which have 146,097 days.
    let (cycles, days) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    // This starts with the right year or a little after it.
    let mut year = 2001 + 400 * days / 146_097;
    while days < days_of(year, 1, 1) {
        year -= 1;
    }
    let month = (2..=12).rev().find(|month| days >= days_of(year, *month, 1)).unwrap_or(1);
    (year + 400 * cycles, month, days - days_of(year, month, 1) + 1)
}

/// The day that a timestamp is in, as a cast to `date` gives it
pub fn day_of(micros: i64) -> i64 {
    match micros {
        i64::MIN | i64::MAX => micros.clamp(i32::MIN.into(), i32::MAX.into()),
        _ => micros.div_euclid(DAY),
    }
}

/// The start of a day, as a cast to `timestamp` gives it. A date can be too late for one.
pub fn midnight(days: i64) -> Result<i64, Error> {
    if Type::Date.is_infinite(days) {
        return Ok(if days > 0 { i64::MAX } else { i64::MIN });
    }
    let micros = days.checked_mul(DAY).filter(|micros| MOMENTS.contains(micros));
    micros.ok_or_else(|| Error::new(FIELD, "date out of range for timestamp"))
}

/// The same for a comparison. There the days that are too late come behind the last timestamp, in their order.
pub fn moment(days: i64, zone: Zone) -> i64 {
    midnight(days).map_or(MOMENTS.end() + days - MOMENTS.end() / DAY, |local| zone.moment(local))
}

/// A part that is a whole number, of a day, of the microseconds since it began, and of the seconds ahead of UTC
fn whole_part(name: &str, days: i64, clock: i64, ahead: i64) -> Option<i64> {
    let (year, month, day) = date_of(days);
    let monday = monday(days);
    // A week belongs to the year that has its Thursday.
    let week_year = date_of(monday + 3).0;
    let counted = |year: i64| if year > 0 { year } else { year - 1 };
    Some(match name {
        "microseconds" => clock % 60_000_000,
        "minute" => clock / 60_000_000 % 60,
        "hour" => clock / 3_600_000_000,
        "day" => day,
        "week" => (monday + 3 - days_of(week_year, 1, 1)) / 7 + 1,
        "month" => month,
        "quarter" => (month + 2) / 3,
        "year" => counted(year),
        // The first century and the first millennium begin with the year 1, and a decade with a year that ends with 0.
        "decade" => year.div_euclid(10),
        "century" | "millennium" => {
            let size = if name == "century" { 100 } else { 1000 };
            counted((year - 1).div_euclid(size) + 1)
        }
        "isoyear" => counted(week_year),
        "dow" => (days - monday + 1) % 7,
        "isodow" => days - monday + 1,
        "doy" => days - days_of(year, 1, 1) + 1,
        "timezone" => ahead,
        "timezone_hour" => ahead / 3600,
        "timezone_minute" => ahead / 60 % 60,
        _ => return None,
    })
}

/// The parts of an infinite time that are known
const ENDLESS: [&str; 7] = ["year", "isoyear", "decade", "century", "millennium", "julian", "epoch"];

/// The Monday of the week that a day is in
fn monday(days: i64) -> i64 {
    days - (days + 5).rem_euclid(7)
}

/// The error for a unit that a type doesn't have, or that nothing has
pub(super) fn no_unit(is_known: bool, name: &str, kind: &str) -> Error {
    let (code, what) = if is_known { ("0A000", "supported") } else { ("22023", "recognized") };
    Error::new(code, format!("unit \"{name}\" not {what} for type {kind}"))
}

impl Type {
    /// A part that is a whole number, if the type has it
    fn whole(self, name: &str, value: i64, zone: Zone) -> Result<i64, Error> {
        let unit = unit_name(name);
        let is_of_clock = matches!(unit, "microseconds" | "milliseconds" | "second" | "minute" | "hour");
        let is_of_zone = matches!(unit, "timezone" | "timezone_hour" | "timezone_minute");
        if is_of_clock && self == Type::Date || is_of_zone && !matches!(self, Type::Timestamptz(_)) {
            return Err(no_unit(true, name, self.name()));
        }
        if unit == "julian" {
            return Err(Error::unsupported("the unit \"julian\""));
        }
        let (days, clock) = self.day_and_clock(value, zone);
        whole_part(unit, days, clock, zone.ahead(value)).ok_or_else(|| no_unit(false, name, self.name()))
    }

    /// `date_part(name, value)`, or `None` for NULL. Of `infinity`, only the parts that grow with the time are known.
    pub fn date_part(self, name: &str, value: i64, session: Zone) -> Result<Option<f64>, Error> {
        let zone = self.zone(session);
        let (_, clock) = self.day_and_clock(value, zone);
        let (second, fraction) = ((clock / SECOND % 60) as f64, (clock % SECOND) as f64);
        let since = |epoch: i64| value.checked_sub(epoch).map_or(value as f64 - epoch as f64, |since| since as f64);
        let unit = unit_name(name);
        let number = match unit {
            "milliseconds" => second * 1e3 + fraction / 1e3,
            "second" => second + fraction / 1e6,
            "epoch" => since(EPOCH * DAY) / 1e6,
            _ => self.whole(name, value, zone)? as f64,
        };
        Ok(match unit {
            unit if ENDLESS.contains(&unit) && self.is_infinite(value) => Some(f64::INFINITY.copysign(value as f64)),
            _ => (!self.is_infinite(value)).then_some(number),
        })
    }

    /// `EXTRACT(name FROM value)`, or `None` for NULL. Of `infinity`, only the parts that grow with the time are known.
    pub fn extract(self, name: &str, value: i64, session: Zone) -> Result<Option<Numeric>, Error> {
        let zone = self.zone(session);
        let clock = i128::from(self.day_and_clock(value, zone).1 % (60 * SECOND));
        // How many digits are behind the point, and the part in units of the last one
        let unit = unit_name(name);
        let (places, units) = match unit {
            "milliseconds" if self != Type::Date => (3, clock),
            "second" if self != Type::Date => (6, clock),
            "epoch" if self == Type::Date => (0, i128::from((value - EPOCH) * (DAY / SECOND))),
            "epoch" => {
                let units = i128::from(value) - i128::from(EPOCH * DAY);
                // PostgreSQL works with only four places if this doesn't fit into 64 bits, which is from the year 294247 on.
                (6, if units < i128::from(i64::MAX) { units } else { (units + 50) / 100 * 100 })
            }
            _ => (0, i128::from(self.whole(name, value, zone)?)),
        };
        Ok(match unit {
            unit if ENDLESS.contains(&unit) && self.is_infinite(value) => {
                Some(Numeric::Other(f64::INFINITY.copysign(value as f64)))
            }
            _ => (!self.is_infinite(value)).then(|| numeric::of_units(units, places)),
        })
    }

    /// `date_trunc(name, moment)`, which is when the year, the week, the minute and so on began, by the clocks of the zone
    pub fn begin(self, name: &str, moment: i64, zone: Zone) -> Result<i64, Error> {
        let zone = self.zone(zone);
        let (days, clock) = self.day_and_clock(moment, zone);
        let (year, month, _) = date_of(days);
        let (day, step) = match unit_name(name) {
            "microseconds" => (days, 1),
            "milliseconds" => (days, 1_000),
            "second" => (days, 1_000_000),
            "minute" => (days, 60_000_000),
            "hour" => (days, 3_600_000_000),
            "day" => (days, DAY),
            "week" => (monday(days), DAY),
            "month" => (days_of(year, month, 1), DAY),
            "quarter" => (days_of(year, (month - 1) / 3 * 3 + 1, 1), DAY),
            "year" => (days_of(year, 1, 1), DAY),
            "decade" => (days_of(year.div_euclid(10) * 10, 1, 1), DAY),
            "century" => (days_of((year - 1).div_euclid(100) * 100 + 1, 1, 1), DAY),
            "millennium" => (days_of((year - 1).div_euclid(1000) * 1000 + 1, 1, 1), DAY),
            unit => return Err(no_unit(unit.starts_with("timezone"), name, self.name())),
        };
        if self.is_infinite(moment) {
            return Ok(moment);
        }
        let begin = day * DAY + clock / step * step;
        // An hour can come twice in a day, and its minutes stay in the one that they are in.
        Ok(if step == DAY { zone.moment(begin) } else { begin - zone.ahead(moment) * SECOND })
    }
}

/// Counting with intervals
impl Type {
    /// What an operator gives for a moment and an interval, for two moments, for two intervals, or for one and a number
    pub(crate) fn on_times(self, math: Math, a: &Value, b: &Value, session: Zone) -> Result<Value, Error> {
        let (one, other) = (|| Interval::of(a), || Interval::of(b));
        Ok(match (math, a, b) {
            (Math::Negate, ..) => one().negated()?.keep(),
            (Math::Plus, Value::Int(at), _) => Value::Int(self.later(*at, other(), session)?),
            (_, Value::Int(at), Value::Int(from)) => self.since(*at, *from)?.keep(),
            (_, Value::Int(at), _) => Value::Int(self.later(*at, other().negated()?, session)?),
            (Math::Plus, ..) => one().plus(other())?.keep(),
            (Math::Minus, ..) => one().minus(other())?.keep(),
            (_, _, Value::Int(by)) => one().times(to_float(*by), math == Math::Divide)?.keep(),
            _ => Value::Null,
        })
    }

    /// The moment when the clocks of a zone show a day and a time, if the type has it
    fn on_day(self, day: i64, clock: i64, zone: Zone) -> Result<i64, Error> {
        let moment = day.checked_mul(DAY).and_then(|start| start.checked_add(clock)).map(|local| zone.moment(local));
        moment.filter(|moment| self.range().contains(moment)).ok_or_else(|| self.out_of_range())
    }

    /// A moment that is so much later. The months count first, and then the days, both by the clocks of the zone. The 31st
    /// becomes the last day of a month that has none.
    fn later(self, at: i64, by: Interval, session: Zone) -> Result<i64, Error> {
        match (self.is_infinite(at), by.is_infinite()) {
            (true, true) if (at > 0) != (by.days > 0) => return Err(self.out_of_range()),
            (true, _) => return Ok(at),
            (_, true) => return Ok(if by.days > 0 { self.infinity() } else { !self.infinity() }),
            _ => {}
        }
        let (mut at, zone) = (at, self.zone(session));
        if by.months != 0 {
            let (days, clock) = self.day_and_clock(at, session);
            let (year, month, day) = date_of(days);
            let months = year * 12 + month - 1 + i64::from(by.months);
            let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
            at = self.on_day(days_of(year, month, day.min(days_in(year, month))), clock, zone)?;
        }
        if by.days != 0 {
            let (days, clock) = self.day_and_clock(at, session);
            at = self.on_day(days + i64::from(by.days), clock, zone)?;
        }
        let at = at.checked_add(by.micros).filter(|at| self.range().contains(at));
        at.ok_or_else(|| self.out_of_range())
    }

    /// How long a moment is after another one, in days of 24 hours
    fn since(self, at: i64, from: i64) -> Result<Interval, Error> {
        if let Some(endless) = self.endless(at, from) {
            return endless;
        }
        let micros = at.checked_sub(from).ok_or_else(|| Error::new(FIELD, "interval out of range"))?;
        Ok(Interval { months: 0, days: (micros / DAY) as i32, micros: micros % DAY })
    }

    /// The same if one of them is infinite
    fn endless(self, at: i64, from: i64) -> Option<Result<Interval, Error>> {
        let interval = |at: i64| if self.is_infinite(at) { Interval::endless(at > 0) } else { Interval::default() };
        let is_one = self.is_infinite(at) || self.is_infinite(from);
        is_one.then(|| {
            if at == from {
                Err(Error::new(FIELD, "interval out of range"))
            } else {
                interval(at).minus(interval(from))
            }
        })
    }

    /// `age(at, from)`: how many months, days and microseconds are between two days and times, by the clocks of the zone
    pub fn age(self, at: i64, from: i64, session: Zone) -> Result<Interval, Error> {
        if let Some(endless) = self.endless(at, from) {
            return endless;
        }
        if at < from {
            return self.age(from, at, session)?.negated();
        }
        let ((day, clock), (first, start)) = (self.day_and_clock(at, session), self.day_and_clock(from, session));
        let ((year, month, day), (first_year, first_month, first_day)) = (date_of(day), date_of(first));
        let (mut months, mut days, mut micros) =
            ((year - first_year) * 12 + month - first_month, day - first_day, clock - start);
        if micros < 0 {
            (days, micros) = (days - 1, micros + DAY);
        }
        // The month that isn't over is as long as the one of the earlier day.
        if days < 0 {
            (months, days) = (months - 1, days + days_in(first_year, first_month));
        }
        Ok(Interval { months: months as i32, days: days as i32, micros })
    }
}

/// How many days a month has
fn days_in(year: i64, month: i64) -> i64 {
    days_of(year + month / 12, month % 12 + 1, 1) - days_of(year, month, 1)
}

/// The day, the microseconds since it began, and the time zone in a text such as `0044-03-15 12:30:00.5+01 BC`. An error
/// is only its code.
fn read_moment(text: &str, order: DateOrder) -> Result<(i64, i64, &str), &'static str> {
    let (text, is_bc) = match text.strip_suffix(" BC").or(text.strip_suffix(" bc")) {
        Some(rest) => (rest.trim_end(), true),
        None => (text, false),
    };
    let (year, month, day, time) = read_date(text, order)?;
    let (micros, zone) = read_time(time.trim_start())?;

    // A day that its month doesn't have comes out as another one. There is no year 0 either.
    let date = (if is_bc { 1 - year } else { year }, month, day);
    let days = days_of(date.0, month, day);
    if year == 0 || date_of(days) != date { Err(FIELD) } else { Ok((days, micros, zone)) }
}

fn read_date(text: &str, order: DateOrder) -> Result<(i64, i64, i64, &str), &'static str> {
    if text.starts_with(|c: char| c.is_ascii_alphabetic()) {
        let (name, rest) = text.split_once(' ').ok_or(SYNTAX)?;
        let months = [
            "january",
            "february",
            "march",
            "april",
            "may",
            "june",
            "july",
            "august",
            "september",
            "october",
            "november",
            "december",
        ];
        let month = months.iter().position(|m| name.eq_ignore_ascii_case(m) || name.eq_ignore_ascii_case(&m[..3]));
        let (day, rest) = rest.trim_start().split_once(' ').ok_or(SYNTAX)?;
        let day = day.strip_suffix(',').unwrap_or(day);
        let rest = rest.trim_start();
        let (year, time) = rest.split_once(' ').unwrap_or((rest, ""));
        return Ok((read_year(year)?, month.ok_or(SYNTAX)? as i64 + 1, field(day, 2)?, time));
    }
    let (date, time) = text.split_once(['T', 't', ' ']).unwrap_or((text, ""));
    // Behind a blank a time zone can stand alone, but not behind a T.
    if text[date.len()..].starts_with(['T', 't']) && !time.starts_with(|it: char| it.is_ascii_digit()) {
        return Err(SYNTAX);
    }
    if date.contains('/') {
        let (year, month, day) = slash_date(date, order)?;
        return Ok((year, month, day, time));
    }
    let (year, rest) = date.split_once('-').ok_or(SYNTAX)?;
    let [month, day] = numbers(rest, '-', 2)?[..] else { return Err(SYNTAX) };
    Ok((read_year(year)?, month, day, time))
}

fn slash_date(date: &str, order: DateOrder) -> Result<(i64, i64, i64), &'static str> {
    let (a, rest) = date.split_once('/').ok_or(SYNTAX)?;
    let (b, c) = rest.split_once('/').ok_or(SYNTAX)?;
    let (year, month, day) = match order {
        _ if a.len() >= 4 => (a, b, c),
        DateOrder::Mdy => (c, a, b),
        DateOrder::Dmy => (c, b, a),
        DateOrder::Ymd => (a, b, c),
    };
    let year = if year.len() == 2 {
        let short = field(year, 2)?;
        short + if short < 70 { 2000 } else { 1900 }
    } else {
        read_year(year)?
    };
    Ok((year, field(month, 2)?, field(day, 2)?))
}

fn read_year(text: &str) -> Result<i64, &'static str> {
    if text.len() < 4 {
        return Err(SYNTAX);
    }
    field(text, 9)
}

fn field(text: &str, most: usize) -> Result<i64, &'static str> {
    if text.len() > most || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SYNTAX);
    }
    text.parse().map_err(|_| SYNTAX)
}

fn read_time(text: &str) -> Result<(i64, &str), &'static str> {
    let is_clock = |it: char| matches!(it, '0'..='9' | ':' | '.');
    // A date can have a time zone and no time.
    let (clock, rest) = match text.split_at(text.find(|it| !is_clock(it)).unwrap_or(text.len())) {
        ("", rest) => ("0:0", rest),
        both => both,
    };
    let rest = rest.trim_start();
    let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
    let pm = word.eq_ignore_ascii_case("pm");
    let meridian = pm || word.eq_ignore_ascii_case("am");
    let zone = if meridian { after.trim_start() } else { rest };
    Ok((read_clock(clock, meridian.then_some(pm))?, zone))
}

/// The numbers between the separators, each with at most this many digits
fn numbers(text: &str, separator: char, most: usize) -> Result<Vec<i64>, &'static str> {
    text.split(separator).map(|part| field(part, most)).collect()
}

/// The hours of a clock such as `12:30:45.5`, and the microseconds of the rest. PostgreSQL takes `12:30.5` for minutes
/// and seconds.
pub(super) fn clock(text: &str) -> Result<(i64, i64), &'static str> {
    let (clock, fraction) = text.split_once('.').unwrap_or((text, ""));
    let (hour, minute, second) = match numbers(clock, ':', 18)?[..] {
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

fn read_clock(text: &str, pm: Option<bool>) -> Result<i64, &'static str> {
    let (hour, rest) = clock(text)?;
    let hour = match pm {
        Some(_) if hour > 12 => return Err(FIELD),
        Some(true) if hour < 12 => hour + 12,
        Some(false) if hour == 12 => 0,
        _ => hour,
    };
    // 24:00 is the end of the day, and a second 60 is the next minute.
    let micros = hour.min(25) * 3600 * SECOND + rest;
    if micros > DAY { Err(FIELD) } else { Ok(micros) }
}

/// How far ahead of UTC a time zone such as `+05:30` is
fn read_distance(text: &str) -> Result<i64, &'static str> {
    let (sign, digits) = text.split_at(1);
    let mut parts = numbers(digits, ':', 2)?;
    if parts.len() > 3 {
        return Err(SYNTAX);
    }
    parts.resize(3, 0);
    if parts[0] > 15 || parts[1] > 59 || parts[2] > 59 {
        return Err(ZONE);
    }
    Ok(if sign == "-" { -1 } else { 1 } * ((parts[0] * 60 + parts[1]) * 60 + parts[2]) * SECOND)
}

/// Hours of at least so many digits, minutes and seconds
pub(super) fn print_clock(micros: u64, width: usize) -> String {
    let minutes = micros / (60 * SECOND as u64);
    let seconds = print_seconds(micros % (60 * SECOND as u64), 2);
    format!("{:0width$}:{:02}:{seconds}", minutes / 60, minutes % 60)
}

/// Seconds, with as many digits behind the point as they need
pub(super) fn print_seconds(micros: u64, width: usize) -> String {
    let text = format!("{:0width$}.{:06}", micros / SECOND as u64, micros % SECOND as u64);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}
