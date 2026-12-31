//! Dates, times of day and timestamps: the calendar, the parts of a moment, and what is a month or a day later.

use super::date_reader::{Said, read, read_time};
use super::interval::{Interval, Look, unit_name};
use super::numeric::{self, Numeric};
use super::zone::Zone;
use super::{Clock, Math, TIMESTAMP, TIMESTAMPTZ, Type, float::short, to_float, trim};
use crate::{Error, Value};
use std::ops::RangeInclusive;

/// How DateStyle orders the fields of a short date.
#[derive(Clone, Copy, Default, PartialEq)]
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
    pub sql_date: bool,
    pub escape_bytes: bool,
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
pub(super) const ZONE: &str = "22009";
/// The error of a field, too, when a month or a day never exists, as in `23/12/2026` read with the month first
pub(super) const ORDER: &str = "DateStyle";

impl Type {
    /// A date in days, or a time or a timestamp in microseconds
    pub(super) fn parse_time(self, text: &str, style: Style) -> Result<i64, Error> {
        let (word, has_day) = (trim(text), self.is_time());
        let (days, micros, zone) = match word.to_ascii_lowercase().as_str() {
            value if has_day && trim(value.strip_prefix(['+', '-']).unwrap_or(value)) == "infinity" => {
                return Ok(if value.starts_with('-') { !self.infinity() } else { self.infinity() });
            }
            "now" | "now()" if style.now != 0 => return TIMESTAMPTZ.turn(self, style.now, style.zone),
            "epoch" if has_day => (EPOCH, 0, Some(Said::Ahead(0))),
            _ => {
                let read = if has_day { read } else { read_time };
                read(word, style).map_err(|code| self.wrong_time(code, text))?
            }
        };
        // No zone is far enough from UTC to bring a time back that is more than a day outside.
        let is_near = |local: &i64| (MOMENTS.start() - DAY..=MOMENTS.end() + DAY).contains(local);
        let local = days.checked_mul(DAY).and_then(|start| start.checked_add(micros)).filter(is_near);
        // PostgreSQL ignores a time zone where the type has none, and a time where it has none. But it reads them.
        let moment = self.moment_of(local.unwrap_or(0), zone, style.zone, text)?;
        let number = match self {
            Type::Date => Some(days),
            Type::Time(_) => Some(micros),
            Type::Timetz(_) => {
                let local = local.ok_or_else(|| self.wrong_time(FIELD, text))?;
                let west = (moment - local) / SECOND;
                return Clock { local: micros, west }.keep(None);
            }
            Type::Timestamp(_) => local,
            _ => local.and(Some(moment)),
        };
        let number = number.filter(|number| self.range().contains(number));
        number.ok_or_else(|| Error::new(FIELD, format!("{}: \"{text}\"", self.out_of_range().message)))
    }

    /// The moment when the clocks show a time, in the zone that stands behind it in a text or in that of the session
    fn moment_of(self, local: i64, zone: Option<Said>, session: Zone, text: &str) -> Result<i64, Error> {
        match zone {
            None => Ok(session.moment(local)),
            Some(Said::Ahead(ahead)) => Ok(local - ahead),
            Some(Said::Name(name)) => {
                let found = session.named(&name.to_ascii_lowercase(), session.moment(local));
                // To PostgreSQL, letters alone are no name of a zone unless there is one.
                let is_word = name.bytes().all(|byte| byte.is_ascii_alphabetic() || byte == b'_');
                Ok(found.map_err(|error| if is_word { self.wrong_time(SYNTAX, text) } else { error })?.moment(local))
            }
        }
    }

    /// The zone whose clocks show the values of the type. Most have none, and that is the same as UTC.
    fn zone(self, session: Zone) -> Zone {
        if let Type::Timestamptz(_) = self { session } else { Zone::default() }
    }

    /// The day of a value and the microseconds since it began, by the clocks of the session
    fn day_and_clock(self, value: i64, session: Zone) -> (i64, i64) {
        let local = self.zone(session).local(value);
        match self {
            Type::Date => (value, 0),
            // 24:00 is still the same day.
            Type::Time(_) => (0, value),
            Type::Timetz(_) => (0, Clock::of(value).local),
            _ => (local.div_euclid(DAY), local.rem_euclid(DAY)),
        }
    }

    /// A date or a timestamp as another of these types, or as a time of day, by what the clocks of the session show
    pub(crate) fn turn(self, to: Type, value: i64, session: Zone) -> Result<i64, Error> {
        if self.plain() == to.plain() {
            return Ok(value);
        }
        let local = if self == Type::Date { midnight(value)? } else { self.zone(session).local(value) };
        Ok(match to {
            Type::Date => day_of(local),
            Type::Time(_) if matches!(self, Type::Timetz(_)) => Clock::of(value).local,
            Type::Time(_) => local.rem_euclid(DAY),
            Type::Timetz(_) => Clock { local: local.rem_euclid(DAY), west: -session.ahead(value) }.keep(None)?,
            _ => to.zone(session).moment(local),
        })
    }

    /// A time of day as an interval, or a time of day of a moment or an interval. Nothing shows the time at `infinity`.
    pub(crate) fn turn_clock(self, to: Type, value: &Value, session: Zone) -> Result<Value, Error> {
        Ok(match value {
            Value::Int(micros) if to == Type::Interval => Interval { micros: *micros, ..Interval::default() }.keep(),
            Value::Int(moment) if self.is_infinite(*moment) => Value::Null,
            Value::Int(moment) => Value::Int(self.turn(to, *moment, session)?),
            _ if Interval::of(value).is_infinite() => {
                return Err(Error::new(FIELD, "cannot convert infinite interval to time"));
            }
            _ => Value::Int(Interval::of(value).micros.rem_euclid(DAY)),
        })
    }

    fn wrong_time(self, code: &'static str, text: &str) -> Error {
        // Here PostgreSQL leaves this out, and `with time zone` it doesn't.
        let name = self.name().trim_end_matches(" without time zone");
        match code {
            SYNTAX => Error::new(code, format!("invalid input syntax for type {name}: \"{text}\"")),
            ZONE => Error::new(code, format!("time zone displacement out of range: \"{text}\"")),
            ORDER => self.wrong_time(FIELD, text).hint("Perhaps you need a different \"DateStyle\" setting."),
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

    pub(super) fn print_time(self, number: i64, style: Style) -> String {
        let session = style.zone;
        if self.is_infinite(number) {
            return if number > 0 { "infinity" } else { "-infinity" }.to_string();
        }
        let (days, clock) = self.day_and_clock(number, session);
        let clock = if self == Type::Date { String::new() } else { format!(" {}", print_clock(clock as u64, 2)) };
        let zone = if let Type::Timestamptz(_) = self { session.shown(number) } else { String::new() };
        let (year, month, day) = date_of(days);
        let (year, era) = if year > 0 { (year, "") } else { (1 - year, " BC") };
        if style.sql_date {
            let (a, b) = if style.order == DateOrder::Dmy { (day, month) } else { (month, day) };
            let suffix = if zone.is_empty() { String::new() } else { session.abbreviation(number) };
            return format!("{a:02}/{b:02}/{year:04}{clock}{suffix}{era}");
        }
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
        let (days, clock) = self.day_and_clock(value, zone);
        let ahead = if matches!(self, Type::Timetz(_)) { -Clock::of(value).west } else { zone.ahead(value) };
        let part = whole_part(unit, days, clock, ahead);
        let has_it = match self {
            Type::Date => !is_of_clock && !is_of_zone,
            Type::Time(_) => is_of_clock,
            Type::Timetz(_) => is_of_clock || is_of_zone,
            _ => !is_of_zone || matches!(self, Type::Timestamptz(_)),
        };
        if unit == "julian" {
            return Err(Error::unsupported("the unit \"julian\""));
        }
        part.filter(|_| has_it).ok_or_else(|| no_unit(part.is_some() || is_of_clock, name, self.name()))
    }

    /// The moment that `epoch` counts from. For a time of day it is midnight.
    fn epoch(self) -> i64 {
        if self.is_time() { EPOCH * DAY } else { 0 }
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
            "epoch" if matches!(self, Type::Timetz(_)) => Clock::of(value).utc() as f64 / 1e6,
            "epoch" => since(self.epoch()) / 1e6,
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
            "epoch" if matches!(self, Type::Timetz(_)) => (6, i128::from(Clock::of(value).utc())),
            "epoch" if self == Type::Date => (0, i128::from((value - EPOCH) * (DAY / SECOND))),
            "epoch" => {
                let units = i128::from(value) - i128::from(self.epoch());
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

/// The day of a year, a month and a day, and how PostgreSQL's errors write it. The year -44 is 44 BC, and none is 0.
fn day_from(year: i64, month: i64, day: i64) -> Result<(i64, String), Error> {
    let after = if year < 0 { year + 1 } else { year };
    let shown = |year: i64| format!("{year}-{month:02}-{day:02}");
    if year == 0 || !(1..=12).contains(&month) || !(1..=days_in(after, month)).contains(&day) {
        return Err(Error::new(FIELD, format!("date field value out of range: {}", shown(year))));
    }
    let days = days_of(after, month, day);
    let wrong = || Error::new(FIELD, format!("date out of range: {}", shown(after)));
    if DATES.contains(&days) { Ok((days, shown(year))) } else { Err(wrong()) }
}

/// The same for a time of day. The last minute can have 60 seconds.
fn clock_from(hour: i64, minute: i64, seconds: f64) -> Result<(i64, String), Error> {
    let shown = format!("{hour}:{minute:02}:{:0>2}", short(seconds));
    let micros = (seconds * 1e6).round_ties_even();
    let fits = (0..=24).contains(&hour) && (0..60).contains(&minute) && (0.0..=6e7).contains(&micros);
    let clock = if fits { (hour * 60 + minute) * 60 * SECOND + micros as i64 } else { -1 };
    let wrong = || Error::new(FIELD, format!("time field value out of range: {shown}"));
    if (0..=DAY).contains(&clock) { Ok((clock, shown)) } else { Err(wrong()) }
}

impl Type {
    /// `make_date`, `make_time`, `make_timestamp` and `make_timestamptz`, of the numbers that they get
    pub(crate) fn made(self, numbers: &[i64], session: Zone) -> Result<i64, Error> {
        Ok(match *numbers {
            [year, month, day] if self == Type::Date => day_from(year, month, day)?.0,
            [hour, minute, seconds] => clock_from(hour, minute, to_float(seconds))?.0,
            [year, month, day, hour, minute, seconds] => {
                let (days, date) = day_from(year, month, day)?;
                let (micros, time) = clock_from(hour, minute, to_float(seconds))?;
                let local = TIMESTAMP.on_day(days, micros, Zone::default());
                let local = local.map_err(|error| Error::new(FIELD, format!("{}: {date} {time}", error.message)))?;
                TIMESTAMP.turn(self, local, session)?
            }
            _ => return Err(self.out_of_range()),
        })
    }
}

/// `to_timestamp(seconds)`, which counts from the beginning of 1970
pub(crate) fn since_epoch(seconds: f64) -> Result<i64, Error> {
    if seconds.is_nan() {
        return Err(Error::new(FIELD, "timestamp cannot be NaN"));
    }
    if seconds.is_infinite() {
        return Ok(if seconds > 0.0 { i64::MAX } else { i64::MIN });
    }
    let micros = ((seconds + (EPOCH * DAY / SECOND) as f64) * 1e6).round_ties_even() as i64;
    let wrong = || Error::new(FIELD, format!("timestamp out of range: \"{}\"", short(seconds)));
    if MOMENTS.contains(&micros) { Ok(micros) } else { Err(wrong()) }
}

/// How long one time of day is after another, or the time that is an interval later or earlier, around midnight and on
fn on_clock(math: Math, at: i64, other: &Value) -> Result<Value, Error> {
    if let Value::Int(from) = other {
        return Ok(Interval { micros: at - from, ..Interval::default() }.keep());
    }
    let by = Interval::of(other);
    if by.is_infinite() {
        let what = if math == Math::Plus { "add infinite interval to" } else { "subtract infinite interval from" };
        return Err(Error::new(FIELD, format!("cannot {what} time")));
    }
    let micros = by.micros % DAY;
    Ok(Value::Int((if math == Math::Plus { at + micros } else { at - micros }).rem_euclid(DAY)))
}

/// Counting with intervals
impl Type {
    /// What an operator gives for a moment and an interval, for two moments, for two intervals, or for one and a number
    pub(crate) fn on_times(self, math: Math, a: &Value, b: &Value, session: Zone) -> Result<Value, Error> {
        let (one, other) = (|| Interval::of(a), || Interval::of(b));
        Ok(match (math, a, b) {
            (_, Value::Int(at), Value::Int(day)) if matches!(self, Type::Timetz(_)) => {
                let midnight = midnight(*day)?;
                if Type::Date.is_infinite(*day) {
                    Value::Int(midnight)
                } else {
                    let moment = midnight.checked_add(Clock::of(*at).utc()).filter(|it| MOMENTS.contains(it));
                    Value::Int(moment.ok_or_else(|| TIMESTAMPTZ.out_of_range())?)
                }
            }
            (_, Value::Int(at), _) if matches!(self, Type::Timetz(_)) => {
                let clock = Clock::of(*at);
                let Value::Int(local) = on_clock(math, clock.local, b)? else { return Ok(Value::Null) };
                Value::Int(Clock { local, ..clock }.keep(None)?)
            }
            (_, Value::Int(at), _) if !self.is_time() => on_clock(math, *at, b)?,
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
