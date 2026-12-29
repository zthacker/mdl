use serde_json::{Value, json};

use super::*;
use crate::diagnostics::Code;
use crate::ir::Bundle;
use crate::read::{read_artifact, read_bundle};
use crate::validate::validate;

const FULL_BUNDLE: &str = include_str!("../../tests/fixtures/full_bundle.json");

fn built(value: &Value) -> Artifacts {
    let bundle: Bundle = read_bundle(&serde_json::to_vec(value).unwrap())
        .unwrap()
        .value;
    build(&validate(bundle).unwrap()).unwrap()
}

fn fixture() -> Value {
    serde_json::from_str(FULL_BUNDLE).unwrap()
}

#[test]
fn a_bundle_becomes_one_artifact_per_catalog_family_and_set() {
    let artifacts = built(&fixture());
    assert_eq!(
        artifacts.families.keys().collect::<Vec<_>>(),
        [
            "legacy",
            "sink",
            "sink_bytes",
            "sink_json",
            "sink_uuid",
            "sink_ver",
            "vendor_j",
            "vendor_x"
        ]
    );
    assert_eq!(
        artifacts.sets.keys().collect::<Vec<_>>(),
        [
            "legacy_v1",
            "legacy_v2",
            "legacy_v3",
            "sink_bytes_v1",
            "sink_json_v1",
            "sink_uuid_v1",
            "sink_v1",
            "sink_ver_text",
            "sink_ver_wide",
            "vendor_j_v1",
            "vendor_j_v2",
            "vendor_x_v2"
        ]
    );
    let set = &artifacts.sets["vendor_x_v2"];
    let Artifact::Set {
        catalog, family, ..
    } = &set.artifact
    else {
        panic!("expected a set artifact");
    };
    assert_eq!(catalog, &artifacts.catalog.digest);
    assert_eq!(family, &artifacts.families["vendor_x"].digest);
}

#[test]
fn every_artifact_reads_back_with_the_same_identity() {
    let artifacts = built(&fixture());
    let all = std::iter::once(&artifacts.catalog)
        .chain(artifacts.families.values())
        .chain(artifacts.sets.values());
    for written in all {
        let loaded = read_artifact(written.canonical.as_bytes()).unwrap();
        assert_eq!(loaded.digest, written.digest);
        assert_eq!(loaded.canonical, written.canonical);
        assert_eq!(loaded.value, written.artifact);
    }
}

#[test]
fn identity_depends_on_content_not_on_bundle_order() {
    let first = built(&fixture());
    let mut reordered = fixture();
    reordered["families"].as_array_mut().unwrap().reverse();
    reordered["sets"].as_array_mut().unwrap().reverse();
    assert_eq!(built(&reordered), first);

    // A change to one set changes that set's identity only.
    let mut edited = fixture();
    edited["sets"][1]["packets"][0]["entries"][0]["conversion"]["scale"] = json!(0.01);
    let after = built(&edited);
    assert_ne!(
        after.sets["vendor_j_v1"].digest,
        first.sets["vendor_j_v1"].digest
    );
    assert_eq!(
        after.sets["vendor_x_v2"].digest,
        first.sets["vendor_x_v2"].digest
    );
    assert_eq!(after.catalog.digest, first.catalog.digest);
}

/// What the vendor calls something (IR 2.5) makes a set state 2.5, which
/// a reader holds it to at the key; without one, the set keeps its 2.0.
#[test]
fn a_vendor_name_needs_2_5() {
    let version = |written: &Written| {
        let value: Value = serde_json::from_str(&written.canonical).unwrap();
        value["mdl_version"].as_str().unwrap().to_string()
    };
    assert_eq!(version(&built(&fixture()).sets["legacy_v2"]), "2.0");
    let mut named = fixture();
    let set = named["sets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|set| set["name"] == "legacy_v2")
        .unwrap();
    set["packets"][0]["vendor_name"] = json!("Navigation");
    let artifacts = built(&named);
    let written = &artifacts.sets["legacy_v2"];
    assert_eq!(version(written), "2.5");
    let less = read_artifact(
        written
            .canonical
            .replace("\"mdl_version\":\"2.5\"", "\"mdl_version\":\"2.4\"")
            .as_bytes(),
    )
    .unwrap_err();
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/packets/0/vendor_name")
    );
}

/// Pinned identities of a small bundle. A change here means the canonical
/// bytes of artifacts changed: every deployed def_version would change with
/// it, so update these only on purpose. Cross-checked with Node's
/// `crypto.createHash("sha256")` over the canonical text.
#[test]
fn small_bundle_digests_are_stable() {
    let artifacts = built(&json!({
        "mdl_version": "2.0",
        "catalog": { "params": { "eps.bus_voltage": { "type": "f64", "unit": "V" } } },
        "families": [{ "name": "box", "encoding": "binary", "byte_order": "big",
                       "alias": { "kind": "fixed", "value": "box-1" } }],
        "sets": [{ "name": "box_v1", "family": "box", "packets": [{
            "name": "HK", "length": { "kind": "exact", "bytes": 2 },
            "entries": [{ "kind": "field", "name": "bus_mv", "type": "uint", "size_bits": 16,
                          "conversion": { "kind": "linear", "scale": 0.001, "offset": 0.0 },
                          "unit": "V", "canonical": "eps.bus_voltage" }] }] }]
    }));
    assert_eq!(
        artifacts.catalog.digest.as_str(),
        "c60ec942a7cbe27fb25d7498d65b89b0c48a10d53089fa8e335b4f6d12d9cfec"
    );
    assert_eq!(
        artifacts.families["box"].digest.as_str(),
        "937926978110704a2a5078ba9cb6fac18f75d9a7f0b400f8bde311c59195affd"
    );
    assert_eq!(
        artifacts.sets["box_v1"].digest.as_str(),
        "c5245c92019c88a52c124570a185a1a5606c8c683211e5cb88e0dce436d2a808"
    );
}

/// The fixture without BUFFERS, whose buffers hold a size tag or a
/// terminator a length field's buffer ends at.
fn unbuffered() -> Value {
    let mut value = unframed();
    let packets = value["sets"][5]["packets"].as_array_mut().unwrap();
    assert_eq!(packets[2]["name"], "BUFFERS");
    packets.remove(2);
    value
}

/// The fixture without its time params and TIMES and STAMP, the packets
/// that give them, nor its time command and SCHEDULE, the command packet
/// that encodes it, nor its velocity's invalid values, nor its piecewise
/// conversion and inverse, nor its families with a bytes alias and their
/// sets, nor SERIAL, whose key is a typed integer (IR 2.7): what it was
/// before IR 2.6, but for vendor_j_v1's optional command field.
fn before_2_6() -> Value {
    let mut value = fixture();
    let params = value["catalog"]["params"].as_object_mut().unwrap();
    params.remove("sink.mark_time");
    params.remove("sink.stamp");
    let commands = value["catalog"]["commands"].as_object_mut().unwrap();
    commands.remove("sink.schedule");
    for (set, packet) in [(5, "TIMES"), (6, "SERIAL"), (6, "STAMP")] {
        let packets = value["sets"][set]["packets"].as_array_mut().unwrap();
        assert_eq!(packets.last().unwrap()["name"], packet);
        packets.pop();
    }
    let packets = value["sets"][5]["commands"].as_array_mut().unwrap();
    assert_eq!(packets.last().unwrap()["name"], "SCHEDULE");
    packets.pop();
    let packets = value["sets"][5]["packets"].as_array_mut().unwrap();
    let mixed = packets.iter_mut().find(|p| p["name"] == "MIXED").unwrap();
    let velocity = mixed["composites"][1].as_object_mut().unwrap();
    assert!(velocity.remove("invalid").is_some());
    let temps = mixed["entries"][13]["element"].as_object_mut().unwrap();
    assert!(temps.remove("inverse").is_some());
    let signs = packets.iter_mut().find(|p| p["name"] == "SIGNS").unwrap();
    signs["entries"][0]["conversion"] = json!({ "kind": "linear", "scale": 0.01, "offset": 0 });
    without_bytes_aliases(&mut value);
    value
}

/// The fixture without its families that read their alias from bytes (IR
/// 2.6), and those families' sets, which come after every other.
fn without_bytes_aliases(value: &mut Value) {
    let bytes_alias = |family: &Value| family["alias"]["kind"] == "bytes";
    let families = value["families"].as_array_mut().unwrap();
    let dropped: Vec<Value> = families
        .iter()
        .filter(|family| bytes_alias(family))
        .map(|family| family["name"].clone())
        .collect();
    assert_eq!(dropped, [json!("sink_bytes"), json!("sink_uuid")]);
    families.retain(|family| !bytes_alias(family));
    let sets = value["sets"].as_array_mut().unwrap();
    sets.retain(|set| !dropped.contains(&set["family"]));
}

/// The catalog without its time params and the commands with a time
/// argument, and the families that read their alias from bytes (IR 2.6),
/// which a reader finds before any set; the other sets are left as they
/// are, for tests that only read.
fn without_2_6_before_sets(value: &mut Value) {
    without_bytes_aliases(value);
    let params = value["catalog"]["params"].as_object_mut().unwrap();
    params.retain(|_, param| param["type"] != "time");
    let commands = value["catalog"]["commands"].as_object_mut().unwrap();
    commands.retain(|_, command| {
        command["arguments"]
            .as_array()
            .is_none_or(|arguments| arguments.iter().all(|a| a["type"] != "time"))
    });
}

/// The fixture before IR 2.6 without FRAMED, which holds its length in a
/// field, and SYNC's length.
fn unframed() -> Value {
    let mut value = before_2_6();
    let set = &mut value["sets"][5];
    let packets = set["packets"].as_array_mut().unwrap();
    assert_eq!(packets[4]["name"], "FRAMED");
    packets.remove(4);
    let commands = set["commands"].as_array_mut().unwrap();
    assert_eq!(commands[2]["name"], "SYNC");
    commands[2].as_object_mut().unwrap().remove("length");
    value
}

/// The fixture without FRAMED and SYNC's length, BUFFERS, GRID, whose
/// elements are arrays, the catalog's sink.grid, whose argument is a list
/// of lists, and its command packets' significance and verifiers: what it
/// was before IR 2.5.
fn before_2_5() -> Value {
    let mut value = unbuffered();
    let packets = value["sets"][5]["packets"].as_array_mut().unwrap();
    assert_eq!(packets[2]["name"], "GRID");
    packets.remove(2);
    // Command packets' significance and verifiers.
    for packet in value["sets"][5]["commands"].as_array_mut().unwrap() {
        let packet = packet.as_object_mut().unwrap();
        packet.remove("significance");
        packet.remove("verifiers");
    }
    value["catalog"]["commands"]
        .as_object_mut()
        .unwrap()
        .remove("sink.grid");
    value
}

/// The fixture before IR 2.5, without the sink family's link value and
/// SYNC, the packet that holds it: what it was before IR 2.4's link values.
fn unlinked() -> Value {
    let mut value = before_2_5();
    value["families"][3].as_object_mut().unwrap().remove("link");
    let commands = value["sets"][5]["commands"].as_array_mut().unwrap();
    assert_eq!(commands[2]["name"], "SYNC");
    commands.remove(2);
    value
}

/// An artifact states the lowest IR version that reads it: a set using
/// `signed` says 2.1, one whose command packet has limits of its own 2.2,
/// one whose packet accepts some of an enum's states or requires an
/// argument 2.3, a set with a link field and a family that declares link
/// values 2.4, a set with a size tag in a buffer, an array of arrays, a
/// length field or a command packet's length 2.5, a catalog with a list
/// of lists 2.5, a set or catalog with a time 2.6, a set with an optional
/// command field or a typed integer 2.7, and every other artifact keeps
/// 2.0 and its digest
/// (`small_bundle_digests_are_stable` pins some). A reader refuses an
/// artifact stating less than it uses, or more than it needs, and a bundle
/// stating less than a feature it uses.
#[test]
fn artifacts_state_the_version_they_need() {
    let artifacts = built(&fixture());
    let version = |written: &Written| {
        let value: Value = serde_json::from_str(&written.canonical).unwrap();
        value["mdl_version"].as_str().unwrap().to_string()
    };
    assert_eq!(version(&artifacts.sets["sink_v1"]), "2.6");
    assert_eq!(version(&artifacts.sets["sink_json_v1"]), "2.7");
    assert_eq!(version(&artifacts.sets["vendor_j_v1"]), "2.7");
    assert_eq!(version(&artifacts.sets["vendor_x_v2"]), "2.3");
    assert_eq!(version(&artifacts.sets["legacy_v1"]), "2.3");
    assert_eq!(version(&artifacts.sets["legacy_v2"]), "2.0");
    assert_eq!(version(&artifacts.families["sink"]), "2.4");
    assert_eq!(version(&artifacts.families["legacy"]), "2.0");
    assert_eq!(version(&artifacts.catalog), "2.6");
    // Without its optional command field, vendor_j_v1 needs only its
    // packet's own limits.
    let mut written = fixture();
    let delay = written["sets"][1]["commands"][0]["entries"][2]
        .as_object_mut()
        .unwrap();
    assert!(delay.remove("optional").is_some());
    let required = built(&written);
    assert_eq!(version(&required.sets["vendor_j_v1"]), "2.2");
    // Without SERIAL, whose key is a typed integer, sink_json_v1 needs
    // only its time conversion.
    let mut written = fixture();
    let packets = written["sets"][6]["packets"].as_array_mut().unwrap();
    assert_eq!(packets.pop().unwrap()["name"], "SERIAL");
    let untyped = built(&written);
    assert_eq!(version(&untyped.sets["sink_json_v1"]), "2.6");
    // Without their times, sink_v1 and the catalog need 2.5, and
    // sink_json_v1 nothing past 2.0.
    let untimed = built(&before_2_6());
    assert_eq!(version(&untimed.sets["sink_v1"]), "2.5");
    assert_eq!(version(&untimed.sets["sink_json_v1"]), "2.0");
    assert_eq!(version(&untimed.catalog), "2.5");
    // Without those, sink_v1's newest feature is signed, and its family uses
    // none past 2.0.
    let linked = built(&before_2_5());
    assert_eq!(version(&linked.sets["sink_v1"]), "2.4");
    assert_eq!(version(&linked.catalog), "2.0");
    let plain = built(&unlinked());
    assert_eq!(version(&plain.sets["sink_v1"]), "2.1");
    assert_eq!(version(&plain.families["sink"]), "2.0");

    let restated = |written: &Written, from: &str, to: &str| {
        let text = written.canonical.replace(
            &format!("\"mdl_version\":\"{from}\""),
            &format!("\"mdl_version\":\"{to}\""),
        );
        read_artifact(text.as_bytes()).unwrap_err()
    };
    // A piecewise inverse needs 2.6 at its kind, a time conversion does at
    // its own, and a time param at its type.
    let less = restated(&artifacts.sets["sink_v1"], "2.6", "2.5");
    assert_eq!(
        (less.code(), less.path()),
        (
            "feature_version",
            "/set/packets/3/entries/13/element/inverse/kind"
        )
    );
    let less = restated(&untyped.sets["sink_json_v1"], "2.6", "2.5");
    assert_eq!(
        (less.code(), less.path()),
        (
            "feature_version",
            "/set/packets/0/entries/0/conversion/kind"
        )
    );
    // A typed integer needs 2.7 at its `integer`.
    let less = restated(&artifacts.sets["sink_json_v1"], "2.7", "2.6");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/packets/0/identify/~1type/integer")
    );
    // So does a version typed as one, where the text of the same digits
    // is a string any version reads.
    assert_eq!(version(&artifacts.sets["sink_ver_wide"]), "2.7");
    assert_eq!(version(&artifacts.sets["sink_ver_text"]), "2.0");
    let less = restated(&artifacts.sets["sink_ver_wide"], "2.7", "2.6");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/version/integer")
    );
    let less = restated(&artifacts.catalog, "2.6", "2.5");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/catalog/params/sink.mark_time/type")
    );
    let less = restated(&untimed.sets["sink_v1"], "2.5", "2.4");
    assert_eq!(
        (less.code(), less.path()),
        (
            "feature_version",
            "/set/packets/0/entries/0/length/leading_size_bits"
        )
    );
    // An array of arrays alone needs 2.5, at its element's kind.
    let gridded = built(&unbuffered());
    let less = restated(&gridded.sets["sink_v1"], "2.5", "2.4");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/packets/0/entries/1/element/kind")
    );
    // A length field alone needs 2.5, at its length's kind, and a command
    // packet's length at the length.
    let mut framed = before_2_5();
    framed["sets"][5]["packets"]
        .as_array_mut()
        .unwrap()
        .push(fixture()["sets"][5]["packets"][4].clone());
    let less = restated(&built(&framed).sets["sink_v1"], "2.5", "2.4");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/packets/0/length/kind")
    );
    let mut synced = before_2_5();
    synced["sets"][5]["commands"][2]["length"] = json!({ "kind": "at_least", "bytes": 4 });
    let less = restated(&built(&synced).sets["sink_v1"], "2.5", "2.4");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/2/length")
    );
    // A catalog's list of lists needs 2.5, at its `each`.
    let less = restated(&untimed.catalog, "2.5", "2.4");
    assert_eq!(
        (less.code(), less.path()),
        (
            "feature_version",
            "/catalog/commands/sink.grid/arguments/0/list/each"
        )
    );
    let less = restated(&linked.sets["sink_v1"], "2.4", "2.3");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/2/entries/1/link")
    );
    let less = restated(&artifacts.families["sink"], "2.4", "2.3");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/family/link")
    );
    let less = restated(&plain.sets["sink_v1"], "2.1", "2.0");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/packets/1/entries/0/signed")
    );
    let less = restated(&required.sets["vendor_j_v1"], "2.2", "2.1");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/0/arguments")
    );
    // A command packet's optional field needs 2.7, at the key.
    let less = restated(&artifacts.sets["vendor_j_v1"], "2.7", "2.6");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/0/entries/2/optional")
    );
    // And a set that states more than it needs isn't in normal form.
    let more = restated(&required.sets["vendor_j_v1"], "2.2", "2.7");
    assert_eq!(more.code(), "not_normal_form");
    let less = restated(&artifacts.sets["vendor_x_v2"], "2.3", "2.2");
    assert_eq!(
        (less.code(), less.path()),
        (
            "feature_version",
            "/set/commands/1/arguments/delay_s/required"
        )
    );
    let less = restated(&artifacts.sets["legacy_v1"], "2.3", "2.2");
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/0/arguments/mode/states")
    );
    let more = restated(&artifacts.sets["legacy_v2"], "2.0", "2.1");
    assert_eq!(
        (more.code(), more.path()),
        ("not_normal_form", "/mdl_version")
    );
    assert!(
        more.detail().starts_with(
            "this artifact states MDL IR 2.1 and needs only 2.0; an artifact states the lowest \
             version that reads it"
        ),
        "{}",
        more.detail()
    );

    // The catalog comes first, then a family that needs more than the
    // bundle states, before any set.
    let mut older = fixture();
    older["mdl_version"] = json!("2.5");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/catalog/params/sink.mark_time/type")
    );
    let mut older = before_2_6();
    older["mdl_version"] = json!("2.3");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        (
            "feature_version",
            "/catalog/commands/sink.grid/arguments/0/list/each"
        )
    );
    let mut older = before_2_5();
    older["mdl_version"] = json!("2.3");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/families/3/link")
    );
    // The first set that needs more than the bundle states, at its newest
    // feature.
    let mut older = unlinked();
    older["mdl_version"] = json!("2.2");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        (
            "feature_version",
            "/sets/0/commands/1/arguments/delay_s/required"
        )
    );
    let mut remove_arguments = |set: usize, command: usize| {
        older["sets"][set]["commands"][command]
            .as_object_mut()
            .unwrap()
            .remove("arguments");
    };
    remove_arguments(0, 1);
    remove_arguments(2, 0);
    older["mdl_version"] = json!("2.1");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/sets/1/commands/0/entries/2/optional")
    );
    older["sets"][1]["commands"][0]["entries"][2]
        .as_object_mut()
        .unwrap()
        .remove("optional");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/sets/1/commands/0/arguments")
    );
    older["sets"][1]["commands"][0]
        .as_object_mut()
        .unwrap()
        .remove("arguments");
    older["mdl_version"] = json!("2.0");
    let refused = read_bundle(older.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/sets/5/packets/1/entries/0/signed")
    );
}

/// A family that declares link values states 2.4, and its sets that hold
/// them too. Other families and their sets keep their versions and
/// digests; the family's own sets pin its digest, so theirs change with
/// it, as for any change to a family.
#[test]
fn link_values_need_2_4_in_the_family_and_the_set() {
    let mut value = fixture();
    value["families"][2]["link"] = json!(["seq"]);
    value["sets"][2]["commands"][0]["entries"]
        .as_array_mut()
        .unwrap()
        .insert(
            2,
            json!({ "kind": "field", "name": "seq", "type": "uint", "size_bits": 16,
                    "link": "seq" }),
        );
    let artifacts = built(&value);
    let version = |written: &Written| {
        let value: Value = serde_json::from_str(&written.canonical).unwrap();
        value["mdl_version"].as_str().unwrap().to_string()
    };
    assert_eq!(version(&artifacts.families["legacy"]), "2.4");
    assert_eq!(version(&artifacts.sets["legacy_v1"]), "2.4");
    let before = built(&fixture());
    assert_eq!(
        artifacts.families["sink"].digest,
        before.families["sink"].digest
    );
    assert_eq!(
        artifacts.sets["sink_v1"].digest,
        before.sets["sink_v1"].digest
    );
    assert_eq!(version(&artifacts.sets["legacy_v2"]), "2.0");

    let restated = |written: &Written| {
        let text = written
            .canonical
            .replace("\"mdl_version\":\"2.4\"", "\"mdl_version\":\"2.3\"");
        read_artifact(text.as_bytes()).unwrap_err()
    };
    let less = restated(&artifacts.families["legacy"]);
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/family/link")
    );
    let less = restated(&artifacts.sets["legacy_v1"]);
    assert_eq!(
        (less.code(), less.path()),
        ("feature_version", "/set/commands/0/entries/2/link")
    );
    // A bundle stating less is refused at its first family that needs
    // more, before its sets. (Without the catalog's list of lists, which
    // needs 2.5 and comes first, nor its time params and time command, or
    // its families with a bytes alias, which need 2.6.)
    without_2_6_before_sets(&mut value);
    value["catalog"]["commands"]["sink.grid"]["arguments"][0]["list"]
        .as_object_mut()
        .unwrap()
        .remove("each");
    value["mdl_version"] = json!("2.3");
    let refused = read_bundle(value.to_string().as_bytes()).unwrap_err();
    assert_eq!(
        (refused.code(), refused.path()),
        ("feature_version", "/families/2/link")
    );
}

// ---- Catalog compatibility ----

fn catalog(params: Value) -> Catalog {
    serde_json::from_value(json!({ "params": params })).unwrap()
}

fn incompatibilities(old: Value, new: Value) -> Vec<(Code, String)> {
    match check_compatible(&catalog(old), &catalog(new)) {
        Ok(()) => Vec::new(),
        Err(diagnostics) => diagnostics
            .iter()
            .map(|d| (d.code, d.path.clone()))
            .collect(),
    }
}

#[test]
fn compatible_changes_are_accepted() {
    let old = json!({ "eps.mode": { "type": "enum", "states": ["SAFE", "NOMINAL"] },
                      "eps.v": { "type": "f64", "unit": "V", "limits": { "red_high": 9.0 } } });
    let new = json!({
        "eps.mode": { "type": "enum", "states": ["SAFE", "NOMINAL", "SCIENCE"],
                      "description": "Power mode" },
        "eps.v": { "type": "f64", "unit": "V", "limits": { "red_high": 8.5 },
                   "deprecated": "use eps.bus_voltage" },
        "eps.bus_voltage": { "type": "f64", "unit": "V" }
    });
    assert_eq!(incompatibilities(old, new), vec![]);
}

#[test]
fn breaking_changes_are_refused() {
    let old = json!({
        "a.gone": { "type": "f64" },
        "a.mode": { "type": "enum", "states": ["SAFE", "NOMINAL"] },
        "a.pos": { "type": "vec3", "unit": "m", "frame": "ECEF" },
        "a.v": { "type": "f64", "unit": "V" }
    });
    let new = json!({
        "a.mode": { "type": "enum", "states": ["NOMINAL", "SAFE"] },
        "a.pos": { "type": "vec3", "unit": "km", "frame": "ECI_J2000" },
        "a.v": { "type": "i64", "unit": "V" }
    });
    assert_eq!(
        incompatibilities(old, new),
        vec![
            (Code::RemovedParam, "/catalog/params/a.gone".to_string()),
            (
                Code::ChangedParam,
                "/catalog/params/a.mode/states".to_string()
            ),
            (
                Code::ChangedParam,
                "/catalog/params/a.pos/frame".to_string()
            ),
            (Code::ChangedParam, "/catalog/params/a.pos/unit".to_string()),
            (Code::ChangedParam, "/catalog/params/a.v/type".to_string()),
        ]
    );
}

#[test]
fn packet_order_doesnt_change_a_set_identity() {
    let packet = |name: &str, apid: i64| {
        json!({ "name": name, "identify": { "apid": apid }, "entries": [
            { "kind": "field", "name": "x", "type": "uint", "size_bits": 8 }] })
    };
    let with_packets = |packets: Value| {
        let mut value = fixture();
        value["sets"][0]["packets"] = packets;
        value["sets"][0].as_object_mut().unwrap().remove("time");
        built(&value).sets["vendor_x_v2"].digest.clone()
    };
    assert_eq!(
        with_packets(json!([packet("A", 1), packet("B", 2)])),
        with_packets(json!([packet("B", 2), packet("A", 1)]))
    );
}

#[test]
fn set_artifacts_list_packets_in_name_order() {
    let artifacts = built(&fixture());
    let mut value: Value = serde_json::from_str(&artifacts.sets["vendor_x_v2"].canonical).unwrap();
    let packet = value["set"]["packets"][0].clone();
    let mut later = packet.clone();
    later["name"] = json!("AA");
    value["set"]["packets"] = json!([packet, later]);
    let bytes = serde_json::to_vec(&value).unwrap();
    let error = read_artifact(&bytes).unwrap_err().to_string();
    assert!(
        error.starts_with("/set/packets/1: packets are listed in name order"),
        "{error}"
    );
}

#[test]
fn a_compatible_catalog_change_keeps_set_identities() {
    let first = built(&fixture());
    let mut added = fixture();
    added["catalog"]["params"]["zzz.unrelated"] = json!({ "type": "f64" });
    let bundle: Bundle = read_bundle(&serde_json::to_vec(&added).unwrap())
        .unwrap()
        .value;
    let next = rebuild(&validate(bundle).unwrap(), &first).unwrap();
    assert_ne!(next.catalog.digest, first.catalog.digest);
    for (name, written) in &next.sets {
        assert_eq!(written.digest, first.sets[name].digest, "{name}");
    }

    // A changed set gets a new artifact, pinned to the new catalog.
    let mut changed = added.clone();
    changed["sets"][1]["packets"][0]["entries"][0]["conversion"]["scale"] = json!(0.01);
    let bundle: Bundle = read_bundle(&serde_json::to_vec(&changed).unwrap())
        .unwrap()
        .value;
    let after = rebuild(&validate(bundle).unwrap(), &first).unwrap();
    assert_ne!(
        after.sets["vendor_j_v1"].digest,
        first.sets["vendor_j_v1"].digest
    );
    let Artifact::Set { catalog, .. } = &after.sets["vendor_j_v1"].artifact else {
        panic!("expected a set");
    };
    assert_eq!(catalog, &after.catalog.digest);
    assert_eq!(
        after.sets["vendor_x_v2"].digest,
        first.sets["vendor_x_v2"].digest
    );

    // An incompatible catalog is refused.
    let mut broken = fixture();
    broken["catalog"]["params"]["eps.bus_voltage"]["unit"] = json!("mV");
    broken["sets"][0]["packets"][0]["entries"][0]["unit"] = json!("mV");
    broken["sets"][1]["packets"][0]["entries"][0]["unit"] = json!("mV");
    let bundle: Bundle = read_bundle(&serde_json::to_vec(&broken).unwrap())
        .unwrap()
        .value;
    assert!(matches!(
        rebuild(&validate(bundle).unwrap(), &first),
        Err(BuildError::IncompatibleCatalog(_))
    ));
}

#[test]
fn consumers_assemble_only_matching_valid_artifacts() {
    let artifacts = built(&fixture());
    let set = load(&artifacts.sets["vendor_x_v2"]);
    let family = load(&artifacts.families["vendor_x"]);
    let catalog = load(&artifacts.catalog);
    let validated = assemble(&set, &family, &catalog).unwrap();
    assert_eq!(validated.bundle().sets[0].name, "vendor_x_v2");

    let other_family = load(&artifacts.families["vendor_j"]);
    assert!(matches!(
        assemble(&set, &other_family, &catalog),
        Err(AssembleError::DigestMismatch { what: "family", .. })
    ));
    assert!(matches!(
        assemble(&catalog, &family, &catalog),
        Err(AssembleError::WrongKind { expected: "set" })
    ));
}

fn rebuilt(value: &Value, previous: &Artifacts) -> Result<Artifacts, BuildError> {
    let bundle: Bundle = read_bundle(&serde_json::to_vec(value).unwrap())
        .unwrap()
        .value;
    rebuild(&validate(bundle).unwrap(), previous)
}

fn load(written: &Written) -> Loaded<Artifact> {
    read_artifact(written.canonical.as_bytes()).unwrap()
}

/// `artifacts` written to storage and read back, with the older catalogs
/// its sets pin.
fn stored(artifacts: &Artifacts, older: &[&Written]) -> Result<Artifacts, AssembleError> {
    let others = artifacts
        .families
        .values()
        .chain(artifacts.sets.values())
        .chain(older.iter().copied())
        .map(load);
    Artifacts::from_loaded(load(&artifacts.catalog), others)
}

fn pinned_catalog(written: &Written) -> &Digest {
    let Artifact::Set { catalog, .. } = &written.artifact else {
        panic!("expected a set");
    };
    catalog
}

#[test]
fn kept_sets_survive_chained_rebuilds_through_storage() {
    let first = built(&fixture());
    let mut second_value = fixture();
    second_value["catalog"]["params"]["zzz.second"] = json!({ "type": "f64" });
    let second = rebuilt(&second_value, &first).unwrap();

    // Kept sets still pin the first catalog, so storage must have it.
    assert!(matches!(
        stored(&second, &[]),
        Err(AssembleError::Missing {
            what: "catalog",
            ..
        })
    ));
    let second_loaded = stored(&second, &[&first.catalog]).unwrap();
    assert_eq!(second_loaded, second);

    let mut third_value = second_value.clone();
    third_value["catalog"]["params"]["zzz.third"] = json!({ "type": "f64" });
    third_value["sets"][1]["packets"][0]["entries"][0]["conversion"]["scale"] = json!(0.01);
    let third = rebuilt(&third_value, &second_loaded).unwrap();
    let kept = &third.sets["vendor_x_v2"];
    assert_eq!(kept.digest, first.sets["vendor_x_v2"].digest);
    assert_eq!(pinned_catalog(kept), &first.catalog.digest);
    let changed = &third.sets["vendor_j_v1"];
    assert_ne!(changed.digest, first.sets["vendor_j_v1"].digest);
    assert_eq!(pinned_catalog(changed), &third.catalog.digest);
    assert_eq!(stored(&third, &[&first.catalog]).unwrap(), third);
}

#[test]
fn stored_artifacts_must_come_from_one_history() {
    let first = built(&fixture());
    let sets = || first.sets.values().map(load);
    let families = || first.families.values().map(load);

    assert!(matches!(
        Artifacts::from_loaded(load(&first.sets["vendor_x_v2"]), families()),
        Err(AssembleError::WrongKind {
            expected: "catalog"
        })
    ));
    assert!(matches!(
        Artifacts::from_loaded(load(&first.catalog), sets()),
        Err(AssembleError::Missing { what: "family", .. })
    ));
    assert!(matches!(
        Artifacts::from_loaded(load(&first.catalog), families().chain(sets()).chain(sets())),
        Err(AssembleError::Duplicate { what: "set", .. })
    ));

    // The same family name with other content is another family.
    let mut other_family = fixture();
    other_family["families"][0]["metadata"] = json!(["apid", "fmt", "zone"]);
    let other = built(&other_family);
    assert!(matches!(
        Artifacts::from_loaded(
            load(&first.catalog),
            other.families.values().map(load).chain(sets())
        ),
        Err(AssembleError::DigestMismatch { what: "family", .. })
    ));

    // Sets pinning a catalog the current one can't replace.
    let mut with_old_param = fixture();
    with_old_param["catalog"]["params"]["zzz.old"] = json!({ "type": "f64" });
    let before = built(&with_old_param);
    let others = before
        .families
        .values()
        .chain(before.sets.values())
        .chain([&before.catalog])
        .map(load);
    match Artifacts::from_loaded(load(&first.catalog), others) {
        Err(AssembleError::IncompatibleCatalog { problems, .. }) => {
            assert_eq!(
                problems.iter().next().map(|d| d.code),
                Some(Code::RemovedParam)
            );
        }
        other => panic!("expected an incompatible catalog, got {other:?}"),
    }
}

/// A set an earlier release wrote with a spelling builds now refuse (a
/// packet's limits restating the argument's own unit,
/// `spec/compatibility.md` §7) still assembles, as a consumer loads it.
#[test]
fn assemble_reads_a_spelling_builds_now_refuse() {
    let artifacts = built(&fixture());
    let mut value: Value = serde_json::from_str(&artifacts.sets["vendor_j_v1"].canonical).unwrap();
    value["set"]["commands"][0]["arguments"]["delay_s"] =
        json!({ "unit": "s", "range": { "max": 600 }, "default": 0 });
    let set = read_artifact(&serde_json::to_vec(&value).unwrap()).unwrap();
    let validated = assemble(
        &set,
        &load(&artifacts.families["vendor_j"]),
        &load(&artifacts.catalog),
    )
    .unwrap();
    assert_eq!(validated.bundle().sets[0].name, "vendor_j_v1");
}

#[test]
fn assemble_validates_artifacts_whose_pins_match() {
    let artifacts = built(&fixture());
    let mut value: Value = serde_json::from_str(&artifacts.sets["vendor_x_v2"].canonical).unwrap();
    // flags moved onto bus_counts; the pins still match.
    value["set"]["packets"][0]["entries"][3]["offset_bits"] = json!(64);
    let set = read_artifact(&serde_json::to_vec(&value).unwrap()).unwrap();
    match assemble(
        &set,
        &load(&artifacts.families["vendor_x"]),
        &load(&artifacts.catalog),
    ) {
        Err(AssembleError::Invalid(problems)) => {
            assert!(
                problems.iter().any(|d| d.code == Code::Overlap),
                "{problems}"
            );
        }
        other => panic!("expected invalid artifacts, got {other:?}"),
    }
}

fn command_incompatibilities(old: Value, new: Value) -> Vec<(Code, String)> {
    let catalog = |commands: Value| -> Catalog {
        serde_json::from_value(json!({ "commands": commands })).unwrap()
    };
    match check_compatible(&catalog(old), &catalog(new)) {
        Ok(()) => Vec::new(),
        Err(diagnostics) => diagnostics
            .iter()
            .map(|d| (d.code, d.path.clone()))
            .collect(),
    }
}

#[test]
fn commands_evolve_like_params() {
    let old = json!({ "eps.go": { "arguments": [
        { "name": "mode", "type": "enum", "states": ["A"] },
        { "name": "n", "type": "u64", "default": 1, "range": { "max": 9 } } ] } });
    // Appended states, a new argument with a default, a description and a
    // new command keep callers written for the older catalog valid.
    let compatible = json!({
        "eps.go": { "description": "Go", "arguments": [
            { "name": "mode", "type": "enum", "states": ["A", "B"] },
            { "name": "n", "type": "u64", "default": 1, "range": { "max": 99 } },
            { "name": "fast", "type": "bool", "default": false } ] },
        "eps.stop": {} });
    assert_eq!(command_incompatibilities(old.clone(), compatible), vec![]);

    let go = "/catalog/commands/eps.go";
    let path = |rest: &str| format!("{go}{rest}");
    let breaking = |change: &dyn Fn(&mut Value)| {
        let mut new = old.clone();
        change(&mut new);
        command_incompatibilities(old.clone(), new)
    };
    assert_eq!(
        breaking(&|new| *new = json!({})),
        vec![(Code::RemovedCommand, go.to_string())]
    );
    assert_eq!(
        breaking(&|new| new["eps.go"]["arguments"][1]["type"] = json!("i64")),
        vec![(Code::ChangedCommand, path("/arguments/1/type"))]
    );
    assert_eq!(
        breaking(&|new| new["eps.go"]["arguments"][1]["default"] = json!(2)),
        vec![(Code::ChangedCommand, path("/arguments/1/default"))]
    );
    // A narrower range refuses values callers could send.
    assert_eq!(
        breaking(&|new| new["eps.go"]["arguments"][1]["range"]["max"] = json!(5)),
        vec![(Code::ChangedCommand, path("/arguments/1/range"))]
    );
    assert_eq!(
        breaking(&|new| new["eps.go"]["arguments"][1]["range"]["min"] = json!(1)),
        vec![(Code::ChangedCommand, path("/arguments/1/range"))]
    );
    // Ends compare exactly: 2^60 - 1 and 2^60 - 2 are one double, but
    // lowering the end by one still refuses a value.
    let wide = |max: &str| {
        let mut catalog = old.clone();
        catalog["eps.go"]["arguments"][1]["range"]["max"] = json!(max);
        catalog
    };
    assert_eq!(
        command_incompatibilities(wide("1152921504606846975"), wide("1152921504606846974")),
        vec![(Code::ChangedCommand, path("/arguments/1/range"))]
    );
    assert_eq!(
        command_incompatibilities(wide("1152921504606846974"), wide("1152921504606846975")),
        vec![]
    );
    assert_eq!(
        breaking(&|new| new["eps.go"]["arguments"][0]["states"] = json!(["B", "A"])),
        vec![(Code::ChangedCommand, path("/arguments/0/states"))]
    );
    assert_eq!(
        breaking(&|new| {
            new["eps.go"]["arguments"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "name": "m", "type": "bool" }));
        }),
        vec![(Code::ChangedCommand, path("/arguments/2"))]
    );
    assert_eq!(
        breaking(&|new| {
            new["eps.go"]["arguments"].as_array_mut().unwrap().remove(0);
        }),
        vec![(Code::ChangedCommand, path("/arguments"))]
    );
}

#[test]
fn set_artifacts_list_commands_in_name_order() {
    let artifacts = built(&fixture());
    let value: Value = serde_json::from_str(&artifacts.sets["vendor_x_v2"].canonical).unwrap();
    let names: Vec<&str> = value["set"]["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|command| command["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["LOAD_TABLE", "SET_MODE"]);

    // Any other order is a second spelling, so it's refused.
    let mut reordered = value.clone();
    reordered["set"]["commands"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let error = read_artifact(&serde_json::to_vec(&reordered).unwrap())
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("/set/commands/1: commands are listed in name order"),
        "{error}"
    );
    // A bundle in another order builds the same set artifact.
    let mut shuffled = fixture();
    shuffled["sets"][0]["commands"]
        .as_array_mut()
        .unwrap()
        .reverse();
    assert_eq!(
        built(&shuffled).sets["vendor_x_v2"].digest,
        artifacts.sets["vendor_x_v2"].digest
    );
}
