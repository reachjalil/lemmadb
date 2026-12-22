use super::*;
use lemmadb_core::lemma_row::compare;

/// The value as PostgreSQL prints it, or the error's code and message
fn show(kind: Type, text: &str) -> String {
    match kind.parse(text) {
        Ok(value) => kind.print(&value).expect("a text never gives NULL"),
        Err(error) => format!("{} {}", error.code, error.message),
    }
}

#[test]
fn names_and_numbers() {
    for (kind, oid, _, names) in TYPES {
        assert_eq!(Type::from_oid(oid), Some(kind));
        assert_eq!((kind.oid(), kind.name(), kind.to_string()), (oid, names[0], names[0].to_string()));
        for name in names {
            assert_eq!(Type::named(name), Some(kind).filter(|kind| *kind != Type::Unknown));
        }
    }
    for name in ["real", "numeric", "decimal", "char", "json", "jsonb", "interval", "time", "", "INT"] {
        assert_eq!(Type::named(name), None, "{name}");
    }
    assert_eq!(Type::from_oid(1700), None);
    assert_eq!((Type::Varchar(Some(3)).oid(), Type::Varchar(Some(3)).name()), (1043, "character varying"));
    assert_eq!(Type::Varchar(Some(3)).to_string(), "character varying(3)");
}

#[test]
fn integers() {
    for text in ["-32768", "32767", "0", "-1"] {
        assert_eq!(show(Type::Int2, text), text);
    }
    for (text, number) in [("  +7\n", "7"), ("1_000", "1000"), ("-0x80000000", "-2147483648"), ("0x_1f", "31")] {
        assert_eq!(show(Type::Int4, text), number);
    }
    assert_eq!(show(Type::Int8, "-9223372036854775808"), "-9223372036854775808");
    assert_eq!(show(Type::Int8, "0b11"), "3");
    assert_eq!(show(Type::Int8, "0O17"), "15");
    for text in ["", " ", "-", "x", "1x", "1 2", "- 1", "+-1", "_1", "1_", "1__2", "0x", "0x_", "0b2", "1.0", "1e3"] {
        assert_eq!(show(Type::Int4, text), format!("22P02 invalid input syntax for type integer: \"{text}\""));
    }
    for (kind, text) in [
        (Type::Int2, "32768"),
        (Type::Int2, "-32769"),
        (Type::Int4, "300000000000"),
        (Type::Int8, "9223372036854775808"),
        (Type::Int8, "-0x8000000000000001"),
        (Type::Int8, "99999999999999999999999999999999999999999999"),
    ] {
        assert_eq!(show(kind, text), format!("22003 value \"{text}\" is out of range for type {kind}"));
    }
}

#[test]
fn booleans() {
    for text in ["t", "TRUE", " tru ", "y", "yes", "on", "1"] {
        assert_eq!(show(Type::Bool, text), "t");
    }
    for text in ["f", "False", "n", "no", "of", "OFF", "0\t"] {
        assert_eq!(show(Type::Bool, text), "f");
    }
    for text in ["", "o", "2", "truee", "t f", "01"] {
        assert_eq!(show(Type::Bool, text), format!("22P02 invalid input syntax for type boolean: \"{text}\""));
    }
}

#[test]
fn texts() {
    let three = Type::Varchar(Some(3));
    let kept = |kind: Type, text: &str| kind.print(&kind.cut(Value::Text(text.into())));
    assert_eq!(show(Type::Text, " Å\n"), " Å\n");
    assert_eq!(show(three, "Åäö"), "Åäö");
    assert_eq!(show(three, "ab    "), "ab ");
    assert_eq!(show(three, "Åäö  "), "Åäö");
    assert_eq!(show(three, "abc d"), "22001 value too long for type character varying(3)");
    assert_eq!(show(Type::Varchar(None), "abc d"), "abc d");
    assert_eq!(kept(three, "Åäöü"), Some("Åäö".to_string()));
    assert_eq!(kept(Type::Varchar(None), "abcd"), Some("abcd".to_string()));
    assert_eq!(show(Type::Text, "a\0"), "22021 invalid byte sequence for encoding \"UTF8\": 0x00");
    for (bytes, shown) in [
        (&b"ab\xff"[..], "0xff"),
        (b"\xc3\x28", "0xc3 0x28"),
        (b"\xe2\x82", "0xe2 0x82"),
        (b"\xf0\x9f\x92", "0xf0 0x9f 0x92"),
        (b"a\0\xff", "0x00"),
        (b"\xed\xa0\x80", "0xed 0xa0 0x80"),
    ] {
        let error = Type::Text.receive(bytes).err().expect("not UTF-8");
        assert_eq!((error.code, error.message.split(": ").nth(1)), ("22021", Some(shown)));
    }
}

#[test]
fn ranges() {
    assert_eq!(Type::Int2.fits(Value::Int(40000)).err(), Some(Error::new("22003", "smallint out of range")));
    assert_eq!(Type::Int4.fits(Value::Int(1 << 31)).err(), Some(Error::new("22003", "integer out of range")));
    assert_eq!(compare(&Type::Int4.fits(Value::Int(5)).unwrap(), &Value::Int(5)), 1);
    assert_eq!(compare(&Type::Int2.fits(Value::Null).unwrap(), &Value::Null), 1);
}

#[test]
fn binary() {
    for (kind, text, bytes) in [
        (Type::Bool, "t", &[1][..]),
        (Type::Int2, "-2", &[255, 254]),
        (Type::Int4, "258", &[0, 0, 1, 2]),
        (Type::Int8, "-1", &[255; 8]),
        (Type::Text, "hé", b"h\xc3\xa9"),
    ] {
        let value = kind.parse(text).unwrap();
        assert_eq!(kind.send(&value).as_deref(), Some(bytes));
        assert_eq!(kind.print(&kind.receive(bytes).unwrap()).as_deref(), Some(text));
        if kind.size() > 0 {
            assert_eq!(kind.receive(&bytes[1..]).err().map(|error| error.code), Some("22P03"));
        }
    }
    assert_eq!(Type::Int4.send(&Value::Null), None);
}
