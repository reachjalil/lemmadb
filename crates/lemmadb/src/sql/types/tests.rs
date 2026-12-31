use super::interval::{Interval, Look};
use super::time::{MOMENTS, SECOND, day_of, midnight};
use super::zone::{Rules, Zone, find};
use super::*;
use crate::store::Limits;
use lemmadb_core::lemma_row::compare;
use std::cmp::Ordering;
use std::process::{Command, id};
use std::time::Duration;
use std::{env, fs, os};

/// Random numbers that are the same each time, so that a failure happens again
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ mixed >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ mixed >> 31
    }

    fn between(&mut self, least: i64, greatest: i64) -> i64 {
        least + (self.next() % (greatest - least + 1) as u64) as i64
    }
}

fn same(a: &Value, b: &Value) -> bool {
    compare(a, b) == 1
}

/// The value as it is printed and its bytes, or the error's code, its message and its detail
fn show(kind: Type, text: &str) -> String {
    match kind.parse(text) {
        Ok(value) => format!("{} | \\x{}", kind.print(&value).unwrap(), hex(&kind.send(&value).unwrap())),
        Err(Error { code, message, detail, .. }) => {
            format!("{code} {message}{}", detail.map_or(String::new(), |detail| format!(" | {detail}")))
        }
    }
}

/// Checks that values come back from their text and from their bytes, and that they are kept in their own order.
fn check<T: PartialOrd + std::fmt::Debug>(kind: Type, values: &[(T, Value)]) {
    let mut dice = Dice(1);
    for (own, kept) in values {
        let text = kind.print(kept).expect("not NULL");
        assert!(same(&kind.parse(&text).expect("its own text"), kept), "{kind} {own:?} as {text}");
        let bytes = kind.send(kept).expect("not NULL");
        assert!(same(&kind.receive(&bytes).expect("its own bytes"), kept), "{kind} {own:?} as {bytes:?}");
        for _ in 0..20 {
            let (other, other_kept) = &values[dice.next() as usize % values.len()];
            let order = kind.compare(kept, other_kept);
            let orders = [Ordering::Less, Ordering::Equal, Ordering::Greater];
            assert_eq!(own.partial_cmp(other), Some(orders[order as usize]), "{kind} {own:?} and {other:?}");
            assert_eq!(compare(&kind.bare(kept), &kind.bare(other_kept)), order, "{kind} {own:?} and {other:?}");
        }
    }
}

/// The value of a text, which has to be what the value prints as
fn exact(kind: Type, text: &str) -> Value {
    let value = kind.parse(text).unwrap_or_else(|error| panic!("{kind} {text}: {error}"));
    assert_eq!(kind.print(&value).as_deref(), Some(text), "{kind}");
    value
}

#[test]
fn as_postgres() {
    let plain = |text: &str| {
        let pictures = [('␉', "\t"), ('␊', "\n"), ('␋', "\x0b"), ('␌', "\x0c"), ('␍', "\r")];
        pictures.iter().fold(text.to_string(), |text, (picture, real)| text.replace(*picture, real))
    };
    let mut lines = 0;
    for line in include_str!("postgres.txt").lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let [name, text, shown] = line.splitn(3, " | ").collect::<Vec<_>>()[..] else { panic!("{line}") };
        let kind = match name {
            "varchar(3)" => Type::Varchar(Some(3)),
            "char(3)" => Type::Char(Some(3)),
            _ => Type::named(name).unwrap(),
        };
        let (text, shown) = (plain(text), plain(shown));
        assert_eq!(show(kind, &text), shown, "{line}");
        lines += 1;
    }
    assert!(lines > 500);
}

/// All types that a value from a client can have
fn types() -> impl Iterator<Item = (Type, u32, u32, i16, &'static [&'static str])> {
    TYPES.into_iter().filter(|(kind, ..)| !matches!(kind, Type::Void | Type::Record))
}

#[test]
fn names_and_numbers() {
    for (kind, oid, of_array, _, names) in types() {
        assert_eq!(Type::from_oid(oid), Some(kind));
        let shown = match kind {
            Type::Char(None) => "bpchar",
            Type::Bit(None) => "\"bit\"",
            _ => names[0],
        };
        assert_eq!((kind.oid(), kind.name(), kind.to_string()), (oid, names[0], shown.to_string()));
        for name in names {
            assert_eq!(Type::named(name), Some(kind).filter(|kind| *kind != Type::Unknown));
            assert_eq!(Type::named(&format!("{name}[]")), Type::named(name).map(Type::array));
        }
        let array = kind.array();
        assert_eq!((array.element(), array.array(), array.plain(), kind.element()), (Some(kind), array, array, None));
        assert_eq!((array.to_string(), array.name()), (format!("{shown}[]"), &format!("{}[]", names[0])[..]));
        assert_eq!((array.oid(), array.size()), (of_array, -1));
        assert_eq!(Type::from_oid(of_array), Some(if kind == Type::Unknown { kind } else { array }));
    }
    for name in ["circle", "xml", "point", "", "INT"] {
        assert_eq!(Type::named(name), None, "{name}");
    }
    for (kind, shown) in [
        (Type::Varchar(Some(3)), "character varying(3)"),
        (Type::Char(Some(1)), "character(1)"),
        (Type::Numeric(Some((10, -2))), "numeric(10,-2)"),
        (Type::Numeric(Some((1000, 1000))), "numeric(1000,1000)"),
        (Type::Varchar(Some(10_485_760)), "character varying(10485760)"),
    ] {
        let (plain, array) = (kind.plain(), kind.array());
        assert_eq!((kind.to_string(), kind.oid(), kind.name()), (shown.to_string(), plain.oid(), plain.name()));
        assert_eq!(
            (array.to_string(), array.element(), array.plain()),
            (format!("{shown}[]"), Some(kind), plain.array())
        );
        assert_eq!((array.modifier(), plain.array().modifier()), (kind.modifier(), -1));
    }
}

#[test]
fn integers_and_booleans() {
    let mut dice = Dice(2);
    for (kind, bits) in [(Type::Int2, 16), (Type::Int4, 32), (Type::Int8, 64)] {
        let least = i64::MIN >> (64 - bits);
        let mut numbers = vec![least, least + 1, -1, 0, 1, !least - 1, !least];
        numbers.extend((0..3000).map(|_| dice.next() as i64 >> (64 - bits + dice.next() % bits)));
        let values: Vec<_> = numbers.iter().map(|number| (*number, exact(kind, &number.to_string()))).collect();
        check(kind, &values);
    }
    check(Type::Bool, &[(false, exact(Type::Bool, "f")), (true, exact(Type::Bool, "t"))]);
}

/// Decimals are compared as whole numbers of 10^-18 here, which is plain to see.
#[test]
fn numerics() {
    let mut dice = Dice(7);
    let most = Type::Numeric(Some((38, 18)));
    let ends = [((0, 0), "-Infinity"), ((2, 0), "Infinity"), ((3, 0), "NaN")];
    let mut free = Vec::from(ends.map(|(own, text)| (own, exact(NUMERIC, text))));
    let mut fixed = vec![((3, 0), exact(most, "NaN"))];
    for _ in 0..20_000 {
        // Few digits or many, often with zeros at the end
        let digits = i128::from(dice.next() >> (dice.next() % 64));
        let digits = digits - digits % 10_i128.pow(dice.between(0, 9) as u32);
        let (places, sign) =
            (dice.between(0, 18) as u32, if digits > 0 && dice.next().is_multiple_of(2) { "-" } else { "" });
        let text = |digits: i128, places: u32| {
            let (one, width) = (10_i128.pow(places), places as usize);
            let point = if places > 0 { format!(".{:0width$}", digits % one) } else { String::new() };
            format!("{sign}{}{point}", digits / one)
        };
        let units = digits * 10_i128.pow(18 - places);
        let own = (1, if sign.is_empty() { units } else { -units });
        free.push((own, exact(NUMERIC, &text(digits, places))));
        fixed.push((own, exact(most, &text(units, 18))));
    }
    check(NUMERIC, &free);
    check(most, &fixed);

    // A client can send zeros at both ends, and digits that aren't shown.
    for _ in 0..20_000 {
        let count = dice.between(0, 5);
        let head = [count, dice.between(-5, 5), dice.between(0, 1) << 14, dice.between(0, 20)];
        let groups = (0..count).map(|_| [0, 1, 9999, dice.between(0, 9999)][dice.next() as usize % 4]);
        let bytes: Vec<u8> = head.into_iter().chain(groups).flat_map(|part| (part as u16).to_be_bytes()).collect();
        check(NUMERIC, &[((), NUMERIC.receive(&bytes).unwrap())]);
    }
}

/// The digits of a power can take minutes, so it has to hear when it is to stop. Euclid's way can take long too.
#[test]
fn long_calculations_can_be_stopped() {
    let mut limits = Limits::default();
    limits.start(Some(Duration::ZERO), None);
    for (math, a, b) in
        [(Math::Power, "1.5", "3"), (Math::Power, "1.5", "-0.5"), (Math::Exp, "1", "0"), (Math::Gcd, "4", "6")]
    {
        let [a, b] = [a, b].map(|text| numeric::parse(text).unwrap().unwrap());
        assert_eq!(numeric::call(math, a, b, &limits).unwrap_err().code, "57014", "{math:?}");
    }
}

#[test]
fn floats() {
    let mut dice = Dice(3);
    let mut numbers = vec![0.0, f64::MIN, f64::MAX, f64::MIN_POSITIVE, 5e-324, -5e-324, 1e23, f64::NAN];
    numbers.extend([f64::INFINITY, f64::NEG_INFINITY]);
    numbers.extend((-1074..1024).map(|power| 2f64.powi(power)));
    numbers.extend((0..5000).map(|_| f64::from_bits(dice.next())));
    // Numbers with few bits after the point, and numbers with few digits
    numbers.extend((0..5000).map(|_| dice.between(-1 << 53, 1 << 53) as f64 / 2f64.powi(dice.between(0, 60) as i32)));
    numbers.extend((0..5000).map(|_| dice.between(-9999, 9999) as f64 * 10f64.powi(dice.between(-30, 30) as i32)));
    // NaN is the greatest, and equal to itself.
    let own = |number: f64| if number.is_nan() { (true, 0.0) } else { (false, number) };
    let values: Vec<_> = numbers.iter().map(|number| (own(*number), Value::Int(from_float(*number)))).collect();
    check(Type::Float8, &values);

    let mut numbers = vec![0.0, f32::MIN, f32::MAX, f32::MIN_POSITIVE, 1e-45, -1e-45, 1e23, f32::NAN, f32::INFINITY];
    numbers.extend((-149..128).map(|power| 2f32.powi(power)));
    numbers.extend((0..5000).map(|_| f32::from_bits(dice.next() as u32)));
    numbers.extend((0..5000).map(|_| dice.between(-1 << 26, 1 << 26) as f32 / 2f32.powi(dice.between(0, 30) as i32)));
    let numbers = numbers.into_iter().map(f64::from);
    check(Type::Float4, &numbers.map(|number| (own(number), Value::Int(from_float(number)))).collect::<Vec<_>>());

    // The other zero and the other NaNs, which are equal to these
    for (number, shown) in
        [(-0.0, "-0"), (f64::from_bits(u64::MAX), "NaN"), (f64::from_bits((0x7ff0 << 48) + 1), "NaN")]
    {
        let value = Type::Float8.receive(&number.to_be_bytes()).unwrap();
        assert_eq!(Type::Float8.print(&value).as_deref(), Some(shown));
        assert!(same(&value, &Type::Float8.parse(shown).unwrap()));
    }
    for kind in [Type::Float4, Type::Float8] {
        let negative = kind.parse("-0").unwrap();
        let positive = kind.parse("0").unwrap();
        assert_eq!(kind.print(&negative).as_deref(), Some("-0"));
        assert_eq!(kind.compare(&negative, &positive), 1);
        assert!(same(&kind.bare(&negative), &positive));
        assert_eq!(kind.send(&negative).unwrap()[0], 0x80);
    }
}

#[test]
fn texts_and_bytes() {
    let mut dice = Dice(4);
    let letters = ['a', 'b', 'Z', ' ', '\\', '\'', '\n', '\u{1}', 'é', '中', '𝄞', '\u{ffff}'];
    let mut any = |most| (0..dice.next() % most).map(|_| letters[dice.next() as usize % 12]).collect::<String>();
    let texts: Vec<_> = (0..3000).map(|_| any(6)).map(|text| (text.clone(), exact(Type::Text, &text))).collect();
    check(Type::Text, &texts);
    check(Type::Varchar(Some(5)), &texts);
    let own = |text: &str| text.trim_end_matches(' ').to_string();
    check(Type::Char(None), &Vec::from_iter(texts.iter().map(|(text, kept)| (own(text), copy_value(kept)))));
    let padded = texts.iter().map(|(text, _)| (own(text), exact(Type::Char(Some(5)), &format!("{text:5}"))));
    check(Type::Char(Some(5)), &padded.collect::<Vec<_>>());

    let mut any = |most| (0..dice.next() % most).map(|_| (dice.next() >> (dice.next() % 64)) as u8).collect::<Vec<_>>();
    let bytes =
        (0..3000).map(|_| any(6)).map(|bytes| (bytes.clone(), exact(Type::Bytea, &format!("\\x{}", hex(&bytes)))));
    check(Type::Bytea, &bytes.collect::<Vec<_>>());

    let mut numbers = vec![0, 1, u128::MAX, 1 << 127];
    numbers.extend((0..3000).map(|_| ((dice.next() as u128) << 64 | dice.next() as u128) >> (dice.next() % 128)));
    let uuid = |number: &u128| {
        let digits = format!("{number:032x}");
        let parts = [&digits[..8], &digits[8..12], &digits[12..16], &digits[16..20], &digits[20..]];
        (*number, exact(Type::Uuid, &parts.join("-")))
    };
    check(Type::Uuid, &numbers.iter().map(uuid).collect::<Vec<_>>());
}

/// The own order is that of the lengths, with 30 days for a month and 24 hours for a day.
#[test]
fn intervals() {
    let mut dice = Dice(8);
    let of = |months: i32, days: i32, micros: i64| {
        let length = (i128::from(months) * 30 + i128::from(days)) * i128::from(DAY) + i128::from(micros);
        (length, Interval { months, days, micros }.keep())
    };
    let mut values = vec![of(i32::MIN, i32::MIN, i64::MIN), of(i32::MAX, i32::MAX, i64::MAX)];
    values.extend([of(-i32::MAX, -i32::MAX, -i64::MAX), of(i32::MAX, i32::MAX, i64::MAX - 1), of(0, 0, 0)]);
    for _ in 0..3000 {
        // Few of each, so that some are equal, or as many as there can be
        let few = [dice.between(-2, 2) as i32, dice.between(-2, 2) as i32 * 30, dice.between(-48, 48) as i32];
        let many = [dice.next() as i32, dice.next() as i32 >> (dice.next() % 32)];
        values.push(of(few[0], few[1], i64::from(few[2]) * 3600 * SECOND));
        values.push(of(many[0], many[1], dice.next() as i64 >> (dice.next() % 64)));
    }
    check(Type::Interval, &values);
    for look in [Look::Postgres, Look::Verbose, Look::Sql, Look::Iso] {
        let style = Style { look, ..Style::default() };
        for (_, value) in &values {
            let text = Type::Interval.print_in(value, style).expect("not NULL");
            assert!(same(&Type::Interval.parse_in(&text, style).expect("its own text"), value), "{text}");
        }
    }
}

#[test]
fn text_is_utf8_without_zeros() {
    for kind in [Type::Text, Type::Varchar(None), Type::Unknown, Type::Bytea, Type::Int4] {
        assert_eq!(show(kind, "1\0"), "22021 invalid byte sequence for encoding \"UTF8\": 0x00");
    }
    for (bytes, shown) in [
        (&b"ab\xff"[..], "0xff"),
        (b"\xc3\x28", "0xc3 0x28"),
        (b"\xe2\x82", "0xe2 0x82"),
        (b"\xf0\x9f\x92", "0xf0 0x9f 0x92"),
        (b"a\0\xff", "0x00"),
        (b"\xed\xa0\x80", "0xed 0xa0 0x80"),
    ] {
        let error = Type::Text.receive(bytes).err().expect("not a text");
        assert_eq!((error.code, error.message.split(": ").nth(1)), ("22021", Some(shown)));
    }
}

#[test]
fn casts_to_a_length_cut() {
    let cut = |kind: Type, text: &str| kind.print(&kind.cut(Value::Text(text.into()))).unwrap();
    assert_eq!(cut(Type::Char(Some(3)), "Åäöü"), "Åäö");
    assert_eq!(cut(Type::Char(Some(3)), "Å"), "Å  ");
    assert_eq!(cut(Type::Char(None), "ab  "), "ab  ");
    assert_eq!(cut(Type::Varchar(Some(3)), "Åäöü"), "Åäö");
    assert_eq!(cut(Type::Varchar(Some(3)), "ab"), "ab");
    assert_eq!(cut(Type::Varchar(None), "abcd"), "abcd");
    assert_eq!(cut(Type::Text, "abcd"), "abcd");
}

#[test]
fn a_name_has_at_most_63_bytes() {
    for (before, letters, kept) in
        [(0, "a", 63), (0, "é", 62), (1, "é", 63), (0, "\u{1f980}", 60), (61, "\u{1f980}", 61)]
    {
        let text = "x".repeat(before) + &letters.repeat(70);
        let Ok(Value::Text(name)) = Type::Name.parse(&text) else { panic!("{text}") };
        assert_eq!((name.len(), text.as_bytes().starts_with(&name)), (kept, true), "{text}");
    }
    assert_eq!((show(Type::Name, ""), show(Type::Name, " a ")), (" | \\x".into(), " a  | \\x206120".into()));
}

/// Goes through 800 years day by day, by the rule that everyone learns.
#[test]
fn calendar() {
    let (mut year, mut month, mut day) = (-400, 1, 1);
    let first = days_of(year, month, day);
    for days in first..first + 2 * 146_097 {
        assert_eq!((days_of(year, month, day), date_of(days)), (days, (year, month, day)));
        let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let length = match month {
            2 => 28 + is_leap as i64,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        (month, day) = if day < length { (month, day + 1) } else { (month + 1, 1) };
        (year, month) = if month < 13 { (year, month) } else { (year + 1, 1) };
    }
    assert_eq!((year, month, day), (400, 1, 1));
    assert_eq!((days_of(2000, 1, 1), days_of(1970, 1, 1)), (0, EPOCH));
    // No column keeps such a date, but a mistake elsewhere must not make this stop or go on forever.
    assert_eq!(date_of(i64::MAX), (25_252_734_927_768_554, 7, 27));
    assert_eq!(date_of(i64::MIN), (-25_252_734_927_764_555, 6, 6));
}

#[test]
fn dates_and_timestamps() {
    let mut dice = Dice(5);
    // Year 0 is 1 BC.
    let shown = |year: i64| if year > 0 { (year, "") } else { (1 - year, " BC") };
    let mut dates = vec![((i64::MIN, 0, 0), exact(Type::Date, "-infinity"))];
    dates.push(((i64::MAX, 0, 0), exact(Type::Date, "infinity")));
    let mut times = vec![(((i64::MIN, 0, 0), String::new()), exact(TIMESTAMP, "-infinity"))];
    times.push((((i64::MAX, 0, 0), String::new()), exact(TIMESTAMP, "infinity")));
    for turn in 0..6000 {
        let most = [2100, 294_276, 5_874_897][turn % 3];
        let date = (dice.between(-4712, most), dice.between(1, 12), dice.between(1, 28));
        let (year, era) = shown(date.0);
        let day = format!("{year:04}-{:02}-{:02}", date.1, date.2);
        dates.push((date, exact(Type::Date, &format!("{day}{era}"))));
        if most > 294_276 {
            continue;
        }
        let clock = format!("{:02}:{:02}:{:02}", dice.between(0, 23), dice.between(0, 59), dice.between(0, 59));
        let clock = [clock.clone(), format!("{clock}.{:06}", dice.between(0, 99_999) * 10 + 1)][turn / 3 % 2].clone();
        times.push(((date, clock.clone()), exact(TIMESTAMP, &format!("{day} {clock}{era}"))));
        assert!(same(&exact(TIMESTAMPTZ, &format!("{day} {clock}+00{era}")), &times.last().unwrap().1));
    }
    check(Type::Date, &dates);
    // The clock alone, whose text has the order of the times
    check(TIME, &times[2..].iter().map(|((_, clock), _)| (clock.clone(), exact(TIME, clock))).collect::<Vec<_>>());
    check(TIMESTAMP, &times);
    check(TIMESTAMPTZ, &times);
}

#[test]
fn days_and_microseconds() {
    let number = |kind: Type, text: &str| match exact(kind, text) {
        Value::Int(number) => number,
        _ => panic!("{text}"),
    };
    for (day, moment) in [
        ("2024-02-29", "2024-02-29 00:00:00"),
        ("1999-12-31", "1999-12-31 00:00:00"),
        ("4714-11-24 BC", "4714-11-24 00:00:00 BC"),
        ("294276-12-31", "294276-12-31 00:00:00"),
        ("infinity", "infinity"),
        ("-infinity", "-infinity"),
    ] {
        let (days, micros) = (number(Type::Date, day), number(TIMESTAMP, moment));
        assert_eq!((midnight(days), day_of(micros)), (Ok(micros), days), "{day}");
    }
    assert_eq!(day_of(-1), -1);
    let late = number(Type::Date, "294277-01-01");
    assert_eq!(midnight(late), Err(Error::new("22008", "date out of range for timestamp")));
}

#[test]
fn ranges() {
    for (kind, fine, wrong, error) in [
        (Type::Int2, -32768, 32768, Error::new("22003", "smallint out of range")),
        (Type::Int4, 2147483647, -2147483649, Error::new("22003", "integer out of range")),
        (Type::Date, i32::MAX.into(), 2_145_031_949, Error::new("22008", "date out of range")),
        (Type::Date, i32::MIN.into(), -2_451_546, Error::new("22008", "date out of range")),
        (TIME, DAY, DAY + 1, Error::new("22008", "time out of range")),
        (TIME, 0, -1, Error::new("22008", "time out of range")),
        (TIMESTAMP, i64::MAX, i64::MAX - 1, Error::new("22008", "timestamp out of range")),
        (TIMESTAMPTZ, i64::MIN, i64::MIN + 1, Error::new("22008", "timestamp out of range")),
    ] {
        assert!(same(&kind.fits(Value::Int(fine)).unwrap(), &Value::Int(fine)));
        assert_eq!(kind.fits(Value::Int(wrong)).err(), Some(error));
    }
    assert!(same(&Type::Int2.fits(Value::Null).unwrap(), &Value::Null));
    assert!(Type::Date.is_infinite(i32::MAX.into()) && !Type::Date.is_infinite(0) && !Type::Int8.is_infinite(i64::MAX));
    assert_eq!(Type::Int8.out_of_range(), Error::new("22003", "bigint out of range"));
}

/// No bytes from a client stop the program, and what is taken goes out as it came in.
#[test]
fn any_bytes() {
    let mut dice = Dice(6);
    for (kind, .., size, _) in types() {
        // PostgreSQL gives the size of a name as 64, and sends only as much as it has.
        let size = if kind == Type::Name { -1 } else { size };
        for turn in 0..4000 {
            let length = if turn % 2 == 0 && size > 0 { size as i64 } else { dice.between(0, 20) };
            let bytes: Vec<u8> = (0..length).map(|_| (dice.next() >> (dice.next() % 64)) as u8).collect();
            let received = kind.receive(&bytes);
            if size > 0 && length != size as i64 {
                let code = if length < size as i64 { "08P01" } else { "22P03" };
                assert_eq!(received.err().map(|error| error.code), Some(code), "{kind} {bytes:?}");
                continue;
            }
            match received {
                Ok(value) if kind == Type::Bool => assert!(same(&value, &Value::Flag(bytes != [0]))),
                // The catalog looks this number up.
                Ok(value) if kind.is_reg() => {
                    let number = u32::from_be_bytes(bytes.try_into().unwrap());
                    assert!(same(&value, &Value::Text(number.to_string().into())));
                }
                // Two zeros become one, and all NaNs do. A jsonb goes out without the blanks in it.
                Ok(value)
                    if kind == NUMERIC
                        || kind.is_float()
                        || matches!(kind, Type::Jsonb | Type::Jsonpath)
                        || kind.bound().is_some()
                        || kind.is_bits() =>
                {
                    check(kind, &[((), value)])
                }
                Ok(value) => assert_eq!(kind.send(&value), Some(bytes)),
                Err(error) if kind.bound().is_some() => {
                    assert!(["08P01", "22P03", "22000", "22003", "22008"].contains(&error.code), "{kind} {error}")
                }
                Err(error) if kind == TIMETZ => assert!(["22008", "22009"].contains(&error.code), "{error}"),
                Err(error) if kind == NUMERIC || kind.is_bits() => {
                    assert!(["08P01", "22P03"].contains(&error.code), "{error}")
                }
                Err(error) if kind == Type::Letter => assert_eq!((error.code, bytes[0].is_ascii()), ("0A000", false)),
                Err(error) if kind == Type::Jsonpath => {
                    assert!(
                        ["08P01", "22021", "22P02", "XX000", "42601", "0A000"].contains(&error.code),
                        "{kind} {error}"
                    );
                }
                Err(error) if [Type::Json, Type::Jsonb].contains(&kind) => {
                    assert!(["08P01", "22021", "22P02", "XX000"].contains(&error.code), "{kind} {error}");
                }
                Err(error) => assert!(["22008", "22021"].contains(&error.code), "{kind} {error}"),
            }
        }
        assert_eq!((kind.send(&Value::Null), kind.print(&Value::Null)), (None, None));
    }
}

/// Random arrays of random values of a type, each with its entries, its sizes and its lower bounds
fn arrays(dice: &mut Dice, values: &[Value], count: usize) -> Vec<Array> {
    let one = |dice: &mut Dice| {
        let sizes: Vec<i32> = (0..dice.between(0, 3)).map(|_| dice.between(1, 3) as i32).collect();
        let bounds: Vec<_> = sizes.iter().map(|size| (*size, [1, 1, 1, 0, -2, 5][dice.next() as usize % 6])).collect();
        let count = if sizes.is_empty() { 0 } else { sizes.iter().product() };
        let entries = (0..count).map(|_| match dice.next() % 5 {
            0 => Value::Null,
            // The first few come often, so that many arrays begin alike.
            1 | 2 => copy_value(&values[dice.next() as usize % values.len().min(3)]),
            _ => copy_value(&values[dice.next() as usize % values.len()]),
        });
        Array { entries: entries.collect(), bounds }
    };
    (0..count).map(|_| one(dice)).collect()
}

/// PostgreSQL's order of arrays, entry by entry
fn order_of(kind: Type, one: &Array, other: &Array) -> Ordering {
    let entries = one.entries.iter().zip(&other.entries).map(|(one, other)| match (one, other) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => Ordering::Greater,
        (_, Value::Null) => Ordering::Less,
        _ => kind.compare(one, other).cmp(&1),
    });
    let parts = |array: &Array| {
        let (sizes, firsts): (Vec<i32>, Vec<i32>) = array.bounds.iter().copied().unzip();
        (array.entries.len(), sizes.len(), sizes, firsts)
    };
    entries.fold(Ordering::Equal, Ordering::then).then_with(|| parts(one).cmp(&parts(other)))
}

/// Two arrays of any type compare as PostgreSQL compares them, and each one comes back from its text and its bytes.
#[test]
fn arrays_sort_by_their_entries() {
    let mut dice = Dice(8);
    let texts =
        ["", "a", "b", "ab", "a\u{1}", "\u{1}", "NULL", "null", "{", "}", ",", "\"", "\\", " ", "a b", "é", "\u{ffff}"];
    for (kind, ..) in types().filter(|(kind, ..)| *kind != Type::Unknown && !kind.is_reg()) {
        let words: &[&str] = match kind {
            Type::Bool => &["f", "t"],
            Type::Bit(_) | Type::Varbit(_) => &["", "0", "00", "001", "01", "1", "111111111"],
            Type::Bytea => &["\\x", "\\x00", "\\x0000", "\\x00ff", "\\x0001", "\\x01", "\\xff", "\\xffff", "\\x61"],
            Type::Int4Range | Type::Int8Range => &["empty", "(,)", "(,-5)", "[-4,5]", "[0,1)"],
            Type::NumRange => &["empty", "(,)", "[0.0,2.30]", "[0.00,2.3]", "(-2,5)"],
            Type::Int4MultiRange => &["{}", "{(,)}", "{[1,2),[3,6)}"],
            Type::DateRange => &["empty", "[2020-01-01,2021-01-02)", "(,2000-01-01]"],
            Type::Uuid => &["00000000-0000-0000-0000-000000000000", "00000000-0000-0000-0000-00000000ff00"],
            Type::Date | TIMESTAMP | TIMESTAMPTZ => &["-infinity", "1999-12-31", "2000-01-01", "infinity"],
            TIMETZ => &["00:30+01", "13:00+01", "12:00+00", "11:00-01", "24:00-12"],
            TIME => &["00:00", "00:00:00.000001", "00:00:01", "12:00", "24:00"],
            Type::Interval => &["-infinity", "-1 day", "0", "30 days", "1 mon", "24:00", "1 day", "infinity"],
            Type::Int2 | Type::Int4 | Type::Int8 => &["0", "1", "-1", "2", "-32768", "32767", "255", "256"],
            NUMERIC | Type::Float4 | Type::Float8 => {
                &["1", "1.0", "1.00", "-1", "0", "0.0", "1e20", "NaN", "-Infinity"]
            }
            Type::Char(_) => &["", " ", "  ", "a", "a ", "a  ", "b", "a b", "\u{1}"],
            Type::Oid => &["0", "1", "2", "255", "256", "4294967295"],
            Type::Letter => &texts[..14],
            Type::Jsonpath => &["$", "$.title", "strict $[*]", "$[0]", "$.*"],
            Type::Json | Type::Jsonb => {
                &["1", "1.0", "1.00", "null", "\"a\"", "[]", "{}", "[1.50, {\"a\": -2.0}]", "[1.5, {\"a\": -2}]", "[1]"]
            }
            _ => &texts,
        };
        let values: Vec<Value> = words.iter().map(|word| kind.parse(word).unwrap()).collect();
        let all = arrays(&mut dice, &values, 600);
        let array = kind.array();
        let kept: Vec<Value> = all.iter().map(|one| one.keep(kind)).collect();
        for (one, value) in all.iter().zip(&kept) {
            let (text, bytes) = (array.print(value).unwrap(), array.send(value).unwrap());
            assert!(same(&array.parse(&text).unwrap(), value), "{array} {text}");
            assert!(same(&array.receive(&bytes).unwrap(), value), "{array} {text}");
            for _ in 0..60 {
                let at = dice.next() as usize % all.len();
                let order = array.compare(value, &kept[at]);
                assert_eq!(
                    order.cmp(&1),
                    order_of(kind, one, &all[at]),
                    "{text} and {}",
                    array.print(&kept[at]).unwrap()
                );
                assert_eq!(compare(&array.bare(value), &array.bare(&kept[at])), order);
            }
        }
        assert_eq!(array.has_twins(), kind.has_twins());
    }
}

/// What a client sends as an array is one, or there is an error.
#[test]
fn arrays_from_a_client() {
    let mut dice = Dice(9);
    let show = |kind: Type, bytes: &[u8]| match kind.array().receive(bytes) {
        Ok(value) => kind.array().print(&value).unwrap(),
        Err(error) => format!("{} {}", error.code, error.message),
    };
    let message = |numbers: &[i32]| numbers.iter().flat_map(|number| number.to_be_bytes()).collect::<Vec<u8>>();
    for (numbers, shown) in [
        (&[1, 0, 23, 2, 1, 4, 1, 4, 2][..], "{1,2}"),
        // Whether there is a NULL shows where one is, whatever the second number says.
        (&[1, 0, 23, 2, 1, 4, 1, -1], "{1,NULL}"),
        (&[1, 1, 23, 1, 0, 4, 1], "[0:0]={1}"),
        (&[2, 0, 23, 2, 1, 1, 1, 4, 1, 4, 2], "{{1},{2}}"),
        (&[1, 0, 23, 0, 5], "{}"),
        (&[2, 0, 23, 2, 1, 0, 1], "{}"),
        (&[1, 2, 23, 1, 1, 4, 1], "22P03 invalid array flags"),
        (&[-1, 0, 23], "22P03 invalid number of dimensions: -1"),
        (&[7, 0, 23], "54000 number of array dimensions (7) exceeds the maximum allowed (6)"),
        (
            &[1, 0, 20, 1, 1, 8, 0, 1],
            "42804 binary data has array element type 20 (bigint) instead of expected 23 (integer)",
        ),
        (&[0, 0, 0], "42804 binary data has array element type 0 (-) instead of expected 23 (integer)"),
        (&[1, 0, 23, -1, 1], "54000 array size exceeds the maximum allowed (2000000)"),
        (&[2, 0, 23, 100_000, 1, 100_000, 1], "54000 array size exceeds the maximum allowed (2000000)"),
        (&[1, 0, 23, 1, i32::MAX, 4, 1], "54000 array lower bound is too large: 2147483647"),
        (&[1, 0, 23, 2_000_000, 1], "08P01 insufficient data left in message"),
        (&[1, 0, 23, 2, 1, 4, 1], "08P01 insufficient data left in message"),
        (&[1, 0, 23, 1, 1, 8, 1], "22P03 insufficient data left in message"),
        (&[1, 0, 23, 1, 1, 8, 1, 1], "22P03 improper binary format in array element 1"),
        (&[1, 0, 23, 1, 1, -2], "22P03 insufficient data left in message"),
        (&[1, 0, 23, 1, 1, 4, 1, 4], "22P03 incorrect binary data format"),
        (&[0, 0, 23, 4], "22P03 incorrect binary data format"),
        (&[1, 0], "08P01 insufficient data left in message"),
    ] {
        assert_eq!(show(Type::Int4, &message(numbers)), shown, "{numbers:?}");
        // Nothing stops the program, whatever is missing or changed.
        let mut bytes = message(numbers);
        for _ in 0..200 {
            let place = dice.next() as usize % bytes.len();
            bytes[place] ^= 1 << (dice.next() % 8);
            show(Type::Int4, &bytes);
            show(Type::Text, &bytes[..place]);
        }
    }
}

/// A text with too many entries is refused before the list of them takes more memory.
#[test]
fn an_array_has_at_most_two_million_entries() {
    let array = Type::Bool.array();
    let text = |entries: usize| format!("{{{}t}}", "t,".repeat(entries - 1));
    assert!(array.parse(&text(2_000_000)).is_ok());
    assert_eq!(show(array, &text(2_000_001)), "54000 array size exceeds the maximum allowed (2000000)");
}

/// A caller of the library can bring any bytes as an array.
#[test]
fn bytes_that_are_no_array() {
    let mut dice = Dice(10);
    let kinds = [Type::Int4, Type::Text, NUMERIC, Type::Bool, Type::Char(None)].map(Type::array);
    let good: Vec<Value> = kinds.iter().map(|kind| kind.parse("[0:1][1:1]={{1},{0}}").unwrap()).collect();
    for turn in 0..50_000 {
        let Value::Text(mut kept) = copy_value(&good[turn % 5]) else { panic!("an array is bytes") };
        for _ in 0..=dice.next() % 3 {
            let place = dice.next() as usize % kept.len();
            kept[place] = [0, 1, 2, 3, 4, 255, dice.next() as u8][dice.next() as usize % 7];
        }
        kept.truncate(if dice.next().is_multiple_of(4) { dice.next() as usize % kept.len() } else { kept.len() });
        let (kind, value) = (kinds[turn % 5], Value::Text(kept));
        assert!(kind.print(&value).is_some() && kind.send(&value).is_some());
        assert!(kind.compare(&value, &good[turn % 5]) < 3);
    }
}

/// The file of a zone with three changes between two kinds of time, which are so many seconds ahead of UTC
fn zone_file(changes: [i64; 3], ahead: [i32; 2]) -> Vec<u8> {
    let head = |counts: [u32; 3]| [b"TZif2".as_slice(), &[0; 27], &counts.map(u32::to_be_bytes).concat()].concat();
    let kind = |ahead: i32, name: u8| [ahead.to_be_bytes().as_slice(), &[0, name]].concat();
    let changes = [&changes.map(i64::to_be_bytes).concat(), [1, 0, 1].as_slice()].concat();
    let names = b"ONE\0TWO\0\nONE-1TWO,M3.5.0,M10.5.0/3\n".to_vec();
    [head([0; 3]), head([3, 2, 8]), changes, kind(ahead[0], 0), kind(ahead[1], 4), names].concat()
}

/// A damaged file is refused, or gives odd times, but it never ends the program.
#[test]
fn damaged_zones() {
    let is_read = |file: &[u8]| {
        let Some(rules) = Rules::read(file) else { return false };
        let zone = Zone::Rules(Box::leak(Box::new(rules)));
        for moment in [i64::MIN, *MOMENTS.start(), 0, *MOMENTS.end(), i64::MAX] {
            let _ = (zone.local(moment), zone.moment(moment), zone.named("two", moment));
        }
        true
    };
    let sound = zone_file([-1 << 59, 0, 1 << 30], [3600, 7200]);
    assert!(is_read(&sound) && is_read(&zone_file([i64::MIN, 0, i64::MAX], [3600, 7200])));
    assert!(!is_read(&zone_file([0, 1 << 30, 1], [3600, 7200])), "changes that go back");
    assert!(!is_read(&zone_file([0, 1, 2], [i32::MIN, 0])) && !is_read(&zone_file([0, 1, 2], [0, i32::MAX])));
    let mut dice = Dice(9);
    for _ in 0..2000 {
        let mut file = sound.clone();
        for _ in 0..dice.between(1, 3) {
            let at = dice.between(0, file.len() as i64 - 1) as usize;
            file[at] = dice.next() as u8;
        }
        is_read(&file);
    }
}

/// Only a file as large as those of zones is read, and a link in a circle doesn't make names without an end.
#[test]
fn files_of_zones() {
    let folder = env::temp_dir().join(format!("lemmadb-zones-{}", id()));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("Small"), "TZif").unwrap();
    fs::File::create(folder.join("Large")).unwrap().set_len(1 << 20).unwrap();
    assert!(Command::new("mkfifo").arg(folder.join("Pipe")).status().unwrap().success());
    os::unix::fs::symlink(".", folder.join("Round")).unwrap();
    let read = |name| find(folder.clone(), name);
    assert_eq!(read("small"), Some(("Small".to_string(), b"TZif".to_vec())));
    assert_eq!(read("ROUND/round/round/small").map(|it| it.0).as_deref(), Some("Round/Round/Round/Small"));
    for name in ["round/round/round/round/small", "large", "pipe", "round", "none", "", "../small", "/small", "small/"]
    {
        assert_eq!(read(name), None, "{name}");
    }
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn bit_strings_keep_prefix_order_and_exact_bit_counts() {
    let mut dice = Dice(52);
    for kind in [Type::Bit(None), Type::Varbit(None)] {
        let mut values = Vec::new();
        for length in 0..=160 {
            let digits: String = (0..length).map(|_| if dice.next() & 1 == 0 { '0' } else { '1' }).collect();
            let value = exact(kind, &digits);
            values.push((digits, value));
        }
        check(kind, &values);
        let dirty = kind.receive(&[0, 0, 0, 3, 0xbf]).unwrap();
        assert_eq!(kind.send(&dirty).unwrap(), [0, 0, 0, 3, 0xa0]);
        for bad in [&[0xff; 4][..], &[0, 0, 0, 9, 1], &[0, 0, 0, 0, 1]] {
            assert!(kind.receive(bad).is_err());
        }
    }
}

#[test]
fn times_with_offsets_sort_by_utc_then_seconds_west() {
    let mut dice = Dice(607);
    let mut values = vec![];
    for _ in 0..512 {
        let local = dice.between(0, DAY);
        let west = dice.between(-57599, 57599);
        let bytes = [&local.to_be_bytes()[..], &(west as i32).to_be_bytes()].concat();
        let value = TIMETZ.receive(&bytes).unwrap();
        assert_eq!(TIMETZ.send(&value).unwrap(), bytes);
        values.push(((local + west * SECOND, west), value));
    }
    for west in [-43200, -3600, 0, 3600, 43200] {
        let utc = DAY / 2;
        let local = utc - west * SECOND;
        values.push(((utc, west), Value::Int(Clock { local, west }.keep(None).unwrap())));
    }
    check(TIMETZ, &values);
    for (local, west, code) in [(-1, 0i32, "22008"), (DAY + 1, 0, "22008"), (0, -57600, "22009"), (0, 57600, "22009")] {
        let bytes = [&local.to_be_bytes()[..], &west.to_be_bytes()].concat();
        assert_eq!(TIMETZ.receive(&bytes).err().map(|error| error.code), Some(code));
    }
}

#[test]
fn jsonpath_wire_limits_and_cancellation() {
    let kind = Type::Jsonpath;
    let path = kind.receive(b"\x01lax $.x[0]").unwrap();
    assert_eq!(kind.send(&path).unwrap(), b"\x01$.\"x\"[0]");
    assert_eq!(kind.receive(b"\x02$").err().unwrap().code, "XX000");
    assert_eq!(kind.parse(&format!("$.\"{}\"", "k".repeat(65536))).err().unwrap().code, "54000");
    let long = String::from("$") + &"[*]".repeat(1000);
    let path = kind.parse(&long).unwrap();
    assert_eq!(kind.parse(&(long + "[*]")).err().unwrap().code, "54000");
    let root = json::Kept::null();
    let exists = jsonpath::KindOfPath::Operator;
    let mut limits = Limits::default();
    let args = [path];
    assert!(matches!(exists.query(root, &args, &limits), Ok(Value::Flag(true))));
    limits.start(Some(Duration::ZERO), None);
    assert_eq!(exists.query(root, &args, &limits).err().unwrap().code, "57014");

    let nested = format!("[{}null]", "0,".repeat(2000));
    let Value::Text(bytes) = Type::Jsonb.parse(&nested).unwrap() else { panic!() };
    let mut cursor = json::Kept::of(&bytes);
    assert_eq!(cursor.take_checked(Some(&limits)).err().unwrap().code, "57014");
}
