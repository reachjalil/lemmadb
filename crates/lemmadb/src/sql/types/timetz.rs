//! A time with its original offset. PostgreSQL orders first by UTC microseconds
//! without wrapping at midnight, then by seconds west of UTC. The first fits in
//! 39 signed bits and the second in 17, so an integer keeps both in that order.

use super::time::{DAY, FIELD, SECOND, ZONE, print_clock, round};
use super::{Style, exactly, interval::Interval, zone};
use crate::{Error, Value};

const WIDTH: i64 = 1 << 17;
const LIMIT: i64 = 16 * 3600;

pub struct Clock {
    pub local: i64,
    pub west: i64,
}

impl Clock {
    pub fn of(number: i64) -> Self {
        let west = number.rem_euclid(WIDTH) - WIDTH / 2;
        Self { local: number.div_euclid(WIDTH) - west * SECOND, west }
    }

    pub fn utc(&self) -> i64 {
        self.local + self.west * SECOND
    }

    pub fn keep(&self, places: Option<u8>) -> Result<i64, Error> {
        if !(0..=DAY).contains(&self.local) {
            return Err(Error::new(FIELD, "time out of range"));
        }
        if self.west.unsigned_abs() >= LIMIT as u64 {
            return Err(Error::new(ZONE, "time zone displacement out of range"));
        }
        let local = places.map_or(self.local, |places| round(self.local, places));
        Ok((local + self.west * SECOND) * WIDTH + self.west + WIDTH / 2)
    }

    pub fn print(&self) -> String {
        format!("{}{}", print_clock(self.local as u64, 2), zone::fixed(-self.west).shown(0))
    }

    pub fn send(&self) -> Vec<u8> {
        let mut bytes = self.local.to_be_bytes().to_vec();
        bytes.extend((self.west as i32).to_be_bytes());
        bytes
    }

    pub fn receive(bytes: &[u8]) -> Result<i64, Error> {
        let bytes = exactly::<12>(bytes)?;
        let local = i64::from_be_bytes(exactly(&bytes[..8])?);
        let west = i64::from(i32::from_be_bytes(exactly(&bytes[8..])?));
        Self { local, west }.keep(None)
    }

    pub fn in_zone(&self, ahead: i64) -> Result<Value, Error> {
        if ahead.unsigned_abs() >= LIMIT as u64 {
            return Err(Error::unsupported("time zone offsets of 16 hours or more for timetz"));
        }
        let local = (self.utc() + ahead * SECOND).rem_euclid(DAY);
        Ok(Value::Int(Self { local, west: -ahead }.keep(None)?))
    }

    pub fn in_interval(&self, value: &Value, style: Style) -> Result<Value, Error> {
        let span = Interval::of(value);
        if span.days != 0 || span.months != 0 {
            let shown = span.print(style.look);
            return Err(Error::new("22023", format!("interval time zone \"{shown}\" must not include months or days")));
        }
        self.in_zone(span.micros / SECOND)
    }
}
