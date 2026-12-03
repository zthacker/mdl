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
            "entry p of packet HK of set lab_v1 is a struct entry or a checksum",
        ),
    ];
    for (edit, message) in cases {
        let found = targets(edit);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].0, "overlay_target");
        assert!(found[0].1.starts_with(message), "{}", found[0].1);
    }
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
