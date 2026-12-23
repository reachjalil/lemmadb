//! Dates and timestamps: the calendar, and how they are read and printed.
//!
//! Only the ISO form is read. PostgreSQL also takes others, and a setting says how it guesses at them.

use super::numeric::{self, Numeric};
use super::{Type, trim};
use crate::Error;
use std::ops::RangeInclusive;

/// The microseconds of a day
pub const DAY: i64 = 86_400_000_000;
/// The day 1970-01-01, where other clocks begin
pub const EPOCH: i64 = -10_957;

/// PostgreSQL's calendar begins with 4714-11-24 BC. A date can be up to 5874897-12-31.
pub const DATES: RangeInclusive<i64> = -2_451_545..=2_145_031_948;
/// The timestamps begin on the same day and end with the year 294276.
pub const MOMENTS: RangeInclusive<i64> = -2_451_545 * DAY..=106_751_983 * DAY - 1;

/// The errors of a text that isn't a date, of a field that is out of range, and of a time zone that is
const SYNTAX: &str = "22007";
const FIELD: &str = "22008";
const ZONE: &str = "22009";

impl Type {
    /// A date in days, or a timestamp in microseconds
    pub(super) fn parse_time(self, text: &str) -> Result<i64, Error> {
        let word = trim(text);
        let (days, micros, ahead) = match word.to_ascii_lowercase().as_str() {
            "infinity" | "+infinity" => return Ok(self.infinity()),
            "-infinity" => return Ok(!self.infinity()),
            "epoch" => (EPOCH, 0, 0),
            _ => read_moment(word).map_err(|code| self.wrong_time(code, text))?,
        };
        // PostgreSQL ignores a time zone where the type has none, and a time where it has none.
        let moment = days as i128 * DAY as i128 + micros as i128;
        let number = match self {
            Type::Date => days as i128,
            Type::Timestamp => moment,
            _ => moment - ahead as i128,
        };
        let number = i64::try_from(number).ok().filter(|number| self.range().contains(number));
        number.ok_or_else(|| Error::new(FIELD, format!("{}: \"{text}\"", self.out_of_range().message)))
    }

    fn wrong_time(self, code: &'static str, text: &str) -> Error {
        let name = if self == Type::Timestamp { "timestamp" } else { self.name() };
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
        let has_days = matches!(self, Type::Date | Type::Timestamp | Type::Timestamptz);
        has_days && (number == self.infinity() || number == !self.infinity())
    }

    pub(super) fn print_time(self, number: i64) -> String {
        if self.is_infinite(number) {
            return if number > 0 { "infinity" } else { "-infinity" }.to_string();
        }
        let (days, clock) = match self {
            Type::Date => (number, String::new()),
            _ => (number.div_euclid(DAY), print_clock(number.rem_euclid(DAY))),
        };
        let zone = if self == Type::Timestamptz { "+00" } else { "" };
        let (year, month, day) = date_of(days);
        let (year, era) = if year > 0 { (year, "") } else { (1 - year, " BC") };
        format!("{year:04}-{month:02}-{day:02}{clock}{zone}{era}")
    }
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
pub fn moment(days: i64) -> i64 {
    midnight(days).unwrap_or(MOMENTS.end() + days - MOMENTS.end() / DAY)
}

/// `date_part(name, moment)`, or `None` for NULL. Of `infinity`, only the parts that grow with the time are known.
pub fn part(name: &str, moment: i64) -> Result<Option<f64>, Error> {
    let is_infinite = Type::Timestamp.is_infinite(moment);
    let clock = moment.rem_euclid(DAY);
    let (second, fraction) = ((clock / 1_000_000 % 60) as f64, (clock % 1_000_000) as f64);
    let since = |epoch: i64| moment.checked_sub(epoch).map_or(moment as f64 - epoch as f64, |since| since as f64);
    let number = match name {
        "milliseconds" => second * 1e3 + fraction / 1e3,
        "second" => second + fraction / 1e6,
        "epoch" => since(EPOCH * DAY) / 1e6,
        _ => whole_part(name, moment.div_euclid(DAY), clock).ok_or_else(|| no_unit(name))? as f64,
    };
    Ok(match name {
        "year" | "isoyear" | "epoch" if is_infinite => Some(f64::INFINITY.copysign(moment as f64)),
        _ => (!is_infinite).then_some(number),
    })
}

/// A part that is a whole number, of a day and of the microseconds since it began
fn whole_part(name: &str, days: i64, clock: i64) -> Option<i64> {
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
        "isoyear" => counted(week_year),
        "dow" => (days - monday + 1) % 7,
        "isodow" => days - monday + 1,
        "doy" => days - days_of(year, 1, 1) + 1,
        _ => return None,
    })
}

/// The Monday of the week that a day is in
fn monday(days: i64) -> i64 {
    days - (days + 5).rem_euclid(7)
}

fn no_unit(name: &str) -> Error {
    Error::unsupported(format!("the unit \"{name}\""))
}

impl Type {
    /// `EXTRACT(name FROM value)`, or `None` for NULL. Of `infinity`, only the parts that grow with the time are known.
    pub fn extract(self, name: &str, value: i64) -> Result<Option<Numeric>, Error> {
        let (days, clock) = match self {
            Type::Date => (value, 0),
            _ => (value.div_euclid(DAY), value.rem_euclid(DAY)),
        };
        // How many digits are behind the point, and the part in units of the last one
        let (places, units) = match name {
            "microseconds" | "milliseconds" | "second" | "minute" | "hour" if self == Type::Date => {
                return Err(Error::new("0A000", format!("unit \"{name}\" not supported for type date")));
            }
            "milliseconds" => (3, clock % 60_000_000),
            "second" => (6, clock % 60_000_000),
            "epoch" if self == Type::Date => (0, (days - EPOCH) * (DAY / 1_000_000)),
            "epoch" => (6, value.saturating_sub(EPOCH * DAY)),
            _ => (0, whole_part(name, days, clock).ok_or_else(|| no_unit(name))?),
        };
        Ok(match name {
            "year" | "isoyear" | "epoch" if self.is_infinite(value) => {
                Some(Numeric::Other(f64::INFINITY.copysign(value as f64)))
            }
            _ => (!self.is_infinite(value)).then(|| numeric::of_units(units, places)),
        })
    }

    /// `date_trunc(name, moment)`, which is when the year, the week, the minute and so on began
    pub fn begin(self, name: &str, moment: i64) -> Result<i64, Error> {
        let (days, clock) = (moment.div_euclid(DAY), moment.rem_euclid(DAY));
        let (year, month, _) = date_of(days);
        let (day, step) = match name {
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
            "isoyear" | "dow" | "isodow" | "doy" | "epoch" => {
                let message = format!("unit \"{name}\" not recognized for type {}", self.name());
                return Err(Error::new("22023", message));
            }
            _ => return Err(no_unit(name)),
        };
        Ok(if self.is_infinite(moment) { moment } else { day * DAY + clock / step * step })
    }
}

/// The day, the microseconds since it began, and by how many the time zone is ahead of UTC, in a text such as
/// `0044-03-15 12:30:00.5+01 BC`. An error is only its code.
fn read_moment(text: &str) -> Result<(i64, i64, i64), &'static str> {
    let (text, is_bc) = match text.strip_suffix(" BC").or(text.strip_suffix(" bc")) {
        Some(rest) => (rest.trim_end(), true),
        None => (text, false),
    };
    let (date, time) = text.split_once(['T', 't', ' ']).unwrap_or((text, "0:0"));
    // With fewer digits the first number could be a day or a month.
    let (year, rest) = date.split_once('-').filter(|(year, _)| year.len() > 3).ok_or(SYNTAX)?;
    let year = numbers(year, '-', 9)?[0];
    let [month, day] = numbers(rest, '-', 2)?[..] else { return Err(SYNTAX) };

    let time = time.trim_start();
    let (clock, zone) = time.split_at(time.find(['Z', 'z', '+', '-']).unwrap_or(time.len()));
    let (micros, ahead) = (read_clock(clock.trim_end())?, read_zone(zone)?);

    // A day that its month doesn't have comes out as another one. There is no year 0 either.
    let date = (if is_bc { 1 - year } else { year }, month, day);
    let days = days_of(date.0, month, day);
    if year == 0 || date_of(days) != date { Err(FIELD) } else { Ok((days, micros, ahead)) }
}

/// The numbers between the separators, each with at most this many digits
fn numbers(text: &str, separator: char, most: usize) -> Result<Vec<i64>, &'static str> {
    let is_number = |part: &str| part.len() <= most && part.bytes().all(|byte| byte.is_ascii_digit());
    text.split(separator).map(|part| part.parse().ok().filter(|_| is_number(part)).ok_or(SYNTAX)).collect()
}

fn read_clock(text: &str) -> Result<i64, &'static str> {
    let (clock, fraction) = text.split_once('.').unwrap_or((text, ""));
    let (hour, minute, second) = match numbers(clock, ':', 2)?[..] {
        [hour, minute, second] => (hour, minute, second),
        // PostgreSQL takes `12:30.5` for minutes and seconds.
        [hour, minute] if clock == text => (hour, minute, 0),
        _ => return Err(SYNTAX),
    };
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SYNTAX);
    }
    // PostgreSQL rounds the fraction as a float, so this does too.
    let fraction: f64 = format!("0.{fraction}").parse().map_err(|_| SYNTAX)?;
    let micros = ((hour * 60 + minute) * 60 + second) * 1_000_000 + (fraction * 1e6).round_ties_even() as i64;
    // 24:00 is the end of the day, and a second 60 is the next minute.
    if minute > 59 || second > 60 || micros > DAY { Err(FIELD) } else { Ok(micros) }
}

fn read_zone(text: &str) -> Result<i64, &'static str> {
    let (sign, digits) = match text.split_at_checked(1) {
        None | Some(("Z" | "z", "")) => return Ok(0),
        Some(("+", digits)) => (1, digits),
        Some(("-", digits)) => (-1, digits),
        Some(_) => return Err(SYNTAX),
    };
    let mut parts = numbers(digits, ':', 2)?;
    if parts.len() > 3 {
        return Err(SYNTAX);
    }
    parts.resize(3, 0);
    if parts[0] > 15 || parts[1] > 59 || parts[2] > 59 {
        return Err(ZONE);
    }
    Ok(sign * ((parts[0] * 60 + parts[1]) * 60 + parts[2]) * 1_000_000)
}

/// A space and the time of day, with as many digits after the second as it needs
fn print_clock(micros: i64) -> String {
    let seconds = micros / 1_000_000;
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let text = format!(" {hour:02}:{minute:02}:{second:02}.{:06}", micros % 1_000_000);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}
