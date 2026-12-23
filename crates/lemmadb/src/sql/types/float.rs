//! Floats: their image among the integers, the text that PostgreSQL gives them, and how to calculate with them.

use crate::Error;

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
}

/// A number whose order among integers is the order of the numbers, as PostgreSQL sorts them: NaN is equal to itself
/// and greater than all else. -0 becomes 0, since the two are equal and equal values have to be kept alike.
pub fn from_float(number: f64) -> i64 {
    if number.is_nan() {
        return 0x7ff8 << 48;
    }
    if number == 0.0 {
        return 0;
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

/// As PostgreSQL prints it, with an exponent below 0.0001 and from 1e+15 on
pub fn print(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let text = shortest(number);
    let (digits, exponent) = split_float(&text);
    if !(-4..15).contains(&exponent) {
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
        // Only a `numeric` has these, and where they come here, one number isn't finite.
        Math::Log | Math::Gcd | Math::Lcm => f64::NAN,
    };
    // PostgreSQL refuses a result that is infinite or 0 only because it has no room for the right one.
    let is_exact = match math {
        Math::Times => a == 0.0 || b == 0.0,
        Math::Divide | Math::Power => a == 0.0,
        Math::Exp => false,
        _ => true,
    };
    if a.is_finite() && b.is_finite() && result.is_infinite() {
        return error("22003", "value out of range: overflow");
    }
    if a.is_finite() && b.is_finite() && result == 0.0 && !is_exact {
        return error("22003", "value out of range: underflow");
    }
    Ok(result)
}

/// The fewest digits that a reader takes for this number, such as `-1.5e-7`, as PostgreSQL chooses them
fn shortest(number: f64) -> String {
    let short = format!("{number:e}");
    let places = places_of(split_float(&short).0);
    let rounded = |places: usize| format!("{number:.places$e}");
    // Of two decimals that are as near, Rust writes the upper one and PostgreSQL the even one, which rounding
    // gives. Next to a power of two, rounding can give another number, and then Rust's is right.
    let texts = [rounded(places), short].into_iter().chain((places + 1..17).map(rounded));
    let is_good = |text: &String| text.parse() == Ok(number) && !is_half_way(text);
    texts.into_iter().find(is_good).expect("17 digits are enough for any number")
}

/// Whether a decimal lies half way between two floats. Readers differ on those, so PostgreSQL doesn't write them.
fn is_half_way(text: &str) -> bool {
    let (digits, exponent) = split_float(text);
    // A float has 53 bits, so a decimal half way between two has 54, and 5^24 alone has more. With a digit after
    // its point it has over 17 digits, or 17 where 16 are enough, so nobody asks about one of those.
    let tens = exponent - places_of(digits) as i32;
    if !(0..24).contains(&tens) || exponent < 15 {
        return false;
    }
    let digits: u128 = digits.replace(['-', '.'], "").parse().expect("only digits are left");
    let odd = digits * 5u128.pow(tens as u32);
    (odd >> odd.trailing_zeros()).ilog2() == 53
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
