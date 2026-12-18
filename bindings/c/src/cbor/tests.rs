use mdl::runtime::Value;
use mdl::time::Timestamp;
use proptest::prelude::*;

use super::{MAX_DEPTH, Malformed, read, write};

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
        .collect()
}

fn written(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write(value, &mut out).unwrap();
    out
}

fn object(entries: &[(&str, Value)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

/// RFC 8949's examples (appendix A) of what this module writes: each is
/// written as the RFC encodes it, and read back as the value.
#[test]
fn values_are_written_as_rfc_8949_encodes_them() {
    let int = Value::Integer;
    let text = |text: &str| Value::Text(text.to_string());
    let cases = [
        (int(0), "00"),
        (int(1), "01"),
        (int(10), "0a"),
        (int(23), "17"),
        (int(24), "1818"),
        (int(25), "1819"),
        (int(100), "1864"),
        (int(1000), "1903e8"),
        (int(1_000_000), "1a000f4240"),
        (int(1_000_000_000_000), "1b000000e8d4a51000"),
        (int(18_446_744_073_709_551_615), "1bffffffffffffffff"),
        (int(-1), "20"),
        (int(-10), "29"),
        (int(-100), "3863"),
        (int(-1000), "3903e7"),
        (int(-18_446_744_073_709_551_616), "3bffffffffffffffff"),
        (Value::Float(1.1), "fb3ff199999999999a"),
        (Value::Float(1.0e300), "fb7e37e43c8800759c"),
        (Value::Float(-4.1), "fbc010666666666666"),
        (Value::Bool(false), "f4"),
        (Value::Bool(true), "f5"),
        (Value::Absent, "f6"),
        (text(""), "60"),
        (text("a"), "6161"),
        (text("IETF"), "6449455446"),
        (text("\u{fc}"), "62c3bc"),
        (text("\u{6c34}"), "63e6b0b4"),
        (Value::Bytes(Vec::new()), "40"),
        (Value::Bytes(vec![1, 2, 3, 4]), "4401020304"),
        (Value::List(Vec::new()), "80"),
        (Value::List(vec![int(1), int(2), int(3)]), "83010203"),
        (
            Value::List(vec![
                int(1),
                Value::List(vec![int(2), int(3)]),
                Value::List(vec![int(4), int(5)]),
            ]),
            "8301820203820405",
        ),
        (
            Value::List((1..=25).map(int).collect()),
            "98190102030405060708090a0b0c0d0e0f101112131415161718181819",
        ),
        (object(&[]), "a0"),
        (
            object(&[("a", int(1)), ("b", Value::List(vec![int(2), int(3)]))]),
            "a26161016162820203",
        ),
    ];
    for (value, encoded) in cases {
        assert_eq!(written(&value), hex(encoded), "{value:?}");
        assert_eq!(read(&hex(encoded)), Ok(value), "{encoded}");
    }
}

/// Floats are read at every width, though written at one: RFC 8949's
/// examples in 16 and 32 bits.
#[test]
fn floats_are_read_at_any_width() {
    for (encoded, value) in [
        ("f90000", 0.0),
        ("f98000", -0.0),
        ("f93c00", 1.0),
        ("f93e00", 1.5),
        ("f97bff", 65504.0),
        ("f90001", 5.960464477539063e-8),
        ("f90400", 0.00006103515625),
        ("f9c400", -4.0),
        ("f97c00", f64::INFINITY),
        ("f9fc00", f64::NEG_INFINITY),
        ("fa47c35000", 100000.0),
        ("fa7f7fffff", 3.4028234663852886e38),
        ("fa7f800000", f64::INFINITY),
        ("fb3ff199999999999a", 1.1),
    ] {
        let Ok(Value::Float(read)) = read(&hex(encoded)) else {
            panic!("{encoded}");
        };
        assert_eq!(read.to_bits(), f64::to_bits(value), "{encoded}");
    }
    for nan in ["f97e00", "fa7fc00000", "fb7ff8000000000000"] {
        assert!(matches!(read(&hex(nan)), Ok(Value::Float(f)) if f.is_nan()));
    }
    // Every 16-bit float is the double of the same value: checked against
    // the conversion through 32 bits for all 65,536, by another route.
    for bits in 0..=u16::MAX {
        let Ok(Value::Float(read)) = read(&[0xf9, (bits >> 8) as u8, bits as u8]) else {
            panic!("{bits:#06x}");
        };
        let (sign, exponent, fraction) = (bits >> 15, (bits >> 10) & 0x1f, bits & 0x3ff);
        let wanted = match exponent {
            31 if fraction != 0 => {
                assert!(read.is_nan(), "{bits:#06x}");
                continue;
            }
            31 => f64::INFINITY,
            // Subnormal: fraction / 2^24; else (1024 + fraction) / 2^(25 - e).
            0 => f64::from(fraction) / 16_777_216.0,
            _ if exponent >= 25 => f64::from(1024 + fraction) * f64::from(1u32 << (exponent - 25)),
            _ => f64::from(1024 + fraction) / f64::from(1u32 << (25 - exponent)),
        };
        let wanted = if sign == 1 { -wanted } else { wanted };
        assert_eq!(read.to_bits(), wanted.to_bits(), "{bits:#06x}");
    }
    // A double keeps its bits, a NaN's payload among them.
    let payload = f64::from_bits(0x7ff8_0000_dead_beef);
    let Ok(Value::Float(back)) = read(&written(&Value::Float(payload))) else {
        panic!();
    };
    assert_eq!(back.to_bits(), payload.to_bits());
}

/// An instant is RFC 9581's tag 1001 over whole seconds and the
/// nanoseconds past them, apart from every integer.
#[test]
fn an_instant_is_a_tagged_time() {
    let at = Timestamp::new(1_700_000_000, 123_456_789).unwrap();
    let encoded = written(&Value::Instant(at));
    assert_eq!(encoded, hex("d903e9a2011a6553f100281a075bcd15"));
    assert_eq!(read(&encoded), Ok(Value::Instant(at)));
    // Before 1970, and without nanoseconds, in either order.
    let before = Timestamp::new(-1, 999_999_999).unwrap();
    assert_eq!(
        read(&written(&Value::Instant(before))),
        Ok(Value::Instant(before))
    );
    let whole = Value::Instant(Timestamp::new(86_400, 0).unwrap());
    assert_eq!(read(&hex("d903e9a1011a00015180")), Ok(whole.clone()));
    assert_eq!(read(&hex("d903e9a22800011a00015180")), Ok(whole));
    for wrong in [
        // Not a map; an empty one; seconds missing; a key twice; another
        // key; a billion nanoseconds; a float.
        "d903e91a00015180",
        "d903e9a0",
        "d903e9a12800",
        "d903e9a201000101",
        "d903e9a201000200",
        "d903e9a20100281a3b9aca00",
        "d903e9a101f93c00",
    ] {
        let found = read(&hex(wrong)).unwrap_err();
        assert_eq!(
            (found.at, found.why.starts_with("a time that isn't")),
            (0, true),
            "{wrong}"
        );
    }
}

/// What isn't one of the values is refused where it is.
#[test]
fn other_cbor_is_refused_where_it_is() {
    let refused = |encoded: &str| {
        let Malformed { at, why } = read(&hex(encoded)).unwrap_err();
        (at, why)
    };
    assert_eq!(refused(""), (0, "the value is cut short"));
    assert_eq!(refused("0001"), (1, "bytes after the value"));
    assert_eq!(refused("18"), (1, "the value is cut short"));
    assert_eq!(refused("6261"), (1, "the value is cut short"));
    assert_eq!(refused("8301"), (1, "the value is cut short"));
    assert_eq!(refused("83010218"), (4, "the value is cut short"));
    // A count no input could hold reserves nothing.
    assert_eq!(refused("9bffffffffffffffff"), (9, "the value is cut short"));
    assert_eq!(refused("bbffffffffffffffff"), (9, "the value is cut short"));
    assert_eq!(refused("5bffffffffffffffff"), (9, "the value is cut short"));
    assert_eq!(refused("61ff"), (1, "text that isn't UTF-8"));
    assert_eq!(refused("a10102"), (1, "a map's key that isn't text"));
    assert_eq!(refused("a2616101616102"), (4, "a map's key given twice"));
    assert_eq!(
        refused("f7"),
        (0, "a simple value other than false, true and null")
    );
    assert_eq!(
        refused("f0"),
        (0, "a simple value other than false, true and null")
    );
    assert_eq!(
        refused("c11a514b67b0"),
        (0, "a tag other than 1001, a time")
    );
    assert_eq!(refused("1c"), (0, "a reserved value"));
    for indefinite in ["9f01ff", "bf616101ff", "5f4101ff", "7f6161ff"] {
        assert_eq!(
            refused(indefinite),
            (0, "an indefinite length, which isn't read"),
            "{indefinite}"
        );
    }
    assert_eq!(
        refused("ff"),
        (0, "a simple value other than false, true and null")
    );

    let nested = |depth: usize| {
        let mut bytes = vec![0x81; depth];
        bytes.push(0x00);
        bytes
    };
    assert!(read(&nested(MAX_DEPTH)).is_ok());
    let found = read(&nested(MAX_DEPTH + 1)).unwrap_err();
    assert_eq!((found.at, found.why), (MAX_DEPTH + 1, "nested too deep"));
}

/// A count is only a claim, and reading costs what the bytes are worth:
/// lists nested as deep as they go, each claiming every byte left, are
/// refused without room being set aside for what they claim, and an
/// object of many keys is read in time that grows with their number.
#[test]
#[cfg_attr(
    miri,
    ignore = "times megabytes of input, which Miri reads a thousand times slower"
)]
fn a_hostile_count_costs_no_more_than_its_bytes() {
    // 159 lists, each of as many items as bytes remain, then zeros.
    let filler = 200_000usize;
    let mut bytes = Vec::new();
    for level in 0..159usize {
        let claimed = (filler + (158 - level) * 5) as u32;
        bytes.push(0x9a);
        bytes.extend_from_slice(&claimed.to_be_bytes());
    }
    bytes.resize(bytes.len() + filler, 0);
    assert!(read(&bytes).is_err());

    let keys = 60_000u32;
    let mut bytes = vec![0xba];
    bytes.extend_from_slice(&keys.to_be_bytes());
    for key in 0..keys {
        let name = format!("{key:05}");
        bytes.push(0x65);
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0x00);
    }
    let started = std::time::Instant::now();
    let Ok(Value::Object(entries)) = read(&bytes) else {
        panic!("an object of {keys} keys");
    };
    assert_eq!(entries.len(), keys as usize);
    // Comparing each key with every earlier one took over ten seconds.
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    // A key that comes twice is still found, however far apart.
    let at = bytes.len() - 7;
    bytes[at + 1..at + 6].copy_from_slice(b"00000");
    assert_eq!(read(&bytes).unwrap_err().why, "a map's key given twice");
}

/// An integer outside CBOR's two integer types isn't written.
#[test]
fn an_integer_cbor_has_no_type_for_isnt_written() {
    for n in [1i128 << 64, -(1i128 << 64) - 1, i128::MAX, i128::MIN] {
        assert_eq!(write(&Value::Integer(n), &mut Vec::new()), None, "{n}");
    }
}

fn values() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        (-(1i128 << 64)..(1i128 << 64)).prop_map(Value::Integer),
        any::<i64>().prop_map(|n| Value::Integer(i128::from(n))),
        any::<u64>().prop_map(|bits| Value::Float(f64::from_bits(bits))),
        any::<bool>().prop_map(Value::Bool),
        ".{0,12}".prop_map(Value::Text),
        proptest::collection::vec(any::<u8>(), 0..40).prop_map(Value::Bytes),
        (
            Timestamp::MIN.seconds()..=Timestamp::MAX.seconds(),
            0u32..1_000_000_000
        )
            .prop_filter_map("in range", |(s, n)| Timestamp::new(s, n)
                .map(Value::Instant)),
        Just(Value::Absent),
    ];
    leaf.prop_recursive(5, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::List),
            proptest::collection::btree_map("[a-z_]{0,8}", inner, 0..6)
                .prop_map(|map| Value::Object(map.into_iter().collect())),
        ]
    })
}

/// Floats compared by their bits, so a NaN equals itself.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
        (Value::List(a), Value::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ka, a), (kb, b))| ka == kb && same(a, b))
        }
        _ => a == b,
    }
}

proptest! {
    /// Every value is read back as it was written, bit for bit.
    #[test]
    fn a_value_reads_back_as_written(value in values()) {
        let encoded = written(&value);
        let back = read(&encoded);
        prop_assert!(matches!(&back, Ok(back) if same(back, &value)), "{:?}", back);
    }

    /// No bytes make reading panic, and what reads is written back to
    /// bytes that read the same.
    #[test]
    fn any_bytes_are_read_or_refused(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        if let Ok(value) = read(&bytes) {
            let again = read(&written(&value));
            prop_assert!(matches!(&again, Ok(again) if same(again, &value)));
        }
    }

    /// A written value cut anywhere is refused, never read as another.
    #[test]
    fn a_cut_value_is_refused(value in values(), cut in any::<prop::sample::Index>()) {
        let encoded = written(&value);
        let at = cut.index(encoded.len());
        prop_assert!(read(&encoded[..at]).is_err());
    }
}
