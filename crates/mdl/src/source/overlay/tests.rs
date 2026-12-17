use serde_json::{Value, json};

use super::*;
use crate::read::read_bundle_value;
use crate::source::{SourceId, Sources, Span};
use crate::validate::validate;

/// A binary family with a command packet whose sequence count the vendor
/// wrote as a fixed placeholder, a packet with a clock and an unmapped
/// value, and a struct type with an unmapped field.
fn base() -> Value {
    json!({
        "mdl_version": "2.0",
        "catalog": {
            "params": { "eps.v": { "type": "u64" }, "eps.a": { "type": "u64" } },
            "commands": { "lab.go": { "arguments": [{ "name": "level", "type": "u64",
                                                      "range": { "max": 255 } }] } }
        },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "L1" } }],
        "sets": [{
            "name": "lab_v1",
            "family": "lab",
            "types": { "pair": { "entries": [
                { "kind": "field", "name": "a", "type": "uint", "size_bits": 8 }
            ] } },
            "packets": [{ "name": "HK", "entries": [
                { "kind": "field", "name": "t", "type": "uint", "size_bits": 32 },
                { "kind": "field", "name": "v", "type": "uint", "size_bits": 8 },
                { "kind": "struct", "name": "p", "struct": "pair" }
            ] }],
            "commands": [{ "name": "GO", "canonical": "lab.go", "entries": [
                { "kind": "field", "name": "op", "type": "uint", "size_bits": 8, "value": 1 },
                { "kind": "field", "name": "level", "type": "uint", "size_bits": 8,
                  "argument": "level" },
                { "kind": "field", "name": "seq", "type": "uint", "size_bits": 16, "value": 0 }
            ] }]
        }]
    })
}

fn elapsed() -> Value {
    json!({ "kind": "elapsed", "unit": "s", "epoch": "1970-01-01T00:00:00Z", "scale": "utc" })
}

/// Everything the first overlay vocabulary takes.
fn overlay() -> Value {
    json!({
        "mdl_version": "2.4",
        "catalog": {
            "params": { "eps.v": { "limits": { "red_high": 200.0 }, "description": "Bus volts",
                                   "deprecated": "use eps.bus" } },
            "commands": { "lab.go": { "description": "Go" } }
        },
        "families": [{ "name": "lab", "link": ["seq"] }],
        "sets": [{
            "name": "lab_v1",
            "time": elapsed(),
            "types": { "pair": { "entries": [{ "name": "a", "canonical": "eps.a" }] } },
            "packets": [{ "name": "HK", "time_field": "t",
                          "entries": [{ "name": "v", "canonical": "eps.v" }] }],
            "commands": [{ "name": "GO", "entries": [{ "name": "seq", "value": 0,
                                                       "link": "seq" }] }]
        }]
    })
}

fn parsed(value: &Value) -> Parsed {
    Parsed::new(read_bundle_value(value).unwrap().value, SourceMap::new())
}

fn laid(value: &Value) -> ParsedOverlay {
    ParsedOverlay::new(read_overlay_value(value).unwrap(), SourceMap::new())
}

/// The codes and messages of a failed application.
fn refused(base: &Value, overlay: &Value) -> Vec<(&'static str, String)> {
    apply_overlays(parsed(base), [laid(overlay)])
        .unwrap_err()
        .into_iter()
        .map(|d| (d.code, d.message))
        .collect()
}

/// An overlay gives what the definitions leave out, so the bundle is the
/// one written out by hand: limits, descriptions and a deprecation note,
/// a family's link names, a set's time and a packet's time field, catalog
/// params for a field and a struct type's field, and a link value in
/// place of the fixed value the vendor wrote as a placeholder. It
/// validates, and states the overlay's version.
#[test]
fn an_overlay_gives_what_the_definitions_leave_out() {
    let mut by_hand = base();
    by_hand["mdl_version"] = json!("2.4");
    let catalog = &mut by_hand["catalog"];
    catalog["params"]["eps.v"]["limits"] = json!({ "red_high": 200.0 });
    catalog["params"]["eps.v"]["description"] = json!("Bus volts");
    catalog["params"]["eps.v"]["deprecated"] = json!("use eps.bus");
    catalog["commands"]["lab.go"]["description"] = json!("Go");
    by_hand["families"][0]["link"] = json!(["seq"]);
    let set = &mut by_hand["sets"][0];
    set["time"] = elapsed();
    set["types"]["pair"]["entries"][0]["canonical"] = json!("eps.a");
    set["packets"][0]["time_field"] = json!("t");
    set["packets"][0]["entries"][1]["canonical"] = json!("eps.v");
    let seq = &mut set["commands"][0]["entries"][2];
    seq.as_object_mut().unwrap().remove("value");
    seq["link"] = json!("seq");

    let overlaid = apply_overlays(parsed(&base()), [laid(&overlay())]).unwrap();
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    validate(overlaid.bundle).unwrap();

    // Laid again on its own result, it finds every value there already.
    let twice = apply_overlays(parsed(&by_hand), [laid(&overlay())]).unwrap();
    assert_eq!(twice.bundle, parsed(&by_hand).bundle);
}

/// A change made to an overlay.
type Edit = fn(&mut Value);

/// What an overlay names must be there, and take what it gives.
#[test]
fn an_overlay_names_only_what_the_definitions_have() {
    let targets = |edit: Edit| {
        let mut overlay = overlay();
        edit(&mut overlay);
        refused(&base(), &overlay)
    };
    let cases: [(Edit, &str); 9] = [
        (
            |o| o["catalog"]["params"]["eps.w"] = json!({ "description": "x" }),
            "the catalog has no param eps.w",
        ),
        (
            |o| o["catalog"]["commands"]["lab.stop"] = json!({ "description": "x" }),
            "the catalog has no command lab.stop",
        ),
        (
            |o| o["families"][0]["name"] = json!("other"),
            "the definitions have no family other",
        ),
        (
            |o| o["sets"][0]["name"] = json!("lab_v2"),
            "the definitions have no set lab_v2",
        ),
        (
            |o| o["sets"][0]["types"]["triple"] = json!({ "entries": [] }),
            "set lab_v1 has no struct type triple",
        ),
        (
            |o| o["sets"][0]["packets"][0]["name"] = json!("TM"),
            "set lab_v1 has no packet TM",
        ),
        (
            |o| o["sets"][0]["packets"][0]["entries"][0]["name"] = json!("w"),
            "packet HK of set lab_v1 has no entry w",
        ),
        (
            |o| o["sets"][0]["commands"][0]["name"] = json!("STOP"),
            "set lab_v1 has no command packet STOP",
        ),
        (
            |o| o["sets"][0]["packets"][0]["entries"][0]["name"] = json!("p"),
            "entry p of packet HK of set lab_v1 is a struct entry, which maps to no catalog \
             param; its struct type's fields map to them",
        ),
    ];
    for (edit, message) in cases {
        let found = targets(edit);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].0, "overlay_target");
        assert!(found[0].1.starts_with(message), "{}", found[0].1);
    }
    let mut checked = base();
    checked["sets"][0]["packets"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "kind": "checksum", "name": "crc", "algorithm": { "kind": "xor" } }));
    let mut mapped = overlay();
    mapped["sets"][0]["packets"][0]["entries"][0]["name"] = json!("crc");
    assert_eq!(
        refused(&checked, &mapped),
        [(
            "overlay_target",
            "entry crc of packet HK of set lab_v1 is a checksum, which maps to no catalog param"
                .to_string()
        )]
    );
}

/// A value the definitions hold is never replaced: a different one is a
/// conflict, which names both; a field that encodes an argument keeps it.
#[test]
fn an_overlay_never_replaces_what_the_definitions_hold() {
    let mut mapped = base();
    mapped["sets"][0]["packets"][0]["entries"][1]["canonical"] = json!("eps.a");
    mapped["catalog"]["params"]["eps.v"]["description"] = json!("Volts");
    assert_eq!(
        refused(&mapped, &overlay()),
        [
            (
                "overlay_conflict",
                "param eps.v's description is \"Volts\" in the definitions, and this overlay \
                 gives \"Bus volts\"; an overlay adds what they leave out and never replaces it"
                    .to_string()
            ),
            (
                "overlay_conflict",
                "entry v's canonical is \"eps.a\" in the definitions, and this overlay gives \
                 \"eps.v\"; an overlay adds what they leave out and never replaces it"
                    .to_string()
            ),
        ]
    );
    let mut level = overlay();
    level["sets"][0]["commands"][0]["entries"] = json!([{ "name": "level", "link": "seq" }]);
    assert_eq!(
        refused(&base(), &level),
        [(
            "overlay_conflict",
            "field level encodes argument level; an overlay gives a link value only to a field \
             the vendor gave a fixed value, as a placeholder, or none"
                .to_string()
        )]
    );
    // A field holding another link value, or the asset's id, keeps it.
    let seq = |field: Value| {
        let mut held = base();
        held["mdl_version"] = json!("2.4");
        held["sets"][0]["commands"][0]["entries"][2] = field;
        refused(&held, &overlay())
    };
    assert_eq!(
        seq(
            json!({ "kind": "field", "name": "seq", "type": "uint", "size_bits": 16,
                    "link": "count" })
        ),
        [(
            "overlay_conflict",
            "field seq holds link value count in the definitions, and this overlay gives seq; \
             an overlay adds what they leave out and never replaces it"
                .to_string()
        )]
    );
    assert_eq!(
        seq(
            json!({ "kind": "field", "name": "seq", "type": "uint", "size_bits": 16,
                    "target": true })
        ),
        [(
            "overlay_conflict",
            "field seq holds the asset's id; an overlay gives a link value only to a field the \
             vendor gave a fixed value, as a placeholder, or none"
                .to_string()
        )]
    );
}

/// An added value keeps the overlay's span, so a later problem with it is
/// reported in the overlay's file; a conflict is at the overlay's value,
/// with the definitions' as its first location. A family's link names stay
/// sorted, each with where it came from.
#[test]
fn an_overlays_values_keep_where_they_came_from() {
    let mut sources = Sources::new();
    let defs: SourceId = sources.add("defs.json", "x".repeat(100));
    let file = sources.add("ops.toml", "y".repeat(100));
    let mut linked = base();
    linked["families"][0]["link"] = json!(["b", "d"]);
    linked["mdl_version"] = json!("2.4");
    let mut defined = parsed(&linked);
    defined
        .map
        .insert("/families/0/link/0", Span::new(defs, 1, 2));
    defined
        .map
        .insert("/families/0/link/1", Span::new(defs, 3, 4));
    defined
        .map
        .insert("/sets/0/packets/0/entries/0", Span::new(defs, 10, 20));
    let mut given = overlay();
    given["families"][0]["link"] = json!(["a", "c", "d", "seq"]);
    let mut over = laid(&given);
    for (at, start) in [
        ("/families/0/link/0", 1),
        ("/families/0/link/1", 3),
        ("/families/0/link/3", 5),
        ("/sets/0/packets/0/entries/0/canonical", 30),
    ] {
        over.map.insert(at, Span::new(file, start, start + 1));
    }
    let overlaid = apply_overlays(defined, [over]).unwrap();
    assert_eq!(
        overlaid.bundle.families[0].link,
        ["a", "b", "c", "d", "seq"]
    );
    let spans: Vec<Option<Span>> = (0..5)
        .map(|k| overlaid.map.get(&format!("/families/0/link/{k}")))
        .collect();
    assert_eq!(
        spans,
        [
            Some(Span::new(file, 1, 2)),
            Some(Span::new(defs, 1, 2)),
            Some(Span::new(file, 3, 4)),
            Some(Span::new(defs, 3, 4)),
            Some(Span::new(file, 5, 6)),
        ]
    );
    assert_eq!(
        overlaid.map.get("/sets/0/packets/0/entries/1/canonical"),
        Some(Span::new(file, 30, 31))
    );
    // A name with no span of its own leaves none where another's was:
    // "b" moves from 0 to 1, taking its span along, and "a" has none.
    let mut one = linked.clone();
    one["families"][0]["link"] = json!(["b"]);
    let mut one = parsed(&one);
    one.map.insert("/families/0/link/0", Span::new(defs, 1, 2));
    let mut given = overlay();
    given["families"][0]["link"] = json!(["a"]);
    let overlaid = apply_overlays(one, [laid(&given)]).unwrap();
    assert_eq!(overlaid.bundle.families[0].link, ["a", "b"]);
    assert_eq!(overlaid.map.get("/families/0/link/0"), None);
    assert_eq!(
        overlaid.map.get("/families/0/link/1"),
        Some(Span::new(defs, 1, 2))
    );

    let mut mapped = base();
    mapped["sets"][0]["packets"][0]["entries"][1]["canonical"] = json!("eps.a");
    let mut mapped = parsed(&mapped);
    mapped.map.insert(
        "/sets/0/packets/0/entries/1/canonical",
        Span::new(defs, 40, 45),
    );
    let mut over = laid(&overlay());
    over.map.insert(
        "/sets/0/packets/0/entries/0/canonical",
        Span::new(file, 30, 35),
    );
    let conflict = apply_overlays(mapped, [over]).unwrap_err();
    assert_eq!(conflict.len(), 1, "{conflict:#?}");
    assert_eq!(conflict[0].span, Some(Span::new(file, 30, 35)));
    assert_eq!(conflict[0].first, Some(Span::new(defs, 40, 45)));
}

/// Overlays lay on in order: a later one finds what an earlier one added,
/// and gives a different value only as a conflict.
#[test]
fn overlays_lay_on_in_order() {
    let first = json!({ "mdl_version": "2.0", "sets": [{ "name": "lab_v1", "packets": [
        { "name": "HK", "entries": [{ "name": "v", "canonical": "eps.v" }] }
    ] }] });
    let mut second = first.clone();
    let agreed = apply_overlays(parsed(&base()), [laid(&first), laid(&second)]).unwrap();
    assert_eq!(
        agreed.bundle.sets[0].packets[0].entries[1],
        parsed(&{
            let mut by_hand = base();
            by_hand["sets"][0]["packets"][0]["entries"][1]["canonical"] = json!("eps.v");
            by_hand
        })
        .bundle
        .sets[0]
            .packets[0]
            .entries[1]
    );
    second["sets"][0]["packets"][0]["entries"][0]["canonical"] = json!("eps.a");
    let found = apply_overlays(parsed(&base()), [laid(&first), laid(&second)]).unwrap_err();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].code, "overlay_conflict");
}

/// A link value takes the place of a fixed value only where the overlay
/// restates it, so naming the wrong field fails rather than changing what
/// a command sends.
#[test]
fn a_link_value_replaces_only_the_placeholder_it_restates() {
    let given = |entry: Value| {
        let mut overlay = overlay();
        overlay["sets"][0]["commands"][0]["entries"] = json!([entry]);
        overlay
    };
    let opcode = given(json!({ "name": "op", "value": 0, "link": "seq" }));
    assert_eq!(
        refused(&base(), &opcode),
        [(
            "overlay_conflict",
            "field op holds fixed value 1 in the definitions, and this overlay restates 0; a \
             link value replaces only the placeholder it restates"
                .to_string()
        )]
    );
    assert_eq!(
        refused(&base(), &given(json!({ "name": "op", "link": "seq" }))),
        [(
            "overlay_conflict",
            "field op holds fixed value 1 in the definitions; if 1 is a placeholder the link \
             fills in, restate it as value = 1"
                .to_string()
        )]
    );
    let mut bare = base();
    bare["sets"][0]["commands"][0]["entries"][2]
        .as_object_mut()
        .unwrap()
        .remove("value");
    let restated = given(json!({ "name": "seq", "value": 0, "link": "seq" }));
    assert_eq!(
        refused(&bare, &restated),
        [(
            "overlay_target",
            "field seq of command packet GO of set lab_v1 holds no fixed value, and this overlay \
             restates 0"
                .to_string()
        )]
    );

    // A field with no fixed value takes a link without one. Laid on its
    // own result, an overlay finds the link there, restating or not.
    let linked = apply_overlays(
        parsed(&bare),
        [laid(&given(json!({ "name": "seq", "link": "seq" })))],
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(&linked.bundle.sets[0].commands[0].entries[2]).unwrap(),
        json!({ "kind": "field", "name": "seq", "type": "uint", "size_bits": 16, "link": "seq" })
    );
    let again = apply_overlays(linked.clone(), [laid(&overlay())]).unwrap();
    assert_eq!(again.bundle, linked.bundle);

    // A conflict's path is the bundle's value; a target's is none, since
    // what it names isn't in the bundle.
    let found = apply_overlays(parsed(&base()), [laid(&opcode)]).unwrap_err();
    assert_eq!(found[0].path, "/sets/0/commands/0/entries/0/value");
    let found = apply_overlays(parsed(&bare), [laid(&restated)]).unwrap_err();
    assert_eq!(found[0].path, "");
}

/// A bytes field's placeholder (IR 2.6) is replaced as any other is,
/// where the overlay restates it as the definitions write it: lowercase
/// hex, so the same bytes in uppercase are another value.
#[test]
fn a_link_value_replaces_a_bytes_placeholder_it_restates() {
    let mut base = base();
    base["mdl_version"] = json!("2.6");
    base["sets"][0]["commands"][0]["entries"][2] = json!({
        "kind": "field", "name": "seq", "type": "bytes",
        "length": { "kind": "fixed", "bytes": 2 }, "value": "00aa"
    });
    let given = |value: &str| {
        let mut overlay = overlay();
        overlay["sets"][0]["commands"][0]["entries"] =
            json!([{ "name": "seq", "value": value, "link": "seq" }]);
        overlay
    };
    let linked = apply_overlays(parsed(&base), [laid(&given("00aa"))]).unwrap();
    assert_eq!(
        serde_json::to_value(&linked.bundle.sets[0].commands[0].entries[2]).unwrap(),
        json!({ "kind": "field", "name": "seq", "type": "bytes",
                "length": { "kind": "fixed", "bytes": 2 }, "link": "seq" })
    );
    validate(linked.bundle).unwrap();
    assert_eq!(
        refused(&base, &given("00AA")),
        [(
            "overlay_conflict",
            "field seq holds fixed value \"00aa\" in the definitions, and this overlay restates \
             \"00AA\"; a link value replaces only the placeholder it restates"
                .to_string()
        )]
    );
}

/// An overlay takes its keys and no others, in a version this release
/// reads, which covers what it gives: a link value needs 2.4. It's read
/// as a bundle is up to its keys, so a `kind` is a string.
#[test]
fn an_overlay_is_read_as_its_version_says() {
    let mut layout = overlay();
    layout["sets"][0]["packets"][0]["entries"][0]["size_bits"] = json!(8);
    let err = read_overlay_value(&layout).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/packets/0/entries/0/size_bits")
    );
    let mut older = overlay();
    older["mdl_version"] = json!("2.3");
    let err = read_overlay_value(&older).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("feature_version", "/families/0/link")
    );
    older["families"] = json!([]);
    let err = read_overlay_value(&older).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("feature_version", "/sets/0/commands/0/entries/0/link")
    );
    let mut newer = overlay();
    newer["mdl_version"] = json!("2.99");
    assert_eq!(
        read_overlay_value(&newer).unwrap_err().code(),
        "unsupported_version"
    );
    let mut unlinked = overlay();
    unlinked["sets"][0]["commands"][0]["entries"][0]
        .as_object_mut()
        .unwrap()
        .remove("link");
    let err = read_overlay_value(&unlinked).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/value")
    );
    let mut tagged = overlay();
    tagged["sets"][0]["time"]["kind"] = json!(0);
    let err = read_overlay_value(&tagged).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/time/kind")
    );
}

/// The base with a length placeholder in GO, a field the vendor wrote as
/// a fixed 0 where the packet's length goes, and a byte `n` in HK.
fn length_base() -> Value {
    let mut value = base();
    let set = &mut value["sets"][0];
    set["commands"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .insert(
            1,
            json!({ "kind": "field", "name": "len", "type": "uint", "size_bits": 16, "value": 0 }),
        );
    set["packets"][0]["entries"].as_array_mut().unwrap().insert(
        2,
        json!({ "kind": "field", "name": "n", "type": "uint", "size_bits": 8 }),
    );
    value
}

/// A length for GO from `len`, restating its placeholder as `entries`
/// says, and one for HK from `n` (IR 2.5).
fn length_overlay(entries: Value) -> Value {
    json!({
        "mdl_version": "2.5",
        "sets": [{
            "name": "lab_v1",
            "packets": [{ "name": "HK", "length": { "kind": "field", "field": "n" } }],
            "commands": [{ "name": "GO", "length": { "kind": "field", "field": "len", "add": 4 },
                           "entries": entries }]
        }]
    })
}

#[test]
fn a_length_field_replaces_only_the_placeholder_it_restates() {
    let restating = length_overlay(json!([{ "name": "len", "value": 0 }]));
    let overlaid = apply_overlays(parsed(&length_base()), [laid(&restating)]).unwrap();
    let mut by_hand = length_base();
    by_hand["mdl_version"] = json!("2.5");
    let set = &mut by_hand["sets"][0];
    set["packets"][0]["length"] = json!({ "kind": "field", "field": "n" });
    set["commands"][0]["length"] = json!({ "kind": "field", "field": "len", "add": 4 });
    set["commands"][0]["entries"][1]
        .as_object_mut()
        .unwrap()
        .remove("value");
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    validate(overlaid.bundle.clone()).unwrap();
    // Laid again on its own result, it finds the length there, restating
    // or not.
    let again = apply_overlays(overlaid.clone(), [laid(&restating)]).unwrap();
    assert_eq!(again.bundle, overlaid.bundle);

    assert_eq!(
        refused(&length_base(), &length_overlay(json!([]))),
        [(
            "overlay_conflict",
            "field len holds fixed value 0 in the definitions; if 0 is a placeholder the \
             packet's length fills in, restate it as value = 0 in this overlay's entries"
                .to_string()
        )]
    );
    let other = length_overlay(json!([{ "name": "len", "value": 7 }]));
    assert_eq!(
        refused(&length_base(), &other),
        [(
            "overlay_conflict",
            "field len holds fixed value 0 in the definitions, and this overlay restates 7; the \
             packet's length replaces only the placeholder it restates"
                .to_string()
        )]
    );
    let found = apply_overlays(parsed(&length_base()), [laid(&other)]).unwrap_err();
    assert_eq!(found[0].path, "/sets/0/commands/0/entries/1/value");
    let mut bare = length_base();
    bare["sets"][0]["commands"][0]["entries"][1]
        .as_object_mut()
        .unwrap()
        .remove("value");
    assert_eq!(
        refused(&bare, &restating),
        [(
            "overlay_target",
            "field len of command packet GO of set lab_v1 holds no fixed value, and this \
             overlay restates 0"
                .to_string()
        )]
    );
    // A field with no fixed value becomes the length as it is.
    let unrestated = apply_overlays(parsed(&bare), [laid(&length_overlay(json!([])))]).unwrap();
    assert_eq!(unrestated.bundle, parsed(&by_hand).bundle);

    // An argument's field keeps its argument.
    let mut level = length_overlay(json!([]));
    level["sets"][0]["commands"][0]["length"]["field"] = json!("level");
    assert_eq!(
        refused(&length_base(), &level),
        [(
            "overlay_conflict",
            "field level encodes argument level; an overlay makes a field the packet's length \
             only where the vendor gave it a fixed value, as a placeholder, or none"
                .to_string()
        )]
    );
    // A length the definitions hold stands.
    let mut held = length_base();
    held["mdl_version"] = json!("2.5");
    held["sets"][0]["commands"][0]["length"] = json!({ "kind": "at_least", "bytes": 6 });
    assert_eq!(
        refused(&held, &restating),
        [(
            "overlay_conflict",
            "command packet GO's length is {\"kind\":\"at_least\",\"bytes\":6} in the \
             definitions, and this overlay gives {\"kind\":\"field\",\"field\":\"len\",\"add\":4}; \
             an overlay adds what they leave out and never replaces it"
                .to_string()
        )]
    );
}

/// A restated value comes with a link, or names the field the command
/// packet's length does; a packet's `field` length and a command
/// packet's length need 2.5.
#[test]
fn an_overlays_length_is_read_as_its_version_says() {
    let mut stray = length_overlay(json!([{ "name": "seq", "value": 0 }]));
    let err = read_overlay_value(&stray).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/value")
    );
    // The field the length names holds the length, so it takes no link.
    stray["sets"][0]["commands"][0]["entries"] =
        json!([{ "name": "len", "value": 0, "link": "seq" }]);
    let err = read_overlay_value(&stray).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/link")
    );
    stray["sets"][0]["commands"][0]["entries"] = json!([{ "name": "len", "value": 0 }]);
    stray["mdl_version"] = json!("2.4");
    let err = read_overlay_value(&stray).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("feature_version", "/sets/0/packets/0/length/kind")
    );
    stray["sets"][0]["packets"][0]["length"] = json!({ "kind": "exact", "bytes": 8 });
    let err = read_overlay_value(&stray).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("feature_version", "/sets/0/commands/0/length")
    );
    stray["sets"][0]["commands"] = json!([]);
    read_overlay_value(&stray).unwrap();
}

/// A verifier at `stage` that waits for HK, up to `stop_ms` after release.
fn hk_verifier(stage: &str, stop_ms: u32) -> Value {
    json!({ "stage": stage, "when": { "kind": "packet", "packet": "HK" },
            "window": { "start_ms": 0, "stop_ms": stop_ms, "relative_to": "release" } })
}

/// An overlay gives a command packet's significance where it has none,
/// which validates, and adds the verifiers it lacks after its own, each
/// once, never replacing one: so laid twice, or on a packet that holds
/// some of them, it changes nothing it held. Both need IR 2.5.
#[test]
fn an_overlay_gives_significance_and_adds_verifiers() {
    let significance = json!({ "level": "critical", "reason": "Moves the arm" });
    let notes = |significance: Value, verifiers: Value| {
        json!({ "mdl_version": "2.5", "sets": [{ "name": "lab_v1", "commands": [
            { "name": "GO", "significance": significance, "verifiers": verifiers }
        ] }] })
    };
    let given = notes(
        significance.clone(),
        json!([hk_verifier("accepted", 100), hk_verifier("complete", 900)]),
    );
    let overlaid = apply_overlays(parsed(&base()), [laid(&given)]).unwrap();
    let mut by_hand = base();
    by_hand["mdl_version"] = json!("2.5");
    let go = &mut by_hand["sets"][0]["commands"][0];
    go["significance"] = significance.clone();
    go["verifiers"] = json!([hk_verifier("accepted", 100), hk_verifier("complete", 900)]);
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    validate(overlaid.bundle.clone()).unwrap();
    let twice = apply_overlays(overlaid, [laid(&given)]).unwrap();
    assert_eq!(twice.bundle, parsed(&by_hand).bundle);

    // A packet with verifiers of its own keeps them first.
    let mut held = base();
    held["mdl_version"] = json!("2.5");
    held["sets"][0]["commands"][0]["verifiers"] =
        json!([hk_verifier("received", 50), hk_verifier("complete", 900)]);
    let overlaid = apply_overlays(parsed(&held), [laid(&given)]).unwrap();
    let verifiers = serde_json::to_value(&overlaid.bundle.sets[0].commands[0].verifiers).unwrap();
    let stages: Vec<&str> = verifiers
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["stage"].as_str().unwrap())
        .collect();
    assert_eq!(stages, ["received", "complete", "accepted"]);

    // Another significance than the definitions' is a conflict.
    let mut critical = base();
    critical["mdl_version"] = json!("2.5");
    critical["sets"][0]["commands"][0]["significance"] = json!({ "level": "watch" });
    assert_eq!(
        refused(&critical, &notes(significance.clone(), json!([]))),
        [(
            "overlay_conflict",
            "command packet GO's significance is {\"level\":\"watch\"} in the definitions, and \
             this overlay gives {\"level\":\"critical\",\"reason\":\"Moves the arm\"}; an overlay \
             adds what they leave out and never replaces it"
                .to_string()
        )]
    );

    // Each needs 2.5, named where the overlay first gives it.
    for (key, value) in [
        ("significance", significance),
        ("verifiers", json!([hk_verifier("queued", 10)])),
    ] {
        let mut old = json!({ "mdl_version": "2.4", "sets": [{ "name": "lab_v1",
                              "commands": [{ "name": "GO" }] }] });
        old["sets"][0]["commands"][0][key] = value;
        let err = read_overlay_value(&old).unwrap_err();
        assert_eq!(
            (err.code(), err.path()),
            (
                "feature_version",
                format!("/sets/0/commands/0/{key}").as_str()
            )
        );
    }
}

/// A packet with a field, an array of scalars, an array of arrays of
/// scalars, an array of structs and a struct entry, the struct type's one
/// field unmapped too.
fn sentinel_base() -> Value {
    json!({
        "mdl_version": "2.5",
        "catalog": { "params": {} },
        "families": [{ "name": "lab", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "L1" } }],
        "sets": [{
            "name": "lab_v1",
            "family": "lab",
            "types": { "pair": { "entries": [
                { "kind": "field", "name": "a", "type": "uint", "size_bits": 8 }
            ] } },
            "packets": [{ "name": "HK", "entries": [
                { "kind": "field", "name": "v", "type": "uint", "size_bits": 8 },
                { "kind": "array", "name": "cells", "count": { "kind": "fixed", "count": 2 },
                  "element": { "kind": "scalar", "type": "int", "size_bits": 16 } },
                { "kind": "array", "name": "grid", "count": { "kind": "fixed", "count": 2 },
                  "element": { "kind": "array", "count": { "kind": "fixed", "count": 2 },
                               "element": { "kind": "scalar", "type": "uint",
                                            "size_bits": 4 } } },
                { "kind": "array", "name": "pairs", "count": { "kind": "fixed", "count": 2 },
                  "element": { "kind": "struct", "name": "pair" } },
                { "kind": "struct", "name": "p", "struct": "pair" }
            ] }]
        }]
    })
}

/// Invalid values for `cells`, `v`, `grid` and struct type `pair`'s `a`,
/// in that order, at IR 2.0: sentinels need no newer version.
fn sentinel_overlay() -> Value {
    json!({
        "mdl_version": "2.0",
        "sets": [{
            "name": "lab_v1",
            "types": { "pair": { "entries": [{ "name": "a", "invalid": [0] }] } },
            "packets": [{ "name": "HK", "entries": [
                { "name": "cells", "invalid": [-1, 32767] },
                { "name": "v", "invalid": [255] },
                { "name": "grid", "invalid": [15] }
            ] }]
        }]
    })
}

/// An overlay gives a field, and an array's innermost scalar elements,
/// their invalid values, in a packet and in a struct type, so the bundle is
/// the one written out by hand, at the bundle's version, and each value
/// keeps the overlay's span. Definitions that list the same values, in
/// another order or repeated, keep them, and so does a bundle the overlay
/// was laid on.
#[test]
fn an_overlay_gives_fields_and_arrays_their_invalid_values() {
    let mut by_hand = sentinel_base();
    let set = &mut by_hand["sets"][0];
    set["types"]["pair"]["entries"][0]["invalid"] = json!([0]);
    let entries = &mut set["packets"][0]["entries"];
    entries[0]["invalid"] = json!([255]);
    entries[1]["element"]["invalid"] = json!([-1, 32767]);
    entries[2]["element"]["element"]["invalid"] = json!([15]);

    let mut sources = Sources::new();
    let file = sources.add("ops.toml", "y".repeat(100));
    let mut over = laid(&sentinel_overlay());
    for (at, start) in [
        ("/sets/0/packets/0/entries/0/invalid", 10),
        ("/sets/0/packets/0/entries/0/invalid/0", 11),
        ("/sets/0/packets/0/entries/0/invalid/1", 14),
        ("/sets/0/types/pair/entries/0/invalid/0", 20),
        ("/sets/0/packets/0/entries/2/invalid/0", 25),
    ] {
        over.map.insert(at, Span::new(file, start, start + 1));
    }
    let overlaid = apply_overlays(parsed(&sentinel_base()), [over]).unwrap();
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    assert_eq!(overlaid.bundle.mdl_version.to_string(), "2.5");
    let cells = "/sets/0/packets/0/entries/1/element/invalid";
    let spans = [
        cells.to_string(),
        format!("{cells}/0"),
        format!("{cells}/1"),
        "/sets/0/types/pair/entries/0/invalid/0".to_string(),
        "/sets/0/packets/0/entries/2/element/element/invalid/0".to_string(),
    ]
    .map(|at| overlaid.map.get(&at));
    assert_eq!(
        spans,
        [10, 11, 14, 20, 25].map(|start| Some(Span::new(file, start, start + 1)))
    );
    validate(overlaid.bundle).unwrap();

    let twice = apply_overlays(parsed(&by_hand), [laid(&sentinel_overlay())]).unwrap();
    assert_eq!(twice.bundle, parsed(&by_hand).bundle);
    let mut reordered = by_hand.clone();
    reordered["sets"][0]["packets"][0]["entries"][1]["element"]["invalid"] =
        json!([32767, -1, 32767]);
    let kept = apply_overlays(parsed(&reordered), [laid(&sentinel_overlay())]).unwrap();
    assert_eq!(kept.bundle, parsed(&reordered).bundle);

    // Definitions that list none as an empty list or null take the
    // overlay's, its spans in place of theirs.
    let defs = sources.add("defs.json", "x".repeat(100));
    let mut none = sentinel_base();
    let entries = &mut none["sets"][0]["packets"][0]["entries"];
    entries[0]["invalid"] = json!([]);
    entries[1]["element"]["invalid"] = Value::Null;
    let (v, cells) = (
        "/sets/0/packets/0/entries/0/invalid",
        "/sets/0/packets/0/entries/1/element/invalid",
    );
    let mut defined = parsed(&none);
    for at in [v, cells] {
        defined.map.insert(at, Span::new(defs, 1, 2));
    }
    let mut over = laid(&sentinel_overlay());
    over.map.insert(
        "/sets/0/packets/0/entries/0/invalid",
        Span::new(file, 40, 41),
    );
    over.map.insert(
        "/sets/0/packets/0/entries/1/invalid",
        Span::new(file, 50, 51),
    );
    let overlaid = apply_overlays(defined, [over]).unwrap();
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    assert_eq!(overlaid.map.get(cells), Some(Span::new(file, 40, 41)));
    assert_eq!(overlaid.map.get(v), Some(Span::new(file, 50, 51)));

    // A value validation refuses is reported where the overlay gives it.
    let mut wide = sentinel_overlay();
    wide["sets"][0]["packets"][0]["entries"][1]["invalid"] = json!([300]);
    let mut over = laid(&wide);
    over.map.insert(
        "/sets/0/packets/0/entries/1/invalid/0",
        Span::new(file, 30, 33),
    );
    let overlaid = apply_overlays(parsed(&sentinel_base()), [over]).unwrap();
    let at = "/sets/0/packets/0/entries/0/invalid/0";
    assert_eq!(overlaid.map.get(at), Some(Span::new(file, 30, 33)));
    let refused = validate(overlaid.bundle).unwrap_err();
    let found: Vec<(Code, &str)> = refused.iter().map(|d| (d.code, d.path.as_str())).collect();
    assert_eq!(found, [(Code::ValueRange, at)]);
}

/// Invalid values the definitions list are never replaced: others are a
/// conflict at the definitions' list, which names both, and an empty list
/// gives nothing. What lists none, a struct entry, an array of structs and
/// a checksum, takes none.
#[test]
fn an_overlay_never_replaces_invalid_values() {
    let mut held = sentinel_base();
    let entries = &mut held["sets"][0]["packets"][0]["entries"];
    entries[0]["invalid"] = json!([0]);
    entries[1]["element"]["invalid"] = json!([-1]);
    let found: Vec<(&str, String, String)> =
        apply_overlays(parsed(&held), [laid(&sentinel_overlay())])
            .unwrap_err()
            .into_iter()
            .map(|d| (d.code, d.path, d.message))
            .collect();
    let conflict = |path: &str, message: &str| {
        (
            "overlay_conflict",
            path.to_string(),
            format!("{message}; an overlay adds what they leave out and never replaces it"),
        )
    };
    assert_eq!(
        found,
        [
            conflict(
                "/sets/0/packets/0/entries/1/element/invalid",
                "entry cells's invalid values are [-1] in the definitions, and this overlay gives \
                 [-1,32767]"
            ),
            conflict(
                "/sets/0/packets/0/entries/0/invalid",
                "entry v's invalid values are [0] in the definitions, and this overlay gives [255]"
            ),
        ]
    );

    // An overlay that lists only some of the definitions' values lists
    // others too.
    let mut more = sentinel_base();
    more["sets"][0]["packets"][0]["entries"][0]["invalid"] = json!([255, 0]);
    let some = json!({ "mdl_version": "2.0", "sets": [{ "name": "lab_v1", "packets": [
        { "name": "HK", "entries": [{ "name": "v", "invalid": [255] }] }
    ] }] });
    assert_eq!(
        refused(&more, &some),
        [(
            "overlay_conflict",
            "entry v's invalid values are [255,0] in the definitions, and this overlay gives \
             [255]; an overlay adds what they leave out and never replaces it"
                .to_string()
        )]
    );

    let mut empty = sentinel_overlay();
    for entry in empty["sets"][0]["packets"][0]["entries"]
        .as_array_mut()
        .unwrap()
    {
        entry["invalid"] = json!([]);
    }
    let kept = apply_overlays(parsed(&held), [laid(&empty)]).unwrap();
    let mut by_hand = held.clone();
    by_hand["sets"][0]["types"]["pair"]["entries"][0]["invalid"] = json!([0]);
    assert_eq!(kept.bundle, parsed(&by_hand).bundle);

    let mut checked = sentinel_base();
    checked["sets"][0]["packets"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "kind": "checksum", "name": "crc", "algorithm": { "kind": "xor" } }));
    let theirs = "which lists no invalid values; its struct type's fields list their own";
    for (name, what) in [
        ("pairs", format!("an array of structs, {theirs}")),
        ("p", format!("a struct entry, {theirs}")),
        (
            "crc",
            "a checksum, which lists no invalid values".to_string(),
        ),
    ] {
        let given = json!({ "mdl_version": "2.0", "sets": [{ "name": "lab_v1", "packets": [
            { "name": "HK", "entries": [{ "name": name, "invalid": [0] }] }
        ] }] });
        assert_eq!(
            refused(&checked, &given),
            [(
                "overlay_target",
                format!("entry {name} of packet HK of set lab_v1 is {what}")
            )]
        );
        // With nothing to give, it gives nothing.
        let mut bare = given;
        bare["sets"][0]["packets"][0]["entries"][0]["invalid"] = json!([]);
        apply_overlays(parsed(&checked), [laid(&bare)]).unwrap();
    }
}

/// A condition on `field`'s raw value: equal to `value`.
fn eq(field: &str, value: i64) -> Value {
    json!({ "kind": "compare", "field": field, "op": "eq", "value": value })
}

/// An `invalid_when` (IR 2.6) for struct type `pair`'s `a` and for `v`.
fn condition_overlay() -> Value {
    json!({
        "mdl_version": "2.6",
        "sets": [{
            "name": "lab_v1",
            "types": { "pair": { "entries": [{ "name": "a", "invalid_when": eq("a", 255) }] } },
            "packets": [{ "name": "HK", "entries": [{ "name": "v", "invalid_when": eq("v", 0) }] }]
        }]
    })
}

/// An overlay gives a field its `invalid_when`, in a packet and in a
/// struct type, so the bundle is the one written out by hand, at the
/// overlay's version, and each condition keeps the overlay's span, which
/// a problem validation finds in it is reported at. Definitions that hold
/// the same condition keep it, and their span.
#[test]
fn an_overlay_gives_a_field_its_invalid_when() {
    let mut by_hand = sentinel_base();
    by_hand["mdl_version"] = json!("2.6");
    let set = &mut by_hand["sets"][0];
    set["types"]["pair"]["entries"][0]["invalid_when"] = eq("a", 255);
    set["packets"][0]["entries"][0]["invalid_when"] = eq("v", 0);

    let mut sources = Sources::new();
    let file = sources.add("ops.toml", "y".repeat(100));
    let (v, a) = (
        "/sets/0/packets/0/entries/0/invalid_when",
        "/sets/0/types/pair/entries/0/invalid_when",
    );
    let mut over = laid(&condition_overlay());
    over.map.insert(v, Span::new(file, 10, 11));
    over.map.insert(a, Span::new(file, 20, 21));
    let overlaid = apply_overlays(parsed(&sentinel_base()), [over]).unwrap();
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    assert_eq!(overlaid.bundle.mdl_version.to_string(), "2.6");
    assert_eq!(overlaid.map.get(v), Some(Span::new(file, 10, 11)));
    assert_eq!(overlaid.map.get(a), Some(Span::new(file, 20, 21)));
    validate(overlaid.bundle).unwrap();

    let defs = sources.add("defs.json", "x".repeat(100));
    let mut defined = parsed(&by_hand);
    defined.map.insert(v, Span::new(defs, 1, 2));
    let mut over = laid(&condition_overlay());
    over.map.insert(v, Span::new(file, 10, 11));
    let twice = apply_overlays(defined, [over]).unwrap();
    assert_eq!(twice.bundle, parsed(&by_hand).bundle);
    assert_eq!(twice.map.get(v), Some(Span::new(defs, 1, 2)));

    let mut wide = condition_overlay();
    wide["sets"][0]["packets"][0]["entries"][0]["invalid_when"] = eq("v", 300);
    let mut over = laid(&wide);
    over.map.insert(v, Span::new(file, 30, 33));
    let overlaid = apply_overlays(parsed(&sentinel_base()), [over]).unwrap();
    let at = format!("{v}/value");
    assert_eq!(overlaid.map.find(&at), Some(Span::new(file, 30, 33)));
    let refused = validate(overlaid.bundle).unwrap_err();
    let found: Vec<(Code, &str)> = refused.iter().map(|d| (d.code, d.path.as_str())).collect();
    assert_eq!(found, [(Code::ValueRange, at.as_str())]);
}

/// An `invalid_when` the definitions hold is never replaced: another, or
/// the same written otherwise, is a conflict at the definitions' that
/// names both. What isn't a field takes none, a command packet's entries
/// none at all, and an overlay that gives one states IR 2.6.
#[test]
fn an_overlay_never_replaces_an_invalid_when() {
    let given = |condition: Value| {
        json!({ "mdl_version": "2.6", "sets": [{ "name": "lab_v1", "packets": [
            { "name": "HK", "entries": [{ "name": "v", "invalid_when": condition }] }
        ] }] })
    };
    let held = |condition: Value| {
        let mut held = sentinel_base();
        held["mdl_version"] = json!("2.6");
        held["sets"][0]["packets"][0]["entries"][0]["invalid_when"] = condition;
        held
    };
    let found: Vec<(&str, String, String)> =
        apply_overlays(parsed(&held(eq("v", 1))), [laid(&given(eq("v", 0)))])
            .unwrap_err()
            .into_iter()
            .map(|d| (d.code, d.path, d.message))
            .collect();
    assert_eq!(
        found,
        [(
            "overlay_conflict",
            "/sets/0/packets/0/entries/0/invalid_when".to_string(),
            "entry v's invalid_when is {\"kind\":\"compare\",\"field\":\"v\",\"op\":\"eq\",\
             \"value\":1} in the definitions, and this overlay gives {\"kind\":\"compare\",\
             \"field\":\"v\",\"op\":\"eq\",\"value\":0}; an overlay adds what they leave out and \
             never replaces it"
                .to_string()
        )]
    );
    // A condition is compared as written.
    let both =
        |first: Value, second: Value| json!({ "kind": "all", "conditions": [first, second] });
    let swapped = refused(
        &held(both(eq("v", 0), eq("v", 1))),
        &given(both(eq("v", 1), eq("v", 0))),
    );
    assert_eq!(swapped.len(), 1);
    assert_eq!(swapped[0].0, "overlay_conflict");

    let mut checked = sentinel_base();
    checked["sets"][0]["packets"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "kind": "checksum", "name": "crc", "algorithm": { "kind": "xor" } }));
    let array = "an array, which takes no invalid_when; a field does";
    for (name, what) in [
        ("cells", array),
        ("pairs", array),
        (
            "p",
            "a struct entry, which takes no invalid_when; its struct type's fields take their own",
        ),
        ("crc", "a checksum, which takes no invalid_when"),
    ] {
        let given = json!({ "mdl_version": "2.6", "sets": [{ "name": "lab_v1", "packets": [
            { "name": "HK", "entries": [{ "name": name, "invalid_when": eq("v", 0) }] }
        ] }] });
        assert_eq!(
            refused(&checked, &given),
            [(
                "overlay_target",
                format!("entry {name} of packet HK of set lab_v1 is {what}")
            )]
        );
    }

    let command = json!({ "mdl_version": "2.6", "sets": [{ "name": "lab_v1", "commands": [
        { "name": "GO", "entries": [{ "name": "op", "invalid_when": eq("op", 0) }] }
    ] }] });
    let err = read_overlay_value(&command).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/invalid_when")
    );

    let mut older = condition_overlay();
    older["mdl_version"] = json!("2.5");
    let err = read_overlay_value(&older).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        (
            "feature_version",
            "/sets/0/types/pair/entries/0/invalid_when"
        )
    );
    older["sets"][0].as_object_mut().unwrap().remove("types");
    let err = read_overlay_value(&older).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        (
            "feature_version",
            "/sets/0/packets/0/entries/0/invalid_when"
        )
    );
}

/// `sentinel_base` at IR 2.6 with two vectors, each of members in more than
/// one place: `lab.pos`, then `lab.vel`.
fn composite_base() -> Value {
    let mut base = sentinel_base();
    base["mdl_version"] = json!("2.6");
    for name in ["lab.pos", "lab.vel"] {
        base["catalog"]["params"][name] = json!({ "type": "vec3", "frame": "ECEF" });
    }
    base["sets"][0]["packets"][0]["composites"] = json!([
        { "canonical": "lab.pos", "frame": "ECEF", "members": ["cells[0]", "cells[1]", "grid[0][0]"] },
        { "canonical": "lab.vel", "frame": "ECEF", "members": ["v", "p.a", "grid[1][1]"] }
    ]);
    base
}

/// `invalid` for `lab.vel`.
fn composite_overlay(invalid: Value) -> Value {
    json!({ "mdl_version": "2.6", "sets": [{ "name": "lab_v1", "packets": [
        { "name": "HK", "composites": [{ "canonical": "lab.vel", "invalid": invalid }] }
    ] }] })
}

/// An overlay gives a composite, named by its param, its invalid values
/// (IR 2.6), so the bundle is the one written out by hand, and each list
/// and value keeps the overlay's span, which a problem validation finds in
/// it is reported at. Definitions that hold the same lists, in another
/// order or repeated, keep them and their span.
#[test]
fn an_overlay_gives_a_composite_its_invalid_values() {
    let mut by_hand = composite_base();
    by_hand["sets"][0]["packets"][0]["composites"][1]["invalid"] = json!([[0, 0, 0], [255, 1, 15]]);

    let mut sources = Sources::new();
    let file = sources.add("ops.toml", "y".repeat(100));
    let at = "/sets/0/packets/0/composites/1/invalid";
    let from = "/sets/0/packets/0/composites/0/invalid";
    let mut over = laid(&composite_overlay(json!([[0, 0, 0], [255, 1, 15]])));
    over.map.insert(from, Span::new(file, 10, 40));
    over.map
        .insert(format!("{from}/1"), Span::new(file, 20, 30));
    over.map
        .insert(format!("{from}/1/2"), Span::new(file, 27, 29));
    let overlaid = apply_overlays(parsed(&composite_base()), [over]).unwrap();
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    assert_eq!(overlaid.map.get(at), Some(Span::new(file, 10, 40)));
    assert_eq!(
        overlaid.map.get(&format!("{at}/1")),
        Some(Span::new(file, 20, 30))
    );
    assert_eq!(
        overlaid.map.get(&format!("{at}/1/2")),
        Some(Span::new(file, 27, 29))
    );
    validate(overlaid.bundle).unwrap();

    let defs = sources.add("defs.json", "x".repeat(100));
    let mut defined = parsed(&by_hand);
    defined.map.insert(at, Span::new(defs, 1, 2));
    let mut over = laid(&composite_overlay(json!([
        [255, 1, 15],
        [0, 0, 0],
        [0, 0, 0]
    ])));
    over.map.insert(from, Span::new(file, 10, 40));
    let twice = apply_overlays(defined, [over]).unwrap();
    assert_eq!(twice.bundle, parsed(&by_hand).bundle);
    assert_eq!(twice.map.get(at), Some(Span::new(defs, 1, 2)));

    // grid's elements are 4 bits, so 16 is never one of them.
    let mut over = laid(&composite_overlay(json!([[0, 0, 16]])));
    over.map
        .insert(format!("{from}/0/2"), Span::new(file, 50, 52));
    let overlaid = apply_overlays(parsed(&composite_base()), [over]).unwrap();
    let value = format!("{at}/0/2");
    assert_eq!(overlaid.map.find(&value), Some(Span::new(file, 50, 52)));
    let refused = validate(overlaid.bundle).unwrap_err();
    let found: Vec<(Code, &str)> = refused.iter().map(|d| (d.code, d.path.as_str())).collect();
    assert_eq!(found, [(Code::ValueRange, value.as_str())]);
}

/// A composite's invalid values the definitions hold are never replaced:
/// other lists, or more, are a conflict that names both. An overlay names
/// a composite the packet has, and one that gives it values states IR 2.6;
/// an empty list gives nothing. Command packets have no composites.
#[test]
fn an_overlay_never_replaces_a_composites_invalid_values() {
    let held = |invalid: Value| {
        let mut held = composite_base();
        held["sets"][0]["packets"][0]["composites"][1]["invalid"] = invalid;
        held
    };
    let found: Vec<(&str, String, String)> = apply_overlays(
        parsed(&held(json!([[0, 0, 0]]))),
        [laid(&composite_overlay(json!([[1, 1, 1]])))],
    )
    .unwrap_err()
    .into_iter()
    .map(|d| (d.code, d.path, d.message))
    .collect();
    assert_eq!(
        found,
        [(
            "overlay_conflict",
            "/sets/0/packets/0/composites/1/invalid".to_string(),
            "composite lab.vel's invalid values are [[0,0,0]] in the definitions, and this \
             overlay gives [[1,1,1]]; an overlay adds what they leave out and never replaces it"
                .to_string()
        )]
    );
    let more = refused(
        &held(json!([[0, 0, 0]])),
        &composite_overlay(json!([[0, 0, 0], [1, 1, 1]])),
    );
    assert_eq!(more.len(), 1);
    assert_eq!(more[0].0, "overlay_conflict");

    let mut elsewhere = composite_overlay(json!([[0, 0, 0]]));
    elsewhere["sets"][0]["packets"][0]["composites"][0]["canonical"] = json!("lab.acc");
    assert_eq!(
        refused(&composite_base(), &elsewhere),
        [(
            "overlay_target",
            "packet HK of set lab_v1 has no composite of param lab.acc".to_string()
        )]
    );
    elsewhere["sets"][0]["packets"][0]["composites"][0]["invalid"] = json!([]);
    assert_eq!(refused(&composite_base(), &elsewhere).len(), 1);
    let bare = apply_overlays(
        parsed(&composite_base()),
        [laid(&composite_overlay(json!([])))],
    )
    .unwrap();
    assert_eq!(bare.bundle, parsed(&composite_base()).bundle);

    let mut older = composite_overlay(json!([[0, 0, 0]]));
    older["mdl_version"] = json!("2.5");
    let err = read_overlay_value(&older).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("feature_version", "/sets/0/packets/0/composites/0/invalid")
    );
    // An entry's invalid_when comes first in a packet, as the bundle's
    // needs list them.
    older["sets"][0]["packets"][0]["entries"] =
        json!([{ "name": "v", "invalid_when": eq("v", 0) }]);
    let err = read_overlay_value(&older).unwrap_err();
    assert_eq!(err.path(), "/sets/0/packets/0/entries/0/invalid_when");
    let mut empty = composite_overlay(json!([]));
    empty["mdl_version"] = json!("2.5");
    read_overlay_value(&empty).unwrap();

    let command = json!({ "mdl_version": "2.6", "sets": [{ "name": "lab_v1", "commands": [
        { "name": "GO", "composites": [{ "canonical": "lab.vel", "invalid": [[0, 0, 0]] }] }
    ] }] });
    let err = read_overlay_value(&command).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/commands/0/composites")
    );
}

/// The base with a byte `craft` at the end of GO, which the vendor wrote
/// as a fixed 0 where the asset's id goes.
fn target_base() -> Value {
    let mut value = base();
    value["sets"][0]["commands"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(
            json!({ "kind": "field", "name": "craft", "type": "uint", "size_bits": 8, "value": 0 }),
        );
    value
}

/// An overlay that gives GO's entries `entries`, at the first version:
/// the asset's id needs no newer one.
fn target_overlay(entries: Value) -> Value {
    json!({
        "mdl_version": "2.0",
        "sets": [{ "name": "lab_v1", "commands": [{ "name": "GO", "entries": entries }] }]
    })
}

/// The codes and messages of `overlays` laid on `base` in order, which
/// fails.
fn refused_in_order(base: &Value, overlays: &[Value]) -> Vec<(&'static str, String)> {
    apply_overlays(parsed(base), overlays.iter().map(laid))
        .unwrap_err()
        .into_iter()
        .map(|d| (d.code, d.message))
        .collect()
}

/// An overlay's `target` makes a field hold the asset's id, in place of
/// the fixed value the vendor wrote as a placeholder, where the overlay
/// restates it: the bundle is the one with `target` written by hand, at
/// the version it had.
#[test]
fn the_assets_id_replaces_only_the_placeholder_it_restates() {
    let craft = |entry: Value| target_overlay(json!([entry]));
    let restating = craft(json!({ "name": "craft", "value": 0, "target": true }));
    let overlaid = apply_overlays(parsed(&target_base()), [laid(&restating)]).unwrap();
    let mut by_hand = target_base();
    by_hand["sets"][0]["commands"][0]["entries"][3] =
        json!({ "kind": "field", "name": "craft", "type": "uint", "size_bits": 8, "target": true });
    assert_eq!(overlaid.bundle, parsed(&by_hand).bundle);
    assert_eq!(overlaid.bundle.mdl_version.to_string(), "2.0");
    validate(overlaid.bundle.clone()).unwrap();
    // Laid on its own result, an overlay finds the id's field there,
    // whatever it restates.
    for entry in [
        json!({ "name": "craft", "value": 0, "target": true }),
        json!({ "name": "craft", "target": true }),
        json!({ "name": "craft", "value": 9, "target": true }),
    ] {
        let again = apply_overlays(overlaid.clone(), [laid(&craft(entry))]).unwrap();
        assert_eq!(again.bundle, overlaid.bundle);
    }

    let other = craft(json!({ "name": "craft", "value": 7, "target": true }));
    assert_eq!(
        refused(&target_base(), &other),
        [(
            "overlay_conflict",
            "field craft holds fixed value 0 in the definitions, and this overlay restates 7; \
             the asset's id replaces only the placeholder it restates"
                .to_string()
        )]
    );
    let unrestated = craft(json!({ "name": "craft", "target": true }));
    assert_eq!(
        refused(&target_base(), &unrestated),
        [(
            "overlay_conflict",
            "field craft holds fixed value 0 in the definitions; if 0 is a placeholder for the \
             asset's id, restate it as value = 0"
                .to_string()
        )]
    );
    let mut bare = target_base();
    bare["sets"][0]["commands"][0]["entries"][3]
        .as_object_mut()
        .unwrap()
        .remove("value");
    assert_eq!(
        refused(&bare, &restating),
        [(
            "overlay_target",
            "field craft of command packet GO of set lab_v1 holds no fixed value, and this \
             overlay restates 0"
                .to_string()
        )]
    );
    // A field with no fixed value holds the id as it is.
    let taken = apply_overlays(parsed(&bare), [laid(&unrestated)]).unwrap();
    assert_eq!(taken.bundle, parsed(&by_hand).bundle);

    // A conflict's path is the bundle's value; a target's is none.
    for (overlay, path) in [
        (&other, "/sets/0/commands/0/entries/3/value"),
        (&unrestated, "/sets/0/commands/0/entries/3/value"),
    ] {
        let found = apply_overlays(parsed(&target_base()), [laid(overlay)]).unwrap_err();
        assert_eq!(found[0].path, path);
    }
    let found = apply_overlays(parsed(&bare), [laid(&restating)]).unwrap_err();
    assert_eq!(found[0].path, "");
}

/// A placeholder is restated as the definitions write it, whatever it
/// is: a number that isn't zero, or text in a field that holds the id as
/// text, where another spelling is another value.
#[test]
fn the_assets_id_replaces_a_placeholder_of_any_value() {
    let byte = json!({ "kind": "field", "name": "craft", "type": "uint", "size_bits": 8 });
    let text = json!({ "kind": "field", "name": "craft", "type": "string",
                       "length": { "kind": "fixed", "bytes": 4 } });
    for (field, placeholder, other) in [
        (byte, json!(255), json!(0)),
        (text, json!("NONE"), json!("none")),
    ] {
        let with = |key: &str, value: Value| {
            let mut base = target_base();
            let mut field = field.clone();
            field[key] = value;
            base["sets"][0]["commands"][0]["entries"][3] = field;
            base
        };
        let base = with("value", placeholder.clone());
        let restating = |value: &Value| {
            target_overlay(json!([{ "name": "craft", "value": value, "target": true }]))
        };
        let overlaid = apply_overlays(parsed(&base), [laid(&restating(&placeholder))]).unwrap();
        assert_eq!(overlaid.bundle, parsed(&with("target", json!(true))).bundle);
        validate(overlaid.bundle).unwrap();
        assert_eq!(
            refused(&base, &restating(&other)),
            [(
                "overlay_conflict",
                format!(
                    "field craft holds fixed value {placeholder} in the definitions, and this \
                     overlay restates {other}; the asset's id replaces only the placeholder it \
                     restates"
                )
            )]
        );
    }
}

/// The asset's id goes only to a field that takes its value from nowhere
/// else: one that encodes an argument or holds a link value keeps it, as
/// one that holds the id takes no link value and isn't made the packet's
/// length, whichever overlay comes first.
#[test]
fn the_assets_id_goes_to_a_field_that_holds_nothing_else() {
    let only = "an overlay makes a field hold the asset's id only where the vendor gave it a \
                fixed value, as a placeholder, or none";
    let level = target_overlay(json!([{ "name": "level", "target": true }]));
    let found = apply_overlays(parsed(&target_base()), [laid(&level)]).unwrap_err();
    assert_eq!(
        (
            found[0].code,
            found[0].message.clone(),
            found[0].path.as_str()
        ),
        (
            "overlay_conflict",
            format!("field level encodes argument level; {only}"),
            "/sets/0/commands/0/entries/1/argument"
        )
    );
    assert_eq!(found.len(), 1, "{found:#?}");

    let mut held = target_base();
    held["mdl_version"] = json!("2.4");
    held["families"][0]["link"] = json!(["count"]);
    held["sets"][0]["commands"][0]["entries"][3] = json!({ "kind": "field", "name": "craft", "type": "uint", "size_bits": 8, "link": "count" });
    let craft = target_overlay(json!([{ "name": "craft", "target": true }]));
    let found = apply_overlays(parsed(&held), [laid(&craft)]).unwrap_err();
    assert_eq!(
        (
            found[0].code,
            found[0].message.clone(),
            found[0].path.as_str()
        ),
        (
            "overlay_conflict",
            format!("field craft holds link value count; {only}"),
            "/sets/0/commands/0/entries/3/link"
        )
    );
    assert_eq!(found.len(), 1, "{found:#?}");

    // `target = false` in the definitions is theirs to put right.
    let mut denied = target_base();
    denied["sets"][0]["commands"][0]["entries"][3] = json!({ "kind": "field", "name": "craft", "type": "uint", "size_bits": 8, "target": false });
    let found = apply_overlays(parsed(&denied), [laid(&craft)]).unwrap_err();
    assert_eq!(
        (
            found[0].code,
            found[0].message.as_str(),
            found[0].path.as_str()
        ),
        (
            "overlay_conflict",
            "field craft gives target = false in the definitions, and this overlay gives true; \
             an overlay adds what they leave out and never replaces it",
            "/sets/0/commands/0/entries/3/target"
        )
    );
    assert_eq!(found.len(), 1, "{found:#?}");

    // What it names is a field the command packet has.
    let mut checked = target_base();
    checked["sets"][0]["commands"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "kind": "checksum", "name": "crc", "algorithm": { "kind": "xor" } }));
    for (name, message) in [
        (
            "crc",
            "entry crc of command packet GO of set lab_v1 isn't a field, and the asset's id is \
             a field's",
        ),
        ("nope", "command packet GO of set lab_v1 has no entry nope"),
    ] {
        let named = target_overlay(json!([{ "name": name, "target": true }]));
        assert_eq!(
            refused(&checked, &named),
            [("overlay_target", message.to_string())]
        );
    }

    // Two overlays, one field: the second finds what the first gave.
    let mut linked = target_overlay(json!([{ "name": "craft", "value": 0, "link": "count" }]));
    linked["mdl_version"] = json!("2.4");
    linked["families"] = json!([{ "name": "lab", "link": ["count"] }]);
    let restating = target_overlay(json!([{ "name": "craft", "value": 0, "target": true }]));
    assert_eq!(
        refused_in_order(&target_base(), &[linked.clone(), restating.clone()]),
        [(
            "overlay_conflict",
            format!("field craft holds link value count; {only}")
        )]
    );
    assert_eq!(
        refused_in_order(&target_base(), &[restating.clone(), linked]),
        [(
            "overlay_conflict",
            "field craft holds the asset's id; an overlay gives a link value only to a field \
             the vendor gave a fixed value, as a placeholder, or none"
                .to_string()
        )]
    );
    let mut measured = target_overlay(json!([{ "name": "craft", "value": 0 }]));
    measured["mdl_version"] = json!("2.5");
    measured["sets"][0]["commands"][0]["length"] = json!({ "kind": "field", "field": "craft" });
    assert_eq!(
        refused_in_order(&target_base(), &[restating, measured]),
        [(
            "overlay_conflict",
            "field craft holds the asset's id; an overlay makes a field the packet's length \
             only where the vendor gave it a fixed value, as a placeholder, or none"
                .to_string()
        )]
    );
}

/// An overlay's `target` is `true` or left out, on an entry that gives no
/// link value and isn't the field the overlay's own length names; a
/// restated value comes with one of the two. It needs no version.
#[test]
fn an_overlays_target_is_read_strictly() {
    let read = |entries: Value| {
        let err = read_overlay_value(&target_overlay(entries)).unwrap_err();
        (err.code(), err.path().to_string(), err.to_string())
    };
    let (code, path, message) = read(json!([{ "name": "craft", "target": false }]));
    assert_eq!(
        (code, path.as_str()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/target")
    );
    assert!(
        message.contains("false is the default for target; omit it"),
        "{message}"
    );
    let (code, path, message) = read(json!([
        { "name": "op", "value": 1, "target": true },
        { "name": "craft", "value": 0, "target": true, "link": "count" }
    ]));
    assert_eq!(
        (code, path.as_str()),
        ("wrong_shape", "/sets/0/commands/0/entries/1/target")
    );
    assert!(
        message.contains("an entry gives link or target, not both"),
        "{message}"
    );
    let (code, path, _) = read(json!([{ "name": "craft", "target": 1 }]));
    assert_eq!(
        (code, path.as_str()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/target")
    );
    let (code, path, message) = read(json!([{ "name": "craft", "value": 0 }]));
    assert_eq!(
        (code, path.as_str()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/value")
    );
    assert!(
        message.contains("so it comes with link or target"),
        "{message}"
    );

    let mut measured = target_overlay(json!([{ "name": "craft", "value": 0, "target": true }]));
    measured["mdl_version"] = json!("2.5");
    measured["sets"][0]["commands"][0]["length"] = json!({ "kind": "field", "field": "craft" });
    let err = read_overlay_value(&measured).unwrap_err();
    assert_eq!(
        (err.code(), err.path()),
        ("wrong_shape", "/sets/0/commands/0/entries/0/target")
    );
    assert!(
        err.to_string()
            .contains("so it doesn't hold the asset's id"),
        "{err}"
    );
    // Another field of the same command packet may hold it.
    measured["sets"][0]["commands"][0]["length"]["field"] = json!("len");
    read_overlay_value(&measured).unwrap();
}

/// The id's field keeps the overlay's span, and the placeholder's goes
/// with it, so what validation says about the field holding the id is
/// reported in the overlay's file: here a second field made to hold it.
#[test]
fn an_overlays_target_keeps_where_it_came_from() {
    let mut sources = Sources::new();
    let defs: SourceId = sources.add("defs.json", "x".repeat(100));
    let file = sources.add("ops.toml", "y".repeat(100));
    let mut defined = parsed(&target_base());
    defined
        .map
        .insert("/sets/0/commands/0/entries/3/value", Span::new(defs, 1, 2));
    let mut over = laid(&target_overlay(json!([
        { "name": "craft", "value": 0, "target": true },
        { "name": "seq", "value": 0, "target": true }
    ])));
    over.map.insert(
        "/sets/0/commands/0/entries/0/target",
        Span::new(file, 10, 14),
    );
    over.map.insert(
        "/sets/0/commands/0/entries/1/target",
        Span::new(file, 20, 24),
    );
    let overlaid = apply_overlays(defined, [over]).unwrap();
    assert_eq!(
        overlaid.map.get("/sets/0/commands/0/entries/3/target"),
        Some(Span::new(file, 10, 14))
    );
    assert_eq!(overlaid.map.get("/sets/0/commands/0/entries/3/value"), None);
    // `seq` comes first in the packet, so `craft` is the second.
    let refused = validate(overlaid.bundle.clone()).unwrap_err();
    let found: Vec<(Code, &str)> = refused.iter().map(|d| (d.code, d.path.as_str())).collect();
    assert_eq!(
        found,
        [(Code::CommandShape, "/sets/0/commands/0/entries/3/target")]
    );
    assert_eq!(overlaid.map.get(found[0].1), Some(Span::new(file, 10, 14)));
}
