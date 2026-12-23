//! Floats: their image among the integers, and the text that PostgreSQL gives them.

use crate::Error;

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

/// PostgreSQL's error for a number at this place in the SQL, such as `1e400`, that is too large or too small. There it
/// is a numeric first, so the message has all of its digits.
pub fn beyond_float(text: &str, at: usize) -> Error {
    match all_digits(text) {
        Some(digits) => Error::new("22003", format!("\"{digits}\" is out of range for type double precision")),
        None => Error::new("22003", "value overflows numeric format").at(at),
    }
}

/// `-1.5e3` as `-1500`, or `None` if a numeric can't have so many digits
fn all_digits(text: &str) -> Option<String> {
    let sign = if text.starts_with('-') { "-" } else { "" };
    let text = &text[sign.len()..];
    let (digits, power) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let (whole, places) = digits.split_once('.').unwrap_or((digits, ""));
    let power = power.parse::<i32>().ok().filter(|power| power.abs() < 200_000)?;
    let behind = places.len() as i32 - power;
    let digits = format!("{whole}{places}{}", "0".repeat(-behind.min(0) as usize));
    let digits = digits.trim_start_matches('0');
    let behind = behind.max(0) as usize;
    if behind > 16_383 || digits.len() > behind + 131_072 {
        return None;
    }
    let digits = "0".repeat((behind + 1).saturating_sub(digits.len())) + digits;
    let (whole, places) = digits.split_at(digits.len() - behind);
    Some(if behind == 0 { format!("{sign}{whole}") } else { format!("{sign}{whole}.{places}") })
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
