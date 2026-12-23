use super::*;
use crate::store::Limits;
use lemmadb_core::lemma_row::compare;
use std::cmp::Ordering;
use std::time::Duration;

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

/// The value as it is printed and its bytes, or the error's code and message
fn show(kind: Type, text: &str) -> String {
    match kind.parse(text) {
        Ok(value) => format!("{} | \\x{}", kind.print(&value).unwrap(), hex(&kind.send(&value).unwrap())),
        Err(error) => format!("{} {}", error.code, error.message),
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
            _ => Type::named(name.trim_matches('!')).unwrap(),
        };
        let (text, shown) = (plain(text), plain(shown));
        if name.starts_with('!') {
            let error = kind.parse(&text).err().unwrap_or_else(|| panic!("{line}"));
            assert!(error.code == "22007" && error.hint.is_some(), "{line}");
        } else {
            assert_eq!(show(kind, &text), shown, "{line}");
        }
        lines += 1;
    }
    assert!(lines > 400);
}

#[test]
fn names_and_numbers() {
    for (kind, oid, _, names) in TYPES {
        assert_eq!(Type::from_oid(oid), Some(kind));
        let shown = if kind == Type::Char(None) { "bpchar" } else { names[0] };
        assert_eq!((kind.oid(), kind.name(), kind.to_string()), (oid, names[0], shown.to_string()));
        for name in names {
            assert_eq!(Type::named(name), Some(kind).filter(|kind| *kind != Type::Unknown));
        }
    }
    for name in ["bit", "json", "jsonb", "interval", "time", "", "INT"] {
        assert_eq!(Type::named(name), None, "{name}");
    }
    for (kind, shown) in [
        (Type::Varchar(Some(3)), "character varying(3)"),
        (Type::Char(Some(1)), "character(1)"),
        (Type::Numeric(Some((10, -2))), "numeric(10,-2)"),
    ] {
        let plain = kind.plain();
        assert_eq!((kind.to_string(), kind.oid(), kind.name()), (shown.to_string(), plain.oid(), plain.name()));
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
    for (number, shown) in [(-0.0, "0"), (f64::from_bits(u64::MAX), "NaN"), (f64::from_bits((0x7ff0 << 48) + 1), "NaN")]
    {
        let value = Type::Float8.receive(&number.to_be_bytes()).unwrap();
        assert_eq!(Type::Float8.print(&value).as_deref(), Some(shown));
        assert!(same(&value, &Type::Float8.parse(shown).unwrap()));
    }
    assert_eq!(show(Type::Float8, "-0"), show(Type::Float8, "0"));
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
    let mut times = vec![(((i64::MIN, 0, 0), String::new()), exact(Type::Timestamp, "-infinity"))];
    times.push((((i64::MAX, 0, 0), String::new()), exact(Type::Timestamp, "infinity")));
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
        times.push(((date, clock.clone()), exact(Type::Timestamp, &format!("{day} {clock}{era}"))));
        assert!(same(&exact(Type::Timestamptz, &format!("{day} {clock}+00{era}")), &times.last().unwrap().1));
    }
    check(Type::Date, &dates);
    check(Type::Timestamp, &times);
    check(Type::Timestamptz, &times);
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
        let (days, micros) = (number(Type::Date, day), number(Type::Timestamp, moment));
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
        (Type::Timestamp, i64::MAX, i64::MAX - 1, Error::new("22008", "timestamp out of range")),
        (Type::Timestamptz, i64::MIN, i64::MIN + 1, Error::new("22008", "timestamp out of range")),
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
    for (kind, .., size, _) in TYPES {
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
                // Two zeros become one, and all NaNs do.
                Ok(value) if kind == NUMERIC || kind.is_float() => check(kind, &[((), value)]),
                Ok(value) => assert_eq!(kind.send(&value), Some(bytes)),
                Err(error) if kind == NUMERIC => assert!(["08P01", "22P03"].contains(&error.code), "{error}"),
                Err(error) => assert!(["22008", "22021"].contains(&error.code), "{kind} {error}"),
            }
        }
        assert_eq!((kind.send(&Value::Null), kind.print(&Value::Null)), (None, None));
    }
}
