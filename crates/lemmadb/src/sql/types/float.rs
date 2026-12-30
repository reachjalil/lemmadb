//! Floats: their image among the integers, the text that PostgreSQL gives them, and how to calculate with them.

use crate::Error;
use std::f64::consts::PI;

/// What can be done with one number or two. `double precision` and `numeric` have most of it, and integers some.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Math {
    Plus,
    Minus,
    Times,
    Divide,
    Modulo,
    Negate,
    Abs,
    Sign,
    Floor,
    Ceil,
    /// With so many digits behind the point if there is a second number, and only a `numeric` has that
    Round,
    Trunc,
    /// The quotient without what is behind the point
    Div,
    Gcd,
    Lcm,
    Sqrt,
    Power,
    Exp,
    Ln,
    Log10,
    /// The logarithm of the second number to the base of the first one
    Log,
    // Only integers have these, for their bits.
    And,
    Or,
    Xor,
    Not,
    Left,
    Right,
    // Only a `double precision` has the rest. The C library calculates most of it, and so decides the last digit.
    Cbrt,
    Degrees,
    Radians,
    Sin,
    Cos,
    Tan,
    Cot,
    Asin,
    Acos,
    Atan,
    Atan2,
}

/// The nearest integer, and the even one if two are as near. `None` if 64 bits have no room for it.
pub fn whole(number: f64) -> Option<i64> {
    let number = number.round_ties_even();
    (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&number).then_some(number as i64)
}

/// A number whose order among integers is the order of the numbers, as PostgreSQL sorts them: NaN is equal to itself
/// and greater than all else. Negative zero sorts immediately before zero in this encoding.
/// Expressions preserve its sign. Keys and stored rows use the same zero for both.
pub fn from_float(number: f64) -> i64 {
    if number.is_nan() {
        return 0x7ff8 << 48;
    }
    // After the sign, a number of a greater size has greater bits. Below 0 the order has to be the other way round.
    let bits = number.to_bits() as i64;
    if bits < 0 { bits ^ i64::MAX } else { bits }
}

/// The number that `from_float` made this of
pub fn to_float(kept: i64) -> f64 {
    let bits = if kept < 0 { kept ^ i64::MAX } else { kept };
    f64::from_bits(bits as u64)
}

/// The nearest number that a `real` can be. It is kept like a double precision, so the two compare as they are.
pub fn narrow(number: f64) -> Result<f64, Error> {
    match f64::from(number as f32) {
        near if near.is_infinite() && number.is_finite() => Err(out_of_range("overflow")),
        near if near == 0.0 && number != 0.0 => Err(out_of_range("underflow")),
        near => Ok(near),
    }
}

fn out_of_range(how: &str) -> Error {
    Error::new("22003", format!("value out of range: {how}"))
}

/// The unsigned part after 0x, as a mantissa times a power of two.
pub(super) fn hex_parts(text: &str) -> Option<(u64, i64)> {
    let (digits, power) = text.split_once(['p', 'P']).unwrap_or((text, "0"));
    let magnitude = power.strip_prefix(['+', '-']).unwrap_or(power);
    if magnitude.is_empty() || !magnitude.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let exponent = magnitude.parse::<i64>().unwrap_or(i64::MAX);
    let power = if power.starts_with('-') { -exponent } else { exponent };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut scale = -4 * fraction.len() as i64;
    let mut mantissa = 0_u64;
    for ch in whole.chars().chain(fraction.chars()) {
        let digit = u64::from(ch.to_digit(16)?);
        if mantissa < 1 << 60 {
            mantissa = (mantissa << 4) | digit;
        } else {
            // Beyond the rounding bit, only whether any remaining digit is nonzero matters.
            mantissa |= u64::from(digit != 0);
            scale += 4;
        }
    }
    Some((mantissa, scale.saturating_add(power)))
}

/// Round once to the requested precision. None means a nonzero input became zero or infinity.
pub(super) fn binary(mantissa: u64, scale: i64, real: bool) -> Option<f64> {
    if mantissa == 0 {
        return Some(0.0);
    }
    let (precision, smallest, largest) = if real { (24, -149, 127) } else { (53, -1074, 1023) };
    let leading = mantissa.leading_zeros();
    let top = scale.saturating_add(i64::from(63 - leading));
    if top < smallest - 1 || top > largest {
        return None;
    }
    // At the bottom of the range, each power of two we lose costs one bit of precision.
    let keep = precision.min(top - smallest + 1);
    let normalized = u128::from(mantissa) << leading;
    let unit = 1_u128 << (64 - keep);
    let kept = normalized / unit;
    let tail = normalized % unit;
    let up = tail > unit / 2 || tail == unit / 2 && kept & 1 != 0;
    // The leading bit supplies the first exponent unit. A carry can supply the next.
    let exponent = (top - smallest + 1 - precision).max(0) as u64;
    let bits = (exponent << (precision - 1)) + kept as u64 + u64::from(up);
    let number = if real { f64::from(f32::from_bits(bits as u32)) } else { f64::from_bits(bits) };
    (number != 0.0 && number.is_finite()).then_some(number)
}

/// As PostgreSQL prints it, with an exponent below 0.0001, and from 1e+15 on or 1e+06 for a `real`
pub fn print(number: f64, is_real: bool) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    written(number, &shortest(number, is_real), if is_real { 6 } else { 15 })
}

/// With six digits at most, as some of PostgreSQL's errors have a number
pub fn short(number: f64) -> String {
    if number.is_finite() { written(number, &rounded(number, 6), 6) } else { print(number, false) }
}

/// A number with the digits of `text`, and with an exponent if there are more than `most` in front of the point
fn written(number: f64, text: &str, most: i32) -> String {
    let (digits, exponent) = split_float(text);
    if !(-4..most).contains(&exponent) {
        return format!("{digits}e{exponent:+03}");
    }
    let places = (places_of(digits) as i32 - exponent).max(0) as usize;
    format!("{number:.places$}")
}

/// A float with so many digits, without zeros at the end, such as `1.5e-7`
pub fn rounded(number: f64, digits: usize) -> String {
    let text = format!("{number:.*e}", digits - 1);
    let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    if !digits.contains('.') {
        return digits.to_string();
    }
    format!("{}e{exponent}", digits.trim_end_matches('0').trim_end_matches('.'))
}

/// What an operator or a function gives for two floats. For a function of one, the other one is 0.
pub fn call(math: Math, a: f64, b: f64) -> Result<f64, Error> {
    let error = |code, message| Err(Error::new(code, message));
    let result = match math {
        Math::Plus => a + b,
        Math::Minus => a - b,
        Math::Times => a * b,
        Math::Divide | Math::Div | Math::Modulo if b == 0.0 && !a.is_nan() => {
            return error("22012", "division by zero");
        }
        Math::Divide => a / b,
        Math::Div => (a / b).trunc(),
        Math::Modulo => a % b,
        Math::Negate => -a,
        Math::Abs => a.abs(),
        Math::Sign if a == 0.0 || a.is_nan() => 0.0,
        Math::Sign => a.signum(),
        Math::Floor => a.floor(),
        Math::Ceil => a.ceil(),
        Math::Round => a.round_ties_even(),
        Math::Trunc => a.trunc(),
        Math::Sqrt if a < 0.0 => return error("2201F", "cannot take square root of a negative number"),
        Math::Sqrt => a.sqrt(),
        Math::Power if a == 0.0 && b < 0.0 => {
            return error("2201F", "zero raised to a negative power is undefined");
        }
        Math::Power if a < 0.0 && b.is_finite() && b.fract() != 0.0 => {
            return error("2201F", "a negative number raised to a non-integer power yields a complex result");
        }
        Math::Power => a.powf(b),
        Math::Exp => a.exp(),
        Math::Ln | Math::Log10 | Math::Log if a == 0.0 => return error("2201E", "cannot take logarithm of zero"),
        Math::Ln | Math::Log10 | Math::Log if a < 0.0 => {
            return error("2201E", "cannot take logarithm of a negative number");
        }
        Math::Ln => a.ln(),
        Math::Log10 => a.log10(),
        Math::Sin | Math::Cos | Math::Tan | Math::Cot if a.is_infinite() => {
            return error("22003", "input is out of range");
        }
        Math::Asin | Math::Acos if a.abs() > 1.0 => return error("22003", "input is out of range"),
        Math::Cbrt => cube_root(a),
        Math::Degrees => a / (PI / 180.0),
        Math::Radians => a * (PI / 180.0),
        Math::Sin => a.sin(),
        Math::Cos => a.cos(),
        Math::Tan => a.tan(),
        // This is infinite for 0, and no error.
        Math::Cot => return Ok(1.0 / a.tan()),
        Math::Asin => a.asin(),
        Math::Acos => a.acos(),
        Math::Atan => a.atan(),
        Math::Atan2 => a.atan2(b),
        // Only a `numeric` has these, and where they come here, one number isn't finite. No float has the others.
        _ => f64::NAN,
    };
    // PostgreSQL refuses a result that is infinite or 0 only because it has no room for the right one.
    let is_exact = match math {
        Math::Times => a == 0.0 || b == 0.0,
        Math::Divide | Math::Power | Math::Degrees | Math::Radians => a == 0.0,
        Math::Exp => false,
        _ => true,
    };
    if a.is_finite() && b.is_finite() && result.is_infinite() {
        return Err(out_of_range("overflow"));
    }
    if a.is_finite() && b.is_finite() && result == 0.0 && !is_exact {
        return Err(out_of_range("underflow"));
    }
    Ok(result)
}

#[cfg(not(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64")))]
fn cube_root(number: f64) -> f64 {
    number.cbrt()
}

/// Match the rounding of PostgreSQL on x86-64 Linux, including the intermediate products.
/// The polynomial coefficients are those of glibc's sysdeps/ieee754/dbl-64/s_cbrt.c.
#[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
fn cube_root(number: f64) -> f64 {
    if number == 0.0 || !number.is_finite() {
        return number;
    }
    // Split |number| into a fraction in [0.5, 1) and a power of two, even for a subnormal.
    let shift = if number.is_subnormal() { 54 } else { 0 };
    let bits = (number.abs() * 2.0_f64.powi(shift)).to_bits();
    let exponent = (bits >> 52) as i32 - 1022 - shift;
    let fraction = f64::from_bits((bits & ((1 << 52) - 1)) | 0.5_f64.to_bits());
    let coefficients = [
        -0.145_263_899_385_486_37,
        0.784_932_344_976_639_2,
        -1.834_692_774_836_130_8,
        2.446_931_225_635_344_4,
        -2.114_994_941_673_713,
        1.508_191_937_815_849,
        0.354_895_765_043_919_84,
    ];
    let estimate = coefficients.into_iter().fold(0.0, |value, coefficient| value * fraction + coefficient);
    // One step of Halley's method, then restore the fractional and whole powers of two.
    let cube = estimate * estimate * estimate;
    let refined = estimate * (cube + 2.0 * fraction) / (fraction + 2.0 * cube);
    let factors = [1.0, 1.259_921_049_894_873_2, 1.587_401_051_968_199_6];
    let factor = factors[(exponent % 3).unsigned_abs() as usize];
    let scale = if exponent < 0 { 1.0 / factor } else { factor };
    (refined * scale * 2.0_f64.powi(exponent / 3)).copysign(number)
}

/// How many of so many equal parts between two bounds end before this number, which is between them
pub fn parts_before(number: f64, first: f64, last: f64, parts: f64) -> f64 {
    // Two bounds can be further from each other than the largest number, and their halves can't.
    let half = if (last - first).is_infinite() { 0.5 } else { 1.0 };
    let share = (number * half - first * half) / (last * half - first * half);
    // The share of a number just before the last bound can be rounded to 1.
    (parts * share).floor().min(parts - 1.0)
}

/// The fewest digits that a reader takes for this number, such as `-1.5e-7`, as PostgreSQL chooses them
fn shortest(number: f64, is_real: bool) -> String {
    let short = if is_real { format!("{:e}", number as f32) } else { format!("{number:e}") };
    let places = places_of(split_float(&short).0);
    let rounded = |places: usize| format!("{number:.places$e}");
    // Of two decimals that are as near, Rust writes the upper one and PostgreSQL the even one, which rounding
    // gives. Next to a power of two, rounding can give another number, and then Rust's is right.
    let texts = [rounded(places), short].into_iter().chain((places + 1..17).map(rounded));
    let read = |text: &str| if is_real { text.parse().map(f32::into) } else { text.parse() };
    let is_good = |text: &String| read(text) == Ok(number) && !is_half_way(text, if is_real { 24 } else { 53 });
    texts.into_iter().find(is_good).expect("17 digits are enough for any number")
}

/// Whether a decimal lies half way between two floats, which have so many bits. Readers differ on those, so PostgreSQL
/// doesn't write them.
fn is_half_way(text: &str, bits: u32) -> bool {
    let (digits, exponent) = split_float(text);
    // A decimal half way between two floats has one bit more than they, and 5^24 alone has 56. With a digit after its
    // point it has more digits than are enough, so nobody asks about one of those.
    let tens = exponent - places_of(digits) as i32;
    if !(0..24).contains(&tens) {
        return false;
    }
    let digits: u128 = digits.replace(['-', '.'], "").parse().expect("only digits are left");
    let odd = digits * 5u128.pow(tens as u32);
    odd != 0 && (odd >> odd.trailing_zeros()).ilog2() == bits
}

/// How many digits come after the point
fn places_of(digits: &str) -> usize {
    digits.split_once('.').map_or(0, |(_, places)| places.len())
}

/// The two sides of the `e` in what `{:e}` writes
fn split_float(text: &str) -> (&str, i32) {
    let (digits, exponent) = text.split_once('e').expect("there is an exponent");
    (digits, exponent.parse().expect("the exponent is a number"))
}
