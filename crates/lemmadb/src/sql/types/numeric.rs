//! Exact decimals: what a `numeric` is kept as, how to calculate with it, and how many digits PostgreSQL shows.
//!
//! A number is kept as bytes that sort as the numbers do. The first one is 0 to 5 for `-Infinity`, a negative number,
//! 0, a positive number, `Infinity` and `NaN`. Then comes the power of 10,000 that the first group of four digits
//! counts, and then each group, in two bytes each. A group is kept twice as large, and larger by 1 if another one
//! follows, so 12 comes before 12.34. Below 0 all these bits are turned round, so that -12.34 comes before -12.
//!
//! 1.0 and 1.00 are equal, but PostgreSQL shows each as it was written. So a `numeric` without a scale has two bytes
//! more, for the number of digits behind the point. They don't belong to what is compared, and [`bare`] takes them
//! away. A `numeric(p, s)` doesn't have them, since its type says it: there equal numbers have equal bytes, and an
//! index works as it does for any other type.

use super::float::{self, Math};
use super::{Type, trim};
use crate::store::Limits;
use crate::{Error, Value};
use Numeric::{Finite, Other};
use std::f64::consts::{LN_10, LOG10_2};
use std::fmt::{self, Write};

/// A group of digits is less than this.
const BASE: i64 = 10_000;

/// The most digits that PostgreSQL keeps behind the point
const MOST_PLACES: i32 = 16_383;

/// The decimal logarithm of e with 15 digits, as PostgreSQL has it. It estimates by this how many digits a power of e
/// has, and with more digits the estimate for a multiple of ln(10) can be another one.
const TENS_OF_E: f64 = 434_294_481_903_252e-15;

/// The power of 10,000 that the first group counts of a number with 131,072 digits in front of the point, which are
/// the most
const MOST_TOP: i32 = 32_767;

/// A value of type `numeric`. Those that aren't finite follow the rules for floats.
#[derive(Clone, Debug)]
pub enum Numeric {
    Finite(Number),
    Other(f64),
}

/// The sum of all groups, where the first one counts the power `low` of 10,000 and each other one the next power.
///
/// While a sum is made, a group can have more than four digits, and a sign of its own. `settle` ends that.
#[derive(Clone, Debug, Default)]
pub struct Number {
    groups: Vec<i64>,
    low: i32,
    /// How many digits it shows behind the point
    places: i32,
}

/// 32177! is the last factorial that fits in 131072 decimal digits.
pub fn factorial(n: i64, limits: &Limits) -> Result<Value, Error> {
    if n < 0 {
        return Err(Error::new("22003", "factorial of a negative number is undefined"));
    }
    if n > 32177 {
        return Err(overflow());
    }
    // Multiply balanced halves so that small factors do not each copy the full result.
    fn product(first: i64, last: i64, limits: &Limits) -> Result<Number, Error> {
        if last - first < 8 {
            return Ok(Number::from((first..=last).map(i128::from).product::<i128>()));
        }
        limits.check()?;
        let middle = (first + last) / 2;
        Ok(product(first, middle, limits)?.times(&product(middle + 1, last, limits)?))
    }
    Ok(Finite(product(2, n, limits)?).keep())
}

fn overflow() -> Error {
    Error::new("22003", "value overflows numeric format")
}

/// The numbers of two bytes that these are
fn pairs(bytes: &[u8]) -> impl DoubleEndedIterator<Item = u16> {
    bytes.as_chunks().0.iter().map(|pair| u16::from_be_bytes(*pair))
}

/// The bytes of a `numeric` without a scale, but for those with its places
pub fn bare(kept: &[u8]) -> &[u8] {
    &kept[..kept.len().saturating_sub(2)]
}

/// How many bytes belong to the number at the front of these, which has to be a finite one. Other things can follow it.
pub fn size(bytes: &[u8]) -> Option<usize> {
    // The lowest bit of a group says whether another one follows, and below 0 it is turned round.
    let last = match bytes.first()? {
        2 => return Some(1),
        sign => u8::from(*sign == 1),
    };
    let groups: &[[u8; 2]] = bytes.get(3..)?.as_chunks().0;
    Some(5 + 2 * groups.iter().position(|group| group[1] % 2 == last)?)
}

/// How many digits a finite number with these bytes can have before the point
pub fn digits(key: &[u8]) -> usize {
    let turn = if key.first() == Some(&1) { u16::MAX } else { 0 };
    let power = pairs(key.get(1..).unwrap_or_default()).next().map_or(0, |power| usize::from(power ^ turn));
    4 * (power + 1).saturating_sub(4096)
}

/// The number that is kept as these bytes. A `numeric(p, s)` says how many digits it shows behind the point.
pub fn read(kept: &[u8], places: Option<i32>) -> Numeric {
    let (key, end) = kept.split_at(if places.is_some() { kept.len() } else { bare(kept).len() });
    let places = places.or_else(|| pairs(end).next().map(i32::from)).unwrap_or(0);
    let sign = match key.first() {
        Some(0) => return Other(f64::NEG_INFINITY),
        Some(4) => return Other(f64::INFINITY),
        Some(5) => return Other(f64::NAN),
        Some(1) => -1,
        Some(3) => 1,
        _ => 0,
    };
    let turn = if sign < 0 { u16::MAX } else { 0 };
    let mut parts = pairs(key.get(1..).unwrap_or_default()).map(|part| part ^ turn);
    let top = parts.next().map_or(0, |power| i32::from(power) - 4096);
    let groups: Vec<i64> = parts.rev().map(|group| i64::from(group / 2) * sign).collect();
    Finite(Number { low: top + 1 - groups.len() as i32, groups, places })
}

/// Reads a number as PostgreSQL does. `None` if the text isn't one
pub fn parse(text: &str) -> Option<Result<Numeric, Error>> {
    let word = trim(text);
    let digits = word.strip_prefix(['-', '+']).unwrap_or(word);
    let sign = if word.starts_with('-') { -1 } else { 1 };
    match digits.to_ascii_lowercase().as_str() {
        "nan" if digits == word => return Some(Ok(Other(f64::NAN))),
        "inf" | "infinity" => return Some(Ok(Other(f64::INFINITY * sign as f64))),
        word if word.starts_with("0x") => return integer(&word[2..], 16, sign),
        word if word.starts_with("0o") => return integer(&word[2..], 8, sign),
        word if word.starts_with("0b") => return integer(&word[2..], 2, sign),
        _ => {}
    }
    let (digits, power) = digits.split_once(['e', 'E']).map_or((digits, None), |(digits, power)| (digits, Some(power)));
    let power = match power {
        None => 0,
        Some(power) => {
            let size = plain(power.strip_prefix(['-', '+']).unwrap_or(power)).filter(|size| !size.is_empty())?;
            // Any larger one is as much too large as this one.
            size.parse().unwrap_or(i64::from(i32::MAX)) * if power.starts_with('-') { -1 } else { 1 }
        }
    };
    let (whole, places) = digits.split_once('.').unwrap_or((digits, ""));
    let (whole, places) = (plain(whole)?, plain(places)?);
    if whole.is_empty() && places.is_empty() {
        return None;
    }
    // Which power of ten the last digit counts. For the last group, that has to be a power of 10,000.
    let last = power - places.len() as i64;
    if power.abs() >= 1 << 30 || last < -i64::from(MOST_PLACES) {
        return Some(Err(overflow()));
    }
    let digits = whole + &places + &"0".repeat(last.rem_euclid(4) as usize);
    let group = |digits: &[u8]| digits.iter().fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0')) * sign;
    let groups = digits.as_bytes().rchunks(4).map(group).collect();
    let number = Number { groups, low: last.div_euclid(4) as i32, places: -last.min(0) as i32 };
    Some(number.settle().checked())
}

/// Accumulate at most 48 bits at a time so even a full group times the multiplier fits in i64.
fn integer(text: &str, radix: u32, sign: i64) -> Option<Result<Numeric, Error>> {
    let digits = text.strip_prefix('_').unwrap_or(text);
    if digits.split('_').any(|part| part.is_empty() || !part.chars().all(|c| c.is_digit(radix))) {
        return None;
    }
    let digits = digits.replace('_', "");
    let mut groups = Vec::new();
    for chunk in digits.as_bytes().chunks(48 / radix.ilog2() as usize) {
        let multiplier = i64::from(radix).pow(chunk.len() as u32);
        let mut carry = i64::from_str_radix(std::str::from_utf8(chunk).ok()?, radix).ok()?;
        for group in &mut groups {
            let next = *group * multiplier + carry;
            *group = next % BASE;
            carry = next / BASE;
        }
        while carry != 0 {
            groups.push(carry % BASE);
            carry /= BASE;
        }
        if groups.len() > MOST_TOP as usize + 1 {
            return Some(Err(overflow()));
        }
    }
    for group in &mut groups {
        *group *= sign;
    }
    Some(Number { groups, ..Number::default() }.settle().checked())
}

/// So many units, of which one is a 1 at the last of these places
pub fn of_units(units: i128, places: u32) -> Numeric {
    let one = Number::from(10_i128.pow(places));
    Finite(Number::from(units).over(&one, places as i32, 0))
}

/// Digits without the single `_` that can be between them, or `None` if there is something else
fn plain(digits: &str) -> Option<String> {
    let is_good = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (digits.is_empty() || digits.split('_').all(is_good)).then(|| digits.replace('_', ""))
}

/// Reads PostgreSQL's binary format: how many groups there are, the power of the first one, the sign, how many digits
/// are behind the point, and the groups.
pub fn receive(bytes: &[u8]) -> Result<Numeric, Error> {
    let wrong = |what: &str| Error::new("22P03", format!("invalid {what} in external \"numeric\" value"));
    let mut parts = pairs(bytes);
    let mut next = || parts.next().ok_or_else(|| Error::new("08P01", "insufficient data left in message"));
    let (count, power) = (next()?, next()? as i16);
    let (sign, other) = match next()? {
        0 => (1, None),
        0x4000 => (-1, None),
        0xc000 => (0, Some(f64::NAN)),
        0xd000 => (0, Some(f64::INFINITY)),
        0xf000 => (0, Some(f64::NEG_INFINITY)),
        _ => return Err(wrong("sign")),
    };
    let places = i32::from(next()?);
    if places > MOST_PLACES {
        return Err(wrong("scale"));
    }
    let mut groups = Vec::new();
    for _ in 0..count {
        let group = i64::from(next()?);
        if group >= BASE {
            return Err(wrong("digit"));
        }
        groups.push(group * sign);
    }
    if bytes.len() > 8 + 2 * groups.len() {
        return Err(Error::new("22P03", "incorrect binary data format"));
    }
    groups.reverse();
    let number = Number { low: i32::from(power) + 1 - groups.len() as i32, groups, places: 0 };
    // PostgreSQL cuts digits off that are behind the last place.
    let number = number.settle().with_places(places, 0);
    other.map_or_else(|| number.checked(), |other| Ok(Other(other)))
}

impl Numeric {
    /// Its bytes without the number of places
    fn key(&self) -> Vec<u8> {
        let number = match self {
            Finite(number) => number,
            Other(other) if other.is_nan() => return vec![5],
            Other(other) => return vec![if *other > 0.0 { 4 } else { 0 }],
        };
        let sign = number.sign();
        let turn = if sign < 0 { u16::MAX } else { 0 };
        let power = (sign != 0).then_some((number.top() + 4096) as u16);
        let groups = number.groups.iter().enumerate().rev();
        let groups = groups.map(|(more, group)| 2 * group.unsigned_abs() as u16 + u16::from(more > 0));
        let mut key = Vec::with_capacity(2 * number.groups.len() + 5);
        key.push((2 + sign) as u8);
        power.into_iter().chain(groups).for_each(|part| key.extend((part ^ turn).to_be_bytes()));
        key
    }

    /// The value of type `numeric` without a scale
    pub fn keep(&self) -> Value {
        let mut kept = self.key();
        let places = if let Finite(number) = self { number.places } else { 0 };
        kept.extend((places as u16).to_be_bytes());
        Value::Text(kept)
    }

    /// The value of type `numeric(p, s)`, which has at most `precision` digits, with `scale` of them behind the point
    pub fn fit(self, precision: u16, scale: i16) -> Result<Value, Error> {
        let refused = |why: String| {
            let detail = format!("A field with precision {precision}, scale {scale} {why}.");
            Err(Error::new("22003", "numeric field overflow").detail(detail))
        };
        let most = i32::from(precision) - i32::from(scale);
        let fitted = match self {
            Finite(number) => number.with_places(scale.into(), 5),
            Other(other) if other.is_infinite() => return refused("cannot hold an infinite value".to_string()),
            _ => return Ok(Value::Text(self.key())),
        };
        if fitted.sign() != 0 && fitted.digits() > most {
            let bound = if most == 0 { "1".to_string() } else { format!("10^{most}") };
            return refused(format!("must round to an absolute value less than {bound}"));
        }
        Ok(Value::Text(Finite(fitted).key()))
    }

    /// The nearest integer for a type of integers. If two are as near, it is the one further from 0.
    pub fn whole(self, kind: Type) -> Result<i64, Error> {
        let number = match self {
            Finite(number) => number.with_places(0, 5),
            Other(other) => {
                let what = if other.is_nan() { "NaN" } else { "infinity" };
                return Err(Error::new("0A000", format!("cannot convert {what} to {}", kind.name())));
            }
        };
        let sum = |sum, power| sum * i128::from(BASE) + i128::from(number.at(power));
        let whole = (number.top() < 6).then(|| (0..=number.top()).rev().fold(0, sum));
        whole.and_then(|whole| whole.try_into().ok()).ok_or_else(|| kind.out_of_range())
    }

    /// Writes PostgreSQL's binary format.
    pub fn send(&self) -> Vec<u8> {
        let nothing = Number::default();
        let (number, sign, places) = match self {
            Finite(number) => (number, if number.sign() < 0 { 0x4000 } else { 0 }, number.places as u16),
            Other(other) if other.is_nan() => (&nothing, 0xc000, 0),
            // This is what it sends there, for whatever reason.
            Other(other) => (&nothing, if *other > 0.0 { 0xd000 } else { 0xf000 }, 32),
        };
        let head = [number.groups.len() as u16, number.top() as u16, sign, places];
        let groups = number.groups.iter().rev().map(|group| group.unsigned_abs() as u16);
        head.into_iter().chain(groups).flat_map(u16::to_be_bytes).collect()
    }

    /// As a small float that has the same sign, is as whole and as odd, and is on the same side of 1 and -1
    fn rough(&self) -> f64 {
        let number = match self {
            Finite(number) => number,
            Other(other) => return *other,
        };
        let size = match number.groups[..] {
            [] => return 0.0,
            _ if number.top() < 0 => 0.5,
            _ if number.low < 0 => 1.5,
            _ if number.at(0) % 2 == 0 => 2.0,
            [-1 | 1] => 1.0,
            _ => 3.0,
        };
        number.sign() as f64 * size
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Finite(number) => number.fmt(out),
            Other(other) => out.write_str(&float::print(*other, false)),
        }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (top, last) = (self.top().max(0), -(self.places + 3) / 4);
        let mut digits = String::new();
        for power in (last..=top).rev() {
            write!(digits, "{:04}", self.at(power).abs())?;
        }
        let (whole, places) = digits.split_at(4 * (top as usize + 1));
        let whole = whole.trim_start_matches('0');
        let point = if self.places > 0 { "." } else { "" };
        let (sign, whole) = (if self.sign() < 0 { "-" } else { "" }, if whole.is_empty() { "0" } else { whole });
        write!(out, "{sign}{whole}{point}{}", &places[..self.places as usize])
    }
}

impl From<i128> for Numeric {
    fn from(number: i128) -> Numeric {
        Finite(Number::from(number))
    }
}

impl From<i128> for Number {
    fn from(mut number: i128) -> Number {
        let mut groups = Vec::new();
        while number != 0 {
            groups.push((number % i128::from(BASE)) as i64);
            number /= i128::from(BASE);
        }
        Number { groups, ..Number::default() }.settle()
    }
}

/// How many digits PostgreSQL shows behind the point of a result that isn't exact, if about `before` come in front of
/// it: so many that there are 16 in all, but as many as the operands have, and at most 1000
fn places_for(before: i32, least: i32) -> i32 {
    (16 - before).max(least).clamp(0, 1000)
}

/// What an operator or a function gives for two numbers. For a function of one number, the other one is 0.
pub fn call(math: Math, a: Numeric, b: Numeric, limits: &Limits) -> Result<Numeric, Error> {
    if math == Math::Log10 {
        return call(Math::Log, Numeric::from(10), a, limits);
    }
    // Floats have the same errors, such as a division by zero, and the same rules for what isn't finite.
    let (x, y) = (a.rough(), b.rough());
    let rough = match math {
        Math::Power => float::call(math, x, y)?,
        _ if x.is_nan() || y.is_nan() => f64::NAN,
        Math::Log => float::call(Math::Ln, x, 0.0).and(float::call(Math::Ln, y, 0.0)).map(|_| y / x)?,
        _ => float::call(math, x, y)?,
    };
    let (a, b) = match (a, b) {
        (Finite(a), Finite(b)) => (a, b),
        (Finite(a), _) if math == Math::Modulo && rough.is_finite() => return Ok(Finite(a)),
        _ if rough.is_finite() => return Ok(Finite(Number::from(rough as i128))),
        _ => return Ok(Other(rough)),
    };
    let least = a.places.max(b.places);
    let result = match math {
        Math::Plus => a.plus(&b, 1),
        Math::Minus => a.plus(&b, -1),
        Math::Negate => b.plus(&a, -1),
        Math::Abs => a.size(),
        Math::Sign => Number::from(i128::from(a.sign())),
        Math::Times if a.top() + b.top() > MOST_TOP => return Err(overflow()),
        Math::Times if a.places + b.places > MOST_PLACES => a.times(&b).with_places(MOST_PLACES, 5),
        Math::Times => a.times(&b),
        Math::Divide => a.quotient(&b),
        Math::Div => a.over(&b, 0, 0),
        Math::Modulo => a.modulo(&b),
        Math::Floor | Math::Ceil => {
            let whole = a.clone().with_places(0, 0);
            let away = if math == Math::Ceil { 1 } else { -1 };
            let is_there = a.plus(&whole, -1).sign() != away;
            if is_there { whole } else { whole.plus(&Number::from(1), away) }
        }
        Math::Round => a.with_places((b.as_float() as i32).clamp(-131_073, MOST_PLACES), 5),
        Math::Trunc => a.with_places((b.as_float() as i32).clamp(-131_073, MOST_PLACES), 0),
        Math::Sqrt => a.root(places_for(2 * a.top() + 1, least)),
        Math::Exp => {
            let tens = (a.as_float() * TENS_OF_E).clamp(-2000.0, 2000.0);
            a.exp(places_for(tens as i32, least), limits)?
        }
        Math::Ln => a.ln(places_for(a.log_digits(), least)),
        Math::Log => {
            let (of_base, of_number) = (a.log_digits(), b.log_digits());
            let places = places_for(of_number - of_base, least);
            let base = a.ln((places + of_number - 2 * of_base + 8).max(0));
            float::call(Math::Divide, 1.0, base.sign() as f64)?;
            b.ln((places - of_base + 8).max(0)).over(&base, places, 5)
        }
        Math::Gcd => a.gcd(&b, limits)?,
        Math::Lcm if a.sign() * b.sign() == 0 => Number { places: least, ..Number::default() },
        Math::Lcm => a.over(&a.gcd(&b, limits)?, 0, 0).times(&b).size().with_places(least, 0),
        _ => a.power(&b, least, limits)?,
    };
    result.checked()
}

/// How many of so many equal parts between two bounds end before a number, which is between them
pub fn parts_before(number: Numeric, first: Numeric, last: Numeric, parts: i64) -> Result<i64, Error> {
    let (Finite(number), Finite(first), Finite(last)) = (number, first, last) else { return Ok(0) };
    let part = number.plus(&first, -1).times(&Number::from(i128::from(parts)));
    Finite(part.over(&last.plus(&first, -1), 0, 0)).whole(Type::Int8)
}

impl Number {
    /// -1, 0 or 1
    fn sign(&self) -> i64 {
        self.groups.last().map_or(0, |group| group.signum())
    }

    /// Which power of 10,000 the last group counts, which is the one that is written first. For 0 it is 0.
    fn top(&self) -> i32 {
        if self.groups.is_empty() { 0 } else { self.low + self.groups.len() as i32 - 1 }
    }

    /// The group that counts this power of 10,000
    fn at(&self, power: i32) -> i64 {
        usize::try_from(power - self.low).ok().and_then(|at| self.groups.get(at)).copied().unwrap_or(0)
    }

    /// How many digits it has in front of the point. For 0.001 it is -2, and it means nothing for 0.
    fn digits(&self) -> i32 {
        4 * self.top() + self.at(self.top()).unsigned_abs().max(1).ilog10() as i32 + 1
    }

    /// Its size as a float, from so many of its first groups, and the power of ten to multiply that with
    fn first(&self, count: usize) -> (f64, f64) {
        let first = self.groups.iter().rev().take(count).fold(0.0, |sum, group| sum * 1e4 + group.abs() as f64);
        let others = self.groups.len().saturating_sub(count) as i32;
        (first, f64::from(4 * (self.low + others)))
    }

    fn as_float(&self) -> f64 {
        self.to_string().parse().unwrap_or(f64::NAN)
    }

    /// Refuses a number that has too many digits in front of the point.
    fn checked(self) -> Result<Numeric, Error> {
        if self.top() > MOST_TOP { Err(overflow()) } else { Ok(Finite(self)) }
    }

    /// Adds another number so many times, moved by so many groups.
    fn add(&mut self, other: &Number, times: i64, up: i32) {
        let low = other.low + up;
        if self.groups.is_empty() {
            self.low = low;
        }
        let missing = (self.low - low).max(0);
        self.groups.splice(0..0, std::iter::repeat_n(0, missing as usize));
        self.low -= missing;
        let first = (low - self.low) as usize;
        self.groups.resize(self.groups.len().max(first + other.groups.len()), 0);
        for (group, more) in self.groups[first..].iter_mut().zip(&other.groups) {
            *group += more * times;
        }
    }

    /// Gives each group four digits and the sign of the number, and takes away the zeros at both ends.
    fn settle(mut self) -> Number {
        if self.carry() {
            self.groups.iter_mut().for_each(|group| *group = -*group);
            self.carry();
            self.groups.iter_mut().for_each(|group| *group = -*group);
        }
        while self.groups.last() == Some(&0) {
            self.groups.pop();
        }
        let zeros = self.groups.iter().take_while(|group| **group == 0).count();
        self.groups.drain(..zeros);
        self.low += zeros as i32;
        self
    }

    /// Moves what a group has beside four digits to the next one. A negative number ends with a group of -1, and that
    /// is the answer.
    fn carry(&mut self) -> bool {
        let mut carry = 0;
        for group in &mut self.groups {
            carry += *group;
            *group = carry.rem_euclid(BASE);
            carry = carry.div_euclid(BASE);
        }
        while !matches!(carry, -1 | 0) {
            self.groups.push(carry.rem_euclid(BASE));
            carry = carry.div_euclid(BASE);
        }
        self.groups.extend((carry < 0).then_some(-1));
        carry < 0
    }

    /// With so many digits behind the point, or with zeros in front of it if that is negative. A `half` of 5 rounds a
    /// half away from 0, and one of 0 cuts the other digits off.
    fn with_places(mut self, places: i32, half: i64) -> Number {
        // The first digit to go: which group has it, and what a 1 there counts in the group
        let (group, one) = ((-1 - places).div_euclid(4), 10_i64.pow((-1 - places).rem_euclid(4) as u32));
        if group >= self.low {
            let more = Number { groups: vec![half * one * self.sign()], low: group, places: 0 };
            self.add(&more, 1, 0);
            self = self.settle();
            let gone = (group - self.low).clamp(0, self.groups.len() as i32);
            self.groups.drain(..gone as usize);
            self.low += gone;
            if self.low == group
                && let Some(last) = self.groups.first_mut()
            {
                *last -= *last % (10 * one);
            }
            self = self.settle();
        }
        Number { places: places.max(0), ..self }
    }

    fn size(mut self) -> Number {
        self.groups.iter_mut().for_each(|group| *group = group.abs());
        self
    }

    /// The sum with so many times another one
    fn plus(mut self, other: &Number, times: i64) -> Number {
        self.places = self.places.max(other.places);
        self.add(other, times, 0);
        self.settle()
    }

    /// Adds the product of two numbers.
    fn add_product(&mut self, one: &Number, other: &Number) {
        for (at, group) in other.groups.iter().enumerate() {
            self.add(one, *group, other.low + at as i32);
        }
    }

    fn times(&self, other: &Number) -> Number {
        let mut product = Number { places: self.places + other.places, ..Number::default() };
        product.add_product(self, other);
        product.settle()
    }

    /// The product with about so many digits in all
    fn times_near(&self, other: &Number, digits: i32) -> Number {
        let places = digits - 4 * (self.top() + other.top());
        self.times(other).with_places(places.max(0), 5)
    }

    /// The quotient, by long division. It can't divide by 0.
    fn over(&self, divisor: &Number, places: i32, half: i64) -> Number {
        let sign = self.sign() * divisor.sign();
        if sign == 0 {
            return Number { places: places.max(0), ..Number::default() };
        }
        let (mut rest, divisor) = (self.clone().size(), divisor.clone().size());
        // The first digit that goes is still in the last group.
        let last = (-1 - places).div_euclid(4);
        let mut quotient = Number { groups: Vec::new(), low: last, places: 0 };
        // Room for a group below the last one
        rest.add(&Number { groups: vec![0], ..divisor }, 1, last - 1);
        let first = leading(&divisor.groups);
        for power in (last..=self.top() - divisor.top()).rev() {
            let at = (divisor.top() + power - rest.low) as usize;
            let times = (leading(&rest.groups[..=at]) / first) as i64;
            rest.add(&divisor, -times, power);
            rest.groups[at - 1] += rest.groups[at] * BASE;
            rest.groups[at] = 0;
            quotient.groups.push(times);
        }
        quotient.groups.reverse();
        // An estimate can be one too large or too small. The next one makes up for that, and here is the last one.
        rest = rest.settle();
        loop {
            let times = if rest.sign() < 0 { 1 } else { -1 };
            rest.add(&divisor, times, last);
            rest = rest.settle();
            if times < 0 && rest.sign() < 0 {
                break;
            }
            quotient.groups[0] -= times;
        }
        quotient.groups.iter_mut().for_each(|group| *group *= sign);
        quotient.settle().with_places(places, half)
    }

    /// What is left after a division without places. It has the sign of the number.
    fn modulo(&self, divisor: &Number) -> Number {
        self.clone().plus(&self.over(divisor, 0, 0).times(divisor), -1)
    }

    /// The greatest common divisor, by Euclid's way
    fn gcd(&self, other: &Number, limits: &Limits) -> Result<Number, Error> {
        let (mut one, mut other) = (self.clone(), other.clone());
        while other.sign() != 0 {
            limits.check()?;
            let rest = one.modulo(&other);
            (one, other) = (other, rest);
        }
        Ok(Number { places: one.places.max(other.places), ..one.size() })
    }
}

// ---- Roots, powers and logarithms. Each step has as many digits as in PostgreSQL. So where these are too few to round
// the last one of a result right, it still is the same one here.
impl Number {
    /// The quotient, with as many digits as PostgreSQL gives it
    fn quotient(&self, divisor: &Number) -> Number {
        let first = |number: &Number| number.at(number.top()).abs();
        let powers = self.top() - divisor.top() - i32::from(first(self) <= first(divisor));
        self.over(divisor, places_for(4 * powers, self.places.max(divisor.places)), 5)
    }

    /// A float with twelve digits behind the point, moved by so many groups
    fn estimate(number: f64, up: i32) -> Number {
        let number = Number::from((number * 1e12) as i128);
        Number { low: number.low + up - 3, ..number }
    }

    /// The square root
    fn root(&self, places: i32) -> Number {
        // One digit more decides how to round.
        let (first, tens) = self.first(4);
        let (last, digits) = (places + 1, if first == 0.0 { 0.0 } else { (first.log10() + tens) / 2.0 });
        let up = (digits / 4.0).floor();
        let mut root = Number::estimate(10_f64.powf(digits - 4.0 * up), up as i32).with_places(last, 0);
        if self.sign() == 0 || root.sign() == 0 {
            return Number { places, ..Number::default() };
        }
        // The mean of a number and of what it has to be multiplied with has twice as many right digits.
        let half = Number { groups: vec![BASE / 2], low: -1, places: 0 };
        let step = |root: &Number, places| self.over(root, places, 0).plus(root, 1).times(&half).with_places(places, 0);
        let mut right = 8 - digits as i32;
        loop {
            right = (2 * right + digits as i32).min(last);
            root = step(&root, right);
            if right == last {
                break;
            }
        }
        // Now it isn't below the root, and falls until it has the right last digit.
        loop {
            let next = step(&root, last);
            if next.clone().plus(&root, -1).sign() >= 0 {
                return root.with_places(places, 5);
            }
            root = next;
        }
    }

    /// e to this power
    fn exp(&self, places: i32, limits: &Limits) -> Result<Number, Error> {
        let value = self.as_float();
        if value.abs() >= 6000.0 {
            return if value > 0.0 { Err(overflow()) } else { Ok(Number { places, ..Number::default() }) };
        }
        // For a small x, few terms of 1 + x + x * x / 2 + x * x * x / 6 ... are enough. Each square doubles x again.
        let halves = (0..).find(|halves| value.abs() / f64::from(1 << halves) <= 0.01).unwrap_or(0);
        let small = self.over(&Number::from(1 << halves), self.places + halves, 5);
        let digits = (1 + (value * TENS_OF_E) as i32 + places + (f64::from(halves) * LOG10_2) as i32).max(0) + 8;
        let (mut sum, mut term) = (small.clone().plus(&Number::from(1), 1), small.clone());
        for count in 2.. {
            limits.check()?;
            term = term.times(&small).with_places(digits - 1, 5).over(&Number::from(count), digits - 1, 5);
            if term.sign() == 0 {
                break;
            }
            sum = sum.plus(&term, 1);
        }
        for _ in 0..halves {
            sum = sum.times_near(&sum, digits);
        }
        Ok(sum.with_places(places, 5))
    }

    /// The natural logarithm
    fn ln(&self, places: i32) -> Number {
        // A square root has half the logarithm. Next to 1, few terms of z + z * z * z / 3 ... are enough.
        let (mut near, mut doubles) = (self.clone(), 1);
        while near.tenth_from_one() >= 0 {
            near = near.root(places + 8 - 2 * near.top());
            doubles += 1;
        }
        let digits = places + (f64::from(doubles) * LOG10_2) as i32 + 8;
        let one = Number::from(1);
        let small = near.clone().plus(&one, -1).over(&near.plus(&one, 1), digits, 5);
        let square = small.times(&small).with_places(digits, 5);
        let (mut sum, mut power) = (small.clone(), small);
        for odd in (3..).step_by(2) {
            power = power.times(&square).with_places(digits, 5);
            let term = power.over(&Number::from(odd), digits, 5);
            if term.sign() == 0 {
                break;
            }
            sum = sum.plus(&term, 1);
        }
        sum.times(&Number::from(1 << doubles)).with_places(places, 5)
    }

    /// Whether it is less than a tenth away from 1 (-1), or just a tenth (0), or more (1)
    fn tenth_from_one(&self) -> i64 {
        let tenth = Number { groups: vec![BASE / 10], low: -1, places: 0 };
        self.clone().plus(&Number::from(1), -1).size().plus(&tenth, -1).sign()
    }

    /// About how many digits its natural logarithm has, less one. PostgreSQL chooses the places of its results by that.
    fn log_digits(&self) -> i32 {
        if self.tenth_from_one() <= 0 {
            // There the logarithm of x is about x - 1.
            return self.clone().plus(&Number::from(1), -1).digits() - 1;
        }
        let (first, tens) = self.first(2);
        (first.ln() + tens * LN_10).abs().log10() as i32
    }

    fn power(&self, exponent: &Number, least: i32, limits: &Limits) -> Result<Number, Error> {
        let is_whole = exponent.groups.is_empty() || exponent.low >= 0;
        let count = exponent.as_float();
        if is_whole && (-2_147_483_648.0..=2_147_483_647.0).contains(&count) {
            return self.product(count, least, limits);
        }
        if self.sign() == 0 {
            return Ok(Number { places: 16, ..Number::default() });
        }
        let base = self.clone().size();
        let log = |places: i32| base.ln(places.max(0)).times(exponent).with_places(places.max(0), 5);
        let estimate = log(8 - base.log_digits()).as_float();
        if estimate.abs() > 6020.0 {
            return if estimate > 0.0 { Err(overflow()) } else { Ok(Number { places: 1000, ..Number::default() }) };
        }
        let tens = (estimate * TENS_OF_E) as i32;
        let places = places_for(tens, least);
        let result = log((places + tens).max(0) - base.log_digits() + 8).exp(places, limits)?;
        let is_odd = is_whole && exponent.at(0) % 2 != 0;
        Ok(if self.sign() < 0 && is_odd { Number::default().plus(&result, -1) } else { result })
    }

    /// The product of so many times itself, or 1 divided by that for a negative number
    fn product(&self, count: f64, least: i32, limits: &Limits) -> Result<Number, Error> {
        let (first, tens) = self.first(4);
        let tens = if first == 0.0 { 0.0 } else { count * (first.log10() + tens) };
        if tens > 131_072.0 {
            return Err(overflow());
        }
        if tens + 1.0 < -1000.0 {
            return Ok(Number { places: 1000, ..Number::default() });
        }
        let places = places_for(tens as i32, least);
        if count == 2.0 {
            return Ok(self.times(self).with_places(places, 5));
        }
        let mut rest = count.abs() as u32;
        let digits = 1 + places + tens as i32 + count.abs().max(1.0).ln() as i32 + 8;
        let (mut product, mut square) = (if rest % 2 == 1 { self.clone() } else { Number::from(1) }, self.clone());
        while rest > 1 {
            limits.check()?;
            rest /= 2;
            square = square.times_near(&square, digits);
            if rest % 2 == 1 {
                product = product.times_near(&square, digits);
            }
        }
        Ok(if count < 0.0 { Number::from(1).over(&product, places, 5) } else { product.with_places(places, 5) })
    }
}

/// A sum of numbers, and how many they are
#[derive(Clone, Default)]
pub struct Sum {
    count: u64,
    finite: Number,
    squares: Number,
    /// The sum of those that aren't finite, or 0
    other: f64,
}

impl Sum {
    pub fn of(count: u64, sum: i128) -> Sum {
        Sum { count, finite: Number::from(sum), ..Sum::default() }
    }

    pub fn add(&mut self, next: Numeric, with_square: bool) {
        self.count += 1;
        match next {
            Finite(next) => {
                self.finite.places = self.finite.places.max(next.places);
                self.finite.add(&next, 1, 0);
                if with_square {
                    self.squares.add_product(&next, &next);
                }
            }
            Other(next) => self.other += next,
        }
    }

    /// The sum or the mean, or NULL if there are no numbers
    pub fn result(self, is_mean: bool) -> Result<Value, Error> {
        if self.count == 0 {
            return Ok(Value::Null);
        }
        if self.other != 0.0 {
            return Ok(Other(self.other).keep());
        }
        let sum = self.finite.settle();
        let sum = if is_mean { sum.quotient(&Number::from(i128::from(self.count))) } else { sum };
        Ok(sum.checked()?.keep())
    }

    /// The variance, or its root, or NULL if there are too few numbers. For a sample, one of them doesn't count.
    pub fn spread(self, is_sample: bool, is_root: bool) -> Result<Value, Error> {
        let count = i128::from(self.count);
        let others = count - i128::from(is_sample);
        if others <= 0 {
            return Ok(Value::Null);
        }
        if self.other != 0.0 {
            return Ok(Other(f64::NAN).keep());
        }
        let sum = self.finite.settle();
        let over = self.squares.settle().times(&Number::from(count)).plus(&sum.times(&sum), -1);
        if over.sign() <= 0 {
            return Ok(Numeric::from(0).keep());
        }
        let variance = over.quotient(&Number::from(count * others));
        let places = variance.places;
        Ok(if is_root { variance.root(places) } else { variance }.checked()?.keep())
    }
}

/// The value of the last group with what the ones before it add to it. A float has room for four of them.
fn leading(groups: &[i64]) -> f64 {
    groups.iter().rev().take(4).rfold(0.0, |sum, group| sum / 1e4 + *group as f64)
}
