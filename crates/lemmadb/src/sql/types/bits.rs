//! A stored digit is one byte, so byte order also handles a shorter string that is a prefix.
//! The protocol packs the digits most significant first and puts their count in front.

use super::{Math, Type, too_short};
use crate::{Error, Value};

pub fn parse(text: &str) -> Result<Value, Error> {
    let hex = text.starts_with(['x', 'X']);
    let digits = text.strip_prefix(['x', 'X', 'b', 'B']).unwrap_or(text);
    let width = if hex { 4 } else { 1 };
    super::super::eval::check_size(width * digits.len())?;
    let mut bits = Vec::with_capacity(width * digits.len());
    for digit in digits.chars() {
        let Some(number) = digit.to_digit(if hex { 16 } else { 2 }) else {
            let base = if hex { "hexadecimal" } else { "binary" };
            return Err(Error::new("22P02", format!("\"{digit}\" is not a valid {base} digit")));
        };
        bits.extend((0..width).rev().map(|place| b'0' + ((number >> place) & 1) as u8));
    }
    Ok(Value::Text(bits))
}

pub fn send(bits: &[u8]) -> Vec<u8> {
    let mut bytes = (bits.len() as u32).to_be_bytes().to_vec();
    bytes.extend(
        bits.chunks(8).map(|chunk| chunk.iter().enumerate().fold(0, |byte, (i, bit)| byte | ((bit & 1) << (7 - i)))),
    );
    bytes
}

pub fn receive(bytes: &[u8]) -> Result<Value, Error> {
    let (size, bytes) = bytes.split_first_chunk::<4>().ok_or_else(too_short)?;
    let size = i32::from_be_bytes(*size);
    if size < 0 {
        return Err(Error::new("22P03", "invalid length in external bit string"));
    }
    let size = size as usize;
    if size.div_ceil(8) > bytes.len() {
        return Err(too_short());
    }
    if size.div_ceil(8) < bytes.len() {
        return Err(Error::new("22P03", "incorrect binary data format"));
    }
    super::super::eval::check_size(size)?;
    Ok(Value::Text((0..size).map(|i| b'0' + ((bytes[i / 8] >> (7 - i % 8)) & 1)).collect()))
}

pub fn from_integer(value: i64, length: u32) -> Value {
    let digits = (0..length).rev().map(|i| b'0' + ((value >> i.min(63)) & 1) as u8);
    Value::Text(digits.collect())
}

pub fn to_integer(bits: &[u8], to: Type) -> Result<Value, Error> {
    let width = if to == Type::Int4 { 32 } else { 64 };
    if bits.len() > width {
        return Err(to.out_of_range());
    }
    let number = bits.iter().fold(0i64, |n, byte| (n << 1) | i64::from(byte & 1));
    Ok(Value::Int(if width == 32 { i64::from(number as i32) } else { number }))
}

pub fn combine(math: Math, a: &[u8], b: &[u8]) -> Result<Value, Error> {
    let (name, op): (&str, fn(u8, u8) -> u8) = match math {
        Math::And => ("AND", |x, y| x & y),
        Math::Or => ("OR", |x, y| x | y),
        Math::Xor => ("XOR", |x, y| (x ^ y) + b'0'),
        _ => return Err(Error::unsupported("this bit string operator")),
    };
    if a.len() != b.len() {
        return Err(Error::new("22026", format!("cannot {name} bit strings of different sizes")));
    }
    Ok(Value::Text(a.iter().zip(b).map(|(&x, &y)| op(x, y)).collect()))
}

pub fn shift(bits: &[u8], count: i64) -> Value {
    let mut result = vec![b'0'; bits.len()];
    let distance = bits.len().min(count.unsigned_abs() as usize);
    let remaining = bits.len() - distance;
    if count < 0 {
        result[distance..].copy_from_slice(&bits[..remaining]);
    } else {
        result[..remaining].copy_from_slice(&bits[distance..]);
    }
    Value::Text(result)
}

pub fn at(bits: &[u8], index: i64, new: &[Value]) -> Result<Value, Error> {
    if index < 0 || index >= bits.len() as i64 {
        let end = bits.len() as i64 - 1;
        return Err(Error::new("2202E", format!("bit index {index} out of valid range (0..{end})")));
    }
    let i = index as usize;
    match new {
        [] => Ok(Value::Int(i64::from(bits[i] & 1))),
        [Value::Int(bit @ 0..=1)] => {
            let mut out = bits.to_vec();
            out[i] = b'0' + *bit as u8;
            Ok(Value::Text(out))
        }
        _ => Err(Error::new("22023", "new bit must be 0 or 1")),
    }
}
