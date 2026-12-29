use mdl::ir::{Argument, Constant, IdentifySet, IdentifyValue, IrVersion, RangeEnds, Scalar};
use mdl::source::{Location, Sources};
use mdl::validate::validate;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;

const CATALOG: &str = r#"mdl_version = "2.0"

[catalog.params."eps.bus_voltage"]
type = "f64"
unit = "V"
"#;

const FAMILY: &str = r#"mdl_version = "2.0"

[[families]]
name = "vendor_x"
encoding = "binary"
byte_order = "big"
alias = { kind = "bits", offset_bits = 0, size_bits = 16 }
"#;

fn set(name: &str, unit: &str) -> String {
    format!(
        r#"mdl_version = "2.0"

[[sets]]
name = "{name}"
family = "vendor_x"

[[sets.packets]]
name = "HK"
length = {{ kind = "exact", bytes = 4 }}

[[sets.packets.entries]]
kind = "field"
name = "bus"
type = "uint"
offset_bits = 16
size_bits = 16
conversion = {{ kind = "linear", scale = 0.001, offset = 0 }}
unit = "{unit}"
canonical = "eps.bus_voltage"
"#
    )
}

fn sources(files: &[(&str, &str)]) -> Sources {
    let mut sources = Sources::new();
    for (name, text) in files {
        sources.add(*name, *text);
    }
    sources
}

type Place = Option<(String, Location)>;

fn place(sources: &Sources, span: Option<Span>) -> Place {
    let span = span?;
    Some((
        sources.name(span.source)?.to_string(),
        sources.location(span)?,
    ))
}

/// The errors reading `files` gives, each with its file and position.
fn errors(files: &[(&str, &str)]) -> Vec<(SourceDiagnostic, Place)> {
    errors_and_firsts(files)
        .into_iter()
        .map(|(error, at, _)| (error, at))
        .collect()
}

/// The same, with where each duplicate's first definition is.
fn errors_and_firsts(files: &[(&str, &str)]) -> Vec<(SourceDiagnostic, Place, Place)> {
    let sources = sources(files);
    read(sources.iter())
        .unwrap_err()
        .into_iter()
        .map(|error| {
            let at = place(&sources, error.span);
            let first = place(&sources, error.first);
            (error, at, first)
        })
        .collect()
}

fn location(text: &str, needle: &str) -> Location {
    let mut sources = Sources::new();
    let id = sources.add("t", text);
    sources
        .get(id)
        .unwrap()
        .location(text.find(needle).unwrap())
}

#[test]
fn files_merge_into_one_bundle_that_validates() {
    let a = set("vendor_x_v1", "V");
    let b = set("vendor_x_v2", "mV");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("a.toml", &a),
        ("b.toml", &b),
    ]);
    let parsed = read(sources.iter()).unwrap();
    let names: Vec<_> = parsed.bundle.sets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["vendor_x_v1", "vendor_x_v2"]);
    // The second file's set is /sets/1, and its spans are in that file.
    let unit = parsed.map.get("/sets/1/packets/0/entries/0/unit").unwrap();
    assert_eq!(sources.name(unit.source), Some("b.toml"));
    assert_eq!(&b[unit.start..unit.end], "\"mV\"");
    // A list built from two files has no span; from one file, it has.
    assert_eq!(parsed.map.get("/sets"), None);
    assert!(parsed.map.get("/families").is_some());
    assert!(parsed.map.get("/catalog/params").is_some());
    assert!(validate(parsed.bundle).is_ok());
}

#[test]
fn validation_diagnostics_point_into_the_file_that_says_it() {
    let bad = set("vendor_x_v1", "A");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &bad),
    ]);
    let parsed = read(sources.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let mismatch = parsed
        .map
        .locate_all(&diagnostics)
        .into_iter()
        .find(|d| d.code == "unit_mismatch")
        .unwrap();
    let span = mismatch.span.unwrap();
    assert_eq!(sources.name(span.source), Some("set.toml"));
    assert_eq!(sources.location(span), Some(location(&bad, "\"A\"")));
}

#[test]
fn a_default_a_command_packet_cant_write_is_reported_where_the_packet_takes_it() {
    let text = r#"mdl_version = "2.0"

[catalog.commands."sink.label"]
arguments = [{ name = "label", type = "str", default = "OFF" }]

[[families]]
name = "sink"
encoding = "binary"
byte_order = "big"
alias = { kind = "fixed", value = "S1" }

[[sets]]
name = "sink_v1"
family = "sink"

[[sets.commands]]
name = "LABEL"
canonical = "sink.label"

[[sets.commands.entries]]
kind = "field"
name = "label"
type = "string"
length = { kind = "fixed", bytes = 2 }
argument = "label"
"#;
    let sources = sources(&[("sink.toml", text)]);
    let parsed = read(sources.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let located = parsed.map.locate_all(&diagnostics);
    let codes: Vec<&str> = located.iter().map(|d| d.code).collect();
    assert_eq!(codes, ["default_value"]);
    let span = located[0].span.unwrap();
    assert_eq!(&text[span.start..span.end], "\"label\"");
    let taken = text.find("argument = \"label\"").unwrap() + "argument = ".len();
    assert_eq!(span.start, taken);
}

#[test]
fn a_param_in_two_files_is_a_conflict_naming_the_first() {
    let again =
        "mdl_version = \"2.0\"\n\n[catalog.params]\n\"eps.bus_voltage\" = { type = \"i64\" }\n";
    let found = errors_and_firsts(&[("catalog.toml", CATALOG), ("more.toml", again)]);
    assert_eq!(found.len(), 1);
    let (error, at, first) = &found[0];
    assert_eq!(error.code, "toml.conflict");
    assert_eq!(error.path, "/catalog/params/eps.bus_voltage");
    assert_eq!(
        error.message,
        "catalog.params.\"eps.bus_voltage\" is defined in two files"
    );
    assert_eq!(
        at,
        &Some(("more.toml".to_string(), location(again, "{ type")))
    );
    assert_eq!(
        first,
        &Some((
            "catalog.toml".to_string(),
            location(CATALOG, "[catalog.params")
        ))
    );
}

#[test]
fn one_family_in_two_files_names_the_first_file_and_line() {
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("a.toml", FAMILY),
        ("b.toml", FAMILY),
    ]);
    let parsed = read(sources.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let duplicate = parsed
        .map
        .locate_all(&diagnostics)
        .into_iter()
        .find(|d| d.code == "duplicate_name")
        .unwrap();
    assert_eq!(duplicate.message, "family vendor_x is defined twice");
    let header = location(FAMILY, "[[families]]");
    assert_eq!(
        place(&sources, duplicate.span),
        Some(("b.toml".to_string(), header))
    );
    assert_eq!(
        place(&sources, duplicate.first),
        Some(("a.toml".to_string(), header))
    );
    let rendered = duplicate.display(&sources).to_string();
    assert!(
        rendered.ends_with(&format!(
            "= the first is at a.toml:{}:{}\n",
            header.line, header.column
        )),
        "{rendered}"
    );
}

#[test]
fn a_list_and_a_whole_value_at_one_key_conflict() {
    let whole = "mdl_version = \"2.0\"\nfamilies = \"none\"\n";
    let found = errors(&[("family.toml", FAMILY), ("other.toml", whole)]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.code, "toml.conflict");
    assert!(
        found[0]
            .0
            .message
            .starts_with("families is defined in two files")
    );
    // And the other way around.
    let found = errors(&[("other.toml", whole), ("family.toml", FAMILY)]);
    assert_eq!(found[0].0.code, "toml.conflict");
    assert_eq!(found[0].1.as_ref().unwrap().0, "family.toml");
}

#[test]
fn every_file_states_a_version_of_one_major() {
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("bare.toml", "[catalog.params]\n"),
    ]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.code, "toml.version");
    assert_eq!(
        found[0].1,
        Some(("bare.toml".to_string(), Location { line: 1, column: 1 }))
    );

    let three = "mdl_version = \"3.0\"\n";
    let found = errors(&[("catalog.toml", CATALOG), ("three.toml", three)]);
    assert_eq!(found[0].0.code, "toml.version");
    assert!(
        found[0].0.message.contains("an earlier one is 2.0"),
        "{}",
        found[0].0.message
    );
    let found = errors_and_firsts(&[("catalog.toml", CATALOG), ("three.toml", three)]);
    assert_eq!(
        found[0].2,
        Some(("catalog.toml".to_string(), location(CATALOG, "\"2.0\"")))
    );

    for bad in ["mdl_version = 2\n", "mdl_version = \"2\"\n"] {
        let found = errors(&[("v.toml", bad)]);
        assert_eq!(found[0].0.code, "toml.version", "{bad}");
    }
}

#[test]
fn the_bundle_has_the_highest_version_and_the_reader_checks_it() {
    let next = IrVersion::new(IrVersion::CURRENT.major, IrVersion::CURRENT.minor + 1);
    let newer = format!("mdl_version = \"{next}\"\n");
    let found = errors(&[("catalog.toml", CATALOG), ("newer.toml", &newer)]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.code, "unsupported_version");
    assert_eq!(
        found[0].1,
        Some((
            "newer.toml".to_string(),
            location(&newer, &format!("\"{next}\""))
        ))
    );
}

/// A feature newer than the bundle's version is an error at the key that
/// uses it; stating the version it needs reads.
#[test]
fn a_feature_needs_the_version_that_has_it() {
    let signed = set("vendor_x_v1", "V").replace(
        "type = \"uint\"\n",
        "type = \"int\"\nsigned = \"sign_magnitude\"\n",
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &signed),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "signed needs MDL IR 2.1, and this document states 2.0; state mdl_version \"2.1\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "set.toml".to_string(),
            location(&signed, "\"sign_magnitude\"")
        ))
    );
    // Each file covers the features it holds: another file stating 2.1
    // doesn't let this one use 2.1's.
    let newer_catalog = CATALOG.replace("mdl_version = \"2.0\"", "mdl_version = \"2.1\"");
    let found = errors(&[
        ("catalog.toml", &newer_catalog),
        ("family.toml", FAMILY),
        ("set.toml", &signed),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "signed needs MDL IR 2.1, and this file states 2.0; state mdl_version \"2.1\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "set.toml".to_string(),
            location(&signed, "\"sign_magnitude\"")
        ))
    );
    let stated = signed.replace("mdl_version = \"2.0\"", "mdl_version = \"2.1\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.1");
}

/// A set of identify values (IR 2.6) is a TOML table tagged with its
/// kind, and needs the version that has it where its kind is given.
#[test]
fn an_identify_set_needs_2_6() {
    let ranged = set("vendor_x_v1", "V").replace(
        "length = { kind = \"exact\", bytes = 4 }\n",
        "length = { kind = \"exact\", bytes = 4 }\n\
         identify = { bus = { kind = \"range\", min = 1, max = 9 } }\n",
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &ranged),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "range needs MDL IR 2.6, and this document states 2.0; state mdl_version \"2.6\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some(("set.toml".to_string(), location(&ranged, "\"range\"")))
    );
    let stated = ranged.replace("mdl_version = \"2.0\"", "mdl_version = \"2.6\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(
        parsed.bundle.sets[0].packets[0].identify["bus"],
        IdentifySet::range(Some(1.into()), Some(9.into())).into()
    );
}

/// A JSON family whose one packet is identified by what `/type` holds.
fn json_set(version: &str, key: &str) -> String {
    format!(
        r#"mdl_version = "{version}"

[catalog]

[[families]]
name = "web"
encoding = "json"
alias = {{ kind = "fixed", value = "web-1" }}

[[sets]]
name = "web_v1"
family = "web"

[[sets.packets]]
name = "P"
identify = {{ "/type" = {key} }}
"#
    )
}

/// At a JSON Pointer key a string is text, so an integer past ±(2^53 − 1)
/// is the integer typed as one (IR 2.7): written as a TOML integer, or as
/// the IR's own table. Anywhere else a wide TOML integer stays the
/// decimal string.
#[test]
fn a_wide_integer_at_a_pointer_key_is_typed_and_needs_2_7() {
    let key = |text: &str| {
        let text = json_set("2.7", text);
        let parsed = read(sources(&[("web.toml", &text)]).iter()).unwrap();
        let value = parsed.bundle.sets[0].packets[0].identify["/type"].clone();
        validate(parsed.bundle).unwrap();
        value
    };
    let wide = |n: i128| IdentifyValue::from(Constant::integer(n));
    assert_eq!(key("9007199254740993"), wide(9_007_199_254_740_993));
    assert_eq!(key("-9007199254740992"), wide(-9_007_199_254_740_992));
    assert_eq!(key("0x7fff_ffff_ffff_ffff"), wide(i128::from(i64::MAX)));
    assert_eq!(
        key("{ integer = \"18446744073709551615\" }"),
        wide(i128::from(u64::MAX))
    );
    // Up to 2^53 - 1 it's the number, and quoted it's the text.
    assert_eq!(key("9007199254740991"), 9_007_199_254_740_991_i64.into());
    assert_eq!(
        key("\"9007199254740993\""),
        Scalar::Str("9007199254740993".to_string()).into()
    );
    assert_eq!(
        key("{ kind = \"ne\", value = 9007199254740993 }"),
        IdentifySet::ne(Constant::integer(9_007_199_254_740_993)).into()
    );
    assert_eq!(
        key("{ kind = \"in\", values = [7, 9007199254740993, \"x\"] }"),
        IdentifySet::is_in(vec![
            7.into(),
            Constant::integer(9_007_199_254_740_993),
            "x".into()
        ])
        .into()
    );
    // A range's bounds are integers however wide, never typed.
    assert_eq!(
        key("{ kind = \"range\", min = 9007199254740993 }"),
        IdentifySet::range(Some("9007199254740993".into()), None).into()
    );

    // A file that states less than 2.7 can't hold one, where it's written.
    let older = json_set("2.6", "9007199254740993");
    let found = errors(&[("web.toml", &older)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "integer past 2^53 at a pointer needs MDL IR 2.7, and this document states 2.6; state \
         mdl_version \"2.7\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some(("web.toml".to_string(), location(&older, "9007199254740993")))
    );
    let listed = json_set("2.6", "{ kind = \"in\", values = [7, 9007199254740993] }");
    let found = errors(&[("web.toml", &listed)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].1,
        Some((
            "web.toml".to_string(),
            location(&listed, "9007199254740993")
        ))
    );
    // Each file covers what it holds, whatever another states.
    let newer = "mdl_version = \"2.7\"\n";
    let found = errors(&[("newer.toml", newer), ("web.toml", &older)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "integer past 2^53 at a pointer needs MDL IR 2.7, and this file states 2.6; state \
         mdl_version \"2.7\" to use it"
    );

    // No TOML integer holds 2^63 to 2^64 - 1, which a pointer reads: the
    // error names the table, since a string there would be text.
    let unsigned = json_set("2.7", "0xffff_ffff_ffff_ffff");
    let found = errors(&[("web.toml", &unsigned)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "toml.number");
    assert_eq!(
        found[0].0.message,
        "0xffffffffffffffff is outside TOML's 64-bit integers; a string at a JSON Pointer key \
         is text, so write this integer as { integer = \"18446744073709551615\" }"
    );
    let past = json_set("2.7", "18446744073709551616");
    let found = errors(&[("web.toml", &past)]);
    assert_eq!(
        found[0].0.message,
        "18446744073709551616 is outside TOML's 64-bit integers; write a wider value as a \
         decimal string"
    );

    // What validation says of one is located at the integer.
    let narrow = json_set("2.7", "{ integer = \"7\" }");
    let sources = sources(&[("web.toml", &narrow)]);
    let parsed = read(sources.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let located = parsed.map.locate_all(&diagnostics);
    assert_eq!(located.len(), 1, "{located:#?}");
    assert_eq!(located[0].code, "integer_as_string");
    let span = located[0].span.unwrap();
    assert_eq!(sources.location(span), Some(location(&narrow, "\"7\"")));
}

/// A JSON family that reads each message's version with `locator`.
fn versioned_family(version: &str, locator: &str) -> String {
    format!(
        r#"mdl_version = "{version}"

[catalog]

[[families]]
name = "web"
encoding = "json"
alias = {{ kind = "fixed", value = "web-1" }}
metadata = ["fmt"]
version = {locator}
"#
    )
}

/// A set of that family, with this version.
fn versioned_set(stated: &str, version: &str) -> String {
    format!(
        r#"mdl_version = "{stated}"

[[sets]]
name = "web_v1"
family = "web"
version = {version}

[[sets.packets]]
name = "P"
"#
    )
}

const AT_A_POINTER: &str = "{ kind = \"path\", pointer = \"/v\" }";
const FROM_METADATA: &str = "{ kind = \"metadata\", name = \"fmt\" }";

/// A `path` version locator compares exactly, so a string is text there,
/// and a set's version written as an integer past ±(2^53 − 1) is the
/// integer typed as one (IR 2.7), whichever file its family is in. A
/// locator that compares by value keeps the decimal string.
#[test]
fn a_wide_integer_version_is_typed_where_a_pointer_reads_versions() {
    let version = |locator: &str, text: &str| {
        let family = versioned_family("2.7", locator);
        let set = versioned_set("2.7", text);
        let parsed = read(sources(&[("set.toml", &set), ("family.toml", &family)]).iter()).unwrap();
        let version = parsed.bundle.sets[0].version.clone().unwrap();
        validate(parsed.bundle).unwrap();
        version
    };
    let at_a_pointer = |text: &str| version(AT_A_POINTER, text);
    assert_eq!(
        at_a_pointer("9007199254740993"),
        Constant::integer(9_007_199_254_740_993)
    );
    assert_eq!(
        at_a_pointer("-9007199254740992"),
        Constant::integer(-9_007_199_254_740_992)
    );
    assert_eq!(
        at_a_pointer("0x7fff_ffff_ffff_ffff"),
        Constant::integer(i128::from(i64::MAX))
    );
    assert_eq!(
        at_a_pointer("{ integer = \"18446744073709551615\" }"),
        Constant::integer(i128::from(u64::MAX))
    );
    // Up to 2^53 - 1 it's the number, and quoted it's the text.
    assert_eq!(
        at_a_pointer("9007199254740991"),
        9_007_199_254_740_991_i64.into()
    );
    assert_eq!(
        at_a_pointer("\"9007199254740993\""),
        Scalar::Str("9007199254740993".to_string()).into()
    );
    // Metadata compares by value: the decimal string is the integer.
    assert_eq!(
        version(FROM_METADATA, "9007199254740993"),
        Scalar::Str("9007199254740993".to_string()).into()
    );

    // In one file with its family, and located at the integer.
    let together = format!(
        "{}{}",
        versioned_family("2.7", AT_A_POINTER),
        versioned_set("2.7", "{ integer = \"7\" }").replace("mdl_version = \"2.7\"\n", "")
    );
    let files = sources(&[("web.toml", &together)]);
    let parsed = read(files.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let located = parsed.map.locate_all(&diagnostics);
    assert_eq!(located.len(), 1, "{located:#?}");
    assert_eq!(located[0].code, "integer_as_string");
    assert_eq!(
        files.location(located[0].span.unwrap()),
        Some(location(&together, "\"7\""))
    );
}

/// A file with a typed version states 2.7 itself, whatever the family's
/// file states, and is refused where the integer is written.
#[test]
fn a_typed_version_needs_2_7_in_its_own_file() {
    let family = versioned_family("2.7", AT_A_POINTER);
    let older = versioned_set("2.6", "9007199254740993");
    let found = errors(&[("family.toml", &family), ("set.toml", &older)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "integer past 2^53 at a pointer needs MDL IR 2.7, and this file states 2.6; state \
         mdl_version \"2.7\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some(("set.toml".to_string(), location(&older, "9007199254740993")))
    );
    // The family's file may state less: the integer isn't in it.
    let older_family = versioned_family("2.0", AT_A_POINTER);
    let newer = versioned_set("2.7", "9007199254740993");
    let parsed =
        read(sources(&[("family.toml", &older_family), ("set.toml", &newer)]).iter()).unwrap();
    assert_eq!(
        parsed.bundle.sets[0].version,
        Some(Constant::integer(9_007_199_254_740_993))
    );
    // By value it's a string, which any version holds.
    let by_value = versioned_family("2.0", FROM_METADATA);
    let plain = versioned_set("2.0", "9007199254740993");
    let parsed = read(sources(&[("family.toml", &by_value), ("set.toml", &plain)]).iter()).unwrap();
    validate(parsed.bundle).unwrap();
}

/// A set whose family no TOML file defines (another frontend has it, or
/// nothing does) can't say which a wide integer means, so it is refused
/// where it's written, for the author to spell either meaning out.
#[test]
fn a_wide_integer_version_needs_its_family_among_the_toml_files() {
    let alone = versioned_set("2.7", "9007199254740993");
    let found = errors(&[("set.toml", &alone)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "toml.number");
    assert_eq!(
        found[0].0.message,
        "9007199254740993 as a set's version is the integer where its family's version locator \
         is a `path` and its decimal string where the locator compares by value, and no TOML \
         file here defines family web; write it as { integer = \"9007199254740993\" } or as \
         the string \"9007199254740993\""
    );
    assert_eq!(
        found[0].1,
        Some(("set.toml".to_string(), location(&alone, "9007199254740993")))
    );
    // Either spelling reads without the family: the reader that merges it
    // with the family's bundle holds it to the locator.
    for (written, version) in [
        (
            "{ integer = \"9007199254740993\" }",
            Constant::integer(9_007_199_254_740_993),
        ),
        (
            "\"9007199254740993\"",
            Scalar::Str("9007199254740993".to_string()).into(),
        ),
        ("7", 7.into()),
    ] {
        let set = versioned_set("2.7", written);
        let catalog = "mdl_version = \"2.7\"\n\n[catalog]\n";
        let parsed =
            read(sources(&[("catalog.toml", catalog), ("set.toml", &set)]).iter()).unwrap();
        assert_eq!(parsed.bundle.sets[0].version, Some(version), "{written}");
    }
}

/// No TOML integer holds 2^63 to 2^64 - 1, which a pointer reads: the
/// error names the table too, since whether a string would be text there
/// is the family's to say.
#[test]
fn a_version_past_tomls_integers_names_both_ways_to_write_it() {
    let family = versioned_family("2.7", AT_A_POINTER);
    let unsigned = versioned_set("2.7", "0xffff_ffff_ffff_ffff");
    let found = errors(&[("family.toml", &family), ("set.toml", &unsigned)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "toml.number");
    assert_eq!(
        found[0].0.message,
        "0xffffffffffffffff is outside TOML's 64-bit integers; write a wider value as a decimal \
         string, or where the family's version locator is a `path`, which reads a string as \
         text, as { integer = \"18446744073709551615\" }"
    );
    let past = versioned_set("2.7", "18446744073709551616");
    let found = errors(&[("family.toml", &family), ("set.toml", &past)]);
    assert_eq!(
        found[0].0.message,
        "18446744073709551616 is outside TOML's 64-bit integers; write a wider value as a \
         decimal string"
    );
}

/// Only an identify key that is a JSON Pointer types a wide integer: a
/// field or metadata key compares by value, so there the decimal string
/// is already the integer, in a file of any version.
#[test]
fn a_wide_integer_at_any_other_key_stays_a_string() {
    let keyed = set("vendor_x_v1", "V").replace(
        "length = { kind = \"exact\", bytes = 4 }\n",
        "length = { kind = \"exact\", bytes = 12 }\n\
         identify = { wide = 9007199254740993 }\n\n\
         [[sets.packets.entries]]\n\
         kind = \"field\"\n\
         name = \"wide\"\n\
         type = \"uint\"\n\
         offset_bits = 32\n\
         size_bits = 64\n",
    );
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &keyed),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(
        parsed.bundle.sets[0].packets[0].identify["wide"],
        Scalar::Str("9007199254740993".to_string()).into()
    );
    validate(parsed.bundle).unwrap();
}

/// A bytes field's identify value (2.6) is its lowercase hex, written the
/// same in TOML as in the IR, and needs the version that has it.
#[test]
fn a_bytes_key_is_hex_and_needs_2_6() {
    let keyed = set("vendor_x_v1", "V").replace(
        "length = { kind = \"exact\", bytes = 4 }\n",
        "length = { kind = \"exact\", bytes = 4 }\n\
         identify = { tag = \"c0ff\" }\n\n\
         [[sets.packets.entries]]\n\
         kind = \"field\"\n\
         name = \"tag\"\n\
         type = \"bytes\"\n\
         offset_bits = 0\n\
         length = { kind = \"fixed\", bytes = 2 }\n",
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &keyed),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    let stated = keyed.replace("mdl_version = \"2.0\"", "mdl_version = \"2.6\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(
        parsed.bundle.sets[0].packets[0].identify["tag"],
        Scalar::from("c0ff").into()
    );
    validate(parsed.bundle).unwrap();
}

/// A bytes alias locator (2.6) needs the version that has it, in the
/// family's own file.
#[test]
fn a_bytes_alias_needs_2_6() {
    let bytes = FAMILY.replace(
        "alias = { kind = \"bits\", offset_bits = 0, size_bits = 16 }",
        "alias = { kind = \"bytes\", offset_bits = 0, bytes = 2, form = \"hex\" }",
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", &bytes),
        ("set.toml", &set("vendor_x_v1", "V")),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "bytes locator needs MDL IR 2.6, and this document states 2.0; state mdl_version \"2.6\" \
         to use it"
    );
    let stated = bytes.replace("mdl_version = \"2.0\"", "mdl_version = \"2.6\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", &stated),
        ("set.toml", &set("vendor_x_v1", "V")),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(
        parsed.bundle.families[0].alias,
        mdl::ir::Locator::bytes(0, 2, mdl::ir::BytesForm::Hex)
    );
    validate(parsed.bundle).unwrap();
}

/// A catalog's list of lists (2.5) needs the version that has it, where
/// its `each` is given.
#[test]
fn a_list_of_lists_needs_2_5() {
    let grid = format!(
        "{CATALOG}\n[catalog.commands.\"nav.grid\"]\n\n\
         [[catalog.commands.\"nav.grid\".arguments]]\nname = \"cells\"\ntype = \"i64\"\n\
         list = {{ max = 4, each = {{ min = 1, max = 3 }} }}\n"
    );
    let found = errors(&[("catalog.toml", &grid), ("family.toml", FAMILY)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "each needs MDL IR 2.5, and this document states 2.0; state mdl_version \"2.5\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "catalog.toml".to_string(),
            location(&grid, "{ min = 1, max = 3 }")
        ))
    );
    // Its own file states the version: another file's 2.5 doesn't let it
    // use 2.5's.
    let newer_family = FAMILY.replace("mdl_version = \"2.0\"", "mdl_version = \"2.5\"");
    let found = errors(&[("catalog.toml", &grid), ("family.toml", &newer_family)]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "each needs MDL IR 2.5, and this file states 2.0; state mdl_version \"2.5\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "catalog.toml".to_string(),
            location(&grid, "{ min = 1, max = 3 }")
        ))
    );
    let stated = grid.replace("mdl_version = \"2.0\"", "mdl_version = \"2.5\"");
    let sources = sources(&[("catalog.toml", &stated), ("family.toml", FAMILY)]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.5");
}

/// A telemetry field's inverse (2.4), for encoding telemetry, needs the
/// version that has it, where it's given.
#[test]
fn a_telemetry_inverse_needs_2_4() {
    let poly = set("vendor_x_v1", "V").replace(
        "conversion = { kind = \"linear\", scale = 0.001, offset = 0 }\n",
        "conversion = { kind = \"poly\", coefficients = [0, 0.001, 1e-9] }\n\
         inverse = { kind = \"linear\", scale = 1000, offset = 0 }\n",
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &poly),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "inverse needs MDL IR 2.4, and this document states 2.0; state mdl_version \"2.4\" to \
         use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "set.toml".to_string(),
            location(&poly, "{ kind = \"linear\", scale = 1000")
        ))
    );
    let stated = poly.replace("mdl_version = \"2.0\"", "mdl_version = \"2.4\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.4");
}

/// A size tag in a buffer (2.5) needs the version that has it, where it's
/// given; TOML spells it as the IR does.
#[test]
fn a_size_tag_needs_2_5() {
    let tagged = format!(
        "{}\n[[sets.packets.entries]]\nkind = \"field\"\nname = \"label\"\n\
         type = \"string\"\noffset_bits = 0\n\
         length = {{ kind = \"fixed\", bytes = 2, leading_size_bits = 8 }}\n",
        set("vendor_x_v1", "V")
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &tagged),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "leading_size_bits needs MDL IR 2.5, and this document states 2.0; state mdl_version \
         \"2.5\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some(("set.toml".to_string(), location(&tagged, "8 }")))
    );
    let stated = tagged.replace("mdl_version = \"2.0\"", "mdl_version = \"2.5\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.5");
    let mdl::ir::Entry::Field(label) = &parsed.bundle.sets[0].packets[0].entries[1] else {
        panic!("a field");
    };
    assert_eq!(label.length, Some(mdl::ir::ByteLength::fixed_leading(2, 8)));
}

/// An overlay file reads as a bundle's file does, into an overlay, each
/// value with where it is; a key an overlay doesn't take, and a feature
/// newer than its version, are errors where they're written.
#[test]
fn an_overlay_file_reads_with_its_values_located() {
    let text = r#"mdl_version = "2.4"

[catalog.params."eps.bus_voltage"]
limits = { red_high = 30.0 }

[[families]]
name = "vendor_x"
link = ["seq"]

[[sets]]
name = "vendor_x_v1"

[[sets.packets]]
name = "HK"

[[sets.packets.entries]]
name = "bus"
canonical = "eps.bus_voltage"
"#;
    let mut sources = Sources::new();
    let id = sources.add("ops.toml", text);
    let read = read_overlay(sources.get(id).unwrap()).unwrap();
    assert_eq!(read.overlay.mdl_version.to_string(), "2.4");
    assert_eq!(read.overlay.sets[0].packets[0].entries[0].name, "bus");
    let span = read
        .map
        .get("/sets/0/packets/0/entries/0/canonical")
        .unwrap();
    assert_eq!(
        sources.location(span),
        Some(location(text, "\"eps.bus_voltage\"\n"))
    );

    // A number reads as in a definitions file: 0.0 is the integer 0.
    let timed = text.replace(
        "name = \"vendor_x_v1\"\n",
        "name = \"vendor_x_v1\"\ntime = { kind = \"cuc\", offset_bits = 0.0, coarse_bytes = 4, \
         fine_bytes = 2, epoch = \"1958-01-01T00:00:00Z\", scale = \"tai\" }\n",
    );
    let mut sources = Sources::new();
    let id = sources.add("ops.toml", timed.as_str());
    let read = read_overlay(sources.get(id).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&read.overlay.sets[0].time).unwrap()["offset_bits"],
        json!(0)
    );

    // An overlay isn't the bundle, so its problems have no path into one.
    let refused = |text: &str| {
        let mut sources = Sources::new();
        let id = sources.add("ops.toml", text);
        let errors = read_overlay(sources.get(id).unwrap()).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        let error = &errors[0];
        assert_eq!(error.path, "", "{error:#?}");
        (
            error.code,
            error.span.and_then(|span| sources.location(span)),
        )
    };
    let sized = text.replace(
        "canonical = \"eps.bus_voltage\"",
        "canonical = \"eps.bus_voltage\"\nsize_bits = 16",
    );
    assert_eq!(
        refused(&sized),
        ("wrong_shape", Some(location(&sized, "16")))
    );
    let older = text.replace("\"2.4\"", "\"2.3\"");
    assert_eq!(
        refused(&older),
        ("feature_version", Some(location(&older, "[\"seq\"]")))
    );
    assert_eq!(refused("[[sets]]\nname = \"x\"\n").0, "toml.version");

    // A command field's `target` is read with where it's written, and
    // `false`, the default, is refused there.
    let sent = format!(
        "{text}\n[[sets.commands]]\nname = \"GO\"\n\
         entries = [{{ name = \"craft\", value = 0, target = true }}]\n"
    );
    let mut sources = Sources::new();
    let id = sources.add("ops.toml", sent.as_str());
    let read = read_overlay(sources.get(id).unwrap()).unwrap();
    let entry = &read.overlay.sets[0].commands[0].entries[0];
    assert_eq!((entry.name.as_str(), entry.target), ("craft", Some(true)));
    let span = read.map.get("/sets/0/commands/0/entries/0/target").unwrap();
    assert_eq!(sources.location(span), Some(location(&sent, "true }")));
    let denied = sent.replace("target = true", "target = false");
    assert_eq!(
        refused(&denied),
        ("wrong_shape", Some(location(&denied, "false }")))
    );
}

/// An entry after one that reads to the end (2.5) needs the version that
/// has it, at that entry, whatever another file states.
#[test]
fn an_entry_after_one_that_reads_to_the_end_needs_2_5() {
    let trailing = format!(
        "{}\n[[sets.packets.entries]]\nkind = \"field\"\nname = \"data\"\ntype = \"bytes\"\n\
         length = {{ kind = \"remaining\" }}\n\n\
         [[sets.packets.entries]]\nkind = \"field\"\nname = \"tail\"\ntype = \"uint\"\n\
         size_bits = 8\n",
        set("vendor_x_v1", "V").replace("bytes = 4", "bytes = 6")
    );
    // At the entry's table.
    let tail = location(
        &trailing,
        "[[sets.packets.entries]]\nkind = \"field\"\nname = \"tail\"",
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &trailing),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0.code, "feature_version");
    assert_eq!(
        found[0].0.message,
        "trailing needs MDL IR 2.5, and this document states 2.0; state mdl_version \"2.5\" to \
         use it"
    );
    assert_eq!(found[0].1, Some(("set.toml".to_string(), tail)));
    // Its own file states the version: another file's 2.5 doesn't let it
    // use 2.5's.
    let newer_catalog = CATALOG.replace("mdl_version = \"2.0\"", "mdl_version = \"2.5\"");
    let found = errors(&[
        ("catalog.toml", &newer_catalog),
        ("family.toml", FAMILY),
        ("set.toml", &trailing),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "trailing needs MDL IR 2.5, and this file states 2.0; state mdl_version \"2.5\" to use it"
    );
    assert_eq!(found[0].1, Some(("set.toml".to_string(), tail)));
    let stated = trailing.replace("mdl_version = \"2.0\"", "mdl_version = \"2.5\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.5");
    assert!(validate(parsed.bundle).is_ok());
}

/// An array whose elements are arrays needs IR 2.5, at its element's kind.
#[test]
fn an_array_of_arrays_needs_2_5() {
    let nested = format!(
        "{}\n[[sets.packets.entries]]\nkind = \"array\"\nname = \"grid\"\n\
         offset_bits = 0\ncount = {{ kind = \"fixed\", count = 2 }}\n\
         element = {{ kind = \"array\", count = {{ kind = \"fixed\", count = 3 }}, \
         element = {{ kind = \"scalar\", type = \"uint\", size_bits = 8 }} }}\n",
        set("vendor_x_v1", "V")
    );
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &nested),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "array needs MDL IR 2.5, and this document states 2.0; state mdl_version \"2.5\" to \
         use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "set.toml".to_string(),
            location(&nested, "\"array\", count")
        ))
    );
    let stated = nested.replace("mdl_version = \"2.0\"", "mdl_version = \"2.5\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    let mdl::ir::Entry::Array(grid) = &parsed.bundle.sets[0].packets[0].entries[1] else {
        panic!("an array");
    };
    assert_eq!(grid.element.array_levels(), 1);
}

/// A family's link values (2.4) need the version that has them, in the
/// family's own file, whatever the others state.
#[test]
fn a_familys_link_values_need_2_4() {
    let linked = format!("{FAMILY}link = [\"seq\"]\n");
    let found = errors(&[
        ("catalog.toml", CATALOG),
        ("family.toml", &linked),
        ("set.toml", &set("vendor_x_v1", "V")),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "link needs MDL IR 2.4, and this document states 2.0; state mdl_version \"2.4\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some(("family.toml".to_string(), location(&linked, "[\"seq\"]")))
    );
    let newer_catalog = CATALOG.replace("mdl_version = \"2.0\"", "mdl_version = \"2.4\"");
    let found = errors(&[
        ("catalog.toml", &newer_catalog),
        ("family.toml", &linked),
        ("set.toml", &set("vendor_x_v1", "V")),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "link needs MDL IR 2.4, and this file states 2.0; state mdl_version \"2.4\" to use it"
    );
    assert_eq!(
        found[0].1,
        Some(("family.toml".to_string(), location(&linked, "[\"seq\"]")))
    );
    let stated = linked.replace("mdl_version = \"2.0\"", "mdl_version = \"2.4\"");
    let sources = sources(&[
        ("catalog.toml", CATALOG),
        ("family.toml", &stated),
        ("set.toml", &set("vendor_x_v1", "V")),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.families[0].link, ["seq"]);
}

/// The states a command packet accepts of an enum argument (2.3) need
/// the version that has them, where they're given.
#[test]
fn a_command_packets_states_need_2_3() {
    let catalog = format!(
        "{CATALOG}\n[catalog.commands.\"eps.mode\"]\narguments = [{{ name = \"mode\", type = \"enum\", states = [\"SAFE\", \"NOMINAL\", \"PAYLOAD\"] }}]\n"
    );
    let command = r#"mdl_version = "2.2"

[[sets]]
name = "vendor_x_v1"
family = "vendor_x"

[[sets.commands]]
name = "MODE"
canonical = "eps.mode"
arguments.mode = { states = ["SAFE", "NOMINAL"] }

[[sets.commands.entries]]
kind = "field"
name = "mode"
type = "uint"
size_bits = 8
argument = "mode"
conversion = { kind = "states", states = [{ raw = 0, name = "SAFE" }, { raw = 1, name = "NOMINAL" }] }
"#;
    let found = errors(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", command),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "states needs MDL IR 2.3, and this document states 2.2; state mdl_version \"2.3\" to \
         use it"
    );
    assert_eq!(
        found[0].1,
        Some((
            "set.toml".to_string(),
            location(command, "[\"SAFE\", \"NOMINAL\"] }")
        ))
    );
    let stated = command.replace("\"2.2\"", "\"2.3\"");
    let sources = sources(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.3");
    let packet = &parsed.bundle.sets[0].commands[0];
    assert_eq!(
        serde_json::to_value(&packet.arguments).unwrap(),
        json!({ "mode": { "states": ["SAFE", "NOMINAL"] } })
    );
    validate(parsed.bundle).unwrap();
}

/// An argument a command packet requires (2.3) needs the version that
/// has it, where it's given.
#[test]
fn a_command_packets_required_argument_needs_2_3() {
    let catalog = format!(
        "{CATALOG}\n[catalog.commands.\"eps.pulse\"]\narguments = [{{ name = \"pulse_ms\", type = \"u64\", unit = \"ms\", range = {{ max = 60000 }}, default = 200 }}]\n"
    );
    let command = r#"mdl_version = "2.2"

[[sets]]
name = "vendor_a_v1"
family = "vendor_x"

[[sets.commands]]
name = "PULSE"
canonical = "eps.pulse"

[sets.commands.arguments.pulse_ms]
required = true

[[sets.commands.entries]]
kind = "field"
name = "pulse"
type = "uint"
size_bits = 16
unit = "ms"
argument = "pulse_ms"
"#;
    let found = errors(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", command),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "required needs MDL IR 2.3, and this document states 2.2; state mdl_version \"2.3\" to \
         use it"
    );
    assert_eq!(
        found[0].1,
        Some(("set.toml".to_string(), location(command, "true\n")))
    );
    let stated = command.replace("\"2.2\"", "\"2.3\"");
    let sources = sources(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.3");
    let packet = &parsed.bundle.sets[0].commands[0];
    assert_eq!(
        serde_json::to_value(&packet.arguments).unwrap(),
        json!({ "pulse_ms": { "required": true } })
    );
    validate(parsed.bundle).unwrap();
}

/// A command packet's own argument limits (2.2) are spelled as the IR has
/// them, and need the version that has them.
#[test]
fn a_command_packets_limits_need_2_2() {
    let catalog = format!(
        "{CATALOG}\n[catalog.commands.\"eps.heat\"]\narguments = [{{ name = \"level\", type = \"u64\" }}]\n"
    );
    let command = r#"mdl_version = "2.1"

[[sets]]
name = "vendor_x_v1"
family = "vendor_x"

[[sets.commands]]
name = "HEAT"
canonical = "eps.heat"
arguments.level = { range = { max = 3 }, default = 1 }

[[sets.commands.entries]]
kind = "field"
name = "level"
type = "uint"
size_bits = 8
argument = "level"
"#;
    let found = errors(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", command),
    ]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].0.message,
        "arguments needs MDL IR 2.2, and this document states 2.1; state mdl_version \"2.2\" to \
         use it"
    );
    assert_eq!(
        found[0].1,
        Some(("set.toml".to_string(), location(command, "arguments.level")))
    );
    let stated = command.replace("\"2.1\"", "\"2.2\"");
    let sources = sources(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", &stated),
    ]);
    let parsed = read(sources.iter()).unwrap();
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.2");
    let packet = &parsed.bundle.sets[0].commands[0];
    assert_eq!(
        serde_json::to_value(&packet.arguments).unwrap(),
        json!({ "level": { "range": { "max": 3 }, "default": 1 } })
    );
    validate(parsed.bundle).unwrap();
}

/// A command packet's limits are in the argument's own unit when it names
/// none, so naming that one is refused, where it's written.
#[test]
fn a_command_packets_limits_name_no_unit_for_the_arguments_own() {
    let catalog = format!(
        "{CATALOG}\n[catalog.commands.\"eps.wait\"]\narguments = [{{ name = \"delay\", type = \"f64\", unit = \"s\" }}]\n"
    );
    let command = r#"mdl_version = "2.2"

[[sets]]
name = "vendor_x_v1"
family = "vendor_x"

[[sets.commands]]
name = "WAIT"
canonical = "eps.wait"
arguments.delay = { unit = "s", range = { max = 60 } }

[[sets.commands.entries]]
kind = "field"
name = "delay"
type = "float"
size_bits = 32
unit = "s"
argument = "delay"
"#;
    let named = sources(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", command),
    ]);
    let parsed = read(named.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let located = parsed.map.locate_all(&diagnostics);
    let codes: Vec<&str> = located.iter().map(|d| d.code).collect();
    assert_eq!(codes, ["explicit_default"]);
    let span = located[0].span.unwrap();
    assert_eq!(named.name(span.source), Some("set.toml"));
    let written = command.find("unit = \"s\", range").unwrap() + "unit = ".len();
    assert_eq!(
        (span.start, &command[span.start..span.end]),
        (written, "\"s\"")
    );
    let unnamed = command.replace("unit = \"s\", range", "range");
    let sources = sources(&[
        ("catalog.toml", &catalog),
        ("family.toml", FAMILY),
        ("set.toml", &unnamed),
    ]);
    validate(read(sources.iter()).unwrap().bundle).unwrap();
}

#[test]
fn syntax_errors_are_reported_for_every_file_in_order() {
    let found = errors(&[
        ("a.toml", "mdl_version = \"2.0\"\nx = \n"),
        ("b.toml", CATALOG),
        ("c.toml", "mdl_version = \"2.0\"\nk = 1\nk = 2\n"),
    ]);
    let codes: Vec<_> = found
        .iter()
        .map(|(e, p)| (e.code, p.as_ref().unwrap().0.as_str()))
        .collect();
    assert_eq!(
        codes,
        [("toml.syntax", "a.toml"), ("toml.syntax", "c.toml")]
    );
    assert_eq!(
        found[1].1.as_ref().unwrap().1,
        Location { line: 3, column: 1 }
    );
}

#[test]
fn unknown_keys_are_the_readers_shape_errors_located_in_toml() {
    let text = "mdl_version = \"2.0\"\n[catalog]\ncolour = \"red\"\n";
    let found = errors(&[("c.toml", text)]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0.code, "wrong_shape");
    assert!(found[0].0.message.contains("unknown field `colour`"));
    assert_eq!(
        found[0].1,
        Some(("c.toml".to_string(), location(text, "\"red\"")))
    );
}

/// One TOML file's top-level table as JSON, with its errors.
fn converted(text: &str) -> (Value, Vec<SourceDiagnostic>, SourceMap) {
    let mut sources = Sources::new();
    let id = sources.add("v.toml", text);
    let file = sources.get(id).unwrap();
    let table = DeTable::parse(text).unwrap();
    let whole = Spanned::new(table.span(), DeValue::Table(table.into_inner()));
    let mut map = SourceMap::new();
    let mut errors = Vec::new();
    let value = Converter {
        file,
        map: &mut map,
        errors: &mut errors,
        wide_versions: &mut Vec::new(),
    }
    .convert(&whole, &mut String::new());
    (value, errors, map)
}

#[test]
fn integers_beyond_what_json_reads_exactly_become_decimal_strings() {
    let (value, errors, _) = converted(
        "apid = 0x064\nmask = 0b1010\nsafe = 9007199254740991\nwide = 9007199254740992\n\
         low = -9007199254740992\nall = 0x7FFFFFFFFFFFFFFF\nsigned = -42\n",
    );
    assert!(errors.is_empty());
    assert_eq!(
        value,
        json!({
            "apid": 100,
            "mask": 10,
            "safe": 9007199254740991u64,
            "wide": "9007199254740992",
            "low": "-9007199254740992",
            "all": "9223372036854775807",
            "signed": -42
        })
    );
}

/// A range end past ±(2^53 - 1) is written as a plain TOML integer, and
/// read as the decimal string the IR writes; past i64, where TOML has no
/// integer, as that string itself.
#[test]
fn a_wide_range_end_is_a_plain_toml_integer() {
    let command = r#"mdl_version = "2.0"

[catalog.commands."eps.stamp"]
arguments = [
    { name = "low", type = "u64", range = { min = 1, max = 1152921504606846975 } },
    { name = "high", type = "u64", range = { min = 0, max = "18446744073709551615" } },
]
"#;
    let sources = sources(&[("command.toml", command)]);
    let parsed = read(sources.iter()).unwrap();
    let arguments = &parsed.bundle.catalog.commands["eps.stamp"].arguments;
    let ranges: Vec<_> = arguments.iter().map(Argument::range_ends).collect();
    assert_eq!(
        ranges,
        [
            Some(RangeEnds::Integers(Some(1), Some((1 << 60) - 1))),
            Some(RangeEnds::Integers(Some(0), Some(i128::from(u64::MAX)))),
        ]
    );
    assert!(validate(parsed.bundle).is_ok());
}

#[test]
fn numbers_json_cant_hold_are_errors_at_the_number() {
    let text = "a = 99999999999999999999\nb = nan\nc = -inf\nd = 1.5\n";
    let (value, errors, _) = converted(text);
    let codes: Vec<_> = errors.iter().map(|e| e.code).collect();
    assert_eq!(codes, ["toml.number"; 3]);
    assert_eq!(value["d"], json!(1.5));
    let span = errors[0].span.unwrap();
    assert_eq!(&text[span.start..span.end], "99999999999999999999");
}

#[test]
fn utc_datetimes_are_instants_in_mdls_spelling() {
    let (value, errors, _) = converted(
        "a = 2000-01-01T00:00:00Z\nb = 2026-06-01T12:00:00.250Z\nc = 2026-06-01 12:00:00+00:00\n\
         d = 2026-06-01T12:00:00.000000001z\ne = 2026-06-01T12:00:00.000Z\n",
    );
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        value,
        json!({
            "a": "2000-01-01T00:00:00Z",
            "b": "2026-06-01T12:00:00.25Z",
            "c": "2026-06-01T12:00:00Z",
            "d": "2026-06-01T12:00:00.000000001Z",
            "e": "2026-06-01T12:00:00Z"
        })
    );
}

#[test]
fn other_dates_and_times_are_errors() {
    let (_, errors, _) = converted(
        "a = 2026-06-01T12:00:00+02:00\nb = 2026-06-01T12:00:00\nc = 2026-06-01\nd = 12:00:00\n",
    );
    let codes: Vec<_> = errors.iter().map(|e| e.code).collect();
    assert_eq!(codes, ["toml.datetime"; 4]);
    assert!(errors[0].message.contains("isn't in UTC"));
    assert!(errors[1].message.contains("isn't an instant"));
}

#[test]
fn leap_seconds_and_year_zero_are_not_instants() {
    let (_, errors, _) =
        converted("a = 1998-12-31T23:59:60Z\nb = 0000-01-01T00:00:00Z\nc = 0001-01-01T00:00:00Z\n");
    let messages: Vec<_> = errors
        .iter()
        .map(|e| (e.code, e.message.as_str()))
        .collect();
    assert_eq!(
        messages,
        [
            (
                "toml.datetime",
                "1998-12-31T23:59:60Z is a leap second, and MDL instants have none"
            ),
            (
                "toml.datetime",
                "0000-01-01T00:00:00Z is in year 0; MDL instants start at year 0001"
            ),
        ]
    );
}

#[test]
fn every_code_is_listed_once_under_the_frontends_name() {
    let codes: std::collections::BTreeSet<_> = Code::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(codes.len(), Code::ALL.len());
    assert!(codes.iter().all(|code| code.starts_with("toml.")));
}

#[test]
fn toml_keys_are_quoted_when_they_arent_bare() {
    assert_eq!(toml_key(&["catalog", "params"]), "catalog.params");
    assert_eq!(
        toml_key(&["catalog", "params", "eps.v"]),
        "catalog.params.\"eps.v\""
    );
    assert_eq!(toml_key(&["a b", "", "x-y_1"]), "\"a b\".\"\".x-y_1");
    assert_eq!(toml_key(&["q\"uote"]), "\"q\\\"uote\"");
}

/// JSON values TOML can spell: no nulls, integers JSON reads exactly, keys
/// and strings that need escaping in TOML and in JSON Pointers.
fn toml_value() -> impl Strategy<Value = Value> {
    let text = "[a-z/~.\"\\\\é😀 \n-]{0,5}";
    let leaf = prop_oneof![
        any::<bool>().prop_map(Value::Bool),
        (-(1i64 << 53) + 1..(1i64 << 53)).prop_map(Value::from),
        text.prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 40, 5, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map(text, inner, 0..4)
                .prop_map(|members| Value::Object(members.into_iter().collect())),
        ]
    })
}

/// Every pointer in a value.
fn pointers(value: &Value, at: String, out: &mut Vec<String>) {
    out.push(at.clone());
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                pointers(item, format!("{at}/{index}"), out);
            }
        }
        Value::Object(members) => {
            for (key, item) in members {
                pointers(item, format!("{at}/{}", escape_pointer_token(key)), out);
            }
        }
        _ => {}
    }
}

proptest! {
    #[test]
    fn toml_text_converts_to_the_value_it_spells(
        members in prop::collection::btree_map("[a-z/~. -]{1,5}", toml_value(), 0..5)
    ) {
        let value = Value::Object(members.into_iter().collect());
        let text = toml::to_string(&value);
        prop_assume!(text.is_ok());
        let text = text.unwrap();
        let (converted, errors, map) = converted(&text);
        prop_assert!(errors.is_empty());
        prop_assert_eq!(&converted, &value);
        let mut all = Vec::new();
        pointers(&value, String::new(), &mut all);
        for at in all {
            prop_assert!(map.get(&at).is_some(), "no span for {}", at);
        }
    }

    #[test]
    fn reading_any_text_never_panics(text in any::<String>(), second in any::<String>()) {
        let sources = sources(&[("a.toml", &text), ("b.toml", &second)]);
        let _ = read(sources.iter());
    }
}

/// A checksum over no bytes is refused when building, at its from_bits,
/// or at its table when it has none and covers from the packet's start.
#[test]
fn a_checksum_over_no_bytes_is_reported_where_it_says_so() {
    let text = r#"mdl_version = "2.0"

[catalog]
params = {}

[[families]]
name = "sat"
encoding = "binary"
byte_order = "big"
alias = { kind = "fixed", value = "S1" }

[[sets]]
name = "sat_v1"
family = "sat"

[[sets.packets]]
name = "HK"

[[sets.packets.entries]]
kind = "checksum"
name = "first"
algorithm = { kind = "xor" }

[[sets.packets.entries]]
kind = "field"
name = "v"
type = "uint"
size_bits = 8

[[sets.packets.entries]]
kind = "checksum"
name = "last"
from_bits = 16
algorithm = { kind = "xor" }
"#;
    let sources = sources(&[("sat.toml", text)]);
    let parsed = read(sources.iter()).unwrap();
    let diagnostics = validate(parsed.bundle).unwrap_err();
    let located = parsed.map.locate_all(&diagnostics);
    let shown: Vec<(&str, Option<usize>)> = located
        .iter()
        .map(|d| (d.code, d.span.map(|span| span.start)))
        .collect();
    let first = text.find("[[sets.packets.entries]]");
    let from = text
        .find("from_bits = 16")
        .map(|at| at + "from_bits = ".len());
    assert_eq!(shown, [("checksum", first), ("checksum", from)]);
}
