use super::*;
use crate::ir::CompareOp;

#[test]
fn sentinels_compare_by_value() {
    let invalid = [
        Scalar::Int(-9999),
        Scalar::Str("18446744073709551615".into()),
    ];
    assert!(is_sentinel(&invalid, &Value::Int(-9999)));
    assert!(is_sentinel(&invalid, &Value::Float(-9999.0)));
    assert!(is_sentinel(&invalid, &Value::Uint(u64::MAX)));
    assert!(!is_sentinel(&invalid, &Value::Float(-9999.5)));
    assert!(!is_sentinel(&invalid, &Value::Int(0)));
    let text = [Scalar::Str("N/A".into()), Scalar::Str("9999".into())];
    assert!(is_sentinel(&text, &Value::Str("N/A".into())));
    assert!(!is_sentinel(&text, &Value::Str("n/a".into())));
    // On a string field, a sentinel's digits are text.
    assert!(is_sentinel(&text, &Value::Str("9999".into())));
    assert!(!is_sentinel(&text, &Value::Str("09999".into())));
}

fn plain() -> ScalarMeaning<'static> {
    ScalarMeaning {
        conversion: None,
        invalid: &[],
        invalid_when: None,
        unit: None,
    }
}

#[test]
fn numbers_that_arent_finite_are_flagged_with_their_raw_value() {
    let f64_param = Param::new(ParamType::F64);
    let (value, quality) = sample_value(
        &f64_param,
        plain(),
        &Value::Float(f64::NAN),
        &Record::default(),
    )
    .unwrap();
    assert!(matches!(value, SampleValue::F64(x) if x.is_nan()));
    assert_eq!(quality, Quality::NonFinite);

    let huge = Conversion::linear(1e300, 0.0);
    let scaled = ScalarMeaning {
        conversion: Some(&huge),
        invalid: &[],
        invalid_when: None,
        unit: None,
    };
    assert_eq!(
        sample_value(&f64_param, scaled, &Value::Float(1e10), &Record::default()).unwrap(),
        (SampleValue::F64(1e10), Quality::NonFinite)
    );
    let engineering = engineering(scaled, &Value::Float(1e10), &Record::default()).unwrap();
    assert_eq!(
        (engineering.value, engineering.quality),
        (SampleValue::F64(1e10), Quality::NonFinite)
    );
    let engineering = engineering_of_plain(&Value::Float(f64::INFINITY));
    assert_eq!(engineering.quality, Quality::NonFinite);
}

fn engineering_of_plain(value: &Value<'_>) -> Engineering {
    engineering(plain(), value, &Record::default()).unwrap()
}

#[test]
fn a_value_past_its_params_range_is_flagged_not_fatal() {
    let i64_param = Param::new(ParamType::I64);
    assert_eq!(
        sample_value(
            &i64_param,
            plain(),
            &Value::Uint(1 << 63),
            &Record::default()
        )
        .unwrap(),
        (SampleValue::U64(1 << 63), Quality::OutOfRange)
    );
    assert_eq!(
        sample_value(&i64_param, plain(), &Value::Uint(7), &Record::default()).unwrap(),
        (SampleValue::I64(7), Quality::Good)
    );
}

#[test]
fn a_composite_has_its_worst_members_quality() {
    let composite = CompiledComposite {
        param: "nav.pos".to_string(),
        frame: Frame::Ecef,
        lineage: "x,y,z".to_string(),
        members: ["x", "y", "z"]
            .into_iter()
            .map(|name| Member {
                parts: vec![Part::Name(name.to_string())],
                conversion: None,
                invalid: vec![Scalar::Int(-1)],
                invalid_when: None,
                unit: None,
            })
            .collect(),
        invalid: Vec::new(),
    };
    let mut catalog = Catalog::default();
    catalog
        .params
        .insert("nav.pos".to_string(), Param::new(ParamType::Vec3));
    let record = |values: [Value<'static>; 3]| {
        let mut record = Record::default();
        for (index, (name, value)) in ["x", "y", "z"].into_iter().zip(values).enumerate() {
            record.push(index, name, value);
        }
        record
    };
    let quality = |values| {
        composite
            .sample(&catalog, &record(values))
            .unwrap()
            .unwrap()
            .quality
    };
    assert_eq!(
        quality([Value::Float(1.0), Value::Float(2.0), Value::Float(3.0)]),
        Quality::Good
    );
    assert_eq!(
        quality([Value::Float(f64::NAN), Value::Float(2.0), Value::Float(3.0)]),
        Quality::NonFinite
    );
    assert_eq!(
        quality([Value::Float(f64::NAN), Value::Int(-1), Value::Float(3.0)]),
        Quality::Invalid
    );
}

/// A composite whose members' raw values match one of its `invalid` lists
/// has no reading, though no member alone is a sentinel: its value is its
/// raw members, of quality `invalid`. Each member matches as it would its
/// own sentinel, so a float matches an integer by value, -0.0 among them.
#[test]
fn a_composite_whose_members_match_its_invalid_values_has_no_reading() {
    let composite = CompiledComposite {
        param: "nav.vel".to_string(),
        frame: Frame::Ecef,
        lineage: "vx,vy,vz".to_string(),
        members: ["vx", "vy", "vz"]
            .into_iter()
            .map(|name| Member {
                parts: vec![Part::Name(name.to_string())],
                conversion: Some(Conversion::linear(2.0, 0.0)),
                invalid: Vec::new(),
                invalid_when: None,
                unit: None,
            })
            .collect(),
        invalid: vec![
            vec![Scalar::Int(0), Scalar::Int(0), Scalar::Int(0)],
            vec![Scalar::Int(1), Scalar::Int(-1), Scalar::Int(7)],
        ],
    };
    let mut catalog = Catalog::default();
    catalog
        .params
        .insert("nav.vel".to_string(), Param::new(ParamType::Vec3));
    let sample = |values: [Value<'static>; 3]| {
        let mut record = Record::default();
        for (index, (name, value)) in ["vx", "vy", "vz"].into_iter().zip(values).enumerate() {
            record.push(index, name, value);
        }
        let sample = composite.sample(&catalog, &record).unwrap().unwrap();
        (sample.value, sample.quality)
    };
    let vel = |x, y, z| SampleValue::Vec3 {
        frame: Frame::Ecef,
        x,
        y,
        z,
    };
    assert_eq!(
        sample([Value::Float(0.0), Value::Float(0.0), Value::Float(0.0)]),
        (vel(0.0, 0.0, 0.0), Quality::Invalid)
    );
    assert_eq!(
        sample([Value::Float(-0.0), Value::Uint(0), Value::Int(0)]),
        (vel(-0.0, 0.0, 0.0), Quality::Invalid)
    );
    assert_eq!(
        sample([Value::Int(1), Value::Int(-1), Value::Float(7.0)]),
        (vel(1.0, -1.0, 7.0), Quality::Invalid)
    );
    // One member that isn't its value in a list is a reading, and so is a
    // match spread over two lists.
    assert_eq!(
        sample([Value::Float(0.0), Value::Float(0.0), Value::Float(0.5)]),
        (vel(0.0, 0.0, 1.0), Quality::Good)
    );
    assert_eq!(
        sample([Value::Float(1.0), Value::Float(0.0), Value::Float(0.0)]),
        (vel(2.0, 0.0, 0.0), Quality::Good)
    );
    assert_eq!(
        sample([Value::Float(0.0), Value::Float(f64::NAN), Value::Float(0.0)]).1,
        Quality::NonFinite
    );
}

/// A field whose `invalid_when` holds on its record has no reading, as
/// one holding a sentinel has: its sample and engineering value are its
/// raw value, of quality `invalid`.
#[test]
fn a_field_whose_invalid_when_holds_has_no_reading() {
    let flag = Condition::compare("ok", CompareOp::Eq, 0);
    let volts = Conversion::linear(0.5, 0.0);
    let meaning = ScalarMeaning {
        conversion: Some(&volts),
        invalid: &[],
        invalid_when: Some(&flag),
        unit: None,
    };
    let record = |ok: u64| {
        let mut record = Record::default();
        record.push(0, "v", Value::Uint(10));
        record.push(1, "ok", Value::Uint(ok));
        record
    };
    let f64_param = Param::new(ParamType::F64);
    let value = Value::Uint(10);
    assert_eq!(
        sample_value(&f64_param, meaning, &value, &record(0)).unwrap(),
        (SampleValue::U64(10), Quality::Invalid)
    );
    assert_eq!(
        sample_value(&f64_param, meaning, &value, &record(1)).unwrap(),
        (SampleValue::F64(5.0), Quality::Good)
    );
    let held = engineering(meaning, &value, &record(0)).unwrap();
    assert_eq!(
        (held.value, held.quality),
        (SampleValue::U64(10), Quality::Invalid)
    );
    let read = engineering(meaning, &value, &record(1)).unwrap();
    assert_eq!(
        (read.value, read.quality),
        (SampleValue::F64(5.0), Quality::Good)
    );
    // A condition on a field the record doesn't hold, which validation
    // refuses, is a layout problem for a sample, and no engineering value.
    assert!(sample_value(&f64_param, meaning, &value, &Record::default()).is_err());
    assert_eq!(engineering(meaning, &value, &Record::default()), None);
}

/// A composite member's `invalid_when` reads the record its field is in:
/// the packet's, or a struct's.
#[test]
fn a_composite_members_invalid_when_reads_its_own_record() {
    let member = |parts: Vec<Part>| Member {
        parts,
        conversion: None,
        invalid: Vec::new(),
        invalid_when: Some(Condition::compare("ok", CompareOp::Eq, 0)),
        unit: None,
    };
    let composite = CompiledComposite {
        param: "nav.pos".to_string(),
        frame: Frame::Ecef,
        lineage: "x,pos.y,pos.z".to_string(),
        members: vec![
            member(vec![Part::Name("x".into())]),
            member(vec![Part::Name("pos".into()), Part::Name("y".into())]),
            member(vec![Part::Name("pos".into()), Part::Name("z".into())]),
        ],
        invalid: Vec::new(),
    };
    let mut catalog = Catalog::default();
    catalog
        .params
        .insert("nav.pos".to_string(), Param::new(ParamType::Vec3));
    let quality = |top: u64, inner: u64| {
        let mut pos = Record::default();
        pos.push(0, "y", Value::Float(2.0));
        pos.push(1, "z", Value::Float(3.0));
        pos.push(2, "ok", Value::Uint(inner));
        let mut record = Record::default();
        record.push(0, "x", Value::Float(1.0));
        record.push(1, "ok", Value::Uint(top));
        record.push(2, "pos", Value::Record(pos));
        composite
            .sample(&catalog, &record)
            .unwrap()
            .unwrap()
            .quality
    };
    assert_eq!(quality(1, 1), Quality::Good);
    assert_eq!(quality(0, 1), Quality::Invalid);
    assert_eq!(quality(1, 0), Quality::Invalid);
}

/// The record holding what a path names: the packet's for a top-level
/// field or a scalar array's element, a struct's for its fields, an array
/// element's for a field of a record in it.
#[test]
fn a_paths_container_is_the_record_its_field_is_in() {
    let mut cell = Record::default();
    cell.push(0, "volts", Value::Uint(3));
    let mut record = Record::default();
    record.push(0, "n", Value::Uint(1));
    record.push(1, "cells", Value::Array(vec![Value::Record(cell.clone())]));
    record.push(2, "samples", Value::Array(vec![Value::Uint(4)]));
    let at = |path: &str| container_at(&parse_path(path).unwrap(), &record).cloned();
    assert_eq!(at("n"), Some(record.clone()));
    assert_eq!(at("samples[0]"), Some(record.clone()));
    assert_eq!(at("cells[0].volts"), Some(cell));
    assert_eq!(at("n.volts"), None);
}

#[test]
fn paths_have_one_spelling() {
    assert_eq!(
        parse_path("cells[2].volts"),
        Some(vec![
            Part::Name("cells".into()),
            Part::Index(2),
            Part::Name("volts".into())
        ])
    );
    for bad in ["", "a..b", "a[01]", "a[]", "a[-1]", "a[1", "[1]"] {
        assert_eq!(parse_path(bad), None, "{bad}");
    }
}
