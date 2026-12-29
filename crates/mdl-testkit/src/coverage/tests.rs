use super::features;

#[test]
fn features_are_named_by_what_holds_them() {
    let value = serde_json::json!({
        "catalog": { "params": { "a": { "type": "i64", "frame": "NED", "deprecated": "x",
                                         "limits": { "yellow_low": 1.0 } } } },
        "families": [{ "alias": { "kind": "metadata", "name": "id" }, "byte_order": "big",
                       "metadata": ["id"] }],
        "sets": [{ "time": { "kind": "elapsed", "unit": "ns", "scale": "tt" },
                   "packets": [{ "entries": [
                       { "kind": "field", "type": "uint", "byte_order": "little",
                         "invalid": ["9007199254740992"],
                         "length": { "kind": "fixed", "bytes": 2, "terminator": 0 },
                         "when": { "kind": "any", "conditions": [
                             { "kind": "compare", "op": "mask_all" }] } },
                       { "kind": "checksum", "algorithm": { "kind": "crc", "reflect_in": true } }
                   ] }] }]
    });
    let found = features(&value);
    for feature in [
        "param_type:i64",
        "frame:NED",
        "key:param.deprecated",
        "key:limits.yellow_low",
        "locator:metadata",
        "key:family.metadata",
        "byte_order:big",
        "time:elapsed",
        "time_unit:ns",
        "scale:tt",
        "entry:field",
        "field_type:uint",
        "key:entry.byte_order",
        "scalar:string_integer",
        "length:fixed/terminator",
        "condition:any",
        "condition:compare",
        "op:mask_all",
        "checksum:crc/reflected",
    ] {
        assert!(found.contains(feature), "{feature}: {found:?}");
    }
    assert!(!found.contains("param_type:uint"), "{found:?}");
}

/// Keys that also appear outside entries, kinds that also appear as
/// inverses, empty collections and names people choose don't count.
#[test]
fn look_alikes_are_not_features() {
    let value = serde_json::json!({
        "catalog": { "params": { "value": { "type": "f64" } } },
        "families": [
            { "alias": { "kind": "fixed", "value": "x" } },
            { "alias": { "kind": "bits", "offset_bits": 0 } },
            { "alias": { "kind": "path", "pointer": "/id" } }
        ],
        "sets": [{
            "types": {},
            "time": { "kind": "cuc", "offset_bits": 0 },
            "commands": [{ "metadata": { "target": 1 }, "canonical": "a.b", "entries": [] }],
            "packets": [{
                "identify": { "range": 1, "list": 2, "integer": 3 },
                "composites": [],
                "entries": [
                    { "kind": "field", "invalid": [], "optional": false,
                      "inverse": { "kind": "poly" },
                      "when": { "kind": "compare", "value": "9007199254740991" } }
                ]
            }]
        }]
    });
    let found = features(&value);
    for feature in [
        "key:entry.value",
        "key:entry.offset_bits",
        "key:entry.pointer",
        "key:entry.canonical",
        "key:entry.target",
        "key:entry.invalid",
        "key:entry.optional",
        "key:argument.range",
        "key:argument.list",
        "key:set.types",
        "key:packet.composites",
        "conversion:poly",
        "scalar:string_integer",
        "identify_constant:integer",
        "set_version:integer",
    ] {
        assert!(!found.contains(feature), "{feature}: {found:?}");
    }
    assert!(found.contains("inverse:poly"), "{found:?}");
    // A param, an identify key and a metadata name called after IR keys
    // name nothing; `value` is only where the IR holds it.
    let named = |suffix: &str| -> Vec<&str> {
        found
            .iter()
            .map(String::as_str)
            .filter(|f| f.ends_with(suffix))
            .collect()
    };
    assert_eq!(
        named(".value"),
        ["key:condition.value", "key:locator.value"]
    );
    for suffix in [".range", ".list", ".target"] {
        assert_eq!(named(suffix), Vec::<&str>::new(), "{suffix}");
    }
}

/// IR 2.6's features: identify keys that match sets, a key on a bytes
/// field, a bytes constant, a bytes locator's form and a checksum's own
/// byte order. A key on a field of another type, a bytes field with no
/// constant and a field's own byte order aren't them.
#[test]
fn ir_2_6_features_are_named() {
    let value = serde_json::json!({
        "families": [{ "alias": { "kind": "bytes", "offset_bits": 8, "bytes": 16,
                                   "form": "uuid" } }],
        "sets": [{
            "packets": [{
                "identify": {
                    "kind": { "kind": "range", "max": 9 },
                    "tag": "c0ff",
                    "sub": { "kind": "ne", "value": 1 },
                    "lane": { "kind": "in", "values": [1, 2] }
                },
                "entries": [
                    { "kind": "field", "name": "tag", "type": "bytes",
                      "length": { "kind": "fixed", "bytes": 2 } },
                    { "kind": "field", "name": "sub", "type": "uint", "byte_order": "little" },
                    { "kind": "checksum", "byte_order": "little",
                      "algorithm": { "kind": "sum", "width": 16 } }
                ]
            }, {
                "identify": { "sub": 1 },
                "entries": [{ "kind": "field", "name": "sub", "type": "bytes" }]
            }],
            "commands": [{ "entries": [
                { "kind": "field", "name": "op", "type": "bytes", "value": "a1b2" },
                { "kind": "field", "name": "n", "type": "uint", "value": 3 }
            ] }]
        }]
    });
    let found = features(&value);
    for feature in [
        "locator:bytes",
        "form:uuid",
        "identify:range",
        "key:identify.max",
        "identify:ne",
        "identify:in",
        "identify_key:bytes",
        "entry:checksum/byte_order",
        "entry:field/bytes_value",
    ] {
        assert!(found.contains(feature), "{feature}: {found:?}");
    }
    for feature in ["key:identify.min", "form:hex", "entry:field/byte_order"] {
        assert!(!found.contains(feature), "{feature}: {found:?}");
    }
}

/// A key on a field of another type, a key naming a bytes field only in
/// a struct type, and a bytes field no key names aren't a key on a bytes
/// field.
#[test]
fn a_key_on_a_bytes_field_is_the_packets_own_top_level_field() {
    let value = serde_json::json!({
        "sets": [{
            "types": { "t": { "entries": [{ "kind": "field", "name": "tag", "type": "bytes" }] } },
            "packets": [
                { "identify": { "tag": "00" },
                  "entries": [{ "kind": "struct", "name": "s", "type": "t" }] },
                { "identify": { "id": 1 },
                  "entries": [{ "kind": "field", "name": "tag", "type": "bytes" }] },
                { "identify": { "n": 1 },
                  "entries": [{ "kind": "field", "name": "n", "type": "uint" }] }
            ]
        }]
    });
    assert!(!features(&value).contains("identify_key:bytes"));
}

/// A constant of another type, a bytes field with no constant, and a
/// field's byte order aren't a bytes constant or a checksum's own order.
#[test]
fn look_alikes_of_bytes_constants_and_checksum_orders_are_not_them() {
    let value = serde_json::json!({
        "sets": [{
            "packets": [{ "entries": [
                { "kind": "field", "name": "a", "type": "uint", "byte_order": "little" },
                { "kind": "checksum", "algorithm": { "kind": "xor" } }
            ] }],
            "commands": [{ "entries": [
                { "kind": "field", "name": "op", "type": "uint", "value": 3 },
                { "kind": "field", "name": "raw", "type": "bytes", "argument": "raw" },
                { "kind": "field", "name": "s", "type": "string", "value": "ab" }
            ] }]
        }]
    });
    let found = features(&value);
    for feature in ["entry:field/bytes_value", "entry:checksum/byte_order"] {
        assert!(!found.contains(feature), "{feature}: {found:?}");
    }
}

/// A field's invalid_when (IR 2.6) holds a condition, as a when does.
#[test]
fn an_invalid_when_holds_a_condition() {
    let value = serde_json::json!({ "sets": [{ "packets": [{ "entries": [
        { "kind": "field", "invalid_when": { "kind": "not",
                                             "condition": { "kind": "in", "values": [1] } } }
    ] }] }] });
    let found = features(&value);
    for feature in ["key:entry.invalid_when", "condition:not", "condition:in"] {
        assert!(found.contains(feature), "{feature}: {found:?}");
    }
    assert!(
        !found
            .iter()
            .any(|feature| feature.starts_with("invalid_when:")),
        "{found:?}"
    );
}

/// An identify constant typed as an integer (IR 2.7) is found as a key's
/// value and in a set, and a wide integer written any other way isn't one.
#[test]
fn a_typed_integer_is_found_where_a_key_holds_one() {
    let found = |identify: serde_json::Value| {
        let value = serde_json::json!({ "sets": [{ "packets": [{ "identify": identify }] }] });
        features(&value).contains("identify_constant:integer")
    };
    let typed = || serde_json::json!({ "integer": "9007199254740993" });
    assert!(found(serde_json::json!({ "/a": typed() })));
    assert!(found(
        serde_json::json!({ "/a": { "kind": "ne", "value": typed() } })
    ));
    assert!(found(
        serde_json::json!({ "/a": { "kind": "in", "values": [1, typed()] } })
    ));
    assert!(!found(serde_json::json!({ "/a": "9007199254740993" })));
    assert!(!found(
        serde_json::json!({ "/a": { "kind": "range", "min": "9007199254740993" } })
    ));
    assert!(!found(serde_json::json!({ "integer": "9007199254740993" })));
}

/// A set's version typed as an integer (IR 2.7) is found as that, and
/// names no key of a locator's; a version written any other way isn't one.
#[test]
fn a_typed_version_is_found_on_its_set() {
    let found = |version: serde_json::Value| {
        let value = serde_json::json!({
            "families": [{ "version": { "kind": "path", "pointer": "/v" } }],
            "sets": [{ "version": version }]
        });
        let found = features(&value);
        assert!(found.contains("key:set.version"), "{found:?}");
        assert!(found.contains("locator:path"), "{found:?}");
        assert!(!found.contains("key:locator.integer"), "{found:?}");
        found.contains("set_version:integer")
    };
    assert!(found(serde_json::json!({ "integer": "9007199254740993" })));
    assert!(!found(serde_json::json!("9007199254740993")));
    assert!(!found(serde_json::json!(7)));
}
