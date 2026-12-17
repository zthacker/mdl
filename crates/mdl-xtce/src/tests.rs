use std::collections::BTreeSet;

use mdl::artifact::{Written, build};
use mdl::bindings::Bindings;
use mdl::decode::Value as Raw;
use mdl::encode::CommandRequest;
use mdl::message::{Message, Payload};
use mdl::read::{read_artifact, read_bundle_value};
use mdl::route::FamilySets;
use mdl::source::{Parsed, Severity, SourceDiagnostic, Sources};
use mdl::validate::{Validated, validate};
use proptest::prelude::*;
use serde_json::{Value, json};

use crate::{Aliases, CatalogRole, Code, Context, Departure, Options, read, read_with};

mod contexts;

const XTCE: &str = "http://www.omg.org/spec/XTCE/20180204";

/// A root SpaceSystem `Sat` holding `body`.
fn doc(body: &str) -> String {
    format!(r#"<SpaceSystem name="Sat" xmlns="{XTCE}">{body}</SpaceSystem>"#)
}

/// A TelemetryMetaData with these types, parameters and containers.
fn telemetry(types: &str, params: &str, containers: &str) -> String {
    format!(
        "<TelemetryMetaData><ParameterTypeSet>{types}</ParameterTypeSet>\
         <ParameterSet>{params}</ParameterSet><ContainerSet>{containers}</ContainerSet>\
         </TelemetryMetaData>"
    )
}

const U8: &str = r#"<IntegerParameterType name="U8" signed="false"><IntegerDataEncoding sizeInBits="8"/></IntegerParameterType>"#;
const U16: &str = r#"<IntegerParameterType name="U16" signed="false"><IntegerDataEncoding sizeInBits="16"/></IntegerParameterType>"#;

fn param(name: &str, ty: &str) -> String {
    format!(r#"<Parameter name="{name}" parameterTypeRef="{ty}"/>"#)
}

fn container(name: &str, entries: &str) -> String {
    format!(
        r#"<SequenceContainer name="{name}"><EntryList>{entries}</EntryList></SequenceContainer>"#
    )
}

fn entry(param: &str) -> String {
    format!(r#"<ParameterRefEntry parameterRef="{param}"/>"#)
}

/// An entry `bits` from the start of the packet.
fn entry_at(param: &str, bits: u32) -> String {
    format!(
        r#"<ParameterRefEntry parameterRef="{param}"><LocationInContainerInBits referenceLocation="containerStart"><FixedValue>{bits}</FixedValue></LocationInContainerInBits></ParameterRefEntry>"#
    )
}

fn import_all(files: &[(&str, &str)]) -> (Sources, Result<Parsed, Vec<SourceDiagnostic>>) {
    let mut sources = Sources::new();
    for (name, text) in files {
        sources.add(*name, *text);
    }
    let result = read(sources.iter(), &Options::default());
    (sources, result)
}

/// Each diagnostic as (severity, code, line:column, message).
fn shown(
    sources: &Sources,
    diagnostics: &[SourceDiagnostic],
) -> Vec<(Severity, String, String, String)> {
    diagnostics
        .iter()
        .map(|d| {
            let at = d
                .span
                .and_then(|span| sources.location(span))
                .map_or_else(String::new, |l| format!("{}:{}", l.line, l.column));
            (d.severity, d.code.to_string(), at, d.message.clone())
        })
        .collect()
}

/// The problems importing `text` reports, as (code, line:column).
fn problems(text: &str) -> Vec<(String, String)> {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let diagnostics = match result {
        Ok(parsed) => parsed.warnings,
        Err(diagnostics) => diagnostics,
    };
    shown(&sources, &diagnostics)
        .into_iter()
        .map(|(_, code, at, _)| (code, at))
        .collect()
}

/// The one problem importing `text` reports: its code and message.
fn one_problem(text: &str) -> (String, String) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let diagnostics = match result {
        Ok(parsed) => parsed.warnings,
        Err(diagnostics) => diagnostics,
    };
    let shown = shown(&sources, &diagnostics);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    let (_, code, _, message) = shown.into_iter().next().unwrap();
    (code, message)
}

/// The one error importing `text` reports, ignoring warnings.
fn one_error(text: &str) -> (String, String) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let errors: Vec<_> = shown(&sources, &result.unwrap_err())
        .into_iter()
        .filter(|(severity, ..)| *severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    let (_, code, _, message) = errors.into_iter().next().unwrap();
    (code, message)
}

/// The bundle, as JSON, from a document that imports without a warning.
fn bundle(text: &str) -> Value {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    match result {
        Ok(parsed) => {
            assert!(
                parsed.warnings.is_empty(),
                "{:#?}",
                shown(&sources, &parsed.warnings)
            );
            serde_json::to_value(&parsed.bundle).unwrap()
        }
        Err(diagnostics) => panic!("{:#?}", shown(&sources, &diagnostics)),
    }
}

fn first_packet(text: &str) -> Value {
    bundle(text)["sets"][0]["packets"][0].clone()
}

/// The bundle, as JSON, from a document that imports, and its warnings as
/// (code, message).
fn warned(text: &str) -> (Value, Vec<(String, String)>) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    match result {
        Ok(parsed) => {
            let warnings = shown(&sources, &parsed.warnings)
                .into_iter()
                .map(|(_, code, _, message)| (code, message))
                .collect();
            (serde_json::to_value(&parsed.bundle).unwrap(), warnings)
        }
        Err(diagnostics) => panic!("{:#?}", shown(&sources, &diagnostics)),
    }
}

/// Each warning's code, and whether its message holds `wanted`.
fn codes(warnings: &[(String, String)], wanted: &str) -> Vec<(String, bool)> {
    warnings
        .iter()
        .map(|(code, message)| (code.clone(), message.contains(wanted)))
        .collect()
}

#[test]
fn syntax_errors_point_where_parsing_stopped() {
    assert_eq!(
        problems(&format!(r#"<SpaceSystem name="Sat" xmlns="{XTCE}">"#)),
        [("xtce.syntax".into(), "1:71".into())]
    );
    assert_eq!(
        problems(&format!(
            "<SpaceSystem name=\"Sat\" xmlns=\"{XTCE}\">\n  <Header></Footer>\n</SpaceSystem>"
        )),
        [("xtce.syntax".into(), "2:11".into())]
    );
    let (code, message) = one_problem(&format!(
        "<!DOCTYPE x [<!ENTITY a \"b\">]>\n<SpaceSystem name=\"Sat\" xmlns=\"{XTCE}\"/>"
    ));
    assert_eq!(code, "xtce.syntax");
    assert!(message.contains("DTD"), "{message}");
}

#[test]
fn only_xtce_documents_are_read() {
    assert_eq!(
        one_problem("<Catalog/>"),
        (
            "xtce.document".into(),
            "this isn't an XTCE document: its root is Catalog in no namespace, not a \
             SpaceSystem in http://www.omg.org/spec/XTCE/20250214 (XTCE 1.3), \
             http://www.omg.org/spec/XTCE/20180204 (XTCE 1.2) or http://www.omg.org/space/xtce \
             (XTCE 1.0 and 1.1)"
                .into()
        )
    );
    let older = r#"<xtce:SpaceSystem name="Sat" xmlns:xtce="http://www.omg.org/space/xtce"/>"#;
    assert_eq!(bundle(older)["families"][0]["name"], "sat");
    // XTCE 1.3's namespace reads as 1.2's does, with no warning.
    let body = telemetry(U8, &param("A", "U8"), &container("P", &entry("A")));
    let newer = doc(&body).replace(XTCE, "http://www.omg.org/spec/XTCE/20250214");
    let (_, result) = import_all(&[("sat.xml", &newer)]);
    let parsed = result.unwrap();
    assert!(parsed.warnings.is_empty(), "{:#?}", parsed.warnings);
    assert_eq!(
        serde_json::to_value(&parsed.bundle).unwrap(),
        bundle(&doc(&body))
    );
    let (_, result) = import_all(&[]);
    assert_eq!(result.unwrap_err()[0].code, "xtce.document");
}

/// A SpaceSystem in no namespace, or in a misspelling of XTCE 1.2's or
/// 1.3's that documents written for Yamcs use, is read as XTCE with a
/// warning, Yamcs
/// reading elements by their local names. Every element still keeps to
/// the root's namespace, and any other namespace isn't XTCE.
#[test]
fn documents_yamcs_reads_whatever_their_namespace_are_read_with_a_warning() {
    let body = telemetry(U8, &param("A", "U8"), &container("P", &entry("A")));
    let expected = bundle(&doc(&body));
    let fix = "its namespace should be http://www.omg.org/spec/XTCE/20250214 (XTCE 1.3), \
               http://www.omg.org/spec/XTCE/20180204 (XTCE 1.2) or http://www.omg.org/space/xtce \
               (XTCE 1.0 and 1.1)";
    for namespace in [
        None,
        // `xmlns=""` is no namespace too.
        Some(""),
        Some("https://www.omg.org/spec/XTCE/20180204"),
        Some("http://www.omg.org/spec/XTCE/20180204/SpaceSystem.xsd"),
        Some("https://www.omg.org/spec/XTCE/20180204/SpaceSystem.xsd"),
        Some("https://www.omg.org/spec/XTCE/20250214"),
        Some("http://www.omg.org/spec/XTCE/20250214/SpaceSystem.xsd"),
        Some("https://www.omg.org/spec/XTCE/20250214/SpaceSystem.xsd"),
    ] {
        let text = match namespace {
            None => format!(r#"<SpaceSystem name="Sat">{body}</SpaceSystem>"#),
            Some(namespace) => {
                format!(r#"<SpaceSystem name="Sat" xmlns="{namespace}">{body}</SpaceSystem>"#)
            }
        };
        let (sources, result) = import_all(&[("sat.xml", &text)]);
        let parsed = result.unwrap();
        let found = shown(&sources, &parsed.warnings);
        assert_eq!(found.len(), 1, "{namespace:?}: {found:#?}");
        let (_, code, at, message) = &found[0];
        assert_eq!((code.as_str(), at.as_str()), ("xtce.namespace", "1:1"));
        let root = match namespace {
            None | Some("") => "no namespace".to_string(),
            Some(namespace) if namespace.contains("20250214") => {
                format!("{namespace}, which isn't XTCE 1.3's namespace")
            }
            Some(namespace) => format!("{namespace}, which isn't XTCE 1.2's namespace"),
        };
        assert_eq!(
            *message,
            format!(
                "this document's root is in {root}; MDL reads it as XTCE, as Yamcs does, but {fix}"
            )
        );
        assert_eq!(serde_json::to_value(&parsed.bundle).unwrap(), expected);
    }

    // An element outside the root's namespace: in none under XTCE, and in
    // XTCE under none.
    let none_under_xtce = format!(
        r#"<SpaceSystem name="Sat" xmlns="{XTCE}"><TelemetryMetaData xmlns=""/></SpaceSystem>"#
    );
    assert_eq!(
        one_problem(&none_under_xtce),
        (
            "xtce.unsupported".to_string(),
            "TelemetryMetaData is in no namespace, and SpaceSystem Sat in namespace \
             http://www.omg.org/spec/XTCE/20180204; an XTCE document keeps every element in its \
             root's namespace"
                .to_string()
        )
    );
    let xtce_under_none =
        format!(r#"<SpaceSystem name="Sat"><TelemetryMetaData xmlns="{XTCE}"/></SpaceSystem>"#);
    let (sources, result) = import_all(&[("sat.xml", &xtce_under_none)]);
    let found = shown(&sources, &result.unwrap_err());
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(_, code, _, message)| (code.as_str(), message.as_str()))
        .collect();
    assert_eq!(found.len(), 2, "{found:#?}");
    assert_eq!(found[0].0, "xtce.namespace");
    assert_eq!(
        found[1],
        (
            "xtce.invalid",
            "TelemetryMetaData is in namespace http://www.omg.org/spec/XTCE/20180204, and \
             SpaceSystem Sat in no namespace; an XTCE document keeps every element in its root's \
             namespace"
        )
    );

    // Any other namespace isn't XTCE.
    let other = r#"<SpaceSystem name="Sat" xmlns="http://example.com/xtce"/>"#;
    assert_eq!(one_problem(other).0, "xtce.document");
}

/// A prefix bound to no namespace (`xmlns:p=""`) isn't namespace-well-formed
/// XML, though roxmltree reads it, as an empty namespace. It's refused
/// where it's declared, on the root or below.
#[test]
fn a_prefix_bound_to_no_namespace_is_refused() {
    let message = "xmlns:p=\"\" binds a prefix to no namespace, which XML namespaces don't allow";
    for text in [
        format!(r#"<SpaceSystem name="Sat" xmlns="{XTCE}" xmlns:p="" p:note="x"/>"#),
        r#"<p:SpaceSystem name="Sat" xmlns:p=""/>"#.to_string(),
        format!(
            r#"<SpaceSystem name="Sat" xmlns="{XTCE}"><TelemetryMetaData xmlns:p=""><ParameterSet/></TelemetryMetaData></SpaceSystem>"#
        ),
    ] {
        let (sources, result) = import_all(&[("sat.xml", &text)]);
        let found = shown(&sources, &result.unwrap_err());
        assert_eq!(found.len(), 1, "{text}: {found:#?}");
        assert_eq!(
            (found[0].1.as_str(), found[0].3.as_str()),
            ("xtce.syntax", message)
        );
    }
}

#[test]
fn references_resolve_as_yamcs_resolves_them() {
    // The header is in the root; Sub's packet names it several ways.
    let header_types = r#"<IntegerParameterType name="U3" signed="false"><IntegerDataEncoding sizeInBits="3"/></IntegerParameterType>
        <IntegerParameterType name="U13" signed="false"><IntegerDataEncoding sizeInBits="13"/></IntegerParameterType>
        <AggregateParameterType name="IdType"><MemberList>
          <Member name="Version" typeRef="U3"/><Member name="Apid" typeRef="U13"/>
        </MemberList></AggregateParameterType>"#;
    let root = telemetry(
        header_types,
        &param("Id", "IdType"),
        r#"<SequenceContainer name="Header" abstract="true"><EntryList><ParameterRefEntry parameterRef="Id"/></EntryList></SequenceContainer>"#,
    );
    let sub = |base: &str, criteria: &str, entry_ref: &str| {
        format!(
            r#"<SpaceSystem name="Sub"><TelemetryMetaData>
              <ParameterTypeSet>{U8}</ParameterTypeSet>
              <ParameterSet>{}</ParameterSet>
              <ContainerSet><SequenceContainer name="P">
                <EntryList><ParameterRefEntry parameterRef="{entry_ref}"/></EntryList>
                <BaseContainer containerRef="{base}"><RestrictionCriteria><ComparisonList>{criteria}</ComparisonList></RestrictionCriteria></BaseContainer>
              </SequenceContainer></ContainerSet>
            </TelemetryMetaData></SpaceSystem>"#,
            param("Value", "U8")
        )
    };
    let criteria = r#"<Comparison parameterRef="Id.Version" value="0"/><Comparison parameterRef="/Sat/Id/Apid" value="9"/>"#;
    for base in ["Header", "/Sat/Header", "../Header"] {
        let packet = first_packet(&doc(&format!("{root}{}", sub(base, criteria, "./Value"))));
        assert_eq!(
            packet["identify"],
            json!({ "Id_Apid": 9, "Id_Version": 0 }),
            "{base}"
        );
        assert_eq!(packet["entries"][2]["name"], "Value");
    }
    // Names that resolve to nothing are errors at the reference.
    let (code, message) = one_problem(&doc(&format!(
        "{root}{}",
        sub("Missing", criteria, "Value")
    )));
    assert_eq!(code, "xtce.reference");
    assert_eq!(message, "Missing names no container that /Sat/Sub can see");
    let (code, message) = one_problem(&doc(&format!(
        "{root}{}",
        sub("Header", criteria, "../Value")
    )));
    assert_eq!(code, "xtce.reference");
    assert_eq!(message, "../Value names no parameter that /Sat/Sub can see");
}

#[test]
fn catalog_names_come_from_aliases_or_paths() {
    let params = r#"<Parameter name="Bus-Voltage" parameterTypeRef="U8"/>
        <Parameter name="Temp" parameterTypeRef="U8"><AliasSet><Alias nameSpace="MDL" alias="eps.temp"/></AliasSet></Parameter>"#;
    let text = doc(&telemetry(
        U8,
        params,
        &container("P", &(entry("Bus-Voltage") + &entry("Temp"))),
    ));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap();
    let names: Vec<&String> = parsed.bundle.catalog.params.keys().collect();
    assert_eq!(names, ["eps.temp", "sat.bus_voltage"]);
    let packet = serde_json::to_value(&parsed.bundle.sets[0].packets[0]).unwrap();
    assert_eq!(packet["entries"][0]["name"], "Bus_Voltage");
    assert_eq!(packet["entries"][1]["name"], "Temp");
    let warnings = shown(&sources, &parsed.warnings);
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    assert_eq!(
        (warnings[0].1.as_str(), warnings[0].3.as_str()),
        (
            "xtce.renamed",
            "parameter /Sat/Bus-Voltage is field Bus_Voltage: MDL names are letters, digits \
             and '_'"
        )
    );
    // Two parameters that come out with one catalog name.
    let params = format!("{}{}", param("BusVoltage", "U8"), param("busvoltage", "U8"));
    let text = doc(&telemetry(
        U8,
        &params,
        &container("P", &(entry("BusVoltage") + &entry("busvoltage"))),
    ));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let errors = result.unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, "xtce.name");
    assert_eq!(
        errors[0].message,
        "/Sat/busvoltage and /Sat/BusVoltage both have catalog name sat.busvoltage"
    );
    let at = sources.location(errors[0].span.unwrap()).unwrap();
    let first = sources.location(errors[0].first.unwrap()).unwrap();
    assert!(first.column < at.column, "{first:?} {at:?}");
}

#[test]
fn the_family_is_little_endian_only_when_every_number_is() {
    let little = r#"<IntegerParameterType name="L16" signed="false"><IntegerDataEncoding sizeInBits="16" byteOrder="leastSignificantByteFirst"/></IntegerParameterType>"#;
    let types = format!("{little}{U8}{U16}");
    let all_little = bundle(&doc(&telemetry(
        &types,
        &format!("{}{}", param("A", "L16"), param("B", "U8")),
        &container("P", &(entry("A") + &entry("B"))),
    )));
    let params = format!(
        "{}{}{}",
        param("A", "L16"),
        param("B", "U8"),
        param("C", "U16")
    );
    assert_eq!(all_little["families"][0]["byte_order"], "little");
    assert_eq!(
        all_little["sets"][0]["packets"][0]["entries"][0].get("byte_order"),
        None
    );
    let mixed = bundle(&doc(&telemetry(
        &types,
        &params,
        &container("P", &(entry("C") + &entry("A") + &entry("B"))),
    )));
    assert_eq!(mixed["families"][0]["byte_order"], "big");
    let entries = &mixed["sets"][0]["packets"][0]["entries"];
    assert_eq!(entries[0].get("byte_order"), None);
    assert_eq!(entries[1]["byte_order"], "little");
    assert_eq!(entries[2].get("byte_order"), None);
}

/// A location XTCE gives no value is invalid; one worked out from other
/// values is unsupported.
#[test]
fn a_location_holds_its_value() {
    let located = |inside: &str| {
        doc(&telemetry(
            U8,
            &format!("{}{}", param("A", "U8"), param("B", "U8")),
            &container(
                "P",
                &format!(
                    r#"{}<ParameterRefEntry parameterRef="B"><LocationInContainerInBits referenceLocation="containerStart">{inside}</LocationInContainerInBits></ParameterRefEntry>"#,
                    entry("A")
                ),
            ),
        ))
    };
    assert_eq!(
        one_error(&located("")),
        (
            "xtce.invalid".to_string(),
            "LocationInContainerInBits holds a FixedValue, DynamicValue or DiscreteLookupList"
                .to_string()
        )
    );
    // XTCE's location is a choice of one value, so two are refused at the
    // second, whichever comes first.
    let dynamic = r#"<DynamicValue><ParameterInstanceRef parameterRef="A"/></DynamicValue>"#;
    let lookup = r#"<DiscreteLookupList><DiscreteLookup value="8"><Comparison parameterRef="A" value="1"/></DiscreteLookup></DiscreteLookupList>"#;
    let fixed = "<FixedValue>16</FixedValue>";
    for (first, second, message) in [
        (
            fixed,
            dynamic,
            "LocationInContainerInBits holds a FixedValue and a DynamicValue: XTCE gives a \
             location once",
        ),
        (
            dynamic,
            fixed,
            "LocationInContainerInBits holds a DynamicValue and a FixedValue: XTCE gives a \
             location once",
        ),
        (
            lookup,
            fixed,
            "LocationInContainerInBits holds a DiscreteLookupList and a FixedValue: XTCE gives \
             a location once",
        ),
        (
            fixed,
            "<FixedValue>8</FixedValue>",
            "LocationInContainerInBits holds two FixedValues: XTCE gives a location once",
        ),
    ] {
        let inside = format!("{first}{second}");
        let text = located(&inside);
        assert_eq!(
            one_error(&text),
            ("xtce.invalid".to_string(), message.to_string()),
            "{inside}"
        );
        // Reported at the second value, in a document of one line.
        let at = text.find(&inside).unwrap() + first.len();
        assert_eq!(
            problems(&text),
            vec![("xtce.invalid".to_string(), format!("1:{}", at + 1))],
            "{inside}"
        );
    }
    for worked_out in [
        r#"<DynamicValue><ParameterInstanceRef parameterRef="A"/></DynamicValue>"#,
        r#"<DiscreteLookupList><DiscreteLookup value="8"><Comparison parameterRef="A" value="1"/></DiscreteLookup></DiscreteLookupList>"#,
    ] {
        assert_eq!(
            one_error(&located(worked_out)),
            (
                "xtce.unsupported".to_string(),
                "a location worked out from other values isn't supported".to_string()
            ),
            "{worked_out}"
        );
    }
}

/// Diagnostics as (severity, code, message).
type Said = Vec<(Severity, String, String)>;

/// Importing `text` with these options: the bundle as JSON with the
/// warnings, or the diagnostics.
fn import_with(text: &str, options: &Options) -> Result<(Value, Said), Said> {
    let mut sources = Sources::new();
    sources.add("sat.xml", text);
    let show = |diagnostics: &[SourceDiagnostic]| {
        shown(&sources, diagnostics)
            .into_iter()
            .map(|(severity, code, _, message)| (severity, code, message))
            .collect::<Vec<_>>()
    };
    match read(sources.iter(), options) {
        Ok(parsed) => Ok((
            serde_json::to_value(&parsed.bundle).unwrap(),
            show(&parsed.warnings),
        )),
        Err(diagnostics) => Err(show(&diagnostics)),
    }
}

/// A packet `Aim` placing three parameters from its start, each
/// location written as `located` gives it (bits from the start).
fn located_aim(located: impl Fn(u32) -> String) -> String {
    let entry = |name: &str, bits: u32| {
        format!(
            r#"<ParameterRefEntry parameterRef="{name}"><LocationInContainerInBits referenceLocation="containerStart"{}</LocationInContainerInBits></ParameterRefEntry>"#,
            located(bits)
        )
    };
    doc(&telemetry(
        &format!(
            r#"{U8}<FloatParameterType name="F32"><UnitSet><Unit>rad</Unit></UnitSet><FloatDataEncoding sizeInBits="32" encoding="IEEE754_1985"/></FloatParameterType>"#
        ),
        &format!(
            "{}{}{}",
            param("Pan", "F32"),
            param("Tilt", "F32"),
            param("Mode", "U8")
        ),
        &container(
            "Aim",
            &format!(
                "{}{}{}",
                entry("Pan", 0),
                entry("Tilt", 32),
                entry("Mode", 64)
            ),
        ),
    ))
}

const VALUE_DEPARTURE: &str = "LocationInContainerInBits has a value attribute, which XTCE \
                               doesn't have: read as its FixedValue, as the import's departures \
                               allow; XTCE gives the location in a FixedValue child";

const VALUE_REFUSED: &str = "LocationInContainerInBits has a value attribute, which XTCE doesn't \
                             have: XTCE gives the location in a FixedValue child. To read value as \
                             the FixedValue, accept the departure location_value in the import's \
                             options";

/// A location's `value` attribute, a departure from XTCE, is read as its
/// FixedValue where the import accepts the departure, giving the bundle
/// the conforming document gives, with a warning at each; without it,
/// each is one error naming the option.
#[test]
fn a_location_value_attribute_is_read_where_the_import_accepts_it() {
    let departing = located_aim(|bits| format!(r#" value="{bits}">"#));
    let conforming = located_aim(|bits| format!("><FixedValue>{bits}</FixedValue>"));
    let accepting = Options::new().with_departures([Departure::LocationValue]);
    let (bundle, warnings) = import_with(&departing, &accepting).unwrap();
    assert_eq!(bundle, import_with(&conforming, &Options::new()).unwrap().0);
    let departure = (
        Severity::Warning,
        "xtce.departure".to_string(),
        VALUE_DEPARTURE.to_string(),
    );
    assert_eq!(warnings, vec![departure.clone(); 3]);
    // Each is reported at the attribute's value.
    let mut sources = Sources::new();
    sources.add("sat.xml", departing.as_str());
    let parsed = read(sources.iter(), &accepting).unwrap();
    for warning in &parsed.warnings {
        let span = warning.span.unwrap();
        assert!(
            departing[..span.start].ends_with(r#" value=""#),
            "{:?}",
            &departing[span.start..span.end]
        );
    }
    assert_eq!(
        import_with(&departing, &Options::new()).unwrap_err(),
        vec![
            (
                Severity::Error,
                "xtce.invalid".to_string(),
                VALUE_REFUSED.to_string()
            );
            3
        ]
    );

    // From the previous entry, and in a command container.
    let after = |located: &str| {
        doc(&telemetry(
            U8,
            &format!("{}{}", param("A", "U8"), param("B", "U8")),
            &container(
                "P",
                &format!(
                    r#"{}<ParameterRefEntry parameterRef="B"><LocationInContainerInBits{located}</LocationInContainerInBits></ParameterRefEntry>"#,
                    entry("A")
                ),
            ),
        ))
    };
    let (bundle, warnings) = import_with(&after(r#" value="8">"#), &accepting).unwrap();
    assert_eq!(
        bundle,
        import_with(&after("><FixedValue>8</FixedValue>"), &Options::new())
            .unwrap()
            .0
    );
    assert_eq!(warnings, vec![departure.clone()]);
    let command = |located: &str| {
        doc(&commands(
            ARG_U8,
            &go(
                &argument("A", "U8"),
                &format!(
                    r#"<ArgumentRefEntry argumentRef="A"><LocationInContainerInBits referenceLocation="containerStart"{located}</LocationInContainerInBits></ArgumentRefEntry>"#
                ),
            ),
        ))
    };
    let (bundle, warnings) = import_with(&command(r#" value="40">"#), &accepting).unwrap();
    assert_eq!(
        bundle,
        import_with(&command("><FixedValue>40</FixedValue>"), &Options::new())
            .unwrap()
            .0
    );
    assert_eq!(warnings, vec![departure]);
}

/// A Variable string that says nothing of its size, a departure from XTCE,
/// is read as text that runs to the end of the packet where the import
/// accepts the departure, in telemetry and in commands, with a warning at
/// each; without it, each is one error naming the option. One with no
/// DynamicValue either is no departure, and invalid both ways.
#[test]
fn an_unsized_string_runs_to_the_end_where_the_import_accepts_it() {
    const READ: &str = "a variable string's DynamicValue reads _yamcs_ignore, and it has no \
                        LeadingSize or TerminationChar: read as text that runs to the end of the \
                        packet, as the import's departures allow; XTCE has no way to say so";
    const REFUSED: &str = "a variable string's DynamicValue reads _yamcs_ignore, which gives no \
                           size, and it has no LeadingSize or TerminationChar to end it. To read \
                           it as text that runs to the end of the packet, accept the departure \
                           unsized_string in the import's options";
    let accepting = Options::new().with_departures([Departure::UnsizedString]);
    let size =
        r#"<DynamicValue><ParameterInstanceRef parameterRef="_yamcs_ignore"/></DynamicValue>"#;
    let string = |role: &str, size: &str| {
        format!(
            r#"<String{role}Type name="Text"><StringDataEncoding encoding="US-ASCII"><Variable>{size}</Variable></StringDataEncoding></String{role}Type>"#
        )
    };
    let packet = |size: &str, entries: &str| {
        doc(&telemetry(
            &format!("{U8}{}", string("Parameter", size)),
            &format!(
                "{}{}{}",
                param("A", "U8"),
                param("S", "Text"),
                param("B", "U8")
            ),
            &container("P", entries),
        ))
    };
    let said = |severity, code: &str, message: &str| {
        vec![(severity, code.to_string(), message.to_string())]
    };

    let sets_of =
        |bundle: &Value| built(&validate(read_bundle_value(bundle).unwrap().value).unwrap());

    // Last in its packet, it's an IR 2.0 set.
    let text = packet(size, &(entry("A") + &entry("S")));
    let (bundle, warnings) = import_with(&text, &accepting).unwrap();
    let read_as = json!({ "kind": "field", "name": "S", "type": "string", "text": "ascii",
                          "length": { "kind": "remaining" }, "canonical": "sat.s" });
    assert_eq!(bundle["sets"][0]["packets"][0]["entries"][1], read_as);
    assert_eq!(bundle["mdl_version"], "2.0");
    let unused = "parameter /Sat/B is in no packet, so it isn't imported";
    assert_eq!(
        warnings,
        [
            said(Severity::Warning, "xtce.departure", READ),
            said(Severity::Warning, "xtce.ignored", unused),
        ]
        .concat()
    );
    let sets = sets_of(&bundle);
    assert_eq!(
        decoded_values(&sets, b"\x05hello").unwrap()[1],
        ("S".to_string(), "\"hello\"".to_string())
    );
    assert_eq!(
        import_with(&text, &Options::new())
            .unwrap_err()
            .into_iter()
            .filter(|(severity, ..)| *severity == Severity::Error)
            .collect::<Vec<_>>(),
        said(Severity::Error, "xtce.invalid", REFUSED)
    );

    // With an entry after it, which sits at the packet's end, it's IR 2.5.
    let trailed = packet(size, &(entry("A") + &entry("S") + &entry("B")));
    let (bundle, warnings) = import_with(&trailed, &accepting).unwrap();
    assert_eq!(bundle["mdl_version"], "2.5");
    assert_eq!(warnings, said(Severity::Warning, "xtce.departure", READ));
    let sets = sets_of(&bundle);
    let shown: Vec<String> = decoded_values(&sets, b"\x05hello\x07")
        .unwrap()
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    assert_eq!(shown, ["5", "\"hello\"", "7"]);

    // An argument's, read in the packet it ends.
    let command = doc(&commands(
        &format!("{ARG_U8}{}", string("Argument", size)),
        &go(&argument("A", "Text"), &argument_entry("A")),
    ));
    let (bundle, warnings) = import_with(&command, &accepting).unwrap();
    let written = bundle["sets"][0]["commands"][0]["entries"]
        .as_array()
        .and_then(|entries| entries.last())
        .unwrap();
    assert_eq!(written["length"], json!({ "kind": "remaining" }));
    assert_eq!(written["argument"], "a");
    assert_eq!(warnings, said(Severity::Warning, "xtce.departure", READ));
    // Accepting another departure doesn't accept this one, nor this that.
    let other = Options::new().with_departures([Departure::LocationValue]);
    for options in [&Options::new(), &other] {
        assert_eq!(
            import_with(&command, options).unwrap_err(),
            said(Severity::Error, "xtce.invalid", REFUSED)
        );
    }
    let located = located_aim(|bits| format!(r#" value="{bits}">"#));
    assert_eq!(
        import_with(&located, &accepting).unwrap_err(),
        import_with(&located, &Options::new()).unwrap_err()
    );

    // A terminator or a size tag ends it, which is no departure.
    let ended = format!("{size}<TerminationChar>00</TerminationChar>");
    let text = packet(&ended, &(entry("A") + &entry("S") + &entry("B")));
    let (bundle, warnings) = import_with(&text, &accepting).unwrap();
    assert_eq!(
        bundle["sets"][0]["packets"][0]["entries"][1]["length"]["kind"],
        "terminator"
    );
    assert_eq!(warnings, []);
    // Nothing at all is no more than XTCE leaves out of one.
    let bare = packet("", &(entry("A") + &entry("S") + &entry("B")));
    for options in [&accepting, &Options::new()] {
        assert_eq!(
            import_with(&bare, options).unwrap_err(),
            said(
                Severity::Error,
                "xtce.invalid",
                "a variable string has a DynamicValue, a LeadingSize or a TerminationChar"
            )
        );
    }
}

/// Only a packet has an end to run to, and once: an unsized string in the
/// records of an array, or before another, is refused by validation. An
/// aggregate's members are fields of the packet (§4), so one can end it.
#[test]
fn an_unsized_string_is_only_a_packets() {
    let accepting = Options::new().with_departures([Departure::UnsizedString]);
    let string = r#"<StringParameterType name="Text"><StringDataEncoding><Variable><DynamicValue><ParameterInstanceRef parameterRef="_yamcs_ignore"/></DynamicValue></Variable></StringDataEncoding></StringParameterType>"#;
    let refused = |types: &str, params: &str, entries: &str| -> Vec<String> {
        let text = doc(&telemetry(
            &format!("{U8}{string}{types}"),
            params,
            &container("P", entries),
        ));
        let mut sources = Sources::new();
        sources.add("sat.xml", text.as_str());
        let parsed = read(sources.iter(), &accepting).unwrap();
        match validate(parsed.bundle) {
            Ok(_) => Vec::new(),
            Err(diagnostics) => diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code.as_str().to_string())
                .collect(),
        }
    };
    let aggregate = r#"<AggregateParameterType name="Pair"><MemberList><Member name="n" typeRef="U8"/><Member name="s" typeRef="Text"/></MemberList></AggregateParameterType>"#;
    let pairs = array_of("Pairs", "Pair", &[dimension(&fixed(0), &fixed(1))]);
    assert_eq!(
        refused(aggregate, &param("X", "Pair"), &entry("X")),
        [""; 0]
    );
    assert_eq!(
        refused(
            &format!("{aggregate}{pairs}"),
            &param("X", "Pairs"),
            &entry("X")
        ),
        ["reads_to_end"]
    );
    assert_eq!(
        refused(
            "",
            &(param("S", "Text") + &param("T", "Text")),
            &(entry("S") + &entry("T"))
        ),
        ["reads_to_end"]
    );
}

/// Accepted or not, a `value` attribute with a child gives two locations,
/// and one that isn't a place is refused as a FixedValue's would be.
#[test]
fn a_location_value_attribute_with_no_one_reading_is_refused() {
    let accepting = Options::new().with_departures([Departure::LocationValue]);
    let one_error_with = |text: &str| {
        let errors: Vec<_> = import_with(text, &accepting)
            .unwrap_err()
            .into_iter()
            .filter(|(severity, ..)| *severity == Severity::Error)
            .map(|(_, code, message)| (code, message))
            .collect();
        assert_eq!(errors.len(), 1, "{errors:#?}");
        errors.into_iter().next().unwrap()
    };
    for (located, code, message) in [
        (
            r#" value="0"><FixedValue>0</FixedValue>"#,
            "xtce.invalid",
            "LocationInContainerInBits has a value attribute and a FixedValue: XTCE gives a \
             location once, in its child",
        ),
        (
            r#" value="0"><DynamicValue><ParameterInstanceRef parameterRef="Pan"/></DynamicValue>"#,
            "xtce.invalid",
            "LocationInContainerInBits has a value attribute and a DynamicValue: XTCE gives a \
             location once, in its child",
        ),
        (
            r#" value="eight">"#,
            "xtce.invalid",
            "value is \"eight\", not an integer",
        ),
        (
            r#" value="-8">"#,
            "xtce.unsupported",
            "-8 isn't a bit position MDL can place an entry at",
        ),
    ] {
        let text = located_aim(|bits| {
            if bits == 32 {
                located.to_string()
            } else {
                format!("><FixedValue>{bits}</FixedValue>")
            }
        });
        assert_eq!(
            one_error_with(&text),
            (code.to_string(), message.to_string()),
            "{located}"
        );
    }
}

/// Each departure has one name, which reads back as it.
#[test]
fn departures_are_named_once() {
    let mut names = BTreeSet::new();
    for departure in Departure::ALL {
        assert!(names.insert(departure.name()), "{departure:?}");
        assert_eq!(Departure::from_name(departure.name()), Some(*departure));
    }
    assert_eq!(Departure::from_name("LocationValue"), None);
}

#[test]
fn locations_place_entries_from_the_packet_start() {
    let at = |reference: &str, bits: i64| {
        format!(
            r#"<ParameterRefEntry parameterRef="B"><LocationInContainerInBits referenceLocation="{reference}"><FixedValue>{bits}</FixedValue></LocationInContainerInBits></ParameterRefEntry>"#
        )
    };
    let params = format!("{}{}", param("A", "U8"), param("B", "U8"));
    let text = |entries: String| doc(&telemetry(U8, &params, &container("P", &entries)));
    let start = first_packet(&text(entry("A") + &at("containerStart", 16)));
    assert_eq!(start["entries"][1]["offset_bits"], 16);
    // Comments around a value are skipped.
    let commented = at("containerStart", 16).replace(
        "<FixedValue>16",
        "<FixedValue><!-- after A and a spare byte -->16",
    );
    let start = first_packet(&text(entry("A") + &commented));
    assert_eq!(start["entries"][1]["offset_bits"], 16);
    let after = first_packet(&text(entry("A") + &at("previousEntry", 4)));
    assert_eq!(
        after["entries"][1],
        json!({ "kind": "padding", "size_bits": 4 })
    );
    assert_eq!(
        one_problem(&text(entry("A") + &at("previousEntry", -4))),
        (
            "xtce.unsupported".into(),
            "an entry placed before the end of the previous one isn't supported".into()
        )
    );
    assert_eq!(
        one_problem(&text(entry("A") + &at("containerEnd", 8))).0,
        "xtce.unsupported"
    );
}

#[test]
fn an_absent_entry_at_a_fixed_place_is_followed_only_by_another() {
    let params = format!(
        "{}{}{}",
        param("A", "U8"),
        param("B", "U8"),
        param("C", "U8")
    );
    let conditional = r#"<ParameterRefEntry parameterRef="B">
        <LocationInContainerInBits referenceLocation="containerStart"><FixedValue>16</FixedValue></LocationInContainerInBits>
        <IncludeCondition><Comparison parameterRef="A" value="1"/></IncludeCondition></ParameterRefEntry>"#;
    let (code, message) = one_problem(&doc(&telemetry(
        U8,
        &params,
        &container("P", &format!("{}{conditional}{}", entry("A"), entry("C"))),
    )));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with(
            "B is included on a condition at a fixed location, and the next entry follows it"
        ),
        "{message}"
    );
    // An aggregate's members come and go together, so only what follows
    // the aggregate counts; padding before the next entry counts too.
    let pair = r#"<AggregateParameterType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="b" typeRef="U8"/></MemberList></AggregateParameterType>"#;
    let conditional_pair = r#"<ParameterRefEntry parameterRef="B">
        <LocationInContainerInBits referenceLocation="containerStart"><FixedValue>16</FixedValue></LocationInContainerInBits>
        <IncludeCondition><Comparison parameterRef="A" value="1"/></IncludeCondition></ParameterRefEntry>"#;
    let padded = r#"<ParameterRefEntry parameterRef="C"><LocationInContainerInBits><FixedValue>8</FixedValue></LocationInContainerInBits></ParameterRefEntry>"#;
    let params = format!(
        "{}{}{}",
        param("A", "U8"),
        param("B", "Pair"),
        param("C", "U8")
    );
    let text = |after: &str| {
        doc(&telemetry(
            &format!("{U8}{pair}"),
            &params,
            &container("P", &format!("{}{conditional_pair}{after}", entry("A"))),
        ))
    };
    assert_eq!(one_problem(&text(padded)).0, "xtce.unsupported");
    let alone = bundle(&text(&entry_at("C", 40)));
    assert_eq!(
        alone["sets"][0]["packets"][0]["entries"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn conditions_compare_earlier_fields_by_raw_value() {
    let mode = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList>
        <Enumeration value="0" label="OFF"/><Enumeration value="5" label="ON"/></EnumerationList></EnumeratedParameterType>"#;
    let types = format!("{mode}{U8}");
    let params = format!(
        "{}{}{}",
        param("M", "Mode"),
        param("N", "U8"),
        param("X", "U8")
    );
    let text = |condition: &str| {
        let conditional = format!(
            r#"<ParameterRefEntry parameterRef="X"><IncludeCondition>{condition}</IncludeCondition></ParameterRefEntry>"#
        );
        doc(&telemetry(
            &types,
            &params,
            &container("P", &format!("{}{}{conditional}", entry("M"), entry("N"))),
        ))
    };
    let when = |condition: &str| first_packet(&text(condition))["entries"][2]["when"].clone();
    assert_eq!(
        when(r#"<Comparison parameterRef="M" value="ON"/>"#),
        json!({ "kind": "compare", "field": "M", "op": "eq", "value": 5 })
    );
    assert_eq!(
        when(
            r#"<ComparisonList><Comparison parameterRef="M" value="5" useCalibratedValue="false"/>
               <Comparison parameterRef="N" comparisonOperator="&gt;=" value="0x10"/></ComparisonList>"#
        ),
        json!({ "kind": "all", "conditions": [
            { "kind": "compare", "field": "M", "op": "eq", "value": 5 },
            { "kind": "compare", "field": "N", "op": "ge", "value": 16 }
        ] })
    );
    assert_eq!(
        one_problem(&text(r#"<Comparison parameterRef="M" value="DIM"/>"#)),
        (
            "xtce.unsupported".into(),
            "this comparison of M can't be imported: \"DIM\" isn't one of its values (OFF, ON)"
                .into()
        )
    );
    assert_eq!(
        one_problem(&text(r#"<Comparison parameterRef="X" value="1"/>"#)),
        (
            "xtce.unsupported".into(),
            "X isn't a field decoded earlier in the packet, and MDL conditions compare only those"
                .into()
        )
    );
    assert_eq!(
        one_problem(&text("<BooleanExpression/>")),
        (
            "xtce.invalid".into(),
            "BooleanExpression holds conditions".into()
        )
    );
}

#[test]
fn restriction_criteria_become_identify_keys() {
    let params = format!("{}{}", param("Kind", "U8"), param("Sub", "U8"));
    let derived = |name: &str, base: &str, criteria: &str| {
        format!(
            r#"<SequenceContainer name="{name}"><EntryList/><BaseContainer containerRef="{base}"><RestrictionCriteria>{criteria}</RestrictionCriteria></BaseContainer></SequenceContainer>"#
        )
    };
    let base = r#"<SequenceContainer name="Base" abstract="true"><EntryList><ParameterRefEntry parameterRef="Kind"/><ParameterRefEntry parameterRef="Sub"/></EntryList></SequenceContainer>"#;
    let text = |containers: &str| doc(&telemetry(U8, &params, &format!("{base}{containers}")));
    let kind = |value: u8| format!(r#"<Comparison parameterRef="Kind" value="{value}"/>"#);
    let packets = bundle(&text(&format!(
        "{}{}",
        derived("A", "Base", &kind(1)),
        derived("B", "A", r#"<Comparison parameterRef="Sub" value="2"/>"#)
    )))["sets"][0]["packets"]
        .clone();
    assert_eq!(packets[0]["identify"], json!({ "Kind": 1 }));
    assert_eq!(packets[1]["identify"], json!({ "Kind": 1, "Sub": 2 }));
    // A derived container that contradicts its base never matches.
    assert_eq!(
        one_problem(&text(&format!(
            "{}{}",
            derived("A", "Base", &kind(1)),
            derived("B", "A", &kind(2))
        ))),
        (
            "xtce.invalid".into(),
            "this requires Kind to be 2, but a container above requires 1, so no packet matches"
                .into()
        )
    );
    assert_eq!(
        first_packet(&text(&derived(
            "A",
            "Base",
            r#"<Comparison parameterRef="Kind" comparisonOperator="!=" value="1"/>"#
        )))["identify"],
        json!({ "Kind": { "kind": "ne", "value": 1 } })
    );
    assert_eq!(
        one_problem(&text(&derived("A", "A", &kind(1)))),
        (
            "xtce.invalid".into(),
            "container A inherits from itself".into()
        )
    );
}

/// What criteria require of a field is a set of its values, written as
/// the form of identify key that holds it (spec/xtce.md §5).
#[test]
fn restriction_criteria_require_a_set_of_values() {
    let types = format!(
        r#"{U8}<IntegerParameterType name="U64" signed="false"><IntegerDataEncoding sizeInBits="64"/></IntegerParameterType>
           <IntegerParameterType name="SM" signed="true"><IntegerDataEncoding sizeInBits="8" encoding="signMagnitude"/></IntegerParameterType>"#
    );
    let params = format!(
        "{}{}{}",
        param("Kind", "U8"),
        param("Big", "U64"),
        param("Signed", "SM")
    );
    let base = format!(
        r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}{}{}</EntryList></SequenceContainer>"#,
        entry("Kind"),
        entry("Big"),
        entry("Signed")
    );
    let derived = |name: &str, on: &str, criteria: &str| {
        format!(
            r#"<SequenceContainer name="{name}"><EntryList/><BaseContainer containerRef="{on}"><RestrictionCriteria>{criteria}</RestrictionCriteria></BaseContainer></SequenceContainer>"#
        )
    };
    let text = |containers: &str| doc(&telemetry(&types, &params, &format!("{base}{containers}")));
    let is = |field: &str, op: &str, value: &str| {
        format!(r#"<Comparison parameterRef="{field}" comparisonOperator="{op}" value="{value}"/>"#)
    };
    let list = |comparisons: &[String]| {
        format!("<ComparisonList>{}</ComparisonList>", comparisons.concat())
    };
    let identify =
        |criteria: &str| valid(&text(&derived("P", "Base", criteria))).0[0]["identify"].clone();

    let compared = [
        ("&lt;", "10", json!({ "kind": "range", "max": 9 })),
        ("&lt;=", "10", json!({ "kind": "range", "max": 10 })),
        ("&gt;", "10", json!({ "kind": "range", "min": 11 })),
        ("&gt;=", "10", json!({ "kind": "range", "min": 10 })),
        // Every value but the lowest is every value but one, and only
        // the lowest is one value.
        ("&gt;=", "1", json!({ "kind": "ne", "value": 0 })),
        ("&lt;=", "0", json!(0)),
    ];
    for (op, value, expected) in compared {
        assert_eq!(
            identify(&is("Kind", op, value)),
            json!({ "Kind": expected }),
            "{op} {value}"
        );
    }
    // Bounds in a list are one range.
    assert_eq!(
        identify(&list(&[
            is("Kind", "&gt;=", "10"),
            is("Kind", "&lt;=", "20")
        ])),
        json!({ "Kind": { "kind": "range", "min": 10, "max": 20 } })
    );
    // A field's values are its type's at its size.
    assert_eq!(
        identify(&is("Big", "&gt;", "9223372036854775807")),
        json!({ "Big": { "kind": "range", "min": "9223372036854775808" } })
    );
    assert_eq!(
        identify(&is("Signed", "&gt;", "-127")),
        json!({ "Signed": { "kind": "ne", "value": -127 } })
    );
    // A set of values needs IR 2.6.
    let version =
        |criteria: &str| bundle(&text(&derived("P", "Base", criteria)))["mdl_version"].clone();
    assert_eq!(version(&is("Kind", "!=", "1")), "2.6");
    assert_eq!(version(&is("Kind", "==", "1")), "2.1");

    // A criterion every value meets isn't a key.
    let (json, warnings) = warned(&text(&derived("P", "Base", &is("Signed", "&gt;=", "-127"))));
    assert_eq!(json["sets"][0]["packets"][0].get("identify"), None);
    assert_eq!(
        warnings,
        [(
            "xtce.ignored".to_string(),
            "Signed holds -127 to 127, so this always holds, and Signed isn't an identify key"
                .to_string()
        )]
    );
    // One no value meets is an error, and so are criteria no value meets
    // together.
    assert_eq!(
        one_problem(&text(&derived("P", "Base", &is("Kind", "==", "300")))),
        (
            "xtce.invalid".into(),
            "Kind holds 0 to 255, so this comparison never holds".into()
        )
    );
    assert_eq!(
        one_problem(&text(&derived(
            "P",
            "Base",
            &list(&[is("Kind", "&lt;", "5"), is("Kind", "&gt;", "8")])
        ))),
        (
            "xtce.invalid".into(),
            "this requires Kind to be 9 to 255, but the criteria also require 0 to 4, so no \
             packet matches"
                .into()
        )
    );

    // Down the chain, each container's criteria narrow those above.
    let chain = |above: &str, below: &str| {
        let above = derived("A", "Base", above).replace(
            "<SequenceContainer ",
            r#"<SequenceContainer abstract="true" "#,
        );
        text(&format!("{above}{}", derived("B", "A", below)))
    };
    assert_eq!(
        valid(&chain(
            &is("Kind", "&gt;=", "10"),
            &is("Kind", "&lt;=", "20")
        ))
        .0[0]["identify"],
        json!({ "Kind": { "kind": "range", "min": 10, "max": 20 } })
    );
    assert_eq!(
        one_problem(&chain(&is("Kind", "&gt;=", "10"), &is("Kind", "==", "5"))),
        (
            "xtce.invalid".into(),
            "this requires Kind to be 5, but a container above requires 10 to 255, so no packet \
             matches"
                .into()
        )
    );
    // What a container above requires needn't be a key's set where those
    // below narrow it to one.
    let outside = format!(
        "<BooleanExpression><ORedConditions>{}{}</ORedConditions></BooleanExpression>",
        condition("Kind", "&lt;", "10"),
        condition("Kind", "&gt;", "20")
    );
    assert_eq!(
        valid(&chain(&outside, &is("Kind", "==", "5"))).0[0]["identify"],
        json!({ "Kind": 5 })
    );
    // Where those below can't be imported, what's required isn't known,
    // and only their problem is reported.
    assert_eq!(
        one_problem(&chain(
            &outside,
            r#"<Comparison parameterRef="Kind" value="5" instance="-1"/>"#
        ))
        .1,
        "a comparison with an earlier instance of a parameter isn't supported"
    );
    assert_eq!(
        one_problem(&chain(&outside, &is("Kind", "!=", "5"))),
        (
            "xtce.unsupported".into(),
            "identification by Kind being 0 to 4, 6 to 9 or 21 to 255 isn't supported: an MDL \
             identify key matches one value, values the criteria list, every value but one, or \
             one range"
                .into()
        )
    );
}

/// A fixed-size binary field's criteria are a bytes identify key (IR
/// 2.6): `==` one value, ORed `==` values listed, `!=` every value but
/// one, each read as Yamcs reads a binary value and written in lowercase
/// hex (spec/xtce.md §5).
#[test]
fn binary_criteria_become_bytes_keys() {
    let types = format!(
        r#"{U8}<BinaryParameterType name="Id4"><BinaryDataEncoding><SizeInBits><FixedValue>32</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>
           <BinaryParameterType name="Blob"><BinaryDataEncoding><SizeInBits><DynamicValue><ParameterInstanceRef parameterRef="Len"/><LinearAdjustment slope="8"/></DynamicValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>"#
    );
    let params = format!(
        "{}{}{}{}",
        param("Kind", "U8"),
        param("Id", "Id4"),
        param("Len", "U8"),
        param("Blob", "Blob")
    );
    let base = format!(
        r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}{}{}{}</EntryList></SequenceContainer>"#,
        entry("Kind"),
        entry("Id"),
        entry("Len"),
        entry("Blob")
    );
    let derived = |name: &str, on: &str, criteria: &str| {
        format!(
            r#"<SequenceContainer name="{name}"><EntryList/><BaseContainer containerRef="{on}"><RestrictionCriteria>{criteria}</RestrictionCriteria></BaseContainer></SequenceContainer>"#
        )
    };
    let text = |containers: &str| doc(&telemetry(&types, &params, &format!("{base}{containers}")));
    let is = |op: &str, value: &str| {
        format!(r#"<Comparison parameterRef="Id" comparisonOperator="{op}" value="{value}"/>"#)
    };
    let ored = |values: &[&str]| {
        let conditions: String = values
            .iter()
            .map(|value| {
                format!(
                    r#"<Condition><ParameterInstanceRef parameterRef="Id"/><ComparisonOperator>==</ComparisonOperator><Value>{value}</Value></Condition>"#
                )
            })
            .collect();
        format!(
            "<BooleanExpression><ORedConditions>{conditions}</ORedConditions></BooleanExpression>"
        )
    };
    let identify =
        |criteria: &str| valid(&text(&derived("P", "Base", criteria))).0[0]["identify"].clone();

    // Either case, an odd count of digits read with a leading 0, written
    // in lowercase.
    assert_eq!(identify(&is("==", "0A0b0C0d")), json!({ "Id": "0a0b0c0d" }));
    assert_eq!(identify(&is("==", "a0b0c0d")), json!({ "Id": "0a0b0c0d" }));
    assert_eq!(
        identify(&is("!=", "0a0b0c0d")),
        json!({ "Id": { "kind": "ne", "value": "0a0b0c0d" } })
    );
    assert_eq!(
        identify(&ored(&["0A0B0C0D", "01020304"])),
        json!({ "Id": { "kind": "in", "values": ["01020304", "0a0b0c0d"] } })
    );
    // A binary value is its raw value, so useCalibratedValue changes
    // nothing.
    assert_eq!(
        identify(&is("==", "0a0b0c0d").replace("/>", r#" useCalibratedValue="false"/>"#)),
        json!({ "Id": "0a0b0c0d" })
    );
    // A bytes key needs IR 2.6, one value as much as a set.
    assert_eq!(
        bundle(&text(&derived("P", "Base", &is("==", "0a0b0c0d"))))["mdl_version"],
        "2.6"
    );

    // Bytes have no order.
    assert_eq!(
        one_problem(&text(&derived("P", "Base", &is("&lt;", "0a0b0c0d")))),
        (
            "xtce.unsupported".into(),
            "an ordering comparison of bytes field Id isn't supported: bytes have no order".into()
        )
    );
    assert_eq!(
        one_problem(&text(&derived("P", "Base", &is("==", "0x0a0b0c0d")))),
        (
            "xtce.invalid".into(),
            r#""0x0a0b0c0d" isn't hexadecimal digits, as a value of bytes field Id is"#.into()
        )
    );
    // A value of another length: == never holds, != always does.
    assert_eq!(
        one_problem(&text(&derived("P", "Base", &is("==", "0a0b")))),
        (
            "xtce.invalid".into(),
            "Id holds 4 bytes, and 0a0b is 2 bytes, so this comparison never holds".into()
        )
    );
    let (json, warnings) = warned(&text(&derived("P", "Base", &is("!=", "0a0b"))));
    assert_eq!(json["sets"][0]["packets"][0].get("identify"), None);
    assert_eq!(
        warnings,
        [(
            "xtce.ignored".to_string(),
            "Id holds any value of 4 bytes, so this always holds, and Id isn't an identify key"
                .to_string()
        )]
    );
    // Every value but two is no key's.
    assert_eq!(
        one_problem(&text(&derived(
            "P",
            "Base",
            &format!(
                "<ComparisonList>{}{}</ComparisonList>",
                is("!=", "0a0b0c0d"),
                is("!=", "01020304")
            )
        ))),
        (
            "xtce.unsupported".into(),
            "identification by Id being any value but 01020304 and 0a0b0c0d isn't supported: an \
             MDL identify key matches one value, values the criteria list, every value but one, \
             or one range"
                .into()
        )
    );
    // A size another parameter gives isn't a key's.
    assert_eq!(
        one_problem(&text(&derived(
            "P",
            "Base",
            r#"<Comparison parameterRef="Blob" value="0a"/>"#
        ))),
        (
            "xtce.unsupported".into(),
            "Blob doesn't hold a fixed number of bytes, and a bytes identify key does".into()
        )
    );

    // Down the chain, each container's criteria narrow those above.
    let chain = |above: &str, below: &str| {
        let above = derived("A", "Base", above).replace(
            "<SequenceContainer ",
            r#"<SequenceContainer abstract="true" "#,
        );
        text(&format!("{above}{}", derived("B", "A", below)))
    };
    assert_eq!(
        valid(&chain(&is("!=", "01020304"), &is("==", "0a0b0c0d"))).0[0]["identify"],
        json!({ "Id": "0a0b0c0d" })
    );
    assert_eq!(
        one_problem(&chain(&is("==", "01020304"), &is("==", "0a0b0c0d"))),
        (
            "xtce.invalid".into(),
            "this requires Id to be 0a0b0c0d, but a container above requires 01020304, so no \
             packet matches"
                .into()
        )
    );

    // A condition doesn't compare bytes.
    let included = doc(&telemetry(
        &types,
        &params,
        &container(
            "P",
            &format!(
                r#"{}<ParameterRefEntry parameterRef="Kind"><IncludeCondition><Comparison parameterRef="Id" value="0a0b0c0d"/></IncludeCondition></ParameterRefEntry>"#,
                entry("Id")
            ),
        ),
    ));
    assert_eq!(
        one_problem(&included),
        (
            "xtce.unsupported".into(),
            "a condition on bytes field Id isn't supported: MDL conditions don't compare bytes"
                .into()
        )
    );

    // Decoded, the key tells the two packets apart by their bytes.
    let sets = family_sets(&text(&format!(
        "{}{}",
        derived("A", "Base", &is("==", "0a0b0c0d")),
        derived("B", "Base", &is("==", "01020304"))
    )));
    let ground = "2026-06-01T12:00:00Z".parse().unwrap();
    let packet = |id: [u8; 4]| {
        let payload = [&[9][..], &id, &[1, 0xff]].concat();
        sets.decode(
            &Message::new(Payload::Binary(&payload), ground),
            &sat_bindings(),
        )
        .map(|decoded| decoded.packet.name.clone())
        .map_err(|e| e.code())
    };
    assert_eq!(packet([0x0a, 0x0b, 0x0c, 0x0d]), Ok("A".to_string()));
    assert_eq!(packet([1, 2, 3, 4]), Ok("B".to_string()));
    assert_eq!(packet([1, 2, 3, 5]), Err("no_packet"));
}

/// An integer a JSON reader can't hold exactly, past ±(2^53 − 1), is
/// written as a string, in an identify key and a condition alike.
#[test]
fn integers_past_two_to_the_53_are_strings_in_keys_and_conditions() {
    let types = r#"<IntegerParameterType name="U64" signed="false"><IntegerDataEncoding sizeInBits="64"/></IntegerParameterType>
        <IntegerParameterType name="I64" signed="true"><IntegerDataEncoding sizeInBits="64" encoding="twosComplement"/></IntegerParameterType>"#;
    let params = format!(
        "{}{}{}",
        param("Big", "U64"),
        param("Wide", "I64"),
        param("X", "U64")
    );
    let text = |criteria: &str, condition: &str| {
        doc(&telemetry(
            types,
            &params,
            &format!(
                r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList><ParameterRefEntry parameterRef="X"><IncludeCondition>{condition}</IncludeCondition></ParameterRefEntry></EntryList>
                   <BaseContainer containerRef="Base"><RestrictionCriteria>{criteria}</RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry("Big"),
                entry("Wide")
            ),
        ))
    };
    let (packets, _) = valid(&text(
        r#"<Comparison parameterRef="Big" value="9007199254740993"/>"#,
        r#"<Comparison parameterRef="Wide" comparisonOperator="!=" value="-9007199254740993"/>"#,
    ));
    assert_eq!(packets[0]["identify"], json!({ "Big": "9007199254740993" }));
    assert_eq!(
        packets[0]["entries"][2]["when"],
        json!({ "kind": "compare", "field": "Wide", "op": "ne", "value": "-9007199254740993" })
    );
    // A set narrowed to one value is that value.
    let (packets, _) = valid(&text(
        r#"<Comparison parameterRef="Wide" comparisonOperator="&gt;" value="9223372036854775806"/>"#,
        r#"<Comparison parameterRef="Big" value="1"/>"#,
    ));
    assert_eq!(
        packets[0]["identify"],
        json!({ "Wide": "9223372036854775807" })
    );
}

/// A compared value past an i64's end, which a uint64 field holds, is read
/// whole: in an identify key, a condition and a command's constant.
#[test]
fn compared_values_reach_the_top_of_a_uint64() {
    let top = "18446744073709551615";
    let types = r#"<IntegerParameterType name="U64" signed="false"><IntegerDataEncoding sizeInBits="64"/></IntegerParameterType>"#;
    let params = format!("{}{}", param("Big", "U64"), param("X", "U64"));
    let text = doc(&telemetry(
        types,
        &params,
        &format!(
            r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
               <SequenceContainer name="P"><EntryList><ParameterRefEntry parameterRef="X"><IncludeCondition><Comparison parameterRef="Big" comparisonOperator="!=" value="{top}"/></IncludeCondition></ParameterRefEntry></EntryList>
               <BaseContainer containerRef="Base"><RestrictionCriteria><Comparison parameterRef="Big" comparisonOperator="&gt;=" value="18446744073709551614"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
            entry("Big")
        ),
    ));
    let (packets, _) = valid(&text);
    assert_eq!(
        packets[0]["identify"],
        json!({ "Big": { "kind": "range", "min": "18446744073709551614" } })
    );
    assert_eq!(
        packets[0]["entries"][1]["when"],
        json!({ "kind": "compare", "field": "Big", "op": "ne", "value": top })
    );
    let metas = format!(
        r#"<MetaCommand name="Base" abstract="true"><CommandContainer name="Base"><EntryList><ParameterRefEntry parameterRef="Big"/></EntryList></CommandContainer></MetaCommand>
           <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"/>
             <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria><ComparisonList><Comparison parameterRef="Big" value="{top}"/></ComparisonList></RestrictionCriteria></BaseContainer></CommandContainer>
           </MetaCommand>"#
    );
    let text = doc(&format!(
        "<TelemetryMetaData><ParameterTypeSet>{types}</ParameterTypeSet><ParameterSet>{}</ParameterSet></TelemetryMetaData>{}",
        param("Big", "U64"),
        commands("", &metas)
    ));
    assert_eq!(
        bundle(&text)["sets"][0]["commands"][0]["entries"][0]["value"],
        top
    );
    let (_, result) = import_all(&[("sat.xml", &text)]);
    validate(result.unwrap().bundle).unwrap();
    // A value past every field's is refused, where it's read.
    let past = |value: &str| {
        doc(&telemetry(
            types,
            &params,
            &container(
                "P",
                &format!(
                    r#"{}<ParameterRefEntry parameterRef="X"><IncludeCondition><Comparison parameterRef="Big" value="{value}"/></IncludeCondition></ParameterRefEntry>"#,
                    entry("Big")
                ),
            ),
        ))
    };
    for value in [
        "18446744073709551616",
        "-9223372036854775809",
        "1267650600228229401496703205376",
    ] {
        assert_eq!(
            one_problem(&past(value)),
            (
                "xtce.unsupported".into(),
                format!(
                    "this comparison of Big can't be imported: {value} is outside -2^63 to 2^64 \
                     - 1, the values a 64-bit field holds"
                )
            )
        );
    }
}

/// Restriction criteria on one field, for the property below.
#[derive(Debug, Clone)]
enum Criterion {
    Compare(&'static str, i64),
    All(Vec<Criterion>),
    Any(Vec<Criterion>),
}

impl Criterion {
    fn xml(&self) -> String {
        let each = |criteria: &[Criterion]| criteria.iter().map(Criterion::xml).collect::<String>();
        match self {
            Criterion::Compare(op, value) => {
                condition("K", &op.replace('<', "&lt;"), &value.to_string())
            }
            Criterion::All(criteria) => {
                format!("<ANDedConditions>{}</ANDedConditions>", each(criteria))
            }
            Criterion::Any(criteria) => {
                format!("<ORedConditions>{}</ORedConditions>", each(criteria))
            }
        }
    }

    /// The values of a 4-bit field it holds for; `None` where it, or a
    /// comparison or AND in it, holds for none.
    fn holds(&self) -> Option<BTreeSet<i64>> {
        let held: BTreeSet<i64> = match self {
            Criterion::Compare(op, value) => (0..16)
                .filter(|v| match *op {
                    "==" => v == value,
                    "!=" => v != value,
                    "<" => v < value,
                    "<=" => v <= value,
                    ">" => v > value,
                    _ => v >= value,
                })
                .collect(),
            Criterion::All(criteria) => {
                let mut all: BTreeSet<i64> = (0..16).collect();
                for criterion in criteria {
                    all = all.intersection(&criterion.holds()?).copied().collect();
                }
                all
            }
            Criterion::Any(criteria) => {
                let mut any = BTreeSet::new();
                for criterion in criteria {
                    any.extend(criterion.holds()?);
                }
                any
            }
        };
        (!held.is_empty()).then_some(held)
    }
}

fn criterion() -> impl Strategy<Value = Criterion> {
    let compare = (
        prop::sample::select(vec!["==", "!=", "<", "<=", ">", ">="]),
        -1_i64..=16,
    )
        .prop_map(|(op, value)| Criterion::Compare(op, value));
    compare.prop_recursive(3, 12, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 1..=3).prop_map(Criterion::All),
            prop::collection::vec(inner, 1..=3).prop_map(Criterion::Any),
        ]
    })
}

proptest! {
    /// A packet imported from restriction criteria on a 4-bit field is
    /// decoded from exactly the values the criteria hold for. Criteria
    /// holding for one value, one range or every value but one always
    /// import; others may be unsupported.
    #[test]
    fn an_imported_packet_is_identified_by_what_its_criteria_hold_for(criterion in criterion()) {
        let types = r#"<IntegerParameterType name="U4" signed="false"><IntegerDataEncoding sizeInBits="4"/></IntegerParameterType>"#;
        let params = format!("{}{}", param("K", "U4"), param("J", "U4"));
        let text = doc(&telemetry(
            types,
            &params,
            &format!(
                r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>
                   <BooleanExpression>{}</BooleanExpression></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry("K"),
                entry("J"),
                criterion.xml()
            ),
        ));
        let (_, result) = import_all(&[("sat.xml", &text)]);
        let errors: Vec<&'static str> = match &result {
            Ok(_) => Vec::new(),
            Err(diagnostics) => diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .map(|d| d.code)
                .collect(),
        };
        let Some(held) = criterion.holds() else {
            prop_assert!(!errors.is_empty() && errors.iter().all(|code| *code == "xtce.invalid"), "{errors:?}");
            return Ok(());
        };
        let all: BTreeSet<i64> = (0..16).collect();
        let others: Vec<i64> = all.difference(&held).copied().collect();
        let (low, high) = (held.first().copied().unwrap_or(0), held.last().copied().unwrap_or(0));
        let one_range = i64::try_from(held.len()).is_ok_and(|count| count == high - low + 1);
        let always_imports = one_range || others.len() == 1;
        if result.is_err() {
            prop_assert!(!always_imports, "{held:?}: {errors:?}");
            prop_assert!(errors.iter().all(|code| *code == "xtce.unsupported"), "{errors:?}");
            return Ok(());
        }
        let (sets, warnings) = family_sets_warned(&text);
        prop_assert_eq!(warnings.is_empty(), held != all, "{:?}", warnings);
        for k in 0..16_u8 {
            match raw_values(&sets, &[k << 4]) {
                Ok(_) => prop_assert!(held.contains(&i64::from(k)), "K = {} decoded", k),
                Err(code) => {
                    prop_assert_eq!(code, "no_packet");
                    prop_assert!(!held.contains(&i64::from(k)), "K = {} not decoded", k);
                }
            }
        }
    }
}

/// Restriction criteria on a 1-byte binary field, for the property below:
/// a comparison names its value's bytes and how they're spelled.
#[derive(Debug, Clone)]
enum ByteCriterion {
    Compare(&'static str, Vec<u8>, String),
    All(Vec<ByteCriterion>),
    Any(Vec<ByteCriterion>),
}

impl ByteCriterion {
    fn xml(&self) -> String {
        let each = |criteria: &[ByteCriterion]| {
            criteria.iter().map(ByteCriterion::xml).collect::<String>()
        };
        match self {
            ByteCriterion::Compare(op, _, spelled) => condition("B", op, spelled),
            ByteCriterion::All(criteria) => {
                format!("<ANDedConditions>{}</ANDedConditions>", each(criteria))
            }
            ByteCriterion::Any(criteria) => {
                format!("<ORedConditions>{}</ORedConditions>", each(criteria))
            }
        }
    }

    /// The bytes it holds for; `None` where it, or a comparison or AND in
    /// it, holds for none. A value of another length is no byte.
    fn holds(&self) -> Option<BTreeSet<u8>> {
        let held: BTreeSet<u8> = match self {
            ByteCriterion::Compare(op, value, _) => (0..=255_u8)
                .filter(|b| (value.as_slice() == [*b]) == (*op == "=="))
                .collect(),
            ByteCriterion::All(criteria) => {
                let mut all: BTreeSet<u8> = (0..=255).collect();
                for criterion in criteria {
                    all = all.intersection(&criterion.holds()?).copied().collect();
                }
                all
            }
            ByteCriterion::Any(criteria) => {
                let mut any = BTreeSet::new();
                for criterion in criteria {
                    any.extend(criterion.holds()?);
                }
                any
            }
        };
        (!held.is_empty()).then_some(held)
    }
}

/// `==` or `!=` one of a few bytes, so comparisons meet, spelled in
/// either case or with one digit, or now and then two bytes.
fn byte_criterion() -> impl Strategy<Value = ByteCriterion> {
    let value = prop_oneof![
        6 => (0_u8..6, 0_u8..3).prop_map(|(b, spelling)| {
            let spelled = match spelling {
                0 => format!("{b:02x}"),
                1 => format!("{b:02X}"),
                _ => format!("{b:x}"),
            };
            (vec![b], spelled)
        }),
        1 => Just((vec![0, 0], "0000".to_string())),
    ];
    let compare = (prop::sample::select(vec!["==", "!="]), value)
        .prop_map(|(op, (value, spelled))| ByteCriterion::Compare(op, value, spelled));
    compare.prop_recursive(3, 12, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 1..=3).prop_map(ByteCriterion::All),
            prop::collection::vec(inner, 1..=3).prop_map(ByteCriterion::Any),
        ]
    })
}

proptest! {
    /// A packet imported from restriction criteria on a 1-byte binary
    /// field is decoded from exactly the bytes the criteria hold for.
    /// Values `==` names import as one value or a list, every value but
    /// one as `ne`, every value as no key; every value but two or more is
    /// unsupported.
    #[test]
    fn an_imported_packet_is_identified_by_the_bytes_its_criteria_hold_for(
        criterion in byte_criterion(),
    ) {
        let types = r#"<BinaryParameterType name="Byte"><BinaryDataEncoding><SizeInBits><FixedValue>8</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>"#;
        let text = doc(&telemetry(
            types,
            &param("B", "Byte"),
            &format!(
                r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>
                   <BooleanExpression>{}</BooleanExpression></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry("B"),
                criterion.xml()
            ),
        ));
        let (_, result) = import_all(&[("sat.xml", &text)]);
        let errors: Vec<&'static str> = match &result {
            Ok(_) => Vec::new(),
            Err(diagnostics) => diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .map(|d| d.code)
                .collect(),
        };
        let Some(held) = criterion.holds() else {
            prop_assert!(!errors.is_empty() && errors.iter().all(|code| *code == "xtce.invalid"), "{errors:?}");
            return Ok(());
        };
        // Six bytes are ever named, so a set of more is every value but
        // those it leaves out.
        let imports = held.len() <= 6 || held.len() >= 255;
        if result.is_err() {
            prop_assert!(!imports, "{held:?}: {errors:?}");
            prop_assert!(errors.iter().all(|code| *code == "xtce.unsupported"), "{errors:?}");
            return Ok(());
        }
        prop_assert!(imports, "{:?} imported", held);
        let (sets, warnings) = family_sets_warned(&text);
        prop_assert_eq!(warnings.is_empty(), held.len() < 256, "{:?}", warnings);
        let ground = "2026-06-01T12:00:00Z".parse().unwrap();
        for b in 0..=255_u8 {
            let payload = [b];
            let decoded = sets.decode(&Message::new(Payload::Binary(&payload), ground), &sat_bindings());
            match decoded {
                Ok(_) => prop_assert!(held.contains(&b), "B = {:02x} decoded", b),
                Err(error) => {
                    prop_assert_eq!(error.code(), "no_packet");
                    prop_assert!(!held.contains(&b), "B = {:02x} not decoded", b);
                }
            }
        }
    }
}

#[test]
fn what_mdl_cant_represent_is_an_error() {
    let cases = [
        (
            r#"<AbsoluteTimeParameterType name="T"><Encoding><BinaryDataEncoding><SizeInBits><FixedValue>48</FixedValue></SizeInBits></BinaryDataEncoding></Encoding><ReferenceTime><Epoch>TAI</Epoch></ReferenceTime></AbsoluteTimeParameterType>"#,
            "an absolute time in a BinaryDataEncoding isn't supported: MDL holds one as an integer \
             or float count",
        ),
        (
            r#"<IntegerParameterType name="T"><IntegerDataEncoding sizeInBits="8" encoding="BCD"/></IntegerParameterType>"#,
            "BCD integers aren't supported: MDL reads unsigned, two's complement, sign-magnitude \
             and ones' complement",
        ),
        (
            r#"<FloatParameterType name="T"><FloatDataEncoding sizeInBits="32" encoding="MILSTD_1750A"/></FloatParameterType>"#,
            "MILSTD_1750A floats aren't supported: MDL reads IEEE 754",
        ),
        (
            r#"<IntegerParameterType name="T"><IntegerDataEncoding sizeInBits="8" bitOrder="leastSignificantBitFirst"/></IntegerParameterType>"#,
            "least significant bit first isn't supported: an import's family numbers bits from \
             the most significant",
        ),
        (
            r#"<FloatParameterType name="T"><IntegerDataEncoding sizeInBits="8"><DefaultCalibrator><MathOperationCalibrator/></DefaultCalibrator></IntegerDataEncoding></FloatParameterType>"#,
            "math operation calibrators aren't supported",
        ),
        (
            r#"<IntegerParameterType name="T"><IntegerDataEncoding sizeInBits="8"><DefaultCalibrator><PolynomialCalibrator><Term coefficient="2" exponent="1"/></PolynomialCalibrator></DefaultCalibrator></IntegerDataEncoding></IntegerParameterType>"#,
            "an integer type with a calibrator: MDL's calibrations give floats, so the value \
             would change; make it a FloatParameterType",
        ),
        (
            r#"<FloatParameterType name="T"><IntegerDataEncoding sizeInBits="8"><DefaultCalibrator><SplineCalibrator order="2"><SplinePoint raw="0" calibrated="0"/><SplinePoint raw="1" calibrated="1"/></SplineCalibrator></DefaultCalibrator></IntegerDataEncoding></FloatParameterType>"#,
            "order 2 splines aren't supported: MDL interpolates flat (0) or linearly (1)",
        ),
        (
            r#"<StringParameterType name="T"><StringDataEncoding encoding="UTF-16"><SizeInBits><Fixed><FixedValue>64</FixedValue></Fixed></SizeInBits></StringDataEncoding></StringParameterType>"#,
            "UTF-16 text isn't supported: MDL reads UTF-8, US-ASCII and ISO-8859-1",
        ),
        (
            r#"<IntegerParameterType name="T" baseType="U8"><IntegerDataEncoding sizeInBits="8"/></IntegerParameterType>"#,
            "type inheritance (baseType) isn't supported; write the type out whole",
        ),
        (
            r#"<IntegerParameterType name="T" flavour="x"><IntegerDataEncoding sizeInBits="8"/></IntegerParameterType>"#,
            "IntegerParameterType T's attribute flavour isn't supported, so this can't be \
             imported faithfully",
        ),
    ];
    for (ty, message) in cases {
        let text = doc(&telemetry(
            &format!("{U8}{ty}"),
            &param("X", "T"),
            &container("P", &entry("X")),
        ));
        assert_eq!(
            one_problem(&text),
            ("xtce.unsupported".into(), message.into()),
            "{ty}"
        );
    }
    let entries = [(
        r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="more.xml"/>"#,
        "XInclude isn't supported; give the importer the included files instead",
    )];
    for (entry, message) in entries {
        let text = doc(&telemetry(U8, &param("X", "U8"), &container("P", entry)));
        assert_eq!(
            one_problem(&text),
            ("xtce.unsupported".into(), message.into()),
            "{entry}"
        );
    }
}

#[test]
fn what_doesnt_change_values_is_a_warning() {
    let types = format!(
        r#"{U8}<FloatParameterType name="Temp"><UnitSet><Unit>units:Becquerel</Unit></UnitSet>
             <IntegerDataEncoding sizeInBits="8" changeThreshold="1"/>
             <DefaultAlarm><StaticAlarmRanges><WarningRange maxInclusive="5"/></StaticAlarmRanges></DefaultAlarm></FloatParameterType>
           <BooleanParameterType name="Flag" oneStringValue="ON" zeroStringValue="OFF"><IntegerDataEncoding sizeInBits="8"/></BooleanParameterType>"#
    );
    let params = format!(
        r#"{}{}{}<Parameter name="Spare" parameterTypeRef="U8"><AliasSet><Alias nameSpace="ops" alias="SPARE"/></AliasSet></Parameter>"#,
        param("T", "Temp"),
        param("F", "Flag"),
        param("Unused", "U8")
    );
    let telemetry = telemetry(
        &types,
        &params,
        &container("P", &(entry("T") + &entry("F") + &entry("Spare"))),
    )
    .replace(
        "</TelemetryMetaData>",
        "<AlgorithmSet/></TelemetryMetaData>",
    );
    let text = doc(&format!(
        "<Header validationStatus=\"Working\"/>{telemetry}\
         <CommandMetaData><CommandContainerSet/></CommandMetaData>"
    ));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap();
    let messages: Vec<String> = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(severity, code, _, message)| {
            assert_eq!(
                (severity, code.as_str()),
                (Severity::Warning, "xtce.ignored")
            );
            message
        })
        .collect();
    assert_eq!(
        messages,
        [
            "SpaceSystem Sat's Header isn't imported: MDL keeps no document header",
            "unit \"units:Becquerel\" isn't a UCUM code MDL knows, so it isn't imported; the \
             value is unchanged",
            "IntegerDataEncoding's changeThreshold isn't imported: MDL has no change thresholds",
            "type Flag's labels (ON, OFF) aren't imported: MDL booleans are true and false",
            "parameter /Sat/Unused is in no packet, so it isn't imported",
            "aliases in ops aren't imported: the import reads only the MDL namespace",
            "TelemetryMetaData's AlgorithmSet isn't imported: MDL decodes what packets carry, \
             not what algorithms compute",
            "CommandMetaData's CommandContainerSet isn't imported: command containers are \
             read inside meta-commands, as Yamcs reads them",
        ]
    );
}

#[test]
fn strings_and_bytes_keep_their_lengths_and_text_encodings() {
    let types = format!(
        r#"{U8}<StringParameterType name="Name"><StringDataEncoding encoding="US-ASCII"><SizeInBits><Fixed><FixedValue>32</FixedValue></Fixed></SizeInBits></StringDataEncoding></StringParameterType>
           <StringParameterType name="Note"><StringDataEncoding encoding="ISO-8859-1"><SizeInBits><TerminationChar>0A</TerminationChar></SizeInBits></StringDataEncoding></StringParameterType>
           <StringParameterType name="Buffer"><StringDataEncoding><SizeInBits><Fixed><FixedValue>64</FixedValue></Fixed><TerminationChar>00</TerminationChar></SizeInBits></StringDataEncoding></StringParameterType>
           <BinaryParameterType name="Blob"><BinaryDataEncoding><SizeInBits><FixedValue>24</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>"#
    );
    let params = format!(
        "{}{}{}{}",
        param("N", "Name"),
        param("M", "Note"),
        param("F", "Buffer"),
        param("B", "Blob")
    );
    let packet = first_packet(&doc(&telemetry(
        &types,
        &params,
        &container("P", &(entry("N") + &entry("M") + &entry("F") + &entry("B"))),
    )));
    assert_eq!(
        packet["entries"],
        json!([
            { "kind": "field", "name": "N", "type": "string", "text": "ascii",
              "length": { "kind": "fixed", "bytes": 4 }, "canonical": "sat.n" },
            { "kind": "field", "name": "M", "type": "string", "text": "latin1",
              "length": { "kind": "terminator", "byte": 10 }, "canonical": "sat.m" },
            { "kind": "field", "name": "F", "type": "string",
              "length": { "kind": "fixed", "bytes": 8, "terminator": 0 }, "canonical": "sat.f" },
            { "kind": "field", "name": "B", "type": "bytes",
              "length": { "kind": "fixed", "bytes": 3 }, "canonical": "sat.b" }
        ])
    );
}

#[test]
fn validation_problems_point_into_the_xtce() {
    // B at bit 4 overlaps A: the import is fine, and validation's overlap
    // is reported at B's entry.
    let params = format!("{}{}", param("A", "U8"), param("B", "U8"));
    let text = doc(&telemetry(
        U8,
        &params,
        &container("P", &format!("{}{}", entry("A"), entry_at("B", 4))),
    ));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap();
    let diagnostics = parsed.map.locate_all(&validate(parsed.bundle).unwrap_err());
    let shown = shown(&sources, &diagnostics);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    let span = diagnostics[0].span.unwrap();
    assert!(
        text[span.start..].starts_with(r#"<ParameterRefEntry parameterRef="B">"#),
        "{shown:#?}"
    );
}

#[test]
fn a_problem_in_a_shared_definition_is_reported_once() {
    let base = r#"<SequenceContainer name="Base" abstract="true"><EntryList><ParameterRefEntry parameterRef="Missing"/></EntryList></SequenceContainer>"#;
    let derived = |name: &str| {
        format!(
            r#"<SequenceContainer name="{name}"><EntryList/><BaseContainer containerRef="Base"/></SequenceContainer>"#
        )
    };
    let text = doc(&telemetry(
        U8,
        "",
        &format!("{base}{}{}", derived("A"), derived("B")),
    ));
    let found = problems(&text);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].0, "xtce.reference");
}

/// A container built on one that couldn't be imported reports nothing
/// about the missing container's fields: they're there in the XTCE, and
/// the real problem was reported.
#[test]
fn a_restriction_on_a_failed_containers_field_isnt_blamed() {
    let params = format!("{}{}", param("Kind", "U8"), param("Sub", "U8"));
    let containers = format!(
        "{}{}{}",
        r#"<SequenceContainer name="Base" abstract="true"><EntryList><ParameterRefEntry parameterRef="Kind"/></EntryList></SequenceContainer>"#,
        r#"<SequenceContainer name="A" abstract="true"><EntryList><ParameterRefEntry parameterRef="Sub"/></EntryList><BaseContainer containerRef="Base"><RestrictionCriteria><Comparison parameterRef="Kind" value="0" instance="-1"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
        r#"<SequenceContainer name="B"><EntryList/><BaseContainer containerRef="A"><RestrictionCriteria><Comparison parameterRef="Sub" value="2"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
    );
    assert_eq!(
        one_problem(&doc(&telemetry(U8, &params, &containers))).1,
        "a comparison with an earlier instance of a parameter isn't supported"
    );
}

/// Only the parameters a failed container holds go unblamed, in
/// restrictions, conditions and sizes alike; a reference to anything else
/// that isn't a field is reported, and so is one after a conflict, which
/// loses no fields.
#[test]
fn only_what_a_failed_container_holds_goes_unblamed() {
    let messages = |containers: &str, types: &str| {
        let params = ["Kind", "Sub", "Other", "X"]
            .map(|name| param(name, "U8"))
            .concat()
            + &param("Arr", "Some");
        let text = doc(&telemetry(types, &params, containers));
        let (sources, result) = import_all(&[("sat.xml", &text)]);
        let diagnostics = result.err().unwrap_or_default();
        shown(&sources, &diagnostics)
            .into_iter()
            .map(|(.., message)| message)
            .collect::<Vec<_>>()
    };
    let types = format!(
        "{U8}{}",
        array_type(
            "Some",
            "U8",
            r#"<DynamicValue><ParameterInstanceRef parameterRef="Sub"/><LinearAdjustment intercept="-1"/></DynamicValue>"#
        )
    );
    let base = r#"<SequenceContainer name="Base" abstract="true"><EntryList><ParameterRefEntry parameterRef="Kind"/></EntryList></SequenceContainer>"#;
    let sub = |name: &str, on: &str, criteria: &str, entries: &str| {
        let restriction = match criteria {
            "" => format!(r#"<BaseContainer containerRef="{on}"/>"#),
            criteria => format!(
                r#"<BaseContainer containerRef="{on}"><RestrictionCriteria>{criteria}</RestrictionCriteria></BaseContainer>"#
            ),
        };
        format!(
            r#"<SequenceContainer name="{name}"><EntryList>{entries}</EntryList>{restriction}</SequenceContainer>"#
        )
    };
    let is = |field: &str, op: &str, value: u8| {
        format!(r#"<Comparison parameterRef="{field}" comparisonOperator="{op}" value="{value}"/>"#)
    };
    let earlier = r#"<Comparison parameterRef="Kind" value="0" instance="-1"/>"#;
    let fails = sub("A", "Base", earlier, &entry("Sub")).replace(
        "<SequenceContainer ",
        r#"<SequenceContainer abstract="true" "#,
    );
    let refused = "a comparison with an earlier instance of a parameter isn't supported";
    let not_a_field = "Other isn't a field of the containers this one inherits from, and MDL \
                       identifies a packet by its own fields";

    // B1's key is A's field; B2's is in no container.
    let leaves = format!(
        "{base}{fails}{}{}",
        sub("B1", "A", &is("Sub", "==", 1), ""),
        sub("B2", "A", &is("Other", "==", 2), "")
    );
    assert_eq!(messages(&leaves, &types), [refused, not_a_field]);
    // A condition and a size read from A's field.
    let condition = r#"<ParameterRefEntry parameterRef="X"><IncludeCondition><Comparison parameterRef="Sub" value="1"/></IncludeCondition></ParameterRefEntry>"#;
    let both = format!(
        "{base}{fails}{}{}",
        sub("C", "A", "", condition),
        sub("D", "A", "", &entry("Arr"))
    );
    assert_eq!(messages(&both, &types), [refused]);
    // A conflict loses nothing, so E's key in no container is reported.
    let conflict = format!(
        "{base}{}{}{}",
        sub("A", "Base", &is("Kind", "==", 1), &entry("Sub")).replace(
            "<SequenceContainer ",
            r#"<SequenceContainer abstract="true" "#
        ),
        sub("B", "A", &is("Kind", "==", 2), "").replace(
            "<SequenceContainer ",
            r#"<SequenceContainer abstract="true" "#
        ),
        sub("E", "B", &is("Other", "==", 3), "")
    );
    assert_eq!(
        messages(&conflict, &types),
        [
            "this requires Kind to be 2, but a container above requires 1, so no packet matches",
            not_a_field
        ]
    );
}

/// A second SpaceSystem of a name, a root in another file or a sibling, is
/// reported and left out, like a second parameter of a name: imported too,
/// its contents would be reported colliding with the first's.
#[test]
fn a_second_spacesystem_of_a_name_is_left_out() {
    let body = telemetry(U8, &param("A", "U8"), &container("P", &entry("A")));
    let sat = doc(&body);
    let (sources, result) = import_all(&[("one.xml", &sat), ("two.xml", &sat)]);
    let found = shown(&sources, &result.unwrap_err());
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].1, "xtce.duplicate");
    assert_eq!(found[0].3, "two files have a root SpaceSystem named Sat");

    let sub = format!(r#"<SpaceSystem name="Sub">{body}</SpaceSystem>"#);
    assert_eq!(
        one_problem(&doc(&format!("{sub}{sub}"))),
        (
            "xtce.duplicate".to_string(),
            "/Sat has two SpaceSystems named Sub".to_string()
        )
    );
}

#[test]
fn names_shared_across_spacesystems_are_qualified() {
    // EPS and ADCS each have an HK container and a Status parameter.
    let sub = |name: &str| {
        format!(
            r#"<SpaceSystem name="{name}">{}</SpaceSystem>"#,
            telemetry(
                U8,
                &param("Status", "U8"),
                &container("HK", &entry("Status"))
            )
        )
    };
    let text = doc(&format!("{}{}", sub("EPS"), sub("ADCS")));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap();
    let packets = serde_json::to_value(&parsed.bundle.sets[0].packets).unwrap();
    assert_eq!(packets[0]["name"], "EPS_HK");
    assert_eq!(packets[0]["entries"][0]["name"], "EPS_Status");
    assert_eq!(packets[1]["name"], "ADCS_HK");
    assert_eq!(packets[1]["entries"][0]["name"], "ADCS_Status");
    // Each keeps what the document calls it (IR 2.5), the same for both.
    for packet in [&packets[0], &packets[1]] {
        assert_eq!(packet["vendor_name"], "HK");
        assert_eq!(packet["entries"][0]["vendor_name"], "Status");
    }
    assert_eq!(parsed.bundle.mdl_version.to_string(), "2.5");
    let messages: Vec<String> = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(_, code, _, message)| format!("{code} {message}"))
        .collect();
    assert_eq!(
        messages,
        [
            "xtce.renamed parameter /Sat/EPS/Status is field EPS_Status: another parameter is \
             also named Status",
            "xtce.renamed container /Sat/EPS/HK is packet EPS_HK: another container is also \
             named HK",
            "xtce.renamed parameter /Sat/ADCS/Status is field ADCS_Status: another parameter is \
             also named Status",
            "xtce.renamed container /Sat/ADCS/HK is packet ADCS_HK: another container is also \
             named HK",
        ]
    );
    // Validation finds no duplicate names (the two catch-all packets are
    // ambiguous, which is this document's own problem).
    let codes: Vec<_> = validate(parsed.bundle)
        .unwrap_err()
        .iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(codes, [mdl::diagnostics::Code::AmbiguousIdentify]);
    // A qualified name another container already has is still an error.
    let taken = doc(&format!(
        "{}{}{}",
        telemetry(U8, &param("X", "U8"), &container("EPS_HK", &entry("X"))),
        sub("EPS"),
        sub("ADCS")
    ));
    let (code, message) = one_error(&taken);
    assert_eq!(
        (code.as_str(), message.as_str()),
        ("xtce.name", "two packets are named EPS_HK")
    );
}

#[test]
fn a_parameter_is_in_a_packet_once() {
    let text = doc(&telemetry(
        U8,
        &param("A", "U8"),
        &container("P", &(entry("A") + &entry("A"))),
    ));
    assert_eq!(
        one_problem(&text),
        (
            "xtce.unsupported".into(),
            "/Sat/A is in this packet twice, and MDL maps a param from one entry per packet".into()
        )
    );
}

#[test]
fn a_wide_boolean_is_true_for_any_value_but_zero() {
    let types = format!(
        r#"{U8}<BooleanParameterType name="Wide"><IntegerDataEncoding sizeInBits="8"/></BooleanParameterType>
           <BooleanParameterType name="Bit"><IntegerDataEncoding sizeInBits="1"/></BooleanParameterType>"#
    );
    let params = format!(
        "{}{}{}",
        param("W", "Wide"),
        param("B", "Bit"),
        param("X", "U8")
    );
    let text = |condition: &str| {
        let conditional = format!(
            r#"<ParameterRefEntry parameterRef="X"><IncludeCondition>{condition}</IncludeCondition></ParameterRefEntry>"#
        );
        doc(&telemetry(
            &types,
            &params,
            &container(
                "P",
                &format!(
                    "{}{}<ParameterRefEntry parameterRef=\"B\"><LocationInContainerInBits><FixedValue>7</FixedValue></LocationInContainerInBits></ParameterRefEntry>{conditional}",
                    entry("W"),
                    ""
                ),
            ),
        ))
    };
    let when = |condition: &str| first_packet(&text(condition))["entries"][3]["when"].clone();
    let compare = |field: &str, op: &str, value: i64| json!({ "kind": "compare", "field": field, "op": op, "value": value });
    assert_eq!(
        when(r#"<Comparison parameterRef="W" value="True"/>"#),
        compare("W", "ne", 0)
    );
    assert_eq!(
        when(r#"<Comparison parameterRef="W" comparisonOperator="!=" value="true"/>"#),
        compare("W", "eq", 0)
    );
    assert_eq!(
        when(r#"<Comparison parameterRef="W" value="False"/>"#),
        compare("W", "eq", 0)
    );
    assert_eq!(
        when(r#"<Comparison parameterRef="B" value="True"/>"#),
        compare("B", "eq", 1)
    );
    // An identify key matches the same values.
    let identify = |name: &str, ty: &str, comparison: &str| {
        let text = doc(&telemetry(
            &types,
            &param(name, ty),
            &format!(
                r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>
                   {comparison}</RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry(name)
            ),
        ));
        valid(&text).0[0]["identify"].clone()
    };
    assert_eq!(
        identify(
            "W",
            "Wide",
            r#"<Comparison parameterRef="W" value="True"/>"#
        ),
        json!({ "W": { "kind": "ne", "value": 0 } })
    );
    assert_eq!(
        identify(
            "W",
            "Wide",
            r#"<Comparison parameterRef="W" comparisonOperator="!=" value="true"/>"#
        ),
        json!({ "W": 0 })
    );
    assert_eq!(
        identify(
            "B",
            "Bit",
            r#"<Comparison parameterRef="B" comparisonOperator="!=" value="False"/>"#
        ),
        json!({ "B": 1 })
    );
}

#[test]
fn a_label_on_several_values_means_any_of_them() {
    let mode = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList>
        <Enumeration value="0" label="OFF"/><Enumeration value="1" label="ON"/><Enumeration value="2" label="ON"/>
        </EnumerationList></EnumeratedParameterType>"#;
    let types = format!("{mode}{U8}");
    let params = format!("{}{}", param("M", "Mode"), param("X", "U8"));
    let packet = |op: &str| {
        let conditional = format!(
            r#"<ParameterRefEntry parameterRef="X"><IncludeCondition><Comparison parameterRef="M" comparisonOperator="{op}" value="ON"/></IncludeCondition></ParameterRefEntry>"#
        );
        first_packet(&doc(&telemetry(
            &types,
            &params,
            &container("P", &format!("{}{conditional}", entry("M"))),
        )))
    };
    let compare =
        |op: &str, value: i64| json!({ "kind": "compare", "field": "M", "op": op, "value": value });
    assert_eq!(
        packet("==")["entries"][1]["when"],
        json!({ "kind": "any", "conditions": [compare("eq", 1), compare("eq", 2)] })
    );
    assert_eq!(
        packet("!=")["entries"][1]["when"],
        json!({ "kind": "all", "conditions": [compare("ne", 1), compare("ne", 2)] })
    );
    // An identify key matches the same values, where one can.
    let identified = |op: &str| {
        doc(&telemetry(
            &types,
            &param("M", "Mode"),
            &format!(
                r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>
                   <Comparison parameterRef="M" comparisonOperator="{op}" value="ON"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry("M")
            ),
        ))
    };
    assert_eq!(
        valid(&identified("==")).0[0]["identify"],
        json!({ "M": { "kind": "in", "values": [1, 2] } })
    );
    assert_eq!(
        one_problem(&identified("!=")),
        (
            "xtce.unsupported".into(),
            "identification by M being 0 or 3 to 255 isn't supported: an MDL identify key \
             matches one value, values the criteria list, every value but one, or one range"
                .into()
        )
    );
}

#[test]
fn time_associations_are_errors() {
    let associated = r#"<ParameterRefEntry parameterRef="A"><TimeAssociation parameterRef="T"/></ParameterRefEntry>"#;
    assert_eq!(
        one_problem(&doc(&telemetry(
            U8,
            &param("A", "U8"),
            &container("P", associated)
        ))),
        (
            "xtce.unsupported".into(),
            "a time association isn't supported: it times the value by another parameter, and an \
             MDL sample takes its packet's time"
                .into()
        )
    );
    let properties = |inner: &str| {
        format!(
            r#"<Parameter name="A" parameterTypeRef="U8"><ParameterProperties>{inner}</ParameterProperties></Parameter>"#
        )
    };
    let text = |inner: &str| {
        doc(&telemetry(
            U8,
            &properties(inner),
            &container("P", &entry("A")),
        ))
    };
    assert_eq!(
        one_problem(&text(r#"<TimeAssociation parameterRef="T"/>"#)).0,
        "xtce.unsupported"
    );
}

/// Parameter `name` of `ty`, whose ValidityCondition holds `condition`.
fn valid_when(name: &str, ty: &str, condition: &str) -> String {
    param_with(
        name,
        ty,
        &format!(
            "<ParameterProperties><ValidityCondition>{condition}</ValidityCondition>\
             </ParameterProperties>"
        ),
    )
}

/// A Comparison of `param` with `value` by `op`, which isn't `<`, as
/// that would need escaping.
fn compared(param: &str, op: &str, value: &str) -> String {
    format!(r#"<Comparison parameterRef="{param}" comparisonOperator="{op}" value="{value}"/>"#)
}

/// A BooleanExpression of `levels` ANDedConditions, each in the one
/// before, around `OK == 1`.
fn nested_validity(levels: usize) -> String {
    nested_around(levels, "OK", "1")
}

/// A BooleanExpression of `levels` ANDedConditions, each in the one
/// before, around `param == value`.
fn nested_around(levels: usize, param: &str, value: &str) -> String {
    let mut condition = format!(
        "<Condition><ParameterInstanceRef parameterRef=\"{param}\"/>\
         <ComparisonOperator>==</ComparisonOperator><Value>{value}</Value></Condition>"
    );
    for _ in 0..levels {
        condition = format!("<ANDedConditions>{condition}</ANDedConditions>");
    }
    format!("<BooleanExpression>{condition}</BooleanExpression>")
}

/// One packet P of A, whose ValidityCondition is `condition`, then OK:
/// the bundle's version and A's entry, once it validates without a
/// warning.
fn validity_of_a(condition: &str) -> (Value, Value) {
    let text = doc(&telemetry(
        U8,
        &format!("{}{}", valid_when("A", "U8", condition), param("OK", "U8")),
        &container("P", &format!("{}{}", entry("A"), entry("OK"))),
    ));
    let (packets, _) = valid(&text);
    let (bundle, _) = import_with(&text, &Options::default()).unwrap();
    (
        bundle["mdl_version"].clone(),
        packets[0]["entries"][0].clone(),
    )
}

/// A ValidityCondition says when a value is valid. One that only says
/// its own parameter isn't some raw values, alone or in a ComparisonList,
/// is the field's sentinels, which need no newer IR.
#[test]
fn a_validity_condition_that_only_rules_out_values_gives_sentinels() {
    let (version, a) = validity_of_a(&compared("A", "!=", "255"));
    assert_eq!(version, "2.0");
    assert_eq!(a["invalid"], json!([255]));
    assert_eq!(a.get("invalid_when"), None);
    let list = format!(
        "<ComparisonList>{}{}{}</ComparisonList>",
        compared("A", "!=", "255"),
        compared("A", "!=", "0"),
        compared("A", "!=", "255")
    );
    assert_eq!(validity_of_a(&list).1["invalid"], json!([255, 0]));
    // An enumeration's label is its raw values.
    let mode = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="0" label="NONE"/><Enumeration value="1" label="ON"/><Enumeration value="9" label="NONE"/></EnumerationList></EnumeratedParameterType>"#;
    let text = doc(&telemetry(
        mode,
        &valid_when("M", "Mode", &compared("M", "!=", "NONE")),
        &container("P", &entry("M")),
    ));
    let (packets, _) = valid(&text);
    assert_eq!(packets[0]["entries"][0]["invalid"], json!([0, 9]));
}

/// Any other ValidityCondition is the field's `invalid_when`, not the
/// condition, which needs IR 2.6. It reads fields of the packet, before
/// or after the field, the field itself among them.
#[test]
fn any_other_validity_condition_is_when_its_field_has_no_reading() {
    let compare = |field: &str, op: &str, value: u64| json!({ "kind": "compare", "field": field, "op": op, "value": value });
    let not = |condition: Value| json!({ "kind": "not", "condition": condition });
    let (version, a) = validity_of_a(&compared("OK", "==", "1"));
    assert_eq!(version, "2.6");
    assert_eq!(a["invalid_when"], not(compare("OK", "eq", 1)));
    assert_eq!(a.get("invalid"), None);
    assert_eq!(
        validity_of_a(&compared("A", "==", "1")).1["invalid_when"],
        not(compare("A", "eq", 1))
    );
    // A bool field lists no sentinels: its own `!=` is when it has none.
    let flag = r#"<BooleanParameterType name="Flag"><IntegerDataEncoding sizeInBits="1"/></BooleanParameterType>
                  <IntegerParameterType name="U7" signed="false"><IntegerDataEncoding sizeInBits="7"/></IntegerParameterType>"#;
    let (packets, _) = valid(&doc(&telemetry(
        flag,
        &format!(
            "{}{}",
            valid_when("F", "Flag", &compared("F", "!=", "false")),
            param("Pad", "U7")
        ),
        &container("P", &format!("{}{}", entry("F"), entry("Pad"))),
    )));
    assert_eq!(packets[0]["entries"][0].get("invalid"), None);
    assert_eq!(
        packets[0]["entries"][0]["invalid_when"],
        not(compare("F", "ne", 0))
    );
    // Another field's `!=` says nothing of A's own values.
    assert_eq!(
        validity_of_a(&compared("OK", "!=", "1")).1["invalid_when"],
        not(compare("OK", "ne", 1))
    );
    // The `not` is a level of nesting, so an expression nests one level
    // less deep than an IncludeCondition's may.
    let (_, a) = validity_of_a(&nested_validity(30));
    assert_eq!(a["invalid_when"]["kind"], "not");
    let list = format!(
        "<ComparisonList>{}{}</ComparisonList>",
        compared("A", "!=", "255"),
        compared("OK", "==", "1")
    );
    assert_eq!(
        validity_of_a(&list).1["invalid_when"],
        not(
            json!({ "kind": "all", "conditions": [compare("A", "ne", 255), compare("OK", "eq", 1)] })
        )
    );
    let condition = |param: &str, op: &str, value: &str| {
        format!(
            "<Condition><ParameterInstanceRef parameterRef=\"{param}\"/>\
             <ComparisonOperator>{op}</ComparisonOperator><Value>{value}</Value></Condition>"
        )
    };
    let either = format!(
        "<BooleanExpression><ORedConditions>{}{}</ORedConditions></BooleanExpression>",
        condition("A", "!=", "0"),
        condition("OK", "==", "1")
    );
    assert_eq!(
        validity_of_a(&either).1["invalid_when"],
        not(
            json!({ "kind": "any", "conditions": [compare("A", "ne", 0), compare("OK", "eq", 1)] })
        )
    );
}

/// A ValidityCondition MDL can't say for a field is left out of it with
/// a warning, as every one was before MDL had them, so a document that
/// imported still does.
#[test]
fn a_validity_condition_mdl_cant_say_is_a_warning() {
    let warned = |params: &str, types: &str, containers: &str| {
        let text = doc(&telemetry(&format!("{U8}{types}"), params, containers));
        let (bundle, said) = import_with(&text, &Options::default()).unwrap();
        let messages: Vec<String> = said
            .into_iter()
            .map(|(severity, code, message)| {
                assert_eq!(
                    (severity, code.as_str()),
                    (Severity::Warning, "xtce.ignored")
                );
                message
            })
            .collect();
        (bundle["sets"][0]["packets"][0]["entries"].clone(), messages)
    };
    let of_a = "A's validity condition isn't imported for field A of container P";
    // A flag in another packet, one under a condition, and a value the
    // field never holds.
    let elsewhere = format!(
        "{}{}",
        container("P", &entry("A")),
        container("Q", &entry("OK"))
    );
    let (entries, said) = warned(
        &format!(
            "{}{}",
            valid_when("A", "U8", &compared("OK", "==", "1")),
            param("OK", "U8")
        ),
        "",
        &elsewhere,
    );
    assert_eq!(entries[0].get("invalid_when"), None);
    assert_eq!(
        said,
        [format!(
            "{of_a}: OK isn't a field always in the packet or embedded container the value is \
             in, and MDL reads a validity condition only on those"
        )]
    );
    let flagged = format!(
        r#"{}<ParameterRefEntry parameterRef="OK"><IncludeCondition>{}</IncludeCondition></ParameterRefEntry>{}"#,
        entry("B"),
        compared("B", "==", "1"),
        entry("A")
    );
    let (_, said) = warned(
        &format!(
            "{}{}{}",
            valid_when("A", "U8", &compared("OK", "==", "1")),
            param("OK", "U8"),
            param("B", "U8")
        ),
        "",
        &container("P", &flagged),
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with(&format!("{of_a}: OK isn't a field always")),
        "{said:?}"
    );
    let (entries, said) = warned(
        &valid_when("A", "U8", &compared("A", "!=", "300")),
        "",
        &container("P", &entry("A")),
    );
    assert_eq!(entries[0].get("invalid"), None);
    assert_eq!(
        said,
        [format!("{of_a}: A holds 0 to 255, so it's never 300")]
    );
    // Nested past MDL's bound, once under its `not`.
    let (_, said) = warned(
        &format!(
            "{}{}",
            valid_when("A", "U8", &nested_validity(31)),
            param("OK", "U8")
        ),
        "",
        &container("P", &format!("{}{}", entry("A"), entry("OK"))),
    );
    assert_eq!(
        said,
        [format!(
            "{of_a}: conditions nested more than 32 deep aren't supported: MDL bounds condition \
             nesting there"
        )]
    );
    // A label on several raw values is a level more, so at the deepest
    // level it's past the bound too.
    let mode = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="0" label="NONE"/><Enumeration value="9" label="NONE"/></EnumerationList></EnumeratedParameterType>"#;
    let labelled = |levels: usize| {
        format!(
            "{}{}",
            valid_when("A", "U8", &nested_around(levels, "M", "NONE")),
            param("M", "Mode")
        )
    };
    let both = container("P", &format!("{}{}", entry("A"), entry("M")));
    let (_, said) = warned(&labelled(30), mode, &both);
    assert_eq!(
        said,
        [format!(
            "{of_a}: conditions nested more than 32 deep aren't supported: MDL bounds condition \
             nesting there"
        )]
    );
    valid(&doc(&telemetry(
        &format!("{U8}{mode}"),
        &labelled(29),
        &both,
    )));
    // An ordering of a bool, which only its raw value could ask.
    let flag = r#"<BooleanParameterType name="Flag"><IntegerDataEncoding sizeInBits="1"/></BooleanParameterType>"#;
    let ordered = r#"<Comparison parameterRef="F" comparisonOperator=">" value="0" useCalibratedValue="false"/>"#;
    let (_, said) = warned(
        &format!("{}{}", valid_when("A", "U8", ordered), param("F", "Flag")),
        flag,
        &container("P", &format!("{}{}", entry("A"), entry("F"))),
    );
    assert_eq!(
        said,
        [format!(
            "{of_a}: an ordering comparison of bool field F isn't supported"
        )]
    );
    // By an algorithm.
    let (_, said) = warned(
        &valid_when("A", "U8", r#"<CustomAlgorithm name="Check"/>"#),
        "",
        &container("P", &entry("A")),
    );
    assert_eq!(
        said,
        [format!("{of_a}: validity by an algorithm isn't supported")]
    );
    // An array's.
    let (_, said) = warned(
        &format!(
            "{}{}",
            valid_when("A", "Pair", &compared("OK", "==", "1")),
            param("OK", "U8")
        ),
        &array_type("Pair", "U8", "<FixedValue>1</FixedValue>"),
        &container("P", &format!("{}{}", entry("A"), entry("OK"))),
    );
    assert_eq!(
        said,
        [
            "A's validity condition isn't imported for array A of container P: MDL marks a field as \
          having no reading, not an array"
        ]
    );
}

/// What can't have a reading to mark is a warning too: a checksum, or a
/// command field. A condition left out doesn't put what it names in a
/// packet, and one left out of many places is said once.
#[test]
fn a_validity_condition_left_out_is_said_once_for_each_cause() {
    let warnings = |text: &str| {
        let (_, said) = import_with(text, &Options::default()).unwrap();
        said.into_iter()
            .map(|(_, code, message)| format!("{code}: {message}"))
            .collect::<Vec<_>>()
    };
    let crc = r#"<CRC width="16" parameterRef="Crc16"><Polynomial>1021</Polynomial></CRC>"#;
    let checksum = checked(crc, &["Crc16"]).replace(
        &param("Crc16", "U16"),
        &valid_when("Crc16", "U16", &compared("Crc16", "!=", "0")),
    );
    assert_eq!(
        warnings(&checksum),
        [
            "xtce.ignored: Crc16's validity condition isn't imported for checksum Crc16 of \
          container P: a checksum is checked, and has no reading to mark"
        ]
    );
    let metas = r#"<MetaCommand name="Base" abstract="true"><CommandContainer name="Base"><EntryList><ParameterRefEntry parameterRef="Big"/></EntryList></CommandContainer></MetaCommand>
           <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"/>
             <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria><ComparisonList><Comparison parameterRef="Big" value="3"/></ComparisonList></RestrictionCriteria></BaseContainer></CommandContainer>
           </MetaCommand>"#;
    let command = doc(&format!(
        "<TelemetryMetaData><ParameterTypeSet>{U8}</ParameterTypeSet><ParameterSet>{}</ParameterSet></TelemetryMetaData>{}",
        valid_when("Big", "U8", &compared("Big", "!=", "0")),
        commands("", metas)
    ));
    assert_eq!(
        warnings(&command),
        [
            "xtce.ignored: Big's validity condition isn't imported for parameter entry Big of \
             meta-command Base: a command field always has a value"
        ]
    );
    // A on an abstract Base, under three packets, reads Z, in none.
    let base = r#"<SequenceContainer name="Base" abstract="true"><EntryList><ParameterRefEntry parameterRef="A"/></EntryList></SequenceContainer>"#;
    let on_base = |name: &str| {
        format!(
            r#"<SequenceContainer name="{name}"><EntryList/><BaseContainer containerRef="Base"/></SequenceContainer>"#
        )
    };
    let text = doc(&telemetry(
        U8,
        &format!(
            "{}{}",
            valid_when("A", "U8", &compared("Z", "==", "1")),
            param("Z", "U8")
        ),
        &format!("{base}{}{}{}", on_base("P1"), on_base("P2"), on_base("P3")),
    ));
    assert_eq!(
        warnings(&text),
        [
            "xtce.ignored: A's validity condition isn't imported for field A of container P1 and \
             2 more places: Z isn't a field always in the packet or embedded container the value \
             is in, and MDL reads a validity condition only on those",
            "xtce.ignored: parameter /Sat/Z is in no packet, so it isn't imported",
        ]
    );
}

/// A validity condition left out is said even where the import fails:
/// here, at the event time, two absolute times in the packets and no
/// time_parameter naming one.
#[test]
fn a_validity_condition_left_out_is_said_when_the_import_fails() {
    let clock = time_type(
        "Clock",
        r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
        &epoch("UNIX"),
    );
    let text = timed(
        &clock,
        &format!(
            "{}{}{}",
            param("Time", "Clock"),
            valid_when("Sent", "Clock", &compared("Z", "==", "1")),
            param("Z", "U8")
        ),
        &format!("{}{}", entry("Time"), entry("Sent")),
        "",
    );
    let said = import_with(&text, &Options::new()).unwrap_err();
    assert!(
        said.iter()
            .any(|(severity, code, _)| *severity == Severity::Error && code == "xtce.options"),
        "{said:#?}"
    );
    assert!(
        said.contains(&(
            Severity::Warning,
            "xtce.ignored".to_string(),
            "Sent's validity condition isn't imported for field Sent of container A and 1 more \
             place: Z isn't a field always in the packet or embedded container the value is in, \
             and MDL reads a validity condition only on those"
                .to_string()
        )),
        "{said:#?}"
    );
}

/// A packet's event time is read from every message: its sentinels say
/// when it has no reading, and a condition is a warning.
#[test]
fn an_event_times_validity_condition_gives_only_sentinels() {
    let clock = time_type(
        "Clock",
        r#"<Encoding scale="0.001"><IntegerDataEncoding sizeInBits="64"/></Encoding>"#,
        &epoch("UNIX"),
    );
    let timed_with = |condition: &str| {
        let text = timed(
            &clock,
            &valid_when("Time", "Clock", condition),
            &entry("Time"),
            "",
        );
        timed_bundle(&text, &Options::new())
    };
    let (bundle, warnings) = timed_with(&compared("Time", "!=", "0"));
    assert_eq!(warnings, Vec::<String>::new());
    let packet = &bundle["sets"][0]["packets"][0];
    assert_eq!(packet["time_field"], "Time");
    assert_eq!(packet["entries"][1]["invalid"], json!([0]));
    let (bundle, warnings) = timed_with(&compared("Id", "!=", "0"));
    for packet in bundle["sets"][0]["packets"].as_array().unwrap() {
        assert_eq!(packet["entries"][1].get("invalid_when"), None);
    }
    assert_eq!(
        warnings,
        [
            "xtce.ignored: Time's validity condition isn't imported for field Time of container A \
          and 1 more place: Time is the packet's event time, which says it has no reading only \
          by its own values"
        ]
    );
}

/// A field of an embedded container reads the container's fields; a
/// parameter in two packets is imported for each as each can take it.
#[test]
fn a_validity_condition_is_imported_for_each_place_the_value_is() {
    let params = format!(
        "{}{}",
        valid_when("A", "U8", &compared("OK", "==", "1")),
        param("OK", "U8")
    );
    let embedded = format!(
        r#"<SequenceContainer name="Inner" abstract="true"><EntryList>{}{}</EntryList></SequenceContainer>{}"#,
        entry("A"),
        entry("OK"),
        container("P", r#"<ContainerRefEntry containerRef="Inner"/>"#)
    );
    let (_, types) = valid(&doc(&telemetry(U8, &params, &embedded)));
    assert_eq!(
        types["Inner"]["entries"][0]["invalid_when"],
        json!({ "kind": "not",
                "condition": { "kind": "compare", "field": "OK", "op": "eq", "value": 1 } })
    );
    // Each field of an aggregate takes its parameter's.
    let pair = aggregate("Pair", &[("x", "U8"), ("y", "U8")], "");
    let (packets, _) = valid(&doc(&telemetry(
        &format!("{U8}{pair}"),
        &format!(
            "{}{}",
            valid_when("G", "Pair", &compared("OK", "==", "1")),
            param("OK", "U8")
        ),
        &container("P", &format!("{}{}", entry("G"), entry("OK"))),
    )));
    let entries = packets[0]["entries"].as_array().unwrap();
    let marked: Vec<&Value> = entries
        .iter()
        .filter(|entry| entry.get("invalid_when").is_some())
        .map(|entry| &entry["name"])
        .collect();
    assert_eq!(marked.len(), 2, "{entries:#?}");
    let two = format!(
        "{}{}",
        container("P", &format!("{}{}", entry("A"), entry("OK"))),
        container("Q", &entry("A"))
    );
    let (bundle, said) =
        import_with(&doc(&telemetry(U8, &params, &two)), &Options::default()).unwrap();
    let packets = &bundle["sets"][0]["packets"];
    assert!(packets[0]["entries"][0].get("invalid_when").is_some());
    assert_eq!(packets[1]["entries"][0].get("invalid_when"), None);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0]
            .2
            .starts_with("A's validity condition isn't imported for field A of container Q"),
        "{said:?}"
    );
}

#[test]
fn units_and_byte_orders_are_read_exactly() {
    let float = |unit: &str, encoding: &str| {
        format!(
            r#"<FloatParameterType name="T"><UnitSet>{unit}</UnitSet>{encoding}</FloatParameterType>"#
        )
    };
    let text = |ty: String| {
        doc(&telemetry(
            &ty,
            &param("X", "T"),
            &container("P", &entry("X")),
        ))
    };
    let sixteen = r#"<IntegerDataEncoding sizeInBits="16"/>"#;
    // Text split by a comment is one unit; plain unit attributes are fine.
    let unit = first_packet(&text(float(
        r#"<Unit power="1" factor="1" form="calibrated">m<!-- per -->/s</Unit>"#,
        sixteen,
    )))["entries"][0]["unit"]
        .clone();
    assert_eq!(unit, "m/s");
    let (code, message) = one_problem(&text(float("<Unit>C</Unit>", sixteen)));
    assert_eq!(code, "xtce.ignored");
    assert!(
        message.starts_with("unit \"C\" isn't imported: UCUM reads it as the coulomb"),
        "{message}"
    );
    let (code, message) = one_problem(&text(float("<Unit>G</Unit>", sixteen)));
    assert_eq!(code, "xtce.ignored");
    assert!(
        message.starts_with(
            "unit \"G\" isn't imported: UCUM reads it as the gauss, but XTCE documents often \
             mean standard gravity by it; write [g] for standard gravity"
        ),
        "{message}"
    );
    // In a product too, where Celsius can't be written as it is alone.
    let (code, message) = one_problem(&text(float("<Unit>C/min</Unit>", sixteen)));
    assert_eq!(
        (code.as_str(), message.as_str()),
        (
            "xtce.ignored",
            "unit \"C/min\" isn't imported: UCUM reads its C as the coulomb, but XTCE documents \
             often mean degrees Celsius by it; write K there, which is as large as a degree \
             Celsius (a coulomb can't be imported as C); the value is unchanged"
        )
    );
    assert_eq!(
        one_problem(&text(float(
            "",
            r#"<IntegerDataEncoding sizeInBits="12" byteOrder="leastSignificantByteFirst"/>"#
        ))),
        (
            "xtce.unsupported".into(),
            "a little-endian value of 12 bits isn't supported: MDL reads little-endian values \
             wider than a byte as whole bytes"
                .into()
        )
    );
    assert_eq!(
        one_problem(&text(float(
            "",
            r#"<IntegerDataEncoding sizeInBits="32"><ByteOrderList><Byte byteSignificance="0"/><Byte byteSignificance="1"/></ByteOrderList></IntegerDataEncoding>"#
        ))),
        (
            "xtce.invalid".into(),
            "a ByteOrderList names each byte of the value, and this one names 2 for 32 bits".into()
        )
    );
}

/// A unit in gauss makes the import state IR 2.6, in telemetry and in
/// commands, and a logarithmic one is kept as an annotation, which any
/// version has.
#[test]
fn gauss_needs_2_6_and_decibels_are_annotations() {
    let types = |unit: &str| {
        format!(
            r#"<FloatParameterType name="T"><UnitSet><Unit>{unit}</Unit></UnitSet><IntegerDataEncoding sizeInBits="16"/></FloatParameterType>"#
        )
    };
    let imported = |unit: &str| {
        let text = doc(&telemetry(
            &types(unit),
            &param("X", "T"),
            &container("P", &entry("X")),
        ));
        let (bundle, said) = import_with(&text, &Options::default()).unwrap();
        assert_eq!(said, [], "{unit}");
        let written = &bundle["sets"][0]["packets"][0]["entries"][0]["unit"];
        let (_, param) = bundle["catalog"]["params"]
            .as_object()
            .and_then(|params| params.iter().next())
            .unwrap();
        assert_eq!(&param["unit"], written);
        (bundle["mdl_version"].clone(), written.clone())
    };
    assert_eq!(imported("mG"), (json!("2.6"), json!("mG")));
    assert_eq!(imported("uT"), (json!("2.0"), json!("uT")));
    assert_eq!(imported("dBm"), (json!("2.0"), json!("{dBm}")));
    assert_eq!(imported("dB[mW]"), (json!("2.0"), json!("{dB[mW]}")));
}

#[test]
fn deep_nesting_is_refused_not_overflowed() {
    // SpaceSystems inside each other, far deeper than the limit.
    let depth = 5_000;
    let mut text = format!(r#"<SpaceSystem name="S0" xmlns="{XTCE}">"#);
    for level in 1..depth {
        text.push_str(&format!(r#"<SpaceSystem name="S{level}">"#));
    }
    text.push_str(&"</SpaceSystem>".repeat(depth));
    let (code, message) = one_problem(&text);
    assert_eq!(code, "xtce.unsupported");
    assert_eq!(
        message,
        "SpaceSystems nested more than 64 deep aren't supported"
    );
    // An aggregate holding an aggregate holding an aggregate, each its own
    // type, as deep.
    let mut types = String::from(U8);
    for level in 0..depth {
        let member = if level == 0 {
            "U8".to_string()
        } else {
            format!("A{}", level - 1)
        };
        types.push_str(&format!(
            r#"<AggregateParameterType name="A{level}"><MemberList><Member name="m" typeRef="{member}"/></MemberList></AggregateParameterType>"#
        ));
    }
    let using = |outer: usize| {
        doc(&telemetry(
            &types,
            &param("X", &format!("A{outer}")),
            &container("P", &entry("X")),
        ))
    };
    let (code, message) = one_problem(&using(depth - 1));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("aggregates and arrays nested more than 32 deep"),
        "{message}"
    );
    // 32 aggregates around a scalar are as deep as MDL goes; 33 aren't.
    let (sources, result) = import_all(&[("sat.xml", &using(31))]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let field = serde_json::to_value(&parsed.bundle.sets[0].packets[0].entries[0]).unwrap();
    assert_eq!(field["name"], format!("X{}", "_m".repeat(32)));
    assert_eq!(one_problem(&using(32)).0, "xtce.unsupported");
}

#[test]
fn options_name_the_family_and_set() {
    let text = doc(&telemetry(
        U8,
        &param("A", "U8"),
        &container("P", &entry("A")),
    ));
    let mut sources = Sources::new();
    sources.add("sat.xml", text);
    let options = Options::new()
        .with_family("vendor_x")
        .with_set("vendor_x_v1")
        .with_alias(mdl::ir::Locator::metadata("scid"));
    let parsed = read(sources.iter(), &options).unwrap();
    let bundle = serde_json::to_value(&parsed.bundle).unwrap();
    assert_eq!(bundle["families"][0]["name"], "vendor_x");
    assert_eq!(
        bundle["families"][0]["alias"],
        json!({ "kind": "metadata", "name": "scid" })
    );
    assert_eq!(bundle["sets"][0]["name"], "vendor_x_v1");
    // The family declares the metadata its alias reads, so it validates.
    assert_eq!(bundle["families"][0]["metadata"], json!(["scid"]));
    assert!(validate(parsed.bundle).is_ok());
    // Another alias declares none.
    let fixed = bundle_of(&sources, &Options::new());
    assert_eq!(
        fixed["families"][0]["alias"],
        json!({ "kind": "fixed", "value": "Sat" })
    );
    assert!(fixed["families"][0].get("metadata").is_none(), "{fixed:#}");
    // A bytes alias is IR 2.6, which the bundle states.
    let bytes = bundle_of(
        &sources,
        &Options::new().with_alias(mdl::ir::Locator::bytes(0, 2, mdl::ir::BytesForm::Hex)),
    );
    assert_eq!(bytes["mdl_version"], "2.6");
    assert_eq!(
        bytes["families"][0]["alias"],
        json!({ "kind": "bytes", "offset_bits": 0, "bytes": 2, "form": "hex" })
    );
    assert_eq!(fixed["mdl_version"], "2.0");
}

/// A parameter `name` of type U8 with these aliases, as (namespace, alias).
fn aliased(name: &str, aliases: &[(&str, &str)]) -> String {
    let aliases: String = aliases
        .iter()
        .map(|(namespace, alias)| format!(r#"<Alias nameSpace="{namespace}" alias="{alias}"/>"#))
        .collect();
    format!(
        r#"<Parameter name="{name}" parameterTypeRef="U8"><AliasSet>{aliases}</AliasSet></Parameter>"#
    )
}

#[test]
fn alias_namespaces_are_read_in_the_options_order() {
    let params = [
        aliased("A", &[("MDL", "mdl.a"), ("OPS", "ops.a")]),
        aliased("B", &[("MDL", "mdl.b")]),
        aliased("C", &[("ground", "ground.c")]),
        param("D", "U8"),
    ]
    .concat();
    let metas = format!(
        r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="OPS" alias="ops.go"/></AliasSet>
             <ArgumentList><Argument name="X" argumentTypeRef="U8"><AliasSet>
               <Alias nameSpace="OPS" alias="ops_x"/><Alias nameSpace="MDL" alias="mdl_x"/>
             </AliasSet></Argument></ArgumentList>
             <CommandContainer name="Go"><EntryList>{}</EntryList></CommandContainer>
           </MetaCommand>"#,
        argument_entry("X")
    );
    let text = doc(&(telemetry(
        U8,
        &params,
        &container("P", &["A", "B", "C", "D"].map(entry).concat()),
    ) + &commands(ARG_U8, &metas)));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let names = |options: &Options| {
        let parsed = read(sources.iter(), options).unwrap();
        let bundle = serde_json::to_value(&parsed.bundle).unwrap();
        let catalog = &bundle["catalog"];
        let params: Vec<String> = catalog["params"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let commands: Vec<String> = catalog["commands"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let arguments: Vec<Value> = catalog["commands"][&commands[0]]["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|argument| argument["name"].clone())
            .collect();
        let warnings: Vec<String> = shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, code, _, message)| format!("{code}: {message}"))
            .collect();
        (params, commands, arguments, warnings)
    };
    // The first namespace listed that holds an alias names the item; the
    // warning names only the namespaces left out.
    assert_eq!(
        names(&Options::new().with_alias_namespaces(["OPS", "MDL"])),
        (
            vec![
                "mdl.b".into(),
                "ops.a".into(),
                "sat.c".into(),
                "sat.d".into()
            ],
            vec!["ops.go".into()],
            vec![json!("ops_x")],
            vec![
                "xtce.ignored: aliases in ground aren't imported: the import reads only the OPS \
                 and MDL namespaces"
                    .to_string()
            ],
        )
    );
    // By default, MDL alone.
    let ignored = |namespace: &str| {
        format!(
            "xtce.ignored: aliases in {namespace} aren't imported: the import reads only the \
             MDL namespace"
        )
    };
    assert_eq!(
        names(&Options::new()),
        (
            vec![
                "mdl.a".into(),
                "mdl.b".into(),
                "sat.c".into(),
                "sat.d".into()
            ],
            vec!["sat.go".into()],
            vec![json!("mdl_x")],
            vec![
                ignored("OPS"),
                ignored("ground"),
                ignored("OPS"),
                ignored("OPS")
            ],
        )
    );
    assert_eq!(
        names(&Options::new().with_alias_namespaces(["MDL", "OPS"])).0,
        ["mdl.a", "mdl.b", "sat.c", "sat.d"]
    );
}

#[test]
fn a_members_name_adds_its_part_to_its_parameters_alias() {
    // A member's own alias isn't read, in any namespace.
    let types = format!(
        r#"{U8}<AggregateParameterType name="RateType"><MemberList>
             <Member name="X" typeRef="U8"><AliasSet><Alias nameSpace="OPS" alias="ops.x"/></AliasSet></Member>
             <Member name="Y" typeRef="U8"/>
           </MemberList></AggregateParameterType>"#
    );
    let text = doc(&telemetry(
        &types,
        r#"<Parameter name="Rate" parameterTypeRef="RateType"><AliasSet><Alias nameSpace="OPS" alias="ops.rate"/></AliasSet></Parameter>"#,
        &container("P", &entry("Rate")),
    ));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let parsed = read(
        sources.iter(),
        &Options::new().with_alias_namespaces(["OPS", "MDL"]),
    )
    .unwrap();
    let bundle = serde_json::to_value(&parsed.bundle).unwrap();
    assert_eq!(
        bundle["catalog"]["params"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["ops.rate.x", "ops.rate.y"]
    );
    assert_eq!(
        shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, code, _, message)| (code, message))
            .collect::<Vec<_>>(),
        [(
            "xtce.ignored".to_string(),
            "Member X's AliasSet isn't imported: MDL reads aliases on parameters, \
             meta-commands and arguments only"
                .to_string()
        )]
    );
}

#[test]
fn alias_namespaces_are_checked() {
    let text = doc(&telemetry(
        U8,
        &aliased("A", &[("OPS", "ops.a"), ("MDL", "mdl.a"), ("MDL", "mdl.b")]),
        &container("P", &entry("A")),
    ));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let errors = |options: &Options| -> Vec<(String, String)> {
        shown(&sources, &read(sources.iter(), options).unwrap_err())
            .into_iter()
            .filter(|(severity, ..)| *severity == Severity::Error)
            .map(|(_, code, _, message)| (code, message))
            .collect()
    };
    // Every namespace read holds one alias at most, the first's or not.
    let two = vec![(
        "xtce.invalid".to_string(),
        "a parameter has one alias in the MDL namespace".to_string(),
    )];
    assert_eq!(errors(&Options::new()), two);
    assert_eq!(
        errors(&Options::new().with_alias_namespaces(["OPS", "MDL"])),
        two
    );
    assert_eq!(
        bundle_of(&sources, &Options::new().with_alias_namespaces(["OPS"]))["catalog"]["params"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["ops.a"]
    );
    let options = |namespaces: &[&str]| {
        errors(&Options::new().with_alias_namespaces(namespaces.iter().copied()))
    };
    let refused = |message: &str| vec![("xtce.options".to_string(), message.to_string())];
    assert_eq!(
        options(&[]),
        refused("the alias namespaces name none: give at least one, as MDL alone is by default")
    );
    assert_eq!(
        options(&["OPS", ""]),
        refused("an alias namespace is empty")
    );
    assert_eq!(
        options(&["OPS", " \t"]),
        refused("an alias namespace is empty")
    );
    assert_eq!(
        options(&["OPS", "MDL "]),
        refused(
            "alias namespace \"MDL \" has whitespace at an end, and namespaces compare exactly"
        )
    );
    assert_eq!(
        options(&["OPS", "MDL", "OPS"]),
        refused("the alias namespaces name OPS twice")
    );
}

#[test]
fn a_referring_import_maps_aliases_in_the_namespaces_it_reads() {
    let metas = r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="OPS" alias="sat.go"/></AliasSet>
                     <CommandContainer name="Go"><EntryList><FixedValueEntry name="Op" binaryValue="07" sizeInBits="8"/></EntryList></CommandContainer>
                   </MetaCommand>
                   <MetaCommand name="Stop">
                     <CommandContainer name="Stop"><EntryList><FixedValueEntry name="Op" binaryValue="08" sizeInBits="8"/></EntryList></CommandContainer>
                   </MetaCommand>"#;
    let text = doc(&(telemetry(
        U8,
        &(aliased("T", &[("OPS", "eps.temp")]) + &param("U", "U8")),
        &container("P", &(entry("T") + &entry("U"))),
    ) + &commands(ARG_U8, metas)));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let owners = catalog_of(json!({
        "params": {"eps.temp": {"type": "u64"}},
        "commands": {"sat.go": {}}
    }));
    let parsed = read_with(
        sources.iter(),
        &Options::new()
            .with_catalog(CatalogRole::Refer)
            .with_alias_namespaces(["OPS", "MDL"]),
        Context::new().with_catalog(&owners),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    assert_eq!(
        shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, code, _, message)| (code, message))
            .collect::<Vec<_>>(),
        [(
            "xtce.ignored".to_string(),
            "meta-command /Sat/Stop isn't imported: the catalog is another input's, and without \
             an alias in the OPS or MDL namespace it names no command there; give it one, or \
             name it in the import's aliases"
                .to_string()
        )]
    );
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    let set = &json["sets"][0];
    assert_eq!(set["packets"][0]["entries"][0]["canonical"], "eps.temp");
    assert_eq!(set["packets"][0]["entries"][1].get("canonical"), None);
    assert_eq!(set["commands"][0]["canonical"], "sat.go");
    assert_eq!(set["commands"].as_array().unwrap().len(), 1);
}

fn bundle_of(sources: &Sources, options: &Options) -> Value {
    serde_json::to_value(read(sources.iter(), options).unwrap().bundle).unwrap()
}

/// The packets of a document that imports without a warning and
/// validates, with the set's struct types.
fn valid(text: &str) -> (Value, Value) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    assert!(
        parsed.warnings.is_empty(),
        "{:#?}",
        shown(&sources, &parsed.warnings)
    );
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    if let Err(diagnostics) = validate(parsed.bundle) {
        panic!(
            "{:#?}",
            shown(&sources, &parsed.map.locate_all(&diagnostics))
        );
    }
    (
        json["sets"][0]["packets"].clone(),
        json["sets"][0]["types"].clone(),
    )
}

const N: &str = r#"<Parameter name="N" parameterTypeRef="U8"/>"#;

fn array_type(name: &str, element: &str, ending: &str) -> String {
    format!(
        r#"<ArrayParameterType name="{name}" arrayTypeRef="{element}"><DimensionList><Dimension>
           <StartingIndex><FixedValue>0</FixedValue></StartingIndex>
           <EndingIndex>{ending}</EndingIndex></Dimension></DimensionList></ArrayParameterType>"#
    )
}

const BY_N: &str = r#"<DynamicValue><ParameterInstanceRef parameterRef="N"/><LinearAdjustment intercept="-1"/></DynamicValue>"#;

#[test]
fn arrays_count_their_elements_fixed_or_from_a_field() {
    let types = format!(
        "{U8}{U16}{}{}",
        array_type("Four", "U16", "<FixedValue>3</FixedValue>"),
        array_type("Some", "U16", BY_N)
    );
    let params = format!("{N}{}{}", param("A", "Four"), param("B", "Some"));
    let (packets, _) = valid(&doc(&telemetry(
        &types,
        &params,
        &container("P", &(entry("N") + &entry("A") + &entry("B"))),
    )));
    let element = json!({ "kind": "scalar", "type": "uint", "size_bits": 16 });
    assert_eq!(
        packets[0]["entries"][1],
        json!({ "kind": "array", "name": "A", "count": { "kind": "fixed", "count": 4 },
                "element": element, "canonical": "sat.a" })
    );
    // EndingIndex N - 1 from StartingIndex 0: N elements.
    assert_eq!(
        packets[0]["entries"][2]["count"],
        json!({ "kind": "field", "field": "N" })
    );
}

#[test]
fn an_array_of_aggregates_has_a_struct_type_for_its_elements() {
    let types = format!(
        r#"{U8}{U16}<AggregateParameterType name="Pair"><MemberList>
             <Member name="id" typeRef="U8"/><Member name="range" typeRef="U16"/>
           </MemberList></AggregateParameterType>{}"#,
        array_type("Targets", "Pair", BY_N)
    );
    let params = format!("{N}{}", param("T", "Targets"));
    let (packets, types) = valid(&doc(&telemetry(
        &types,
        &params,
        &container("P", &(entry("N") + &entry("T"))),
    )));
    assert_eq!(
        packets[0]["entries"][1]["element"],
        json!({ "kind": "struct", "name": "T_element" })
    );
    assert_eq!(
        types["T_element"]["entries"],
        json!([
            { "kind": "field", "name": "id", "type": "uint", "size_bits": 8,
              "canonical": "sat.t.id" },
            { "kind": "field", "name": "range", "type": "uint", "size_bits": 16,
              "canonical": "sat.t.range" }
        ])
    );
}

#[test]
fn an_xtce_1_1_array_takes_its_size_from_its_entry() {
    let types =
        format!(r#"{U8}<ArrayParameterType name="Old" arrayTypeRef="U8" numberOfDimensions="1"/>"#);
    let dimensioned = r#"<ArrayParameterRefEntry parameterRef="A"><DimensionList><Dimension>
        <StartingIndex><FixedValue>0</FixedValue></StartingIndex>
        <EndingIndex><FixedValue>1</FixedValue></EndingIndex></Dimension></DimensionList>
        </ArrayParameterRefEntry>"#;
    let text = |entries: &str| {
        doc(&telemetry(
            &types,
            &param("A", "Old"),
            &container("P", entries),
        ))
    };
    let (packets, _) = valid(&text(dimensioned));
    assert_eq!(
        packets[0]["entries"][0]["count"],
        json!({ "kind": "fixed", "count": 2 })
    );
    assert_eq!(one_problem(&text(&entry("A"))).0, "xtce.invalid");
}

/// A Dimension from `start` to `end`, each an IntegerValue's content.
fn dimension(start: &str, end: &str) -> String {
    format!(
        "<Dimension><StartingIndex>{start}</StartingIndex><EndingIndex>{end}</EndingIndex>\
         </Dimension>"
    )
}

fn fixed(n: i64) -> String {
    format!("<FixedValue>{n}</FixedValue>")
}

/// An array parameter type over `element` with these Dimensions.
fn array_of(name: &str, element: &str, dimensions: &[String]) -> String {
    format!(
        r#"<ArrayParameterType name="{name}" arrayTypeRef="{element}"><DimensionList>{}</DimensionList></ArrayParameterType>"#,
        dimensions.concat()
    )
}

/// XTCE stores an array's last dimension fastest, so each Dimension after
/// the first is an array inside the one before; an array type whose
/// elements are arrays nests the same way. Either is IR 2.5.
#[test]
fn an_array_of_several_dimensions_nests_the_last_innermost() {
    let grid = json!({ "kind": "array", "name": "A", "count": { "kind": "fixed", "count": 2 },
                       "element": { "kind": "array", "count": { "kind": "fixed", "count": 3 },
                                    "element": { "kind": "scalar", "type": "uint",
                                                 "size_bits": 8 } },
                       "canonical": "sat.a" });
    let listed = doc(&telemetry(
        &format!(
            "{U8}{}",
            array_of(
                "Grid",
                "U8",
                &[
                    dimension(&fixed(0), &fixed(1)),
                    dimension(&fixed(1), &fixed(3))
                ]
            )
        ),
        &param("A", "Grid"),
        &container("P", &entry("A")),
    ));
    let (packets, _) = valid(&listed);
    assert_eq!(packets[0]["entries"][0], grid);
    assert_eq!(bundle(&listed)["mdl_version"], "2.5");
    // An array of a type of arrays.
    let rows = doc(&telemetry(
        &format!(
            "{U8}{}{}",
            array_of("Row", "U8", &[dimension(&fixed(0), &fixed(2))]),
            array_of("Grid", "Row", &[dimension(&fixed(0), &fixed(1))])
        ),
        &param("A", "Grid"),
        &container("P", &entry("A")),
    ));
    let (packets, _) = valid(&rows);
    assert_eq!(packets[0]["entries"][0], grid);
    // An inner dimension another parameter ends is counted by its field.
    let counted = doc(&telemetry(
        &format!(
            "{U8}{}",
            array_of(
                "Grid",
                "U8",
                &[dimension(&fixed(0), &fixed(1)), dimension(&fixed(0), BY_N)]
            )
        ),
        &format!("{N}{}", param("A", "Grid")),
        &container("P", &(entry("N") + &entry("A"))),
    ));
    let (packets, _) = valid(&counted);
    assert_eq!(
        packets[0]["entries"][1]["element"]["count"],
        json!({ "kind": "field", "field": "N" })
    );
}

/// Decoded as XTCE stores it, and as Yamcs reads it (`ArrayValue`'s flat
/// index): the first Dimension's index changes slowest.
#[test]
fn an_array_of_several_dimensions_decodes_row_after_row() {
    let sets = family_sets(&doc(&telemetry(
        &format!(
            "{U8}{}",
            array_of(
                "Grid",
                "U8",
                &[
                    dimension(&fixed(0), &fixed(1)),
                    dimension(&fixed(0), &fixed(2))
                ]
            )
        ),
        &param("A", "Grid"),
        &container("P", &entry("A")),
    )));
    assert_eq!(
        decoded_values(&sets, &[1, 2, 3, 4, 5, 6]),
        Ok(vec![(
            "A".to_string(),
            "Array([Array([Uint(1), Uint(2), Uint(3)]), Array([Uint(4), Uint(5), Uint(6)])])"
                .to_string()
        )])
    );
}

/// An array has at most 33 dimensions, as the IR nests 32 levels of arrays
/// of arrays, an element type's dimensions counting too.
#[test]
fn an_array_has_at_most_mdls_nesting_of_dimensions() {
    let doc_of = |types: String| {
        doc(&telemetry(
            &format!("{U8}{types}"),
            &param("A", "Grid"),
            &container("P", &entry("A")),
        ))
    };
    let dimensions = |n: usize| vec![dimension(&fixed(0), &fixed(0)); n];
    let (packets, _) = valid(&doc_of(array_of("Grid", "U8", &dimensions(33))));
    assert_eq!(packets[0]["entries"][0]["kind"], "array");
    for n in [34, 5000] {
        let (code, message) = one_problem(&doc_of(array_of("Grid", "U8", &dimensions(n))));
        assert_eq!(code, "xtce.unsupported", "{n}");
        assert!(
            message.starts_with(&format!(
                "an array of {n} dimensions, its elements' included"
            )),
            "{message}"
        );
    }
    // Twenty dimensions of rows of twenty: forty in all.
    let (code, message) = one_problem(&doc_of(format!(
        "{}{}",
        array_of("Row", "U8", &dimensions(20)),
        array_of("Grid", "Row", &dimensions(20))
    )));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("an array of 40 dimensions"),
        "{message}"
    );
}

#[test]
fn an_xtce_1_1_array_takes_every_dimension_from_its_entry() {
    let types =
        format!(r#"{U8}<ArrayParameterType name="Old" arrayTypeRef="U8" numberOfDimensions="2"/>"#);
    let entry_of = |dimensions: &[String]| {
        format!(
            r#"<ArrayParameterRefEntry parameterRef="A"><DimensionList>{}</DimensionList></ArrayParameterRefEntry>"#,
            dimensions.concat()
        )
    };
    let text = |entries: String| {
        doc(&telemetry(
            &types,
            &param("A", "Old"),
            &container("P", &entries),
        ))
    };
    let (packets, _) = valid(&text(entry_of(&[
        dimension(&fixed(0), &fixed(3)),
        dimension(&fixed(0), &fixed(1)),
    ])));
    assert_eq!(
        packets[0]["entries"][0]["count"],
        json!({ "kind": "fixed", "count": 4 })
    );
    assert_eq!(
        packets[0]["entries"][0]["element"]["count"],
        json!({ "kind": "fixed", "count": 2 })
    );
    let (code, message) = one_problem(&text(entry_of(&[dimension(&fixed(0), &fixed(3))])));
    assert_eq!(code, "xtce.invalid");
    assert_eq!(
        message,
        "the entry's DimensionList has 1 dimensions, and its array type 2"
    );
}

#[test]
fn arrays_of_several_dimensions_mdl_cant_read_are_refused() {
    let two = [
        dimension(&fixed(0), &fixed(2)),
        dimension(&fixed(0), &fixed(1)),
    ];
    // A composite is three or four numbers, not arrays.
    let marked = doc(&telemetry(
        &format!("{U8}{}", array_of("Grid", "U8", &two)),
        &param_with("A", "Grid", &ancillary(&[("MDL.frame", "BODY")])),
        &container("P", &entry("A")),
    ));
    let (code, message) = one_problem(&marked);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.ends_with("and its elements are arrays"),
        "{message}"
    );
    // An element type of arrays sized by its entry has no size here.
    let unsized_rows = doc(&telemetry(
        &format!(
            r#"{U8}<ArrayParameterType name="Row" arrayTypeRef="U8" numberOfDimensions="1"/>{}"#,
            array_of("Grid", "Row", &[dimension(&fixed(0), &fixed(1))])
        ),
        &param("A", "Grid"),
        &container("P", &entry("A")),
    ));
    let (code, message) = one_problem(&unsized_rows);
    assert_eq!(code, "xtce.invalid");
    assert_eq!(
        message,
        "array /Sat/A holds arrays of a type with no DimensionList, which gives them no size"
    );
    // An array repeated.
    let repeated = doc(&telemetry(
        &format!(
            "{U8}{}",
            array_of("Row", "U8", &[dimension(&fixed(0), &fixed(2))])
        ),
        &param("A", "Row"),
        &container(
            "P",
            r#"<ParameterRefEntry parameterRef="A"><RepeatEntry><Count><FixedValue>2</FixedValue></Count></RepeatEntry></ParameterRefEntry>"#,
        ),
    ));
    assert_eq!(
        one_problem(&repeated),
        (
            "xtce.unsupported".to_string(),
            "a repeated array isn't supported".to_string()
        )
    );
}

/// An array argument type over `element` with these Dimensions.
fn argument_grid(name: &str, element: &str, dimensions: &[String], rest: &str) -> String {
    format!(
        r#"<ArrayArgumentType name="{name}" arrayTypeRef="{element}"{rest}><DimensionList>{}</DimensionList></ArrayArgumentType>"#,
        dimensions.concat()
    )
}

#[test]
fn an_array_argument_of_several_dimensions_is_a_list_of_lists() {
    let rows_of_two = [
        dimension(&fixed(0), &fixed(2)),
        dimension(&fixed(0), &fixed(1)),
    ];
    let grid = argument_grid(
        "Grid",
        "U8",
        &rows_of_two,
        r#" initialValue="[[1, 2], [3, 4], [5, 6]]""#,
    );
    let (bundle, warnings) =
        validated_go(&grid, &argument("Cells", "Grid"), &argument_entry("Cells"));
    // Yamcs refuses to send it; MDL sends it row after row.
    assert_eq!(warnings, ["xtce.differs"]);
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([{"name": "cells", "type": "u64", "range": {"max": 255},
                "list": {"min": 3, "max": 3, "each": {"min": 2, "max": 2}},
                "default": [[1, 2], [3, 4], [5, 6]]}])
    );
    let entry = json!({"kind": "array", "name": "Cells", "count": {"kind": "fixed", "count": 3},
                       "element": {"kind": "array", "count": {"kind": "fixed", "count": 2},
                                   "element": {"kind": "scalar", "type": "uint", "size_bits": 8}},
                       "argument": "cells"});
    assert_eq!(bundle["sets"][0]["commands"][0]["entries"][2], entry);
    assert_eq!(bundle["mdl_version"], "2.5");
    // An array of an array type of rows is the same list of lists, which
    // Yamcs sends too.
    let types = format!(
        "{}{}",
        argument_grid("Row", "U8", &rows_of_two[1..], ""),
        argument_grid("Rows", "Row", &rows_of_two[..1], "")
    );
    let (rows, warnings) =
        validated_go(&types, &argument("Cells", "Rows"), &argument_entry("Cells"));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(rows["sets"][0]["commands"][0]["entries"][2], entry);
    assert_eq!(
        rows["catalog"]["commands"]["sat.go"]["arguments"][0]["list"],
        json!({"min": 3, "max": 3, "each": {"min": 2, "max": 2}})
    );
    // whose initial value Yamcs can't read: it reads each row as text.
    let with_initial = format!(
        "{}{}",
        argument_grid("Row", "U8", &rows_of_two[1..], ""),
        argument_grid(
            "Rows",
            "Row",
            &rows_of_two[..1],
            r#" initialValue="[[1, 2]]""#
        )
    );
    let (code, message) = one_error(&go_with(&with_initial, "Rows"));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("an initial value of argument A, whose elements are arrays"),
        "{message}"
    );
    // An initial value as deep as the dimensions.
    let flat = argument_grid("Grid", "U8", &rows_of_two, r#" initialValue="[1, 2]""#);
    assert_eq!(
        one_error(&go_with(&flat, "Grid")),
        (
            "xtce.invalid".to_string(),
            "\"[1, 2]\" isn't a JSON array of argument A's values, arrays nested 2 deep"
                .to_string()
        )
    );
}

/// An MDL list nests at most 32 levels, so an array argument has at most
/// 32 dimensions (where a parameter's array may have 33).
#[test]
fn an_array_argument_has_at_most_32_dimensions() {
    let dimensions = |n: usize| vec![dimension(&fixed(0), &fixed(0)); n];
    let (_, warnings) = validated_go(
        &argument_grid("Deep", "U8", &dimensions(32), ""),
        &argument("Cells", "Deep"),
        &argument_entry("Cells"),
    );
    assert_eq!(warnings, ["xtce.differs"]);
    let deeper = argument_grid("Deep", "U8", &dimensions(33), "");
    assert_eq!(
        one_error(&go_with(&deeper, "Deep")),
        (
            "xtce.unsupported".to_string(),
            "an array argument of 33 dimensions isn't supported: an MDL list argument nests at \
             most 32 levels, one for each dimension"
                .to_string()
        )
    );
}

/// A dimension whose size another argument gives makes that argument the
/// level's count field, as for the first; below the first, a level of no
/// values can't be sent, so each holds one at least.
#[test]
fn an_inner_dimension_may_take_its_size_from_an_argument() {
    let grid = argument_grid(
        "Grid",
        "U8",
        &[
            dimension(&fixed(0), &fixed(1)),
            dimension(&fixed(0), BY_ARGUMENT_N),
        ],
        "",
    );
    let (bundle, warnings) = validated_go(
        &grid,
        &format!("{}{}", argument("N", "U8"), argument("Cells", "Grid")),
        &format!("{}{}", argument_entry("N"), argument_entry("Cells")),
    );
    // N is a count field, not an argument, as for one dimension.
    assert_eq!(warnings, ["xtce.differs", "xtce.ignored", "xtce.differs"]);
    let arguments = &bundle["catalog"]["commands"]["sat.go"]["arguments"];
    assert_eq!(
        arguments,
        &json!([{"name": "cells", "type": "u64", "range": {"max": 255},
                 "list": {"min": 2, "max": 2, "each": {"min": 1, "max": 255}}}])
    );
    let entries = &bundle["sets"][0]["commands"][0]["entries"];
    assert_eq!(
        entries[3],
        json!({"kind": "array", "name": "Cells", "count": {"kind": "fixed", "count": 2},
               "element": {"kind": "array", "count": {"kind": "field", "field": "N"},
                           "element": {"kind": "scalar", "type": "uint", "size_bits": 8}},
               "argument": "cells"})
    );
}

/// Records fill an array of several dimensions too: each member a list of
/// lists of the array's shape.
#[test]
fn records_fill_an_array_argument_of_several_dimensions() {
    let types = format!(
        r#"<AggregateArgumentType name="Pos"><MemberList>
             <Member name="X" typeRef="U8"/><Member name="Y" typeRef="U8"/>
           </MemberList></AggregateArgumentType>{}"#,
        argument_grid(
            "Track",
            "Pos",
            &[
                dimension(&fixed(0), &fixed(1)),
                dimension(&fixed(0), &fixed(0))
            ],
            r#" initialValue='[[{"X": 1, "Y": 2}], [{"X": 3, "Y": 4}]]'"#,
        )
    );
    let (bundle, warnings) =
        validated_go(&types, &argument("Legs", "Track"), &argument_entry("Legs"));
    assert_eq!(warnings, ["xtce.differs"]);
    let list = json!({"min": 2, "max": 2, "each": {"min": 1, "max": 1}});
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([
            {"name": "legs_x", "type": "u64", "range": {"max": 255}, "list": list,
             "default": [[1], [3]]},
            {"name": "legs_y", "type": "u64", "range": {"max": 255}, "list": list,
             "default": [[2], [4]]}
        ])
    );
    let entry = &bundle["sets"][0]["commands"][0]["entries"][2];
    assert_eq!(entry["element"]["kind"], "array");
    assert_eq!(entry["element"]["element"]["kind"], "struct");
}

#[test]
fn a_repeated_parameter_is_an_array_of_its_samples() {
    let repeat = |count: &str, offset: &str| {
        format!(
            r#"<ParameterRefEntry parameterRef="V"><RepeatEntry><Count>{count}</Count>{offset}</RepeatEntry></ParameterRefEntry>"#
        )
    };
    let params = format!("{N}{}", param("V", "U16"));
    let text = |entry: String| {
        doc(&telemetry(
            &format!("{U8}{U16}"),
            &params,
            &container("P", &(super::tests::entry("N") + &entry)),
        ))
    };
    let (packets, _) = valid(&text(repeat("<FixedValue>3</FixedValue>", "")));
    assert_eq!(
        packets[0]["entries"][1],
        json!({ "kind": "array", "name": "V", "count": { "kind": "fixed", "count": 3 },
                "element": { "kind": "scalar", "type": "uint", "size_bits": 16 },
                "canonical": "sat.v" })
    );
    let dynamic = r#"<DynamicValue><ParameterInstanceRef parameterRef="N"/></DynamicValue>"#;
    let offset = "<Offset><FixedValue>8</FixedValue></Offset>";
    let (packets, types) = valid(&text(repeat(dynamic, offset)));
    assert_eq!(
        packets[0]["entries"][1]["count"],
        json!({ "kind": "field", "field": "N" })
    );
    // The gap after each sample is padding in a struct element, named for
    // its gap.
    assert_eq!(
        types["V_element_gap8"]["entries"],
        json!([
            { "kind": "field", "name": "value", "type": "uint", "size_bits": 16,
              "canonical": "sat.v" },
            { "kind": "padding", "size_bits": 8 }
        ])
    );
}

#[test]
fn an_embedded_container_is_a_struct_of_its_type() {
    // A secondary header present when the flag says so, as the CCSDS green
    // book writes one.
    let containers = format!(
        r#"<SequenceContainer name="Secondary" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
           <SequenceContainer name="P"><EntryList>{}
             <ContainerRefEntry containerRef="Secondary">
               <IncludeCondition><Comparison parameterRef="Flag" value="1"/></IncludeCondition>
             </ContainerRefEntry>{}</EntryList></SequenceContainer>"#,
        entry("Time"),
        entry("Flag"),
        entry("Data")
    );
    let params = format!(
        "{}{}{}",
        param("Flag", "U8"),
        param("Time", "U16"),
        param("Data", "U8")
    );
    let (packets, types) = valid(&doc(&telemetry(
        &format!("{U8}{U16}"),
        &params,
        &containers,
    )));
    let p = packets
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "P")
        .unwrap();
    assert_eq!(
        p["entries"][1],
        json!({ "kind": "struct", "name": "Secondary", "struct": "Secondary",
                "when": { "kind": "compare", "field": "Flag", "op": "eq", "value": 1 } })
    );
    assert_eq!(types["Secondary"]["entries"][0]["canonical"], "sat.time");
}

#[test]
fn an_embedded_container_that_isnt_abstract_is_still_not_a_packet() {
    let text = doc(&telemetry(
        U8,
        &param("A", "U8"),
        &format!(
            r#"<SequenceContainer name="Inner">{}</SequenceContainer>
               <SequenceContainer name="P"><EntryList><ContainerRefEntry containerRef="Inner"/></EntryList></SequenceContainer>"#,
            format_args!("<EntryList>{}</EntryList>", entry("A"))
        ),
    ));
    assert_eq!(
        one_problem(&text),
        (
            "xtce.ignored".into(),
            "container /Sat/Inner isn't a packet: /Sat/P embeds it, so it's a structure; mark it \
             abstract to say so"
                .into()
        )
    );
}

#[test]
fn containers_embed_up_to_mdls_struct_nesting() {
    // C0 embeds C1 embeds ... embeds the last, which holds a field.
    let nested = |depth: usize| {
        let mut containers = String::new();
        for level in 0..depth {
            let inner = if level + 1 == depth {
                entry("A")
            } else {
                format!(r#"<ContainerRefEntry containerRef="C{}"/>"#, level + 1)
            };
            containers.push_str(&format!(
                r#"<SequenceContainer name="C{level}" abstract="true"><EntryList>{inner}</EntryList></SequenceContainer>"#
            ));
        }
        containers.push_str(
            r#"<SequenceContainer name="P"><EntryList><ContainerRefEntry containerRef="C0"/></EntryList></SequenceContainer>"#,
        );
        doc(&telemetry(U8, &param("A", "U8"), &containers))
    };
    valid(&nested(32));
    let (code, message) = one_problem(&nested(33));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("containers embedded more than 32 deep"),
        "{message}"
    );
}

#[test]
fn a_parameter_repeated_with_different_gaps_has_a_type_for_each() {
    let repeat = |gap: u32| {
        format!(
            r#"<ParameterRefEntry parameterRef="V"><RepeatEntry><Count><FixedValue>2</FixedValue></Count>
               <Offset><FixedValue>{gap}</FixedValue></Offset></RepeatEntry></ParameterRefEntry>"#
        )
    };
    let containers = format!(
        r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
           <SequenceContainer name="A"><EntryList>{}</EntryList><BaseContainer containerRef="Base"><RestrictionCriteria><Comparison parameterRef="Kind" value="1"/></RestrictionCriteria></BaseContainer></SequenceContainer>
           <SequenceContainer name="B"><EntryList>{}</EntryList><BaseContainer containerRef="Base"><RestrictionCriteria><Comparison parameterRef="Kind" value="2"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
        entry("Kind"),
        repeat(8),
        repeat(16)
    );
    let params = format!("{}{}", param("Kind", "U8"), param("V", "U8"));
    let (packets, types) = valid(&doc(&telemetry(U8, &params, &containers)));
    assert_eq!(
        packets[0]["entries"][1]["element"]["name"],
        "V_element_gap8"
    );
    assert_eq!(
        packets[1]["entries"][1]["element"]["name"],
        "V_element_gap16"
    );
    assert_eq!(types["V_element_gap16"]["entries"][1]["size_bits"], 16);
}

#[test]
fn an_embedded_container_keeps_to_its_own_fields() {
    let text = |inner: &str, outer: &str| {
        doc(&telemetry(
            U8,
            &format!("{}{}", param("A", "U8"), param("B", "U8")),
            &format!(
                r#"<SequenceContainer name="Inner" abstract="true"><EntryList>{inner}</EntryList></SequenceContainer>
                   <SequenceContainer name="Base" abstract="true"><EntryList/></SequenceContainer>
                   <SequenceContainer name="P"><EntryList>{outer}</EntryList></SequenceContainer>"#
            ),
        ))
    };
    let embed = r#"<ContainerRefEntry containerRef="Inner"/>"#;
    // A condition inside on a field outside.
    let conditional = r#"<ParameterRefEntry parameterRef="B"><IncludeCondition><Comparison parameterRef="A" value="1"/></IncludeCondition></ParameterRefEntry>"#;
    let (code, message) = one_problem(&text(conditional, &format!("{}{embed}", entry("A"))));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("A isn't a field decoded earlier"),
        "{message}"
    );
    // The same container embedded twice maps its parameters twice.
    let (code, message) = one_problem(&text(&entry("A"), &format!("{embed}{embed}")));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("/Sat/A is in this packet twice"),
        "{message}"
    );
}

#[test]
fn sizes_come_from_earlier_fields_in_whole_bytes() {
    let binary = |adjustment: &str| {
        format!(
            r#"<BinaryParameterType name="Blob"><BinaryDataEncoding><SizeInBits><DynamicValue>
               <ParameterInstanceRef parameterRef="N"/>{adjustment}</DynamicValue></SizeInBits>
               </BinaryDataEncoding></BinaryParameterType>"#
        )
    };
    let text = |ty: String, entries: String| {
        doc(&telemetry(
            &format!("{U8}{ty}"),
            &format!("{N}{}", param("B", "Blob")),
            &container("P", &entries),
        ))
    };
    // N counts bytes: eight bits each.
    let (packets, _) = valid(&text(
        binary(r#"<LinearAdjustment slope="8"/>"#),
        entry("N") + &entry("B"),
    ));
    assert_eq!(
        packets[0]["entries"][1]["length"],
        json!({ "kind": "field", "field": "N" })
    );
    // N counting bits can't be a whole number of bytes.
    let (code, message) = one_problem(&text(binary(""), entry("N") + &entry("B")));
    assert_eq!(code, "xtce.unsupported");
    assert!(message.contains("isn't whole bytes"), "{message}");
    // The size must come first.
    let (code, message) = one_problem(&text(
        binary(r#"<LinearAdjustment slope="8"/>"#),
        entry("B") + &entry("N"),
    ));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("N isn't a field decoded earlier"),
        "{message}"
    );
}

#[test]
fn a_pascal_string_has_a_size_tag_before_it() {
    let string = |variable: &str| {
        format!(
            r#"<StringParameterType name="Text"><StringDataEncoding><Variable maxSizeInBits="2048">{variable}</Variable></StringDataEncoding></StringParameterType>"#
        )
    };
    let text = |variable: &str| {
        doc(&telemetry(
            &format!("{U8}{}", string(variable)),
            &param("S", "Text"),
            &container("P", &entry("S")),
        ))
    };
    let leading = r#"<DynamicValue><ParameterInstanceRef parameterRef="_yamcs_ignore"/></DynamicValue><LeadingSize sizeInBitsOfSizeTag="8"/>"#;
    let (sources, result) = import_all(&[("sat.xml", &text(leading))]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let packet = serde_json::to_value(&parsed.bundle.sets[0].packets[0]).unwrap();
    assert_eq!(
        packet["entries"],
        json!([
            { "kind": "field", "name": "S_size", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "S", "type": "string",
              "length": { "kind": "field", "field": "S_size" }, "canonical": "sat.s" }
        ])
    );
    validate(parsed.bundle).unwrap();
    // _yamcs_ignore with a terminator is a terminated string.
    let terminated = r#"<DynamicValue><ParameterInstanceRef parameterRef="_yamcs_ignore"/></DynamicValue><TerminationChar>00</TerminationChar>"#;
    let (sources, result) = import_all(&[("sat.xml", &text(terminated))]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let packet = serde_json::to_value(&parsed.bundle.sets[0].packets[0]).unwrap();
    assert_eq!(
        packet["entries"][0]["length"],
        json!({ "kind": "terminator", "byte": 0 })
    );
}

/// Each value decoded from `payload`, shown: integers as numbers, text
/// quoted, bytes in hexadecimal.
fn decoded_values(
    sets: &FamilySets,
    payload: &[u8],
) -> Result<Vec<(String, String)>, &'static str> {
    let bindings = Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "sat"
native_id = "Sat"
asset = "SAT-1"
set = "sat"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap();
    let ground = "2026-06-01T12:00:00Z".parse().unwrap();
    let decoded = sets
        .decode(&Message::new(Payload::Binary(payload), ground), &bindings)
        .map_err(|e| e.code())?;
    Ok(decoded
        .record
        .iter()
        .map(|(name, value)| {
            let shown = match value {
                Raw::Uint(n) => n.to_string(),
                Raw::Str(text) => format!("{text:?}"),
                Raw::Bytes(bytes) => bytes.iter().map(|b| format!("{b:02x}")).collect(),
                other => format!("{other:?}"),
            };
            (name.to_string(), shown)
        })
        .collect())
}

/// A string's buffer may hold a size tag (a Fixed SizeInBits with a
/// LeadingSize, or a Variable size with one) or a terminator (a Variable
/// size with a TerminationChar), which MDL reads as XTCE and Yamcs do.
#[test]
fn a_string_buffer_holds_a_size_tag_or_a_terminator() {
    let string = |name: &str, encoding: &str| {
        format!(
            r#"<StringParameterType name="{name}"><StringDataEncoding{encoding}</StringDataEncoding></StringParameterType>"#
        )
    };
    let variable = |size: &str, inside: &str| {
        format!(
            r#"><Variable maxSizeInBits="2048"><DynamicValue><ParameterInstanceRef parameterRef="{size}"/><LinearAdjustment slope="8"/></DynamicValue>{inside}</Variable>"#
        )
    };
    let types = [
        U8.to_string(),
        U16.to_string(),
        string(
            "Tagged",
            r#" byteOrder="leastSignificantByteFirst"><SizeInBits><Fixed><FixedValue>48</FixedValue></Fixed><LeadingSize sizeInBitsOfSizeTag="16"/></SizeInBits>"#,
        ),
        string("Named", &variable("N", "<TerminationChar>00</TerminationChar>")),
        string("Sized", &variable("M", r#"<LeadingSize sizeInBitsOfSizeTag="8"/>"#)),
    ]
    .concat();
    let params = [
        param("W", "U16"),
        param("T", "Tagged"),
        param("N", "U8"),
        param("M", "U8"),
        param("A", "Named"),
        param("B", "Sized"),
    ]
    .concat();
    let text = doc(&telemetry(
        &types,
        &params,
        &container("P", &["W", "T", "N", "M", "A", "B"].map(entry).concat()),
    ));
    // Each Variable's maxSizeInBits is left out, as it is anywhere.
    let imported = |text: &str| {
        let (sources, result) = import_all(&[("sat.xml", text)]);
        let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
        let warnings: Vec<(String, String)> = shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, code, _, message)| (code, message))
            .filter(|(_, message)| !message.starts_with("Variable's maxSizeInBits"))
            .collect();
        (serde_json::to_value(&parsed.bundle).unwrap(), warnings)
    };
    let (json, warnings) = imported(&text);
    assert_eq!(warnings, []);
    assert_eq!(json["mdl_version"], "2.5");
    let field = |name: &str, length: Value, order: Option<&str>| {
        let mut entry = json!({ "kind": "field", "name": name, "type": "string",
                                "length": length, "canonical": format!("sat.{}", name.to_lowercase()) });
        if let Some(order) = order {
            entry["byte_order"] = json!(order);
        }
        entry
    };
    let entries = &json["sets"][0]["packets"][0]["entries"];
    assert_eq!(json["families"][0]["byte_order"], "big");
    assert_eq!(
        entries[1],
        field(
            "T",
            json!({ "kind": "fixed", "bytes": 6, "leading_size_bits": 16 }),
            Some("little")
        )
    );
    assert_eq!(
        entries[4],
        field(
            "A",
            json!({ "kind": "field", "field": "N", "terminator": 0 }),
            None
        )
    );
    assert_eq!(
        entries[5],
        field(
            "B",
            json!({ "kind": "field", "field": "M", "leading_size_bits": 8 }),
            None
        )
    );

    let (sets, _) = family_sets_warned(&text);
    let mut payload = vec![0x01, 0x02];
    payload.extend_from_slice(&[2, 0, b'o', b'k', 0xEE, 0xEE]);
    payload.extend_from_slice(&[4, 3]);
    payload.extend_from_slice(b"hi\0\x7F");
    payload.extend_from_slice(&[1, b'z', 0x55]);
    let shown = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    };
    assert_eq!(
        decoded_values(&sets, &payload),
        Ok(shown(&[
            ("W", "258"),
            ("T", "\"ok\""),
            ("N", "4"),
            ("M", "3"),
            ("A", "\"hi\""),
            ("B", "\"z\""),
        ]))
    );

    // A tag inside a buffer is whole bytes, so the string starts on one.
    let odd = text.replace(r#"sizeInBitsOfSizeTag="16""#, r#"sizeInBitsOfSizeTag="12""#);
    assert_eq!(
        one_error(&odd),
        (
            "xtce.unsupported".into(),
            "a 12-bit size tag inside a buffer isn't supported: MDL reads a tag of whole bytes \
             there, 8 to 64 bits, so the string starts on a byte"
                .into()
        )
    );
    // Beside a LeadingSize, a TerminationChar has no meaning (XTCE).
    for both in [
        text.replace(
            r#"<LeadingSize sizeInBitsOfSizeTag="16"/>"#,
            r#"<TerminationChar>00</TerminationChar><LeadingSize sizeInBitsOfSizeTag="16"/>"#,
        ),
        text.replace(
            r#"<LeadingSize sizeInBitsOfSizeTag="8"/>"#,
            r#"<LeadingSize sizeInBitsOfSizeTag="8"/><TerminationChar>00</TerminationChar>"#,
        ),
    ] {
        assert_eq!(
            imported(&both).1,
            [(
                "xtce.ignored".to_string(),
                "a TerminationChar beside a LeadingSize isn't imported: XTCE gives it no meaning \
                 there, the size tag saying where the string ends"
                    .to_string()
            )]
        );
    }
}

#[test]
fn qualified_naming_names_everything_by_its_spacesystem() {
    let sub = format!(
        r#"<SpaceSystem name="EPS">{}</SpaceSystem>"#,
        telemetry(
            U8,
            &param("Status", "U8"),
            &container("HK", &entry("Status"))
        )
    );
    let mut sources = Sources::new();
    sources.add("sat.xml", doc(&sub));
    let options = Options::new().with_naming(crate::Naming::Qualified);
    let parsed = read(sources.iter(), &options).unwrap();
    assert!(
        parsed.warnings.is_empty(),
        "{:#?}",
        shown(&sources, &parsed.warnings)
    );
    let packet = serde_json::to_value(&parsed.bundle.sets[0].packets[0]).unwrap();
    assert_eq!(packet["name"], "EPS_HK");
    assert_eq!(packet["entries"][0]["name"], "EPS_Status");
    // The renames aren't reported, and each keeps the document's name.
    assert_eq!(packet["vendor_name"], "HK");
    assert_eq!(packet["entries"][0]["vendor_name"], "Status");
}

/// Wherever the import renames an item, the IR keeps what the document
/// calls it (`vendor_name`, IR 2.5): a parameter's field, a container's
/// packet, an embedded container's struct type and its struct entry. A name
/// MDL keeps has none, and an import with no renames states 2.0 as before.
#[test]
fn the_documents_names_are_kept_where_the_import_renames() {
    let params = format!(
        "{}{}{}",
        param("Bus-Voltage", "U8"),
        param("Ok", "U8"),
        param("Inner-Value", "U8")
    );
    let containers = format!(
        r#"{}{}"#,
        container("Sub-Frame", &entry("Inner-Value"))
            .replace(r#"name="Sub-Frame""#, r#"name="Sub-Frame" abstract="true""#),
        container(
            "House keeping",
            &format!(
                r#"{}{}<ContainerRefEntry containerRef="Sub-Frame"/>"#,
                entry("Bus-Voltage"),
                entry("Ok")
            )
        )
    );
    let (imported, warnings) = warned(&doc(&telemetry(U8, &params, &containers)));
    assert!(
        warnings.iter().all(|(code, _)| code == "xtce.renamed"),
        "{warnings:#?}"
    );
    assert_eq!(imported["mdl_version"], "2.5");
    let set = &imported["sets"][0];
    let packet = &set["packets"][0];
    assert_eq!(
        (&packet["name"], &packet["vendor_name"]),
        (&json!("House_keeping"), &json!("House keeping"))
    );
    let entries = packet["entries"].as_array().unwrap();
    let named: Vec<(&Value, &Value)> = entries
        .iter()
        .map(|entry| (&entry["name"], &entry["vendor_name"]))
        .collect();
    assert_eq!(
        named,
        [
            (&json!("Bus_Voltage"), &json!("Bus-Voltage")),
            (&json!("Ok"), &Value::Null),
            (&json!("Sub_Frame"), &json!("Sub-Frame")),
        ]
    );
    assert_eq!(set["types"]["Sub_Frame"]["vendor_name"], "Sub-Frame");
    assert_eq!(
        set["types"]["Sub_Frame"]["entries"][0]["vendor_name"],
        "Inner-Value"
    );
    let (_, result) = import_all(&[("sat.xml", &doc(&telemetry(U8, &params, &containers)))]);
    validate(result.unwrap().bundle).unwrap();

    // A name with whitespace at its ends isn't a vendor's name the IR
    // takes: the rename is reported, and the field has none.
    let (padded, warnings) = warned(&doc(&telemetry(
        U8,
        &param(" Pad ", "U8"),
        &container("P", &entry(" Pad ")),
    )));
    assert_eq!(warnings.len(), 1, "{warnings:#?}");
    let field = &padded["sets"][0]["packets"][0]["entries"][0];
    assert!(field.get("vendor_name").is_none(), "{field}");

    let plain = bundle(&doc(&telemetry(
        U8,
        &param("A", "U8"),
        &container("P", &entry("A")),
    )));
    assert_eq!(plain["mdl_version"], "2.0");
    assert!(plain["sets"][0]["packets"][0].get("vendor_name").is_none());
}

/// An XTCE Condition: a parameter, an operator and a value.
fn condition(parameter: &str, op: &str, value: &str) -> String {
    format!(
        r#"<Condition><ParameterInstanceRef parameterRef="{parameter}"/><ComparisonOperator>{op}</ComparisonOperator><Value>{value}</Value></Condition>"#
    )
}

#[test]
fn boolean_expressions_are_nested_conditions() {
    let mode = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList>
        <Enumeration value="0" label="OFF"/><Enumeration value="5" label="ON"/></EnumerationList></EnumeratedParameterType>"#;
    let params = format!(
        "{}{}{}",
        param("M", "Mode"),
        param("N", "U8"),
        param("X", "U8")
    );
    let text = |expression: &str| {
        let conditional = format!(
            r#"<ParameterRefEntry parameterRef="X"><IncludeCondition><BooleanExpression>{expression}</BooleanExpression></IncludeCondition></ParameterRefEntry>"#
        );
        doc(&telemetry(
            &format!("{mode}{U8}"),
            &params,
            &container("P", &format!("{}{}{conditional}", entry("M"), entry("N"))),
        ))
    };
    let expression = format!(
        "<ANDedConditions>{}<ORedConditions>{}{}</ORedConditions></ANDedConditions>",
        condition("M", "==", "ON"),
        condition("N", "&gt;=", "16"),
        condition("N", "==", "1")
    );
    let compare = |field: &str, op: &str, value: i64| json!({ "kind": "compare", "field": field, "op": op, "value": value });
    let (packets, _) = valid(&text(&expression));
    assert_eq!(
        packets[0]["entries"][2]["when"],
        json!({ "kind": "all", "conditions": [
            compare("M", "eq", 5),
            { "kind": "any", "conditions": [compare("N", "ge", 16), compare("N", "eq", 1)] }
        ] })
    );
    // MDL compares a field with a value, not with another field.
    let two = r#"<Condition><ParameterInstanceRef parameterRef="N"/><ComparisonOperator>==</ComparisonOperator><ParameterInstanceRef parameterRef="M"/></Condition>"#;
    assert_eq!(
        one_problem(&text(two)).1,
        "a comparison of two parameters isn't supported: MDL compares a field with a value"
    );
}

#[test]
fn a_boolean_expression_identifies_by_what_it_requires_of_each_field() {
    let params = format!("{}{}", param("Kind", "U8"), param("Sub", "U8"));
    let text = |expression: &str| {
        doc(&telemetry(
            U8,
            &params,
            &format!(
                r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>
                   <BooleanExpression>{expression}</BooleanExpression></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry("Kind"),
                entry("Sub")
            ),
        ))
    };
    let anded = format!(
        "<ANDedConditions>{}{}</ANDedConditions>",
        condition("Kind", "==", "3"),
        condition("Sub", "==", "4")
    );
    let (packets, _) = valid(&text(&anded));
    assert_eq!(packets[0]["identify"], json!({ "Kind": 3, "Sub": 4 }));
    // An OR of one field's values is a set of them.
    let ored = format!(
        "<ORedConditions>{}{}</ORedConditions>",
        condition("Kind", "==", "3"),
        condition("Kind", "==", "4")
    );
    let (packets, _) = valid(&text(&ored));
    assert_eq!(
        packets[0]["identify"],
        json!({ "Kind": { "kind": "in", "values": [3, 4] } })
    );
    let between = |low: &str, high: &str| {
        format!(
            "<ANDedConditions>{}{}</ANDedConditions>",
            condition("Kind", "&gt;=", low),
            condition("Kind", "&lt;=", high)
        )
    };
    let (packets, _) = valid(&text(&format!(
        "<ORedConditions>{}{}</ORedConditions>",
        between("1", "3"),
        condition("Kind", "==", "4")
    )));
    assert_eq!(
        packets[0]["identify"],
        json!({ "Kind": { "kind": "range", "min": 1, "max": 4 } })
    );
    assert_eq!(
        one_problem(&text(&format!(
            "<ORedConditions>{}{}</ORedConditions>",
            between("1", "3"),
            condition("Kind", "==", "7")
        ))),
        (
            "xtce.unsupported".into(),
            "identification by Kind being 1 to 3 or 7 isn't supported: an MDL identify key \
             matches one value, values the criteria list, every value but one, or one range"
                .into()
        )
    );
    // An OR of two fields isn't one key's values, written plainly or in
    // an AND.
    let two_fields = (
        "xtce.unsupported".to_string(),
        "identification by an OR of Kind and Sub isn't supported: MDL identifies a packet by \
         keys that must all match, each matching values of one field"
            .to_string(),
    );
    let either = format!(
        "<ORedConditions>{}{}</ORedConditions>",
        condition("Kind", "==", "3"),
        condition("Sub", "==", "4")
    );
    assert_eq!(one_problem(&text(&either)), two_fields);
    let inner = format!(
        "<ORedConditions><ANDedConditions>{}{}</ANDedConditions>{}</ORedConditions>",
        condition("Kind", "==", "1"),
        condition("Sub", "==", "2"),
        condition("Kind", "==", "3")
    );
    assert_eq!(one_problem(&text(&inner)), two_fields);
}

#[test]
fn criteria_hold_one_comparison_list_or_expression() {
    let params = format!("{}{}", param("K", "U8"), param("J", "U8"));
    let identified = |criteria: &str| {
        doc(&telemetry(
            U8,
            &params,
            &format!(
                r#"<SequenceContainer name="Head" abstract="true"><EntryList>{}{}</EntryList></SequenceContainer>
                   <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Head"><RestrictionCriteria>
                   {criteria}</RestrictionCriteria></BaseContainer></SequenceContainer>"#,
                entry("K"),
                entry("J")
            ),
        ))
    };
    let k = r#"<Comparison parameterRef="K" value="1"/>"#;
    let j = r#"<Comparison parameterRef="J" value="2"/>"#;
    let one = (
        "xtce.invalid".to_string(),
        "RestrictionCriteria holds one Comparison, ComparisonList or BooleanExpression".to_string(),
    );
    assert_eq!(one_problem(&identified(&format!("{k}{j}"))), one);
    assert_eq!(
        one_problem(&identified(&format!(
            "{k}<ComparisonList>{j}</ComparisonList>"
        ))),
        one
    );
    // An empty expression or list would identify by nothing.
    let invalid = |message: &str| ("xtce.invalid".to_string(), message.to_string());
    assert_eq!(
        one_problem(&identified("<BooleanExpression/>")),
        invalid("BooleanExpression holds conditions")
    );
    assert_eq!(
        one_problem(&identified(
            "<BooleanExpression><ANDedConditions/></BooleanExpression>"
        )),
        invalid("ANDedConditions holds conditions")
    );
    assert_eq!(
        one_problem(&identified("<ComparisonList/>")),
        invalid("a ComparisonList holds comparisons")
    );
    let beside = format!(
        "<BooleanExpression>{}<ANDedConditions>{}</ANDedConditions></BooleanExpression>",
        condition("K", "==", "1"),
        condition("J", "==", "2")
    );
    assert_eq!(
        one_problem(&identified(&beside)),
        invalid("a BooleanExpression holds one Condition, ANDedConditions or ORedConditions")
    );
    // An OR of one condition is that condition.
    let lone = format!(
        "<BooleanExpression><ANDedConditions>{}<ORedConditions>{}</ORedConditions></ANDedConditions></BooleanExpression>",
        condition("K", "==", "1"),
        condition("J", "==", "2")
    );
    let (packets, _) = valid(&identified(&lone));
    assert_eq!(packets[0]["identify"], json!({ "K": 1, "J": 2 }));
    // An IncludeCondition is read the same way.
    let included = |criteria: &str| {
        let conditional = format!(
            r#"<ParameterRefEntry parameterRef="X"><IncludeCondition>{criteria}</IncludeCondition></ParameterRefEntry>"#
        );
        doc(&telemetry(
            U8,
            &format!("{params}{}", param("X", "U8")),
            &container("P", &format!("{}{}{conditional}", entry("K"), entry("J"))),
        ))
    };
    assert_eq!(
        one_problem(&included(&format!("{k}{j}"))),
        invalid("IncludeCondition holds one Comparison, ComparisonList or BooleanExpression")
    );
    assert_eq!(
        one_problem(&included("<ComparisonList/>")),
        invalid("a ComparisonList holds comparisons")
    );
}

#[test]
fn alarm_ranges_are_limits() {
    let float = |alarm: &str| {
        format!(
            r#"<FloatParameterType name="T"><UnitSet><Unit>V</Unit></UnitSet><IntegerDataEncoding sizeInBits="16"/>
               <DefaultAlarm>{alarm}</DefaultAlarm></FloatParameterType>"#
        )
    };
    let text = |alarm: &str| {
        doc(&telemetry(
            &float(alarm),
            &param("X", "T"),
            &container("P", &entry("X")),
        ))
    };
    let ranges = r#"<StaticAlarmRanges>
        <WarningRange minInclusive="24" maxInclusive="32"/>
        <CriticalRange minInclusive="20" maxInclusive="36"/>
      </StaticAlarmRanges>"#;
    let (sources, result) = import_all(&[("sat.xml", &text(ranges))]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let catalog = serde_json::to_value(&parsed.bundle.catalog).unwrap();
    assert_eq!(
        catalog["params"]["sat.x"]["limits"],
        json!({ "red_low": 20.0, "yellow_low": 24.0, "yellow_high": 32.0, "red_high": 36.0 })
    );
    validate(parsed.bundle).unwrap();
    // What MDL's two levels and thresholds don't hold is a warning.
    let messages = |alarm: &str| -> Vec<String> {
        let (sources, result) = import_all(&[("sat.xml", &text(alarm))]);
        let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
        shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, _, _, message)| message)
            .collect()
    };
    assert_eq!(
        messages(
            r#"<StaticAlarmRanges><WatchRange maxInclusive="30"/><WarningRange maxExclusive="32"/></StaticAlarmRanges>"#
        ),
        [
            "StaticAlarmRanges's WatchRange isn't imported: MDL limits have two levels, yellow and \
             red (XTCE's warning and critical)",
            "maxExclusive is imported as a limit, but not as exclusive: MDL limits don't say \
             whether a value at the limit is in alarm",
        ]
    );
    assert_eq!(
        messages(
            r#"<StaticAlarmRanges rangeForm="inside"><WarningRange maxInclusive="32"/></StaticAlarmRanges>"#
        ),
        [
            "alarm ranges that are in alarm inside them aren't imported: MDL limits are thresholds a \
          value goes beyond"
        ]
    );
}

#[test]
fn a_relative_time_is_a_number_of_its_unit() {
    let relative = |encoding: &str, units: &str| {
        format!(
            r#"<RelativeTimeParameterType name="T"><Encoding {units}>{encoding}</Encoding></RelativeTimeParameterType>"#
        )
    };
    let text = |ty: String| {
        doc(&telemetry(
            &ty,
            &param("X", "T"),
            &container("P", &entry("X")),
        ))
    };
    let sixteen = r#"<IntegerDataEncoding sizeInBits="16"/>"#;
    let (packets, _) = valid(&text(relative(sixteen, r#"scale="0.001""#)));
    assert_eq!(
        packets[0]["entries"][0],
        json!({ "kind": "field", "name": "X", "type": "uint", "size_bits": 16,
                "conversion": { "kind": "linear", "scale": 0.001, "offset": 0.0 },
                "unit": "s", "canonical": "sat.x" })
    );
    let (packets, _) = valid(&text(relative(sixteen, r#"units="days""#)));
    assert_eq!(packets[0]["entries"][0]["unit"], "d");
    assert_eq!(packets[0]["entries"][0].get("conversion"), None);
    let (code, message) = one_problem(&text(relative(sixteen, r#"units="months""#)));
    assert_eq!(code, "xtce.ignored");
    assert!(
        message.starts_with("a duration in months isn't imported with a unit"),
        "{message}"
    );
    let referenced = r#"<RelativeTimeParameterType name="T"><Encoding><IntegerDataEncoding sizeInBits="16"/></Encoding>
        <ReferenceTime><Epoch>TAI</Epoch></ReferenceTime></RelativeTimeParameterType>"#;
    assert_eq!(
        one_problem(&text(referenced.to_string())).0,
        "xtce.unsupported"
    );
}

/// A label on several raw values is `any` of comparisons, a level more,
/// so at the deepest level a condition takes, it's refused at import, not
/// left for validation to.
#[test]
fn a_label_at_the_deepest_level_is_refused_at_import() {
    let mode = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="0" label="NONE"/><Enumeration value="9" label="NONE"/></EnumerationList></EnumeratedParameterType>"#;
    let text = |levels: usize| {
        let conditional = format!(
            r#"<ParameterRefEntry parameterRef="B"><IncludeCondition>{}</IncludeCondition></ParameterRefEntry>"#,
            nested_around(levels, "M", "NONE")
        );
        doc(&telemetry(
            &format!("{U8}{mode}"),
            &format!("{}{}", param("M", "Mode"), param("B", "U8")),
            &container("P", &(entry("M") + &conditional)),
        ))
    };
    let (code, message) = one_problem(&text(31));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("conditions nested more than 32 deep"),
        "{message}"
    );
    valid(&text(30));
}

#[test]
fn deep_boolean_expressions_are_refused_not_overflowed() {
    // ANDs inside ORs inside ANDs, thousands deep.
    let depth = 5_000;
    let mut expression = condition("A", "==", "1");
    for level in 0..depth {
        let (kind, other) = if level % 2 == 0 {
            ("ANDedConditions", condition("A", "==", "2"))
        } else {
            ("ORedConditions", condition("A", "==", "3"))
        };
        expression = format!("<{kind}>{expression}{other}</{kind}>");
    }
    let conditional = format!(
        r#"<ParameterRefEntry parameterRef="B"><IncludeCondition><BooleanExpression>{expression}</BooleanExpression></IncludeCondition></ParameterRefEntry>"#
    );
    let params = format!("{}{}", param("A", "U8"), param("B", "U8"));
    let text = doc(&telemetry(
        U8,
        &params,
        &container("P", &(entry("A") + &conditional)),
    ));
    let (code, message) = one_problem(&text);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("conditions nested more than 32 deep"),
        "{message}"
    );
    // ANDs only, as identification reads them.
    let mut anded = condition("A", "==", "1");
    for _ in 0..depth {
        anded = format!(
            "<ANDedConditions>{anded}{}</ANDedConditions>",
            condition("A", "==", "1")
        );
    }
    let identify = doc(&telemetry(
        U8,
        &param("A", "U8"),
        &format!(
            r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>
               <SequenceContainer name="P"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>
               <BooleanExpression>{anded}</BooleanExpression></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
            entry("A")
        ),
    ));
    let (code, message) = one_problem(&identify);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("conditions nested more than 32 deep"),
        "{message}"
    );
}

#[test]
fn every_code_is_listed_once_under_the_importers_name() {
    let mut seen = std::collections::BTreeSet::new();
    for code in Code::ALL {
        assert!(code.as_str().starts_with("xtce."), "{code:?}");
        assert!(seen.insert(code.as_str()), "{code:?}");
    }
}

/// A CommandMetaData with these argument types and meta-commands.
fn commands(types: &str, metas: &str) -> String {
    format!(
        "<CommandMetaData><ArgumentTypeSet>{types}</ArgumentTypeSet>\
         <MetaCommandSet>{metas}</MetaCommandSet></CommandMetaData>"
    )
}

const ARG_U8: &str = r#"<IntegerArgumentType name="U8" signed="false"><IntegerDataEncoding sizeInBits="8"/></IntegerArgumentType>"#;

/// An abstract meta-command `Base` writing a sync word and an opcode
/// argument, and a concrete one, `Go`, built on it with opcode 7, holding
/// `arguments` and `entries`.
fn go(arguments: &str, entries: &str) -> String {
    format!(
        r#"<MetaCommand name="Base" abstract="true">
             <ArgumentList><Argument name="Opcode" argumentTypeRef="U8"/></ArgumentList>
             <CommandContainer name="Base"><EntryList>
               <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
               <ArgumentRefEntry argumentRef="Opcode"/>
             </EntryList></CommandContainer>
           </MetaCommand>
           <MetaCommand name="Go">
             <BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
               <ArgumentAssignment argumentName="Opcode" argumentValue="7"/>
             </ArgumentAssignmentList></BaseMetaCommand>
             <ArgumentList>{arguments}</ArgumentList>
             <CommandContainer name="Go"><EntryList>{entries}</EntryList></CommandContainer>
           </MetaCommand>"#
    )
}

fn argument(name: &str, ty: &str) -> String {
    format!(r#"<Argument name="{name}" argumentTypeRef="{ty}"/>"#)
}

fn argument_entry(name: &str) -> String {
    format!(r#"<ArgumentRefEntry argumentRef="{name}"/>"#)
}

/// `Go` with one argument `A` of a type `types` defines as `ty`.
fn go_with(types: &str, ty: &str) -> String {
    doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(&argument("A", ty), &argument_entry("A")),
    ))
}

#[test]
fn meta_commands_are_catalog_commands_and_command_packets() {
    let types = format!(
        r#"{ARG_U8}
           <EnumeratedArgumentType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="1" label="SAFE"/><Enumeration value="2" label="ON"/></EnumerationList></EnumeratedArgumentType>
           <IntegerArgumentType name="Delay" signed="false" initialValue="0x0A"><UnitSet><Unit>s</Unit></UnitSet><IntegerDataEncoding sizeInBits="16"/><ValidRangeSet><ValidRange minInclusive="1" maxInclusive="600"/></ValidRangeSet></IntegerArgumentType>"#
    );
    let arguments = r#"<Argument name="Mode" argumentTypeRef="Mode" shortDescription="Where to go"/>
        <Argument name="DelayTime" argumentTypeRef="Delay"/>"#;
    let entries = format!(
        r#"{}<ArgumentRefEntry argumentRef="DelayTime"><LocationInContainerInBits><FixedValue>4</FixedValue></LocationInContainerInBits></ArgumentRefEntry>"#,
        argument_entry("Mode")
    );
    let text = doc(&commands(&types, &go(arguments, &entries)).replace(
        r#"<MetaCommand name="Go">"#,
        r#"<MetaCommand name="Go" shortDescription="Start">"#,
    ));
    let bundle = bundle(&text);
    assert_eq!(
        bundle["catalog"]["commands"],
        json!({
            "sat.go": {
                "description": "Start",
                "arguments": [
                    {"name": "mode", "type": "enum", "states": ["SAFE", "ON"], "description": "Where to go"},
                    {"name": "delaytime", "type": "u64", "unit": "s", "range": {"min": 1, "max": 600}, "default": 10}
                ]
            }
        })
    );
    assert_eq!(
        bundle["sets"][0]["commands"],
        json!([{
            "name": "Go",
            "canonical": "sat.go",
            "entries": [
                {"kind": "field", "name": "Sync", "type": "uint", "size_bits": 16, "value": 60304},
                {"kind": "field", "name": "Opcode", "type": "uint", "size_bits": 8, "value": 7},
                {"kind": "field", "name": "Mode", "type": "uint", "size_bits": 8,
                 "conversion": {"kind": "states", "states": [{"raw": 1, "name": "SAFE"}, {"raw": 2, "name": "ON"}]},
                 "argument": "mode"},
                {"kind": "padding", "size_bits": 4},
                {"kind": "field", "name": "DelayTime", "type": "uint", "size_bits": 16, "unit": "s", "argument": "delaytime"}
            ]
        }])
    );
    let (_, result) = import_all(&[("sat.xml", &text)]);
    validate(result.unwrap().bundle).unwrap();
}

/// A command packet, an argument's field and a fixed value's field that
/// the import renames keep what the document calls them.
#[test]
fn a_renamed_meta_command_keeps_the_documents_names() {
    let text = doc(&commands(
        ARG_U8,
        &go(&argument("Delay-Time", "U8"), &argument_entry("Delay-Time")),
    ))
    .replace(
        r#"<MetaCommand name="Go">"#,
        r#"<MetaCommand name="Go-Now">"#,
    )
    .replace(r#"name="Sync""#, r#"name="Sync Word""#);
    let (bundle, warnings) = warned(&text);
    assert!(
        warnings.iter().all(|(code, _)| code == "xtce.renamed"),
        "{warnings:#?}"
    );
    assert_eq!(bundle["mdl_version"], "2.5");
    let command = &bundle["sets"][0]["commands"][0];
    assert_eq!(
        (&command["name"], &command["vendor_name"]),
        (&json!("Go_Now"), &json!("Go-Now"))
    );
    let named: Vec<(&Value, &Value)> = command["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (&entry["name"], &entry["vendor_name"]))
        .collect();
    assert_eq!(
        named,
        [
            (&json!("Sync_Word"), &json!("Sync Word")),
            (&json!("Opcode"), &Value::Null),
            (&json!("Delay_Time"), &json!("Delay-Time")),
        ]
    );
    let (_, result) = import_all(&[("sat.xml", &text)]);
    validate(result.unwrap().bundle).unwrap();
}

#[test]
fn a_referring_import_maps_onto_a_catalog_it_doesnt_define() {
    let alias =
        |name: &str| format!(r#"<AliasSet><Alias nameSpace="MDL" alias="{name}"/></AliasSet>"#);
    let params = format!(
        r#"{}<Parameter name="Temp" parameterTypeRef="U8">{}</Parameter><Parameter name="TempB" parameterTypeRef="U8">{}</Parameter>{}"#,
        param("Kind", "U8"),
        alias("eps.battery_tmp"),
        alias("eps.battery_tmp"),
        param("Volts", "U8"),
    );
    // P and Q, told apart by Kind.
    let derived = |name: &str, kind: u8, entries: &str| {
        format!(
            r#"<SequenceContainer name="{name}"><EntryList>{entries}</EntryList><BaseContainer containerRef="Base"><RestrictionCriteria><Comparison parameterRef="Kind" value="{kind}"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#
        )
    };
    let containers = format!(
        r#"<SequenceContainer name="Base" abstract="true"><EntryList>{}</EntryList></SequenceContainer>{}{}"#,
        entry("Kind"),
        derived("P", 1, &(entry("Temp") + &entry("Volts"))),
        derived("Q", 2, &entry("TempB")),
    );
    let stop = r#"<MetaCommand name="Stop"><CommandContainer name="Stop"><EntryList>
        <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
        </EntryList></CommandContainer></MetaCommand>"#;
    let metas = go(
        &(argument("A", "Delay") + &argument("B", "U8") + &argument("C", "Gain")),
        &(argument_entry("A") + &argument_entry("B") + &argument_entry("C")),
    )
    .replace(
        r#"<MetaCommand name="Go">"#,
        &format!(r#"<MetaCommand name="Go">{}"#, alias("sat.go")),
    ) + stop;
    let delay = r#"<IntegerArgumentType name="Delay" signed="false" initialValue="5"><UnitSet><Unit>s</Unit></UnitSet><IntegerDataEncoding sizeInBits="8"/><ValidRangeSet><ValidRange minInclusive="0" maxInclusive="10"/></ValidRangeSet></IntegerArgumentType>"#;
    // A float written as an 8-bit integer: its valid range states a
    // minimum, and its maximum is worked out from the encoding.
    let gain = r#"<FloatArgumentType name="Gain"><IntegerDataEncoding sizeInBits="8"/><ValidRangeSet><ValidRange minInclusive="1"/></ValidRangeSet></FloatArgumentType>"#;
    let text = doc(&(telemetry(U8, &params, &containers)
        + &commands(&format!("{ARG_U8}{delay}{gain}"), &metas)));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let options = Options::new().with_catalog(CatalogRole::Refer);
    // The owner's. Its command allows A more than A's 8-bit field holds,
    // which the vendor's range keeps it to, and B any u64.
    let owners = catalog_of(json!({
        "params": {"eps.battery_temp": {"type": "u64"}},
        "commands": {"sat.go": {"arguments": [
            {"name": "a", "type": "u64", "unit": "s", "range": {"min": 0, "max": 1000}},
            {"name": "b", "type": "u64"},
            {"name": "c", "type": "f64", "range": {"min": 0, "max": 10}}
        ]}}
    }));
    let parsed = read_with(
        sources.iter(),
        &options,
        Context::new().with_catalog(&owners),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    // Where an offset in the document is, as `shown` puts it.
    let at = |offset: Option<usize>| {
        let location = sources.iter().next().unwrap().location(offset.unwrap());
        format!("{}:{}", location.line, location.column)
    };
    // A meta-command without an alias is left out, named. (Gain's type
    // gets the warning any import of it gets: Yamcs drops the fraction MDL
    // rounds.)
    let warnings = shown(&sources, &parsed.warnings);
    assert_eq!(warnings.len(), 2, "{warnings:#?}");
    assert_eq!(warnings[0].1, "xtce.differs");
    assert_eq!(
        warnings[1],
        (
            Severity::Warning,
            "xtce.ignored".to_string(),
            at(text.find(r#"<MetaCommand name="Stop">"#)),
            "meta-command /Sat/Stop isn't imported: the catalog is another input's, and without \
             an alias in the MDL namespace it names no command there; give it one, or name it in \
             the import's aliases"
                .to_string()
        )
    );
    // Nothing is added to the catalog. Fields in two packets map to one
    // name; a parameter without an alias maps to none.
    let mut bundle = parsed.bundle;
    let json = serde_json::to_value(&bundle).unwrap();
    assert_eq!(json["catalog"], json!({}));
    let packets = &json["sets"][0]["packets"];
    let canonical =
        |packet: usize, entry: usize| packets[packet]["entries"][entry].get("canonical");
    assert_eq!(canonical(0, 0), None, "{packets:#}");
    assert_eq!(
        canonical(0, 1),
        Some(&json!("eps.battery_tmp")),
        "{packets:#}"
    );
    assert_eq!(canonical(0, 2), None, "{packets:#}");
    assert_eq!(
        canonical(1, 1),
        Some(&json!("eps.battery_tmp")),
        "{packets:#}"
    );
    let commands = &json["sets"][0]["commands"];
    assert_eq!(commands.as_array().map(Vec::len), Some(1), "{commands:#}");
    assert_eq!(commands[0]["canonical"], "sat.go");
    assert_eq!(commands[0]["entries"][2]["argument"], "a");
    // The vendor's range and initial value are the packet's own (IR 2.2),
    // since the owner's command sets the catalog's, in A's unit, which is
    // the catalog's, so it isn't written. B's type states neither, and C's
    // only a minimum: what an encoding holds isn't a limit the vendor
    // stated.
    assert_eq!(
        commands[0]["arguments"],
        json!({
            "a": { "range": { "min": 0, "max": 10 }, "default": 5 },
            "c": { "range": { "min": 1 } }
        })
    );
    assert_eq!(json["mdl_version"], "2.2");
    // Against the owner's catalog, the misspelt alias is a problem,
    // reported where each parameter has it, and so is B, which nothing
    // here narrows to what its field holds.
    bundle.catalog = owners;
    let diagnostics = parsed.map.locate_all(&validate(bundle).unwrap_err());
    let typo = |offset| {
        (
            Severity::Error,
            "unknown_canonical".to_string(),
            at(offset),
            "param eps.battery_tmp isn't in the catalog; did you mean eps.battery_temp?"
                .to_string(),
        )
    };
    assert_eq!(
        shown(&sources, &diagnostics),
        [
            (
                Severity::Error,
                "value_range".to_string(),
                at(text
                    .find(r#"argumentRef="B""#)
                    .map(|start| start + r#"argumentRef=""#.len())),
                "argument b has no range, so it can be any u64, but field B holds raw 0 to \
                 255; give the argument, or this packet's arguments, a range it can hold"
                    .to_string()
            ),
            typo(text.find("eps.battery_tmp")),
            typo(text.rfind("eps.battery_tmp")),
        ]
    );
}

#[test]
fn a_command_inherits_arguments_and_entries_root_first() {
    // Three levels: the root declares the APID and the opcode, the middle
    // assigns the APID and adds a flag, the leaf assigns the opcode and
    // writes its own argument.
    let metas = r#"
      <MetaCommand name="Root" abstract="true">
        <ArgumentList><Argument name="Apid" argumentTypeRef="U8"/><Argument name="Op" argumentTypeRef="U8"/></ArgumentList>
        <CommandContainer name="Root"><EntryList>
          <ArgumentRefEntry argumentRef="Apid"/><ArgumentRefEntry argumentRef="Op"/>
        </EntryList></CommandContainer>
      </MetaCommand>
      <MetaCommand name="Mid" abstract="true">
        <BaseMetaCommand metaCommandRef="Root"><ArgumentAssignmentList>
          <ArgumentAssignment argumentName="Apid" argumentValue="0x2A"/>
        </ArgumentAssignmentList></BaseMetaCommand>
        <ArgumentList><Argument name="Flag" argumentTypeRef="U8"/></ArgumentList>
        <CommandContainer name="Mid"><EntryList><ArgumentRefEntry argumentRef="Flag"/></EntryList>
          <BaseContainer containerRef="Root"/></CommandContainer>
      </MetaCommand>
      <MetaCommand name="Leaf">
        <BaseMetaCommand metaCommandRef="Mid"><ArgumentAssignmentList>
          <ArgumentAssignment argumentName="Op" argumentValue="3"/>
        </ArgumentAssignmentList></BaseMetaCommand>
        <ArgumentList><Argument name="Level" argumentTypeRef="U8"/></ArgumentList>
        <CommandContainer name="Leaf"><EntryList><ArgumentRefEntry argumentRef="Level"/></EntryList>
          <BaseContainer containerRef="Mid"/></CommandContainer>
      </MetaCommand>
      <MetaCommand name="Other">
        <BaseMetaCommand metaCommandRef="Root"/>
      </MetaCommand>"#;
    let bundle = bundle(&doc(&commands(ARG_U8, metas)));
    let arguments = |command: &str| -> Vec<String> {
        bundle["catalog"]["commands"][command]["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(arguments("sat.leaf"), ["flag", "level"]);
    assert_eq!(arguments("sat.other"), ["apid", "op"]);
    let leaf = &bundle["sets"][0]["commands"][0];
    let entries: Vec<(&str, &Value)> = leaf["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["name"].as_str().unwrap(),
                e.get("value").unwrap_or(&e["argument"]),
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            ("Apid", &json!(42)),
            ("Op", &json!(3)),
            ("Flag", &json!("flag")),
            ("Level", &json!("level"))
        ]
    );
}

#[test]
fn fixed_values_are_right_aligned_bit_patterns() {
    let entries = r#"
        <FixedValueEntry binaryValue="5" sizeInBits="3"/>
        <FixedValueEntry name="Word" binaryValue="0102"/>
        <FixedValueEntry name="Wide" binaryValue="00890123456789ABCDEF" sizeInBits="72"/>
        <FixedValueEntry binaryValue="00" sizeInBits="5"/>"#;
    let text = doc(&commands(ARG_U8, &go("", entries)));
    let packet = &bundle(&text)["sets"][0]["commands"][0];
    let fields: Vec<(&str, u64, &Value, Option<&str>)> = packet["entries"]
        .as_array()
        .unwrap()
        .iter()
        .skip(2)
        .map(|e| {
            (
                e["name"].as_str().unwrap(),
                e["size_bits"].as_u64().unwrap(),
                &e["value"],
                e["byte_order"].as_str(),
            )
        })
        .collect();
    // The family is big-endian (no number says otherwise), so no field
    // names its order; the 72 bits are 8, then 64.
    assert_eq!(
        fields,
        [
            ("fixed1", 3, &json!(5), None),
            ("Word", 16, &json!(258), None),
            ("Wide_1", 8, &json!(0x89), None),
            ("Wide_2", 64, &json!("81985529216486895"), None),
            ("fixed2", 5, &json!(0), None),
        ]
    );
}

/// Sign-magnitude and ones' complement integers import as MDL's `signed`
/// forms, and the bundle says the IR version that has them. An argument
/// with no valid range takes what its field holds, one negative value
/// fewer than two's complement.
#[test]
fn sign_magnitude_and_ones_complement_integers_are_signed_forms() {
    let types = r#"<IntegerParameterType name="SM" signed="true"><IntegerDataEncoding sizeInBits="12" encoding="signMagnitude"/></IntegerParameterType>
        <IntegerParameterType name="OC" signed="true"><IntegerDataEncoding sizeInBits="8" encoding="onesComplement"/></IntegerParameterType>"#;
    let params = format!("{}{}", param("Trim", "SM"), param("Bias", "OC"));
    let text = doc(&telemetry(
        types,
        &params,
        &container("P", &format!("{}{}", entry("Trim"), entry("Bias"))),
    ));
    let imported = bundle(&text);
    assert_eq!(imported["mdl_version"], "2.1");
    let entries = &imported["sets"][0]["packets"][0]["entries"];
    assert_eq!(
        (
            &entries[0]["type"],
            &entries[0]["signed"],
            &entries[0]["size_bits"]
        ),
        (&json!("int"), &json!("sign_magnitude"), &json!(12))
    );
    assert_eq!(entries[1]["signed"], "ones_complement");

    let argument_type = r#"<IntegerArgumentType name="SM" signed="true" sizeInBits="8"><IntegerDataEncoding sizeInBits="8" encoding="signMagnitude"/></IntegerArgumentType>"#;
    let text = doc(&commands(
        &format!("{ARG_U8}{argument_type}"),
        &go(&argument("A", "SM"), &argument_entry("A")),
    ));
    let commanded = bundle(&text);
    let argument = &commanded["catalog"]["commands"]["sat.go"]["arguments"][0];
    assert_eq!(
        argument["range"],
        json!({ "min": -127, "max": 127 }),
        "{argument:#}"
    );

    // Without either, the bundle stays at 2.0.
    let plain = doc(&telemetry(
        U8,
        &param("A", "U8"),
        &container("P", &entry("A")),
    ));
    assert_eq!(bundle(&plain)["mdl_version"], "2.0");
}

#[test]
fn fixed_values_in_a_little_endian_family_name_their_order() {
    let types = r#"<IntegerArgumentType name="LE" signed="false"><IntegerDataEncoding sizeInBits="16" byteOrder="leastSignificantByteFirst"/></IntegerArgumentType>"#;
    let text = doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(&argument("A", "LE"), &argument_entry("A")),
    ));
    let bundle = bundle(&text);
    assert_eq!(bundle["families"][0]["byte_order"], "little");
    let sync = &bundle["sets"][0]["commands"][0]["entries"][0];
    assert_eq!(
        (&sync["name"], &sync["byte_order"]),
        (&json!("Sync"), &json!("big"))
    );
}

#[test]
fn a_fixed_value_needs_its_bits_and_drops_higher_ones() {
    let text = |entry: &str| doc(&commands(ARG_U8, &go("", entry)));
    assert_eq!(
        one_error(&text(
            r#"<FixedValueEntry binaryValue="01" sizeInBits="12"/>"#
        )),
        (
            "xtce.invalid".into(),
            "binaryValue 01 has 8 bits, fewer than the entry's 12".into()
        )
    );
    assert_eq!(
        one_error(&text(r#"<FixedValueEntry binaryValue="0xFF"/>"#)),
        (
            "xtce.invalid".into(),
            "binaryValue \"0xFF\" isn't hexadecimal".into()
        )
    );
    assert_eq!(
        one_problem(&text(
            r#"<FixedValueEntry binaryValue="FF" sizeInBits="3"/>"#
        )),
        (
            "xtce.ignored".into(),
            "binaryValue FF's bits above its low 3 aren't imported: the entry is 3 bits, and \
             Yamcs drops them too"
                .into()
        )
    );
}

#[test]
fn string_and_binary_arguments_pad_as_yamcs_pads_them() {
    let length = |ty: &str| {
        let text = go_with(ty, "A");
        bundle(&text)["sets"][0]["commands"][0]["entries"][2]["length"].clone()
    };
    let string = |size: &str| {
        format!(
            r#"<StringArgumentType name="A"><StringDataEncoding><{size}</StringDataEncoding></StringArgumentType>"#
        )
    };
    assert_eq!(
        length(&string(
            "SizeInBits><Fixed><FixedValue>32</FixedValue></Fixed></SizeInBits>"
        )),
        json!({"kind": "fixed", "bytes": 4, "terminator": 0})
    );
    assert_eq!(
        length(&string(
            "SizeInBits><Fixed><FixedValue>32</FixedValue></Fixed><TerminationChar>00</TerminationChar></SizeInBits>"
        )),
        json!({"kind": "fixed", "bytes": 4, "terminator": 0})
    );
    assert_eq!(
        length(&string(
            "Variable><TerminationChar>0A</TerminationChar></Variable>"
        )),
        json!({"kind": "terminator", "byte": 10})
    );
    assert_eq!(
        length(
            r#"<BinaryArgumentType name="A"><BinaryDataEncoding><SizeInBits><FixedValue>16</FixedValue></SizeInBits></BinaryDataEncoding></BinaryArgumentType>"#
        ),
        json!({"kind": "fixed", "bytes": 2})
    );
    assert_eq!(
        one_error(&go_with(
            &string("SizeInBits><Fixed><FixedValue>32</FixedValue></Fixed><TerminationChar>20</TerminationChar></SizeInBits>"),
            "A"
        ))
        .0,
        "xtce.unsupported"
    );
    // A Pascal string: a size tag MDL works out, then the text.
    let text = go_with(
        &string("SizeInBits><LeadingSize sizeInBitsOfSizeTag=\"8\"/></SizeInBits>"),
        "A",
    );
    let entries = bundle(&text)["sets"][0]["commands"][0]["entries"].clone();
    assert_eq!(
        (&entries[2]["name"], entries[2].get("argument")),
        (&json!("A_size"), None)
    );
    assert_eq!(
        entries[3]["length"],
        json!({"kind": "field", "field": "A_size"})
    );
}

#[test]
fn eight_bit_characters_are_text_and_wider_ones_unsupported() {
    let string = |width: &str| {
        format!(
            r#"<StringParameterType name="Name" characterWidth="{width}"><StringDataEncoding><SizeInBits><Fixed><FixedValue>32</FixedValue></Fixed></SizeInBits></StringDataEncoding></StringParameterType>"#
        )
    };
    let text = |width: &str| {
        doc(&telemetry(
            &string(width),
            &param("N", "Name"),
            &container("P", &entry("N")),
        ))
    };
    assert_eq!(
        one_problem(&text("8")),
        (
            "xtce.ignored".into(),
            "StringParameterType Name's characterWidth isn't imported: MDL reads text by its \
             encoding"
                .into()
        )
    );
    assert_eq!(
        one_error(&text("16")),
        (
            "xtce.unsupported".into(),
            "characters of 16 bits aren't supported: MDL reads text as UTF-8, US-ASCII or \
             ISO-8859-1 bytes"
                .into()
        )
    );
}

#[test]
fn an_enumeration_label_on_two_values_is_encoded_as_the_first() {
    let ty = r#"<EnumeratedArgumentType name="A"><IntegerDataEncoding sizeInBits="8"/><EnumerationList>
        <Enumeration value="1" label="ON"/><Enumeration value="2" label="OFF"/><Enumeration value="3" label="ON"/>
      </EnumerationList></EnumeratedArgumentType>"#;
    let text = go_with(ty, "A");
    assert_eq!(
        one_problem(&text),
        (
            "xtce.ignored".into(),
            "label ON stands for 3 too, which isn't imported: an argument is encoded as its \
             label's first value, as Yamcs encodes it"
                .into()
        )
    );
    let (_, result) = import_all(&[("sat.xml", &text)]);
    let bundle = serde_json::to_value(result.unwrap().bundle).unwrap();
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][2]["conversion"]["states"],
        json!([{"raw": 1, "name": "ON"}, {"raw": 2, "name": "OFF"}])
    );
}

#[test]
fn an_enumeration_value_past_2_to_the_53_is_a_decimal_string() {
    let ty = r#"<EnumeratedArgumentType name="A"><IntegerDataEncoding sizeInBits="64"/><EnumerationList>
        <Enumeration value="1" label="ON"/><Enumeration value="9007199254740993" label="OFF"/>
      </EnumerationList></EnumeratedArgumentType>"#;
    let (_, result) = import_all(&[("sat.xml", &go_with(ty, "A"))]);
    let imported = result.unwrap().bundle;
    let bundle = serde_json::to_value(&imported).unwrap();
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][2]["conversion"]["states"],
        json!([{"raw": 1, "name": "ON"}, {"raw": "9007199254740993", "name": "OFF"}])
    );
    assert!(validate(imported).is_ok());
}

#[test]
fn where_yamcs_writes_a_float_argument_otherwise_is_a_warning() {
    let float = |attrs: &str, encoding: &str| {
        format!(r#"<FloatArgumentType name="A"{attrs}>{encoding}</FloatArgumentType>"#)
    };
    let (code, message) = one_problem(&go_with(
        &float("", r#"<IntegerDataEncoding sizeInBits="16"/>"#),
        "A",
    ));
    assert_eq!(code, "xtce.differs");
    assert!(message.starts_with("Yamcs drops the fraction"), "{message}");
    let (code, message) = one_problem(&go_with(
        &float("", r#"<FloatDataEncoding sizeInBits="64"/>"#),
        "A",
    ));
    assert_eq!(code, "xtce.differs");
    assert!(message.starts_with("Yamcs narrows a value"), "{message}");
    bundle(&go_with(
        &float(
            r#" sizeInBits="64""#,
            r#"<FloatDataEncoding sizeInBits="64"/>"#,
        ),
        "A",
    ));
    bundle(&go_with(
        &float("", r#"<FloatDataEncoding sizeInBits="32"/>"#),
        "A",
    ));
}

#[test]
fn valid_ranges_are_inclusive_ranges() {
    let range = |ty: &str| {
        bundle(&go_with(ty, "A"))["catalog"]["commands"]["sat.go"]["arguments"][0]["range"].clone()
    };
    let float = |range: &str| {
        format!(
            r#"<FloatArgumentType name="A" sizeInBits="64"><FloatDataEncoding sizeInBits="64"/>{range}</FloatArgumentType>"#
        )
    };
    assert_eq!(
        range(&float(
            r#"<ValidRangeSet><ValidRange minExclusive="0" maxExclusive="1"/></ValidRangeSet>"#
        )),
        json!({"min": 0.0_f64.next_up(), "max": 1.0_f64.next_down()})
    );
    // XTCE 1.0 and 1.1 put the range on the type.
    assert_eq!(
        range(&float(r#"<ValidRange maxInclusive="2.5"/>"#)),
        json!({"max": 2.5})
    );
    let integer = |range: &str| {
        format!(
            r#"<IntegerArgumentType name="A"><IntegerDataEncoding sizeInBits="64" encoding="twosComplement"/>{range}</IntegerArgumentType>"#
        )
    };
    assert_eq!(
        range(&integer(
            r#"<ValidRangeSet><ValidRange minInclusive="-5" maxInclusive="9007199254740991"/></ValidRangeSet>"#
        )),
        json!({"min": -5, "max": 9_007_199_254_740_991_i64})
    );
    assert_eq!(
        one_problem(&go_with(
            &float(
                r#"<ValidRangeSet><ValidRange minInclusive="0" minExclusive="0"/></ValidRangeSet>"#
            ),
            "A"
        )),
        (
            "xtce.ignored".into(),
            "minExclusive isn't imported: the range has minInclusive too, which Yamcs takes".into()
        )
    );
    // Past ±(2^53 - 1), an integer end is exact, written as a decimal
    // string.
    assert_eq!(
        range(&integer(
            r#"<ValidRangeSet><ValidRange minInclusive="-9223372036854775807" maxInclusive="9007199254740993"/></ValidRangeSet>"#
        )),
        json!({"min": "-9223372036854775807", "max": "9007199254740993"})
    );
    for (range, code) in [
        (
            r#"<ValidRangeSet><ValidRange minInclusive="0"/><ValidRange maxInclusive="9"/></ValidRangeSet>"#,
            "xtce.unsupported",
        ),
        (
            r#"<ValidRangeSet><ValidRange minInclusive="0"/></ValidRangeSet><ValidRange minInclusive="0"/>"#,
            "xtce.invalid",
        ),
    ] {
        assert_eq!(one_error(&go_with(&integer(range), "A")).0, code, "{range}");
    }
}

/// The catalog range of `Go`'s one argument `A`, from a document that
/// imports, validates, and warns only as `warnings` says.
fn validated_range(ty: &str, warnings: &[&str]) -> Value {
    let text = go_with(ty, "A");
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let codes: Vec<String> = parsed.warnings.iter().map(|w| w.code.to_string()).collect();
    assert_eq!(codes, warnings, "{:#?}", shown(&sources, &parsed.warnings));
    let bundle = serde_json::to_value(&parsed.bundle).unwrap();
    validate(parsed.bundle).unwrap();
    bundle["catalog"]["commands"]["sat.go"]["arguments"][0]
        .get("range")
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn an_integer_argument_without_a_valid_range_takes_what_its_field_holds() {
    let integer = |attrs: &str, encoding: &str| {
        format!(r#"<IntegerArgumentType name="A"{attrs}>{encoding}</IntegerArgumentType>"#)
    };
    // What the encoding holds (a u64 starts at 0 already)...
    assert_eq!(
        validated_range(
            &integer(
                r#" signed="false""#,
                r#"<IntegerDataEncoding sizeInBits="16"/>"#
            ),
            &[]
        ),
        json!({"max": 65535})
    );
    assert_eq!(
        validated_range(
            &integer(
                "",
                r#"<IntegerDataEncoding sizeInBits="12" encoding="twosComplement"/>"#
            ),
            &[]
        ),
        json!({"min": -2048, "max": 2047})
    );
    // An unsigned type over a two's complement encoding is an i64 kept at 0
    // and above, since a command writes a u64 to a uint field only.
    let unsigned_int = integer(
        r#" signed="false""#,
        r#"<IntegerDataEncoding sizeInBits="8" encoding="twosComplement"/>"#,
    );
    assert_eq!(
        validated_range(&unsigned_int, &[]),
        json!({"min": 0, "max": 127})
    );
    assert_eq!(
        bundle(&go_with(&unsigned_int, "A"))["catalog"]["commands"]["sat.go"]["arguments"][0]["type"],
        "i64"
    );
    // ...and the type: 32 signed bits unless it says otherwise, which
    // Yamcs checks a value against.
    assert_eq!(
        validated_range(
            &integer("", r#"<IntegerDataEncoding sizeInBits="64"/>"#),
            &[]
        ),
        json!({"min": 0, "max": 2_147_483_647})
    );
    // Where those are the catalog type's own, no range is needed.
    assert_eq!(
        validated_range(
            &integer(
                r#" signed="false" sizeInBits="64""#,
                r#"<IntegerDataEncoding sizeInBits="64"/>"#
            ),
            &[]
        ),
        Value::Null
    );
    assert_eq!(
        validated_range(
            &integer(
                r#" sizeInBits="64""#,
                r#"<IntegerDataEncoding sizeInBits="64" encoding="twosComplement"/>"#
            ),
            &[]
        ),
        Value::Null
    );
    // A field wider than 53 bits keeps its top values: the range's end is
    // exact, a decimal string.
    assert_eq!(
        validated_range(
            &integer(
                r#" signed="false" sizeInBits="64""#,
                r#"<IntegerDataEncoding sizeInBits="60"/>"#
            ),
            &[]
        ),
        json!({"max": "1152921504606846975"})
    );
}

#[test]
fn a_float_written_as_an_integer_takes_what_rounds_into_its_field() {
    let float = |range: &str| {
        format!(
            r#"<FloatArgumentType name="A"><IntegerDataEncoding sizeInBits="8"/>{range}</FloatArgumentType>"#
        )
    };
    let differs = ["xtce.differs"];
    // From just above -0.5 to just below 255.5.
    assert_eq!(
        validated_range(&float(""), &differs),
        json!({"min": (-0.5_f64).next_up(), "max": 255.5_f64.next_down()})
    );
    // Yamcs keeps 255.9 in the byte, dropping the fraction; MDL rounds it
    // to 256, so the range is narrowed to what MDL keeps.
    let (sources, result) = import_all(&[(
        "sat.xml",
        &go_with(
            &float(r#"<ValidRange minInclusive="0" maxExclusive="256"/>"#),
            "A",
        ),
    )]);
    let messages: Vec<String> = shown(&sources, &result.unwrap().warnings)
        .into_iter()
        .map(|(_, _, _, message)| message)
        .collect();
    assert_eq!(
        messages[1],
        "the valid range's maximum, 255.99999999999997, is narrowed to 255.49999999999997: \
         MDL rounds the values past it to 256, which the encoding can't hold, where Yamcs \
         drops their fraction"
    );
    assert_eq!(
        validated_range(
            &float(r#"<ValidRange minInclusive="0" maxExclusive="256"/>"#),
            &["xtce.differs", "xtce.differs"]
        ),
        json!({"min": 0, "max": 255.5_f64.next_down()})
    );
    // A range the byte can't hold either way is the document's to fix.
    let text = go_with(&float(r#"<ValidRange maxInclusive="300"/>"#), "A");
    let (_, result) = import_all(&[("sat.xml", &text)]);
    assert!(validate(result.unwrap().bundle).is_err());
}

#[test]
fn initial_values_are_defaults_read_as_yamcs_reads_them() {
    let default = |ty: &str, argument: &str| {
        let text = doc(&commands(
            &format!("{ARG_U8}{ty}"),
            &go(argument, &argument_entry("A")),
        ));
        bundle(&text)["catalog"]["commands"]["sat.go"]["arguments"][0]["default"].clone()
    };
    let int = r#"<IntegerArgumentType name="T" initialValue="0b1_0000"><IntegerDataEncoding sizeInBits="16"/></IntegerArgumentType>"#;
    assert_eq!(default(int, &argument("A", "T")), json!(16));
    // The argument's initial value is used over its type's.
    assert_eq!(
        default(
            int,
            r#"<Argument name="A" argumentTypeRef="T" initialValue="-3"/>"#
        ),
        json!(-3)
    );
    let boolean = r#"<BooleanArgumentType name="T" oneStringValue="ON" zeroStringValue="OFF"><IntegerDataEncoding sizeInBits="8"/></BooleanArgumentType>"#;
    let text = doc(&commands(
        &format!("{ARG_U8}{boolean}"),
        &go(
            r#"<Argument name="A" argumentTypeRef="T" initialValue="OFF"/>"#,
            &argument_entry("A"),
        ),
    ));
    let (_, result) = import_all(&[("sat.xml", &text)]);
    let bundle = serde_json::to_value(result.unwrap().bundle).unwrap();
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"][0]["default"],
        json!(false)
    );
    let binary = r#"<BinaryArgumentType name="T" initialValue="ABC"><BinaryDataEncoding><SizeInBits><FixedValue>16</FixedValue></SizeInBits></BinaryDataEncoding></BinaryArgumentType>"#;
    assert_eq!(default(binary, &argument("A", "T")), json!("0abc"));
    let float = r#"<FloatArgumentType name="T" sizeInBits="64" initialValue="2.5"><FloatDataEncoding sizeInBits="64"/></FloatArgumentType>"#;
    assert_eq!(default(float, &argument("A", "T")), json!(2.5));
    // A whole number past i64 is a double like any other.
    let wide = float.replace("2.5", "1e21");
    assert_eq!(default(&wide, &argument("A", "T")), json!(1e21));
    let enumerated = r#"<EnumeratedArgumentType name="T" initialValue="Off"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="0" label="OFF"/></EnumerationList></EnumeratedArgumentType>"#;
    assert_eq!(
        one_error(&doc(&commands(
            &format!("{ARG_U8}{enumerated}"),
            &go(&argument("A", "T"), &argument_entry("A")),
        ))),
        (
            "xtce.invalid".into(),
            "argument A's initial value: \"Off\" isn't one of its labels (OFF)".into()
        )
    );
}

#[test]
fn an_argument_no_entry_writes_is_left_out() {
    let text = doc(&commands(
        ARG_U8,
        &go(
            &(argument("A", "U8") + &argument("Note", "U8")),
            &argument_entry("A"),
        ),
    ));
    assert_eq!(
        one_problem(&text),
        (
            "xtce.ignored".into(),
            "meta-command /Sat/Go's command doesn't take its argument Note: no entry writes it, \
             so it changes no bytes"
                .into()
        )
    );
    // A command built on a meta-command may write the argument its own
    // command doesn't, so the warning is about that command only.
    let text = chain_commands("", &argument_entry("Q"))
        .replace(
            r#"<MetaCommand name="Mid" abstract="true">"#,
            r#"<MetaCommand name="Mid">"#,
        )
        .replace(
            r#"<CommandContainer name="Mid">"#,
            r#"<ArgumentList><Argument name="Q" argumentTypeRef="U8"/></ArgumentList><CommandContainer name="Mid">"#,
        );
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let warnings: Vec<(String, String)> = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(_, code, _, message)| (code, message))
        .collect();
    // Level, Root's, and Gain, Go's, are written by no entry either: each
    // command that doesn't take one says so, at its declaration.
    let level = |command: &str| {
        (
            "xtce.ignored".to_string(),
            format!(
                "meta-command /Sat/{command}'s command doesn't take argument Level, which it \
                 inherits from /Sat/Root: no entry writes it, so it changes no bytes"
            ),
        )
    };
    assert_eq!(
        warnings,
        [
            level("Mid"),
            level("Go"),
            (
                "xtce.ignored".to_string(),
                "meta-command /Sat/Mid's command doesn't take its argument Q: no entry writes \
                 it, so it changes no bytes"
                    .to_string()
            ),
            (
                "xtce.ignored".to_string(),
                "meta-command /Sat/Go's command doesn't take its argument Gain: no entry writes \
                 it, so it changes no bytes"
                    .to_string()
            ),
            (
                "xtce.differs".to_string(),
                "Q is an argument meta-command /Sat/Go inherits from /Sat/Mid: XTCE lets an \
                 ArgumentRefEntry name one, but Yamcs refuses the document, looking only among \
                 a meta-command's own arguments"
                    .to_string()
            ),
        ]
    );
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    let commands = &json["catalog"]["commands"];
    assert_eq!(commands["sat.mid"].get("arguments"), None, "{commands:#}");
    assert_eq!(commands["sat.go"]["arguments"][0]["name"], "q");
}

#[test]
fn assignments_name_inherited_arguments_once() {
    let assigning = |assignments: &str| {
        doc(&commands(
            ARG_U8,
            &go("", "").replace(
                r#"<ArgumentAssignment argumentName="Opcode" argumentValue="7"/>"#,
                assignments,
            ),
        ))
    };
    assert_eq!(
        one_error(&assigning(
            r#"<ArgumentAssignment argumentName="Op" argumentValue="7"/>"#
        )),
        (
            "xtce.reference".into(),
            "Op names no argument that meta-command /Sat/Go inherits".into()
        )
    );
    assert_eq!(
        one_error(&assigning(
            r#"<ArgumentAssignment argumentName="Opcode" argumentValue="7"/><ArgumentAssignment argumentName="Opcode" argumentValue="8"/>"#
        )),
        (
            "xtce.invalid".into(),
            "argument Opcode is given a value already".into()
        )
    );
    assert_eq!(
        one_error(&assigning(
            r#"<ArgumentAssignment argumentName="Opcode" argumentValue="seven"/>"#
        )),
        (
            "xtce.invalid".into(),
            "the value assigned to argument Opcode: \"seven\" isn't an integer".into()
        )
    );
    // A float's assigned value is unsupported, however it's spelled.
    let float = |value: &str| {
        doc(&commands(
            r#"<FloatArgumentType name="U8"><IntegerDataEncoding sizeInBits="8"/></FloatArgumentType>"#,
            &go("", "").replace(
                r#"argumentValue="7""#,
                &format!("argumentValue=\"{value}\""),
            ),
        ))
    };
    for value in ["2.5", "3"] {
        assert_eq!(
            one_error(&float(value)),
            (
                "xtce.unsupported".into(),
                "a value assigned to argument Opcode isn't supported: MDL constants are \
                 integers, text and fixed-length bytes, and the argument is a float"
                    .into()
            ),
            "{value}"
        );
    }
    // Integers read as defaults are, and checked against the valid range.
    let ranged = |value: &str| {
        doc(&commands(
            r#"<IntegerArgumentType name="U8" signed="false"><IntegerDataEncoding sizeInBits="8"/><ValidRangeSet><ValidRange minInclusive="1" maxInclusive="9"/></ValidRangeSet></IntegerArgumentType>"#,
            &go("", "").replace(
                r#"argumentValue="7""#,
                &format!("argumentValue=\"{value}\""),
            ),
        ))
    };
    let packet = &bundle(&ranged("0b1_000"))["sets"][0]["commands"][0];
    assert_eq!(packet["entries"][1]["value"], json!(8));
    assert_eq!(
        one_error(&ranged("10")),
        (
            "xtce.invalid".into(),
            "the value assigned to argument Opcode, 10, is above its maximum, 9, so Yamcs \
             refuses the command"
                .into()
        )
    );
}

/// Root declares Mode and Level; Mid, built on it, assigns Mode and writes
/// it; Go, built on Mid, declares Gain and writes Level, which it inherits
/// from Root, and then Gain. `mid` and `go` are Mid's and Go's entries.
fn chain_commands(mid: &str, go: &str) -> String {
    doc(&commands(
        ARG_U8,
        &format!(
            r#"<MetaCommand name="Root" abstract="true">
                 <ArgumentList>{}{}</ArgumentList>
                 <CommandContainer name="Root"><EntryList>
                   <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
                 </EntryList></CommandContainer>
               </MetaCommand>
               <MetaCommand name="Mid" abstract="true">
                 <BaseMetaCommand metaCommandRef="Root"><ArgumentAssignmentList>
                   <ArgumentAssignment argumentName="Mode" argumentValue="3"/>
                 </ArgumentAssignmentList></BaseMetaCommand>
                 <CommandContainer name="Mid"><EntryList>{mid}</EntryList></CommandContainer>
               </MetaCommand>
               <MetaCommand name="Go">
                 <BaseMetaCommand metaCommandRef="Mid"/>
                 <ArgumentList>{}</ArgumentList>
                 <CommandContainer name="Go"><EntryList>{go}</EntryList></CommandContainer>
               </MetaCommand>"#,
            argument("Mode", "U8"),
            argument("Level", "U8"),
            argument("Gain", "U8"),
        ),
    ))
}

#[test]
fn an_argument_entry_names_its_meta_commands_argument_or_an_inherited_one() {
    // XTCE lets an entry name an argument its meta-command inherits; Yamcs
    // looks only among the meta-command's own, and refuses the document.
    let text = chain_commands(
        &argument_entry("Mode"),
        &(argument_entry("Level") + &argument_entry("Gain")),
    );
    let (sets, warnings) = family_sets_warned(&text);
    assert_eq!(
        warnings,
        [
            (
                "xtce.differs".to_string(),
                "Mode is an argument meta-command /Sat/Mid inherits from /Sat/Root: XTCE lets \
                 an ArgumentRefEntry name one, but Yamcs refuses the document, looking only \
                 among a meta-command's own arguments"
                    .to_string()
            ),
            (
                "xtce.differs".to_string(),
                "Level is an argument meta-command /Sat/Go inherits from /Sat/Root: XTCE lets \
                 an ArgumentRefEntry name one, but Yamcs refuses the document, looking only \
                 among a meta-command's own arguments"
                    .to_string()
            ),
        ]
    );
    // Sync, Mode as assigned, then Level and Gain as given.
    let encoded = sets
        .encode(
            &CommandRequest::new("sat", "sat.go")
                .with_argument("level", 0x41_u64)
                .with_argument("gain", 0x42_u64),
        )
        .unwrap();
    assert_eq!(encoded.payload, [0xEB, 0x90, 3, 0x41, 0x42]);

    // A meta-command in the middle of the chain is a command of its own
    // when it isn't abstract. Its command doesn't take Level, which only
    // Go writes, and the warning says whose command it is.
    let concrete = |mid: &str, go: &str| {
        chain_commands(mid, go).replace(
            r#"<MetaCommand name="Mid" abstract="true">"#,
            r#"<MetaCommand name="Mid">"#,
        )
    };
    let text = concrete(
        &argument_entry("Mode"),
        &(argument_entry("Level") + &argument_entry("Gain")),
    );
    // (Nothing tells the two command packets apart, so the bundle doesn't
    // validate; the import is what's checked.)
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let warnings: Vec<(String, String)> = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(_, code, _, message)| (code, message))
        .collect();
    assert_eq!(
        warnings
            .iter()
            .map(|(code, _)| code.as_str())
            .collect::<Vec<_>>(),
        ["xtce.ignored", "xtce.differs", "xtce.differs"],
        "{warnings:#?}"
    );
    // At Level's declaration in Root, ahead of the entries.
    assert_eq!(
        warnings[0].1,
        "meta-command /Sat/Mid's command doesn't take argument Level, which it inherits from \
         /Sat/Root: no entry writes it, so it changes no bytes"
    );
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    let packets = json["sets"][0]["commands"].as_array().unwrap();
    let entries = |packet: &Value| -> Vec<String> {
        packet["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(packets.len(), 2);
    assert_eq!(packets[0]["name"], "Mid");
    assert_eq!(entries(&packets[0]), ["Sync", "Mode"]);
    assert_eq!(packets[0]["entries"][1]["value"], json!(3));
    assert_eq!(packets[1]["name"], "Go");
    assert_eq!(entries(&packets[1]), ["Sync", "Mode", "Level", "Gain"]);

    // A meta-command's entries don't reach the arguments of those built
    // on it, nor names no meta-command in the chain declares. Each command
    // built on Mid gets the same error, reported once.
    for text in [
        chain_commands(&argument_entry("Gain"), ""),
        concrete(&argument_entry("Gain"), ""),
    ] {
        assert_eq!(
            one_error(&text),
            (
                "xtce.reference".into(),
                "Gain names no argument of meta-command /Sat/Mid or one it inherits".into()
            )
        );
    }
    assert_eq!(
        one_error(&chain_commands("", &argument_entry("Opcode"))),
        (
            "xtce.reference".into(),
            "Opcode names no argument of meta-command /Sat/Go or one it inherits".into()
        )
    );
    // An argument is in one entry, along the chain as within a container.
    let (sources, result) = import_all(&[(
        "sat.xml",
        &chain_commands(&argument_entry("Level"), &argument_entry("Level")),
    )]);
    let errors: Vec<_> = shown(&sources, &result.unwrap_err())
        .into_iter()
        .filter(|(severity, ..)| *severity == Severity::Error)
        .map(|(_, code, _, message)| (code, message))
        .collect();
    assert_eq!(
        errors,
        [(
            "xtce.unsupported".to_string(),
            "argument Level is in an entry already, and MDL encodes an argument from one field"
                .to_string()
        )]
    );
    let twice = doc(&commands(
        ARG_U8,
        &go(
            &argument("A", "U8"),
            &(argument_entry("A") + &argument_entry("A")),
        ),
    ));
    assert_eq!(one_error(&twice).0, "xtce.unsupported");
}

#[test]
fn a_command_container_is_built_on_its_inherited_meta_commands() {
    // Base is the meta-command Go inherits; Other is a meta-command it
    // doesn't, and Tm a telemetry container.
    let other = r#"<MetaCommand name="Other" abstract="true"><CommandContainer name="Other"><EntryList/></CommandContainer></MetaCommand>"#;
    let based = |base: &str| {
        let metas = go("", "").replace(
            "<EntryList></EntryList></CommandContainer>",
            &format!("<EntryList></EntryList>{base}</CommandContainer>"),
        );
        doc(&format!(
            "{}{}",
            telemetry(U8, &param("P", "U8"), &container("Tm", &entry("P"))),
            commands(ARG_U8, &format!("{metas}{other}"))
        ))
    };
    bundle(&based(r#"<BaseContainer containerRef="Base"/>"#));
    bundle(&based(r#"<BaseContainer containerRef="/Sat/Base"/>"#));
    let (code, message) = one_error(&based(r#"<BaseContainer containerRef="Other"/>"#));
    assert_eq!(code, "xtce.unsupported");
    assert!(message.contains("build it on Base"), "{message}");
    // A reference resolves before it's compared, so a path naming nothing
    // isn't taken for the container its last part names.
    assert_eq!(
        one_error(&based(r#"<BaseContainer containerRef="/Nowhere/Base"/>"#)).0,
        "xtce.reference"
    );
    assert_eq!(
        one_error(&based(r#"<BaseContainer containerRef="Tm"/>"#)),
        (
            "xtce.unsupported".into(),
            "a command container built on a telemetry container isn't supported".into()
        )
    );
    let rootless = doc(&commands(
        ARG_U8,
        &format!(
            r#"{other}<MetaCommand name="Go"><CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Other"/></CommandContainer></MetaCommand>"#
        ),
    ));
    let (code, message) = one_error(&rootless);
    assert_eq!(code, "xtce.unsupported");
    assert!(message.contains("supported only when"), "{message}");
}

#[test]
fn what_a_command_packet_cant_hold_is_unsupported() {
    for (entry, message) in [
        (
            r#"<ContainerRefEntry containerRef="C"/>"#,
            "ContainerRefEntry in a command isn't supported: an MDL command packet holds \
             arguments and constants",
        ),
        (
            r#"<FixedValueEntry binaryValue="01"><IncludeCondition><Comparison parameterRef="P" value="1"/></IncludeCondition></FixedValueEntry>"#,
            "an entry of a command on a condition isn't supported: every entry of an MDL \
             command packet is written",
        ),
        (
            r#"<FixedValueEntry binaryValue="01"><RepeatEntry><Count><FixedValue>2</FixedValue></Count></RepeatEntry></FixedValueEntry>"#,
            "a repeated entry in a command isn't supported: an MDL list is an argument of its own",
        ),
    ] {
        let text = doc(&commands(ARG_U8, &go("", entry)));
        assert_eq!(
            one_error(&text),
            ("xtce.unsupported".into(), message.into()),
            "{entry}"
        );
    }
}

#[test]
fn command_and_argument_names() {
    let text = doc(&commands(
        ARG_U8,
        &go(
            r#"<Argument name="Heater-Id" argumentTypeRef="U8"/><Argument name="X" argumentTypeRef="U8"><AliasSet><Alias nameSpace="MDL" alias="level"/></AliasSet></Argument>"#,
            &(argument_entry("Heater-Id") + &argument_entry("X")),
        ),
    ));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap();
    assert_eq!(
        shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, code, _, message)| (code, message))
            .collect::<Vec<_>>(),
        [(
            "xtce.renamed".to_string(),
            "argument Heater-Id of meta-command /Sat/Go is field Heater_Id: MDL names are \
             letters, digits and '_'"
                .to_string()
        )]
    );
    let bundle = serde_json::to_value(parsed.bundle).unwrap();
    let names: Vec<&str> = bundle["catalog"]["commands"]["sat.go"]["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["heater_id", "level"]);

    // A command's catalog name is the catalog's, which params share.
    let clash = doc(&format!(
        "{}{}",
        telemetry(U8, &param("Go", "U8"), &container("P", &entry("Go"))),
        commands(ARG_U8, &go("", ""))
    ));
    assert_eq!(
        one_error(&clash),
        (
            "xtce.name".into(),
            "meta-command /Sat/Go and parameter /Sat/Go both have catalog name sat.go".into()
        )
    );
    let looped = doc(&commands(
        ARG_U8,
        r#"<MetaCommand name="A"><BaseMetaCommand metaCommandRef="B"/></MetaCommand>
           <MetaCommand name="B" abstract="true"><BaseMetaCommand metaCommandRef="A"/></MetaCommand>"#,
    ));
    assert_eq!(
        one_error(&looped),
        (
            "xtce.invalid".into(),
            "meta-command A inherits from itself".into()
        )
    );
}

/// The catalog argument of a one-argument command `Go`, its field, and the
/// codes of the warnings, from a document that validates.
fn validated_argument(ty: &str) -> (Value, Value, Vec<String>) {
    let text = go_with(ty, "A");
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let codes = parsed.warnings.iter().map(|w| w.code.to_string()).collect();
    let bundle = serde_json::to_value(&parsed.bundle).unwrap();
    if let Err(d) = validate(parsed.bundle) {
        panic!("{:#?}", shown(&sources, &parsed.map.locate_all(&d)));
    }
    (
        bundle["catalog"]["commands"]["sat.go"]["arguments"][0].clone(),
        bundle["sets"][0]["commands"][0]["entries"][2].clone(),
        codes,
    )
}

/// A float argument type `A` written in 16 unsigned bits through
/// `calibrator`, with `rest` after the encoding.
fn calibrated(calibrator: &str, rest: &str) -> String {
    format!(
        r#"<FloatArgumentType name="A"><IntegerDataEncoding sizeInBits="16"><DefaultCalibrator>{calibrator}</DefaultCalibrator></IntegerDataEncoding>{rest}</FloatArgumentType>"#
    )
}

const CENTI: &str = r#"<PolynomialCalibrator><Term coefficient="0" exponent="0"/><Term coefficient="100" exponent="1"/></PolynomialCalibrator>"#;

#[test]
fn an_argument_calibrator_is_the_inverse_and_its_inverse_the_conversion() {
    // Yamcs writes 100 v: that's the field's inverse as written, and the
    // conversion is its inverse, for decoding a command.
    let (argument, field, warnings) = validated_argument(&calibrated(
        CENTI,
        r#"<ValidRangeSet><ValidRange minInclusive="0" maxInclusive="5"/></ValidRangeSet>"#,
    ));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(argument["range"], json!({"min": 0, "max": 5}));
    assert_eq!(
        field["conversion"],
        json!({"kind": "poly", "coefficients": [0.0, 0.01]})
    );
    assert_eq!(
        field["inverse"],
        json!({"kind": "linear", "scale": 100.0, "offset": 0.0})
    );
    // Without a range, what the field holds: raw 0 to 65535, rounded.
    let (argument, _, _) = validated_argument(&calibrated(CENTI, ""));
    let (min, max) = (
        argument["range"]["min"].as_f64().unwrap(),
        argument["range"]["max"].as_f64().unwrap(),
    );
    assert_eq!(
        ((100.0 * min).round(), (100.0 * max).round()),
        (0.0, 65535.0)
    );
    assert!((100.0 * min.next_down()).round() < 0.0);
    assert!((100.0 * max.next_up()).round() > 65535.0);
}

#[test]
fn a_spline_that_only_rises_or_falls_is_a_table_read_backwards() {
    // Engineering 0 to 10 is raw 1000 down to 0, extrapolating.
    let falling = r#"<SplineCalibrator extrapolate="true"><SplinePoint raw="0" calibrated="1000"/><SplinePoint raw="10" calibrated="0"/></SplineCalibrator>"#;
    let (argument, field, warnings) = validated_argument(&calibrated(falling, ""));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        field["conversion"],
        json!({"kind": "table", "points": [{"raw": 0.0, "value": 10.0}, {"raw": 1000.0, "value": 0.0}], "extrapolate": true})
    );
    assert_eq!(field.get("inverse"), None);
    let max = argument["range"]["max"].as_f64().unwrap();
    assert!(max > 10.0, "extrapolated down to raw 0: {max}");
    // Yamcs extrapolates whatever the spline says; MDL keeps to the points.
    let kept = falling.replace(r#" extrapolate="true""#, "");
    let (argument, _, warnings) = validated_argument(&calibrated(&kept, ""));
    assert_eq!(warnings, ["xtce.differs"]);
    assert_eq!(argument["range"], json!({"min": 0, "max": 10}));
    for (spline, message) in [
        (
            r#"<SplineCalibrator order="0"><SplinePoint raw="0" calibrated="0"/><SplinePoint raw="1" calibrated="5"/></SplineCalibrator>"#,
            "an order 0 spline on an argument",
        ),
        (
            r#"<SplineCalibrator><SplinePoint raw="0" calibrated="0"/><SplinePoint raw="1" calibrated="5"/><SplinePoint raw="2" calibrated="1"/></SplineCalibrator>"#,
            "an argument spline that doesn't only rise or only fall",
        ),
        (
            r#"<PolynomialCalibrator><Term coefficient="1" exponent="2"/></PolynomialCalibrator>"#,
            "an argument calibrator of degree 2 or more",
        ),
        (
            r#"<PolynomialCalibrator><Term coefficient="3" exponent="0"/></PolynomialCalibrator>"#,
            "a constant argument calibrator",
        ),
    ] {
        let (code, text) = one_error(&go_with(&calibrated(spline, ""), "A"));
        assert_eq!(code, "xtce.unsupported", "{spline}");
        assert!(text.starts_with(message), "{text}");
    }
}

#[test]
fn a_range_on_raw_values_is_the_engineering_values_that_give_them() {
    // Raw 0 to 1000 through 100 v is engineering 0 to 10, give or take
    // the rounding at each end.
    let (argument, _, warnings) = validated_argument(&calibrated(
        CENTI,
        r#"<ValidRangeSet validRangeAppliesToCalibrated="false"><ValidRange minInclusive="0" maxInclusive="1000"/></ValidRangeSet>"#,
    ));
    assert_eq!(warnings, ["xtce.differs"]);
    let (min, max) = (
        argument["range"]["min"].as_f64().unwrap(),
        argument["range"]["max"].as_f64().unwrap(),
    );
    assert_eq!(
        ((100.0 * min).round(), (100.0 * max).round()),
        (0.0, 1000.0)
    );
    assert!((100.0 * max.next_up()).round() > 1000.0);
}

/// The limits a referring import gives the packet of `Go`, whose argument
/// `A` is of type `ty`.
fn referred_limits(ty: &str) -> Value {
    let text = go_with(ty, "A").replace(
        r#"<MetaCommand name="Go">"#,
        r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="MDL" alias="sat.go"/></AliasSet>"#,
    );
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let options = Options::new().with_catalog(CatalogRole::Refer);
    let catalog = catalog_of(json!({
        "commands": {"sat.go": {"arguments": [{"name": "a", "type": "f64"}]}}
    }));
    let parsed = read_with(
        sources.iter(),
        &options,
        Context::new().with_catalog(&catalog),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    serde_json::to_value(&parsed.bundle).unwrap()["sets"][0]["commands"][0]["arguments"].clone()
}

fn catalog_of(value: Value) -> mdl::ir::Catalog {
    serde_json::from_value(value).unwrap()
}

/// Diagnostics as (code, message).
type Pairs = Vec<(String, String)>;

/// Importing `text` with these options, referring to `owners` when it
/// refers: the bundle as JSON and its warnings, or every diagnostic.
fn named_with(
    text: &str,
    options: &Options,
    owners: Option<&mdl::ir::Catalog>,
) -> Result<(Value, Pairs), Pairs> {
    let mut sources = Sources::new();
    sources.add("sat.xml", text);
    let context = match owners {
        Some(catalog) => Context::new().with_catalog(catalog),
        None => Context::new(),
    };
    let said = |diagnostics: &[SourceDiagnostic]| {
        shown(&sources, diagnostics)
            .into_iter()
            .map(|(_, code, _, message)| (code, message))
            .collect::<Vec<_>>()
    };
    match read_with(sources.iter(), options, context) {
        Ok(parsed) => Ok((
            serde_json::to_value(&parsed.bundle).unwrap(),
            said(&parsed.warnings),
        )),
        Err(diagnostics) => Err(said(&diagnostics)),
    }
}

/// A vendor's `Go` (built on `Base`, which writes a sync word and an
/// opcode argument it assigns) taking an 8-bit argument `A`, and a
/// telemetry parameter `X` in packet `P`, none aliased.
fn unaliased() -> String {
    doc(
        &(telemetry(U8, &param("X", "U8"), &container("P", &entry("X")))
            + &commands(ARG_U8, &go(&argument("A", "U8"), &argument_entry("A")))),
    )
}

/// The owner's catalog the vendor's items mean.
fn owners_catalog() -> mdl::ir::Catalog {
    catalog_of(json!({
        "params": {"eps.x": {"type": "u64"}},
        "commands": {"cge.go": {"arguments": [{"name": "level", "type": "u64"}]}}
    }))
}

/// A referring import's names can come from its options' aliases, read as
/// MDL aliases written on those items would be: a meta-command and its
/// argument that it otherwise leaves out, and a parameter it otherwise maps
/// to nothing.
#[test]
fn the_import_options_alias_items_the_document_doesnt() {
    let refer = Options::new().with_catalog(CatalogRole::Refer);
    let owners = owners_catalog();
    // Without them, Go names no command and X no param.
    let (bundle, warnings) = named_with(&unaliased(), &refer, Some(&owners)).unwrap();
    assert_eq!(bundle["sets"][0].get("commands"), None, "{bundle}");
    assert!(
        warnings
            .iter()
            .any(|(code, message)| code == "xtce.ignored" && message.contains("/Sat/Go")),
        "{warnings:#?}"
    );
    let aliased = refer.clone().with_aliases(
        Aliases::new()
            .with_parameter("/Sat/X", "eps.x")
            .with_command("/Sat/Go", "cge.go")
            .with_argument("/Sat/Go/A", "level"),
    );
    let (bundle, warnings) = named_with(&unaliased(), &aliased, Some(&owners)).unwrap();
    assert_eq!(warnings, Vec::new());
    let command = &bundle["sets"][0]["commands"][0];
    assert_eq!(command["canonical"], "cge.go");
    assert!(
        command["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "A" && entry["argument"] == "level"),
        "{command}"
    );
    assert_eq!(
        bundle["sets"][0]["packets"][0]["entries"][0]["canonical"],
        "eps.x"
    );

    // Defining the catalog, they name what they alias.
    let (bundle, _) = named_with(
        &unaliased(),
        &Options::new().with_aliases(
            Aliases::new()
                .with_parameter("/Sat/X", "eps.x")
                .with_command("/Sat/Go", "eps.go"),
        ),
        None,
    )
    .unwrap();
    assert!(
        bundle["catalog"]["params"].get("eps.x").is_some(),
        "{bundle}"
    );
    assert!(
        bundle["catalog"]["commands"].get("eps.go").is_some(),
        "{bundle}"
    );

    // An inherited argument is named by the meta-command that declares it.
    let inherited = doc(&commands(
        ARG_U8,
        r#"<MetaCommand name="Base" abstract="true">
             <ArgumentList><Argument name="A" argumentTypeRef="U8"/></ArgumentList>
             <CommandContainer name="Base"><EntryList>
               <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
               <ArgumentRefEntry argumentRef="A"/>
             </EntryList></CommandContainer>
           </MetaCommand>
           <MetaCommand name="Go">
             <BaseMetaCommand metaCommandRef="Base"/>
             <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"/></CommandContainer>
           </MetaCommand>"#,
    ));
    let by_base = refer.clone().with_aliases(
        Aliases::new()
            .with_command("/Sat/Go", "cge.go")
            .with_argument("/Sat/Base/A", "level"),
    );
    let (bundle, _) = named_with(&inherited, &by_base, Some(&owners)).unwrap();
    let command = &bundle["sets"][0]["commands"][0];
    assert!(
        command["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["argument"] == "level"),
        "{command}"
    );
}

/// An alias the options give must name an item, and agree with the one the
/// document gives it, if any.
#[test]
fn the_import_options_aliases_name_items_and_agree_with_the_document() {
    let refer = Options::new().with_catalog(CatalogRole::Refer);
    let owners = owners_catalog();
    for (aliases, wanted) in [
        (
            Aliases::new().with_parameter("/Sat/Y", "eps.y"),
            "the aliases name parameter /Sat/Y, which no document has",
        ),
        (
            Aliases::new().with_command("/Sat/X", "cge.go"),
            "the aliases name meta-command /Sat/X, which no document has",
        ),
        (
            Aliases::new().with_command("Go", "cge.go"),
            "the aliases name meta-command Go, which no document has",
        ),
        (
            Aliases::new().with_argument("/Sat/Go/B", "level"),
            "the aliases name argument /Sat/Go/B, which no meta-command declares",
        ),
        (
            Aliases::new().with_command("/Sat/Base", "cge.go"),
            "the aliases name meta-command /Sat/Base, which is abstract, so no command; name the \
             meta-command built on it",
        ),
    ] {
        let errors = named_with(
            &unaliased(),
            &refer.clone().with_aliases(aliases),
            Some(&owners),
        )
        .unwrap_err();
        assert_eq!(
            errors,
            vec![("xtce.options".to_string(), wanted.to_string())],
            "{wanted}"
        );
    }
    // XTCE's boolean is also written 1.
    let errors = named_with(
        &unaliased().replace(r#"abstract="true""#, r#"abstract="1""#),
        &refer
            .clone()
            .with_aliases(Aliases::new().with_command("/Sat/Base", "cge.go")),
        Some(&owners),
    )
    .unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert!(errors[0].1.contains("which is abstract"), "{errors:#?}");
    // The document's own alias, in a namespace the import reads.
    let aliased = unaliased().replace(
        r#"<MetaCommand name="Go">"#,
        r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="MDL" alias="cge.go"/></AliasSet>"#,
    );
    let agreeing = refer
        .clone()
        .with_aliases(Aliases::new().with_command("/Sat/Go", "cge.go"));
    assert!(named_with(&aliased, &agreeing, Some(&owners)).is_ok());
    let contradicting = refer
        .clone()
        .with_aliases(Aliases::new().with_command("/Sat/Go", "cge.other"));
    let errors = named_with(&aliased, &contradicting, Some(&owners)).unwrap_err();
    assert_eq!(
        errors,
        vec![(
            "xtce.invalid".to_string(),
            "the import's aliases name meta-command /Sat/Go cge.other, and its alias here is \
             cge.go"
                .to_string()
        )]
    );
}

#[test]
fn a_referring_import_limits_an_argument_to_the_ends_its_type_states() {
    let polynomial = |slope: i32| {
        format!(
            r#"<PolynomialCalibrator><Term coefficient="0" exponent="0"/><Term coefficient="{slope}" exponent="1"/></PolynomialCalibrator>"#
        )
    };
    let raw = |ends: &str| {
        format!(
            r#"<ValidRangeSet validRangeAppliesToCalibrated="false"><ValidRange {ends}/></ValidRangeSet>"#
        )
    };
    let ends = |limits: &Value| {
        let range = &limits["a"]["range"];
        (range["min"].as_f64(), range["max"].as_f64())
    };
    // Raw 10 and up: engineering 9.5 and up where raw rises with it, and
    // -9.5 and down where it falls. The other end is what the encoding
    // holds, which isn't stated.
    let rising = referred_limits(&calibrated(&polynomial(1), &raw(r#"minInclusive="10""#)));
    assert_eq!(ends(&rising), (Some(9.5), None), "{rising}");
    let falling = referred_limits(&calibrated(&polynomial(-1), &raw(r#"minInclusive="10""#)));
    assert_eq!(ends(&falling), (None, Some(-9.5)), "{falling}");
    // Both raw ends state both engineering ends, whichever way.
    let both = referred_limits(&calibrated(
        &polynomial(-1),
        &raw(r#"minInclusive="10" maxInclusive="20""#),
    ));
    // (Raw 20.5 would round away from zero to 21, so the low end is just
    // inside -20.5.)
    let (min, max) = ends(&both);
    assert!(
        min.is_some_and(|min| (-20.5..-20.49).contains(&min)),
        "{both}"
    );
    assert_eq!(max, Some(-9.5), "{both}");
    // A type that states no range gives no limit.
    assert_eq!(
        referred_limits(&calibrated(&polynomial(1), "")),
        Value::Null
    );
}

#[test]
fn a_falling_spline_takes_a_range_on_raw_values_backwards() {
    // Raw 1000 down to 0 over engineering 0 to 10: raw 200 to 800 is
    // engineering 2 to 8, give or take the rounding at each end.
    let falling = r#"<SplineCalibrator extrapolate="true"><SplinePoint raw="0" calibrated="1000"/><SplinePoint raw="10" calibrated="0"/></SplineCalibrator>"#;
    let (argument, _, warnings) = validated_argument(&calibrated(
        falling,
        r#"<ValidRangeSet validRangeAppliesToCalibrated="false"><ValidRange minInclusive="200" maxInclusive="800"/></ValidRangeSet>"#,
    ));
    assert_eq!(warnings, ["xtce.differs"]);
    let (min, max) = (
        argument["range"]["min"].as_f64().unwrap(),
        argument["range"]["max"].as_f64().unwrap(),
    );
    assert!(
        (1.99..2.0).contains(&min) && (8.0..8.01).contains(&max),
        "{min} {max}"
    );
    // A given end past everything the encoding holds.
    let (code, message) = one_error(&go_with(
        &calibrated(
            CENTI,
            r#"<ValidRangeSet><ValidRange minInclusive="700"/></ValidRangeSet>"#,
        ),
        "A",
    ));
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.starts_with("the valid range's end, 700, lies past every value"),
        "{message}"
    );
}

#[test]
fn a_relative_time_argument_is_a_duration_with_a_linear_conversion() {
    let ty = r#"<RelativeTimeAgumentType name="A" initialValue="PT1.5S"><Encoding units="seconds" scale="0.001"><IntegerDataEncoding sizeInBits="32"/></Encoding></RelativeTimeAgumentType>"#;
    let (argument, field, warnings) = validated_argument(ty);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        (&argument["type"], &argument["unit"], &argument["default"]),
        (&json!("f64"), &json!("s"), &json!(1.5))
    );
    assert_eq!(
        field["conversion"],
        json!({"kind": "linear", "scale": 0.001, "offset": 0.0})
    );
    assert!(argument["range"]["max"].as_f64().unwrap() > 4_294_967.0);
    let bad = ty.replace("PT1.5S", "P1M");
    let (code, message) = one_error(&go_with(&bad, "A"));
    assert_eq!(code, "xtce.invalid");
    assert!(message.contains("isn't a duration"), "{message}");
}

/// A command `Go` built on `Base`, whose container writes the parameter
/// `Id` (an aggregate of an 8-bit `Apid` and a 1-bit enumeration `Kind`)
/// and an 8-bit `Seq`, with `criteria` on `Go`'s container.
fn with_parameters(criteria: &str) -> String {
    let types = format!(
        r#"{U8}<EnumeratedParameterType name="KindType"><IntegerDataEncoding sizeInBits="1"/><EnumerationList><Enumeration value="0" label="TM"/><Enumeration value="1" label="TC"/></EnumerationList></EnumeratedParameterType>
           <AggregateParameterType name="IdType"><MemberList><Member name="Apid" typeRef="U8"/><Member name="Kind" typeRef="KindType"/></MemberList></AggregateParameterType>"#
    );
    let params = format!("{}{}", param("Id", "IdType"), param("Seq", "U8"));
    let metas = format!(
        r#"<MetaCommand name="Base" abstract="true"><CommandContainer name="Base"><EntryList>
             <ParameterRefEntry parameterRef="Id"/><ParameterRefEntry parameterRef="Seq"/>
           </EntryList></CommandContainer></MetaCommand>
           <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"/>
             <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria>{criteria}</RestrictionCriteria></BaseContainer></CommandContainer>
           </MetaCommand>"#
    );
    doc(&format!(
        "<TelemetryMetaData><ParameterTypeSet>{types}</ParameterTypeSet><ParameterSet>{params}</ParameterSet></TelemetryMetaData>{}",
        commands("", &metas)
    ))
}

#[test]
fn a_parameter_entry_holds_what_the_sent_commands_comparison_list_gives() {
    let list = r#"<ComparisonList>
        <Comparison parameterRef="Id.Apid" value="0x2A"/>
        <Comparison parameterRef="Id/Kind" value="TC"/>
        <Comparison parameterRef="Seq" value="7"/>
      </ComparisonList>"#;
    let text = with_parameters(list);
    let packet = &bundle(&text)["sets"][0]["commands"][0];
    let fields: Vec<(&str, &Value)> = packet["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["name"].as_str().unwrap(), &e["value"]))
        .collect();
    assert_eq!(
        fields,
        [
            ("Id_Apid", &json!(42)),
            ("Id_Kind", &json!(1)),
            ("Seq", &json!(7))
        ]
    );
    let (_, result) = import_all(&[("sat.xml", &text)]);
    validate(result.unwrap().bundle).unwrap();

    // Without a value for every member, nothing to write.
    let partial = with_parameters(
        r#"<ComparisonList><Comparison parameterRef="Id.Apid" value="1"/><Comparison parameterRef="Seq" value="0"/></ComparisonList>"#,
    );
    let (code, message) = one_error(&partial);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("the sent command's criteria give /Sat/Id.Kind no value"),
        "{message}"
    );
    // Yamcs reads only a ComparisonList, and only its == comparisons:
    // with nothing else to give them values, the entries are unsupported.
    let messages = |criteria: &str| -> Vec<(String, String)> {
        let (sources, result) = import_all(&[("sat.xml", &with_parameters(criteria))]);
        shown(&sources, &result.unwrap_err())
            .into_iter()
            .map(|(_, code, _, message)| (code, message))
            .collect()
    };
    let single = messages(r#"<Comparison parameterRef="Seq" value="0"/>"#);
    assert_eq!(
        single
            .iter()
            .map(|(code, _)| code.as_str())
            .collect::<Vec<_>>(),
        ["xtce.unsupported", "xtce.unsupported", "xtce.ignored"]
    );
    assert_eq!(
        single[2].1,
        "a command container's Comparison isn't read: Yamcs fills parameter entries from a \
         ComparisonList only"
    );
    let unequal = messages(
        r#"<ComparisonList><Comparison parameterRef="Id.Apid" value="1"/><Comparison parameterRef="Id.Kind" value="TC"/><Comparison parameterRef="Seq" value="0" comparisonOperator="!="/></ComparisonList>"#,
    );
    assert_eq!(
        unequal
            .iter()
            .map(|(code, _)| code.as_str())
            .collect::<Vec<_>>(),
        ["xtce.unsupported", "xtce.ignored"]
    );
    // Yamcs reads a criteria value as an engineering value whatever
    // useCalibratedValue says; MDL takes XTCE's raw value, and says so.
    let raw = with_parameters(&list.replace(
        r#"value="TC"/>"#,
        r#"value="1" useCalibratedValue="false"/>"#,
    ));
    let (sources, result) = import_all(&[("sat.xml", &raw)]);
    let parsed = result.unwrap();
    assert_eq!(
        shown(&sources, &parsed.warnings)
            .into_iter()
            .map(|(_, code, _, _)| code)
            .collect::<Vec<_>>(),
        ["xtce.differs"]
    );
    let bundle = serde_json::to_value(parsed.bundle).unwrap();
    assert_eq!(bundle["sets"][0]["commands"][0]["entries"][1]["value"], 1);
    // Two values for one parameter.
    assert_eq!(
        one_error(&with_parameters(&list.replace(
            "</ComparisonList>",
            r#"<Comparison parameterRef="Seq" value="8"/></ComparisonList>"#
        )))
        .0,
        "xtce.invalid"
    );
}

/// A binary parameter in a command's entries holds the bytes the sent
/// command's criteria give it, as a bytes constant (IR 2.6) of exactly the
/// field's length.
#[test]
fn a_binary_parameter_entry_holds_the_bytes_the_criteria_give() {
    let text = |tag: &str| {
        let types = format!(
            r#"{U8}<BinaryParameterType name="TagType"><BinaryDataEncoding><SizeInBits><FixedValue>16</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>"#
        );
        let params = format!("{}{}", param("Tag", "TagType"), param("Seq", "U8"));
        let metas = format!(
            r#"<MetaCommand name="Base" abstract="true"><CommandContainer name="Base"><EntryList>
                 <ParameterRefEntry parameterRef="Tag"/><ParameterRefEntry parameterRef="Seq"/>
               </EntryList></CommandContainer></MetaCommand>
               <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"/>
                 <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"><RestrictionCriteria><ComparisonList>
                   <Comparison parameterRef="Tag" value="{tag}"/><Comparison parameterRef="Seq" value="7"/>
                 </ComparisonList></RestrictionCriteria></BaseContainer></CommandContainer>
               </MetaCommand>"#
        );
        doc(&format!(
            "<TelemetryMetaData><ParameterTypeSet>{types}</ParameterTypeSet><ParameterSet>{params}</ParameterSet></TelemetryMetaData>{}",
            commands("", &metas)
        ))
    };
    let (bundle, warnings) = validated_doc(&text("BEEF"));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(bundle["mdl_version"], "2.6");
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][0],
        json!({ "kind": "field", "name": "Tag", "type": "bytes",
                "length": { "kind": "fixed", "bytes": 2 }, "value": "beef" })
    );
    let sets = family_sets(&text("BEEF"));
    let payload = sets
        .encode(&CommandRequest::new("sat", "sat.go"))
        .unwrap()
        .payload;
    assert_eq!(payload, [0xbe, 0xef, 7]);
    // Yamcs pads a shorter value and cuts a longer one; MDL writes the
    // field's bytes.
    assert_eq!(
        one_error(&text("BEEFED")),
        (
            "xtce.invalid".into(),
            "the value criteria give /Sat/Tag, BEEFED, is 3 bytes, and the field holds 2 bytes: \
             Yamcs pads or cuts it to fit, and MDL writes a value of the field's length"
                .into()
        )
    );
    assert_eq!(
        one_error(&text("BEEG")),
        (
            "xtce.invalid".into(),
            r#"the value criteria give /Sat/Tag: "BEEG" isn't hexadecimal digits"#.into()
        )
    );
}

/// A value assigned to a fixed-size binary argument is a bytes constant
/// (IR 2.6): hexadecimal digits as Yamcs reads them, written in lowercase,
/// of exactly the field's length.
#[test]
fn a_value_assigned_to_a_binary_argument_is_a_bytes_constant() {
    let text = |ty: &str, value: &str| {
        let types = format!(
            r#"{ARG_U8}<BinaryArgumentType name="Key"><BinaryDataEncoding><SizeInBits>{ty}</SizeInBits></BinaryDataEncoding></BinaryArgumentType>"#
        );
        let metas = format!(
            r#"<MetaCommand name="Base" abstract="true">
                 <ArgumentList><Argument name="N" argumentTypeRef="U8"/><Argument name="Key" argumentTypeRef="Key"/><Argument name="Level" argumentTypeRef="U8"/></ArgumentList>
                 <CommandContainer name="Base"><EntryList>
                   <ArgumentRefEntry argumentRef="N"/><ArgumentRefEntry argumentRef="Key"/><ArgumentRefEntry argumentRef="Level"/>
                 </EntryList></CommandContainer>
               </MetaCommand>
               <MetaCommand name="Go">
                 <BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
                   <ArgumentAssignment argumentName="N" argumentValue="2"/>
                   <ArgumentAssignment argumentName="Key" argumentValue="{value}"/>
                 </ArgumentAssignmentList></BaseMetaCommand>
                 <CommandContainer name="Go"><EntryList/></CommandContainer>
               </MetaCommand>"#
        );
        doc(&commands(&types, &metas))
    };
    let fixed = "<FixedValue>16</FixedValue>";
    let (bundle, warnings) = validated_doc(&text(fixed, "C0fF"));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(bundle["mdl_version"], "2.6");
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][1]["value"],
        "c0ff"
    );
    let (bundle, _) = validated_doc(&text(fixed, "abc"));
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][1]["value"],
        "0abc"
    );
    let sets = family_sets(&text(fixed, "C0FF"));
    let payload = sets
        .encode(&CommandRequest::new("sat", "sat.go").with_argument("level", 5_u64))
        .unwrap()
        .payload;
    assert_eq!(payload, [2, 0xc0, 0xff, 5]);

    assert_eq!(
        one_error(&text(fixed, "C0FFEE")),
        (
            "xtce.invalid".into(),
            "the value assigned to argument Key, C0FFEE, is 3 bytes, and the field holds 2 \
             bytes: Yamcs pads or cuts it to fit, and MDL writes a value of the field's length"
                .into()
        )
    );
    assert_eq!(
        one_error(&text(fixed, "0xC0FF")),
        (
            "xtce.invalid".into(),
            r#"the value assigned to argument Key: "0xC0FF" isn't hexadecimal digits"#.into()
        )
    );
    // A size another argument gives can't hold a constant's bytes.
    let sized = r#"<DynamicValue><ArgumentInstanceRef argumentRef="N"/><LinearAdjustment slope="8"/></DynamicValue>"#;
    assert_eq!(
        one_error(&text(sized, "C0FF")),
        (
            "xtce.unsupported".into(),
            "the value assigned to argument Key isn't supported: the field doesn't hold a fixed \
             number of bytes, and an MDL bytes constant does"
                .into()
        )
    );
}

/// A document whose `Go` holds `arguments` and `entries`, with `types`
/// besides U8, imported and validated: the bundle and the warnings' codes.
fn validated_go(types: &str, arguments: &str, entries: &str) -> (Value, Vec<String>) {
    validated_doc(&doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(arguments, entries),
    )))
}

fn validated_doc(text: &str) -> (Value, Vec<String>) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let codes = parsed.warnings.iter().map(|w| w.code.to_string()).collect();
    let bundle = serde_json::to_value(&parsed.bundle).unwrap();
    if let Err(d) = validate(parsed.bundle) {
        panic!("{:#?}", shown(&sources, &parsed.map.locate_all(&d)));
    }
    (bundle, codes)
}

/// A one-dimensional array argument type over `element`, its last index
/// `ending` (an IntegerValue's content).
fn argument_array_type(name: &str, element: &str, ending: &str, rest: &str) -> String {
    format!(
        r#"<ArrayArgumentType name="{name}" arrayTypeRef="{element}"{rest}><DimensionList><Dimension><StartingIndex><FixedValue>0</FixedValue></StartingIndex><EndingIndex>{ending}</EndingIndex></Dimension></DimensionList></ArrayArgumentType>"#
    )
}

const BY_ARGUMENT_N: &str = r#"<DynamicValue><ArgumentInstanceRef argumentRef="N"/><LinearAdjustment intercept="-1"/></DynamicValue>"#;

#[test]
fn an_aggregate_argument_is_an_argument_per_member() {
    let types = r#"<AggregateArgumentType name="Pos"><MemberList>
        <Member name="X" typeRef="U8"/><Member name="Y" typeRef="U8" initialValue="5"/>
      </MemberList></AggregateArgumentType>"#;
    let (bundle, warnings) = validated_go(
        types,
        r#"<Argument name="Target" argumentTypeRef="Pos" initialValue='{"X": 3}'/>"#,
        &argument_entry("Target"),
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    let arguments = &bundle["catalog"]["commands"]["sat.go"]["arguments"];
    assert_eq!(
        arguments,
        &json!([
            {"name": "target_x", "type": "u64", "range": {"max": 255}, "default": 3},
            {"name": "target_y", "type": "u64", "range": {"max": 255}, "default": 5}
        ])
    );
    let entries = &bundle["sets"][0]["commands"][0]["entries"];
    assert_eq!(
        (&entries[2]["name"], &entries[2]["argument"]),
        (&json!("Target_X"), &json!("target_x"))
    );
    assert_eq!(
        (&entries[3]["name"], &entries[3]["argument"]),
        (&json!("Target_Y"), &json!("target_y"))
    );

    // Assigned, it's a constant per member: the JSON's, else the member's
    // initial value.
    let metas = format!(
        r#"<MetaCommand name="Base" abstract="true">
             <ArgumentList><Argument name="Target" argumentTypeRef="Pos"/></ArgumentList>
             <CommandContainer name="Base"><EntryList>{}</EntryList></CommandContainer>
           </MetaCommand>
           <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
             <ArgumentAssignment argumentName="Target" argumentValue='{{"X": 1}}'/>
           </ArgumentAssignmentList></BaseMetaCommand></MetaCommand>"#,
        argument_entry("Target")
    );
    let (bundle, _) = validated_doc(&doc(&commands(&format!("{ARG_U8}{types}"), &metas)));
    let values: Vec<&Value> = bundle["sets"][0]["commands"][0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["value"])
        .collect();
    assert_eq!(values, [&json!(1), &json!(5)]);
    let bad = metas.replace(r#"{"X": 1}"#, r#"{"Z": 1}"#);
    assert_eq!(
        one_error(&doc(&commands(&format!("{ARG_U8}{types}"), &bad))),
        (
            "xtce.invalid".into(),
            "argument Target has no member Z".into()
        )
    );
}

#[test]
fn an_array_argument_is_a_list_argument() {
    let types = argument_array_type(
        "Three",
        "U8",
        "<FixedValue>2</FixedValue>",
        r#" initialValue="[1, 2, 3]""#,
    );
    let (bundle, warnings) = validated_go(
        &types,
        &argument("Levels", "Three"),
        &argument_entry("Levels"),
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    // Yamcs skips an ArrayArgumentRefEntry; MDL writes the array, as XTCE
    // says, and warns.
    let (same, warnings) = validated_go(
        &types,
        &argument("Levels", "Three"),
        r#"<ArrayArgumentRefEntry argumentRef="Levels" lastEntryForThisArrayInstance="true"/>"#,
    );
    assert_eq!(warnings, ["xtce.differs"]);
    assert_eq!(
        same["sets"][0]["commands"][0]["entries"][2],
        bundle["sets"][0]["commands"][0]["entries"][2]
    );
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([{"name": "levels", "type": "u64", "range": {"max": 255},
                "list": {"min": 3, "max": 3}, "default": [1, 2, 3]}])
    );
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][2],
        json!({"kind": "array", "name": "Levels", "count": {"kind": "fixed", "count": 3},
               "element": {"kind": "scalar", "type": "uint", "size_bits": 8},
               "argument": "levels"})
    );
    // A list is written whole, by one entry.
    let subset = r#"<ArrayArgumentRefEntry argumentRef="Levels"><DimensionList><Dimension><StartingIndex><FixedValue>0</FixedValue></StartingIndex><EndingIndex><FixedValue>1</FixedValue></EndingIndex></Dimension></DimensionList></ArrayArgumentRefEntry>"#;
    let text = doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(&argument("Levels", "Three"), subset),
    ));
    assert_eq!(one_error(&text).0, "xtce.unsupported");
}

#[test]
fn an_argument_giving_a_count_is_the_count_field() {
    let types = argument_array_type("Some", "U8", BY_ARGUMENT_N, "");
    let arguments = argument("N", "U8") + &argument("Values", "Some");
    let (bundle, warnings) = validated_go(
        &types,
        &arguments,
        &(argument_entry("N") + &argument_entry("Values")),
    );
    assert_eq!(warnings, ["xtce.ignored"]);
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([{"name": "values", "type": "u64", "range": {"max": 255}, "list": {"max": 255}}])
    );
    let entries = &bundle["sets"][0]["commands"][0]["entries"];
    assert_eq!(
        entries[2],
        json!({"kind": "field", "name": "N", "type": "uint", "size_bits": 8})
    );
    assert_eq!(entries[3]["count"], json!({"kind": "field", "field": "N"}));

    // The count field comes first.
    let (code, message) = one_error(&doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(
            &arguments,
            &(argument_entry("Values") + &argument_entry("N")),
        ),
    )));
    assert_eq!(code, "xtce.unsupported");
    assert!(message.contains("isn't written before it"), "{message}");

    // Assigned, the size is a constant and the count fixed.
    let metas = format!(
        r#"<MetaCommand name="Base" abstract="true"><ArgumentList>{arguments}</ArgumentList>
             <CommandContainer name="Base"><EntryList>{}{}</EntryList></CommandContainer></MetaCommand>
           <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
             <ArgumentAssignment argumentName="N" argumentValue="2"/>
           </ArgumentAssignmentList></BaseMetaCommand></MetaCommand>"#,
        argument_entry("N"),
        argument_entry("Values")
    );
    let (bundle, _) = validated_doc(&doc(&commands(&format!("{ARG_U8}{types}"), &metas)));
    let entries = &bundle["sets"][0]["commands"][0]["entries"];
    assert_eq!(entries[0]["value"], 2);
    assert_eq!(entries[1]["count"], json!({"kind": "fixed", "count": 2}));
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"][0]["list"],
        json!({"min": 2, "max": 2})
    );
}

/// A string argument's buffer may hold a size tag or a terminator, which
/// MDL writes as Yamcs does: a tag, the value and NULs to the end of a
/// fixed buffer; in a buffer another argument sizes, which MDL works
/// out, the value and one terminator, or a tag and the value.
#[test]
fn a_string_arguments_buffer_holds_a_size_tag_or_a_terminator() {
    let text_type = |encoding: &str| {
        format!(
            r#"<StringArgumentType name="Text"><StringDataEncoding encoding="US-ASCII">{encoding}</StringDataEncoding></StringArgumentType>"#
        )
    };
    let sized = |inside: &str| {
        text_type(&format!(
            r#"<Variable maxSizeInBits="256"><DynamicValue><ArgumentInstanceRef argumentRef="L"/><LinearAdjustment slope="8"/></DynamicValue>{inside}</Variable>"#
        ))
    };
    let encoded = |types: &str, arguments: &str, entries: &str, name: &str| {
        let text = doc(&commands(
            &format!("{ARG_U8}{types}"),
            &go(arguments, entries),
        ));
        let (sets, _) = family_sets_warned(&text);
        sets.encode(&CommandRequest::new("sat", "sat.go").with_argument("name", name))
            .map(|encoded| encoded.payload)
            .map_err(|e| e.code())
    };
    // Sync, opcode 7, then the argument's bytes.
    let sent = |rest: &[u8]| [&[0xEB, 0x90, 7][..], rest].concat();
    let fixed = text_type(
        r#"<SizeInBits><Fixed><FixedValue>48</FixedValue></Fixed><LeadingSize sizeInBitsOfSizeTag="8"/></SizeInBits>"#,
    );
    let name = || argument("Name", "Text");
    assert_eq!(
        encoded(&fixed, &name(), &argument_entry("Name"), "ab"),
        Ok(sent(&[2, b'a', b'b', 0, 0, 0]))
    );
    assert_eq!(
        encoded(&fixed, &name(), &argument_entry("Name"), "abcdef"),
        Err("bad_length")
    );
    let with_size = || argument("L", "U8") + &argument("Name", "Text");
    let both = || argument_entry("L") + &argument_entry("Name");
    assert_eq!(
        encoded(
            &sized("<TerminationChar>00</TerminationChar>"),
            &with_size(),
            &both(),
            "ab"
        ),
        Ok(sent(&[3, b'a', b'b', 0]))
    );
    assert_eq!(
        encoded(
            &sized(r#"<LeadingSize sizeInBitsOfSizeTag="16"/>"#),
            &with_size(),
            &both(),
            "ab"
        ),
        Ok(sent(&[4, 0, 2, b'a', b'b']))
    );
    let (bundle, _) = validated_go(
        &sized("<TerminationChar>00</TerminationChar>"),
        &with_size(),
        &both(),
    );
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][3]["length"],
        json!({ "kind": "field", "field": "L", "terminator": 0 })
    );
    assert_eq!(bundle["mdl_version"], "2.5");

    // A size an assignment fixes makes a fixed buffer, padded with NULs as
    // Yamcs pads it: after a size tag and the value, or after one
    // terminator, which is then NUL.
    let assigned = |inside: &str| {
        doc(&commands(
            &format!("{ARG_U8}{}", sized(inside)),
            r#"<MetaCommand name="Base" abstract="true">
                 <ArgumentList><Argument name="L" argumentTypeRef="U8"/><Argument name="Name" argumentTypeRef="Text"/></ArgumentList>
                 <CommandContainer name="Base"><EntryList>
                   <ArgumentRefEntry argumentRef="L"/><ArgumentRefEntry argumentRef="Name"/>
                 </EntryList></CommandContainer>
               </MetaCommand>
               <MetaCommand name="Go">
                 <BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
                   <ArgumentAssignment argumentName="L" argumentValue="4"/>
                 </ArgumentAssignmentList></BaseMetaCommand>
               </MetaCommand>"#,
        ))
    };
    let (bundle, _) = validated_doc(&assigned(r#"<LeadingSize sizeInBitsOfSizeTag="8"/>"#));
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][1]["length"],
        json!({ "kind": "fixed", "bytes": 4, "leading_size_bits": 8 })
    );
    let (sets, _) = family_sets_warned(&assigned(r#"<LeadingSize sizeInBitsOfSizeTag="8"/>"#));
    let payload = sets
        .encode(&CommandRequest::new("sat", "sat.go").with_argument("name", "ab"))
        .unwrap()
        .payload;
    assert_eq!(payload, [4, 2, b'a', b'b', 0]);
    assert_eq!(
        one_error(&assigned("<TerminationChar>0A</TerminationChar>")),
        (
            "xtce.unsupported".into(),
            crate::types::NON_NUL_FIXED_TERMINATOR.into()
        )
    );
}

#[test]
fn an_argument_giving_a_length_is_the_length_field() {
    let types = r#"<StringArgumentType name="Text"><StringDataEncoding><Variable maxSizeInBits="256"><DynamicValue><ArgumentInstanceRef argumentRef="L"/><LinearAdjustment slope="8"/></DynamicValue></Variable></StringDataEncoding></StringArgumentType>"#;
    let (bundle, warnings) = validated_go(
        &format!(
            "{types}<IntegerArgumentType name=\"I8\"><IntegerDataEncoding sizeInBits=\"8\" encoding=\"twosComplement\"/></IntegerArgumentType>"
        ),
        &(argument("L", "U8") + &argument("Name", "Text")),
        &(argument_entry("L") + &argument_entry("Name")),
    );
    assert_eq!(warnings, ["xtce.ignored", "xtce.ignored"]);
    let entries = &bundle["sets"][0]["commands"][0]["entries"];
    assert_eq!(entries[3]["length"], json!({"kind": "field", "field": "L"}));
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([{"name": "name", "type": "str"}])
    );
    // A size is an unsigned integer, and names an argument of the command.
    let signed = doc(&commands(
        &format!(
            "{ARG_U8}{types}<IntegerArgumentType name=\"I8\"><IntegerDataEncoding sizeInBits=\"8\" encoding=\"twosComplement\"/></IntegerArgumentType>"
        ),
        &go(
            &(argument("L", "I8") + &argument("Name", "Text")),
            &(argument_entry("L") + &argument_entry("Name")),
        ),
    ));
    assert_eq!(one_error(&signed).0, "xtce.unsupported");
    let nameless = doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(&argument("Name", "Text"), &argument_entry("Name")),
    ));
    assert_eq!(
        one_error(&nameless),
        (
            "xtce.reference".into(),
            "L names no argument of this command".into()
        )
    );
}

#[test]
fn an_array_of_aggregates_is_records_of_one_list_per_member() {
    let types = format!(
        r#"<IntegerArgumentType name="U16" signed="false"><IntegerDataEncoding sizeInBits="16"/></IntegerArgumentType>
           <AggregateArgumentType name="Target"><MemberList><Member name="Id" typeRef="U8"/><Member name="Range" typeRef="U16"/></MemberList></AggregateArgumentType>
           {}"#,
        argument_array_type(
            "Targets",
            "Target",
            "<FixedValue>1</FixedValue>",
            r#" initialValue='[{"Id": 1, "Range": 100}, {"Id": 2, "Range": 200}]'"#
        )
    );
    let (bundle, warnings) = validated_go(
        &types,
        &argument("Targets", "Targets"),
        &argument_entry("Targets"),
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    let arguments = &bundle["catalog"]["commands"]["sat.go"]["arguments"];
    assert_eq!(
        (
            &arguments[0]["name"],
            &arguments[0]["default"],
            &arguments[0]["list"]
        ),
        (
            &json!("targets_id"),
            &json!([1, 2]),
            &json!({"min": 2, "max": 2})
        )
    );
    assert_eq!(
        (&arguments[1]["name"], &arguments[1]["default"]),
        (&json!("targets_range"), &json!([100, 200]))
    );
    let set = &bundle["sets"][0];
    assert_eq!(
        set["commands"][0]["entries"][2]["element"],
        json!({"kind": "struct", "name": "Go_Targets_element"})
    );
    assert_eq!(
        set["types"]["Go_Targets_element"]["entries"],
        json!([
            {"kind": "field", "name": "Id", "type": "uint", "size_bits": 8, "argument": "targets_id"},
            {"kind": "field", "name": "Range", "type": "uint", "size_bits": 16, "argument": "targets_range"}
        ])
    );
}

#[test]
fn a_nested_aggregate_is_completed_as_yamcs_completes_it() {
    // pos's own initial value gives x; y's gives y; the argument's gives z.
    let types = r#"<AggregateArgumentType name="Inner"><MemberList>
          <Member name="x" typeRef="U8"/><Member name="y" typeRef="U8" initialValue="7"/>
        </MemberList></AggregateArgumentType>
        <AggregateArgumentType name="Outer"><MemberList>
          <Member name="pos" typeRef="Inner" initialValue='{"x": 4}'/><Member name="z" typeRef="U8"/>
        </MemberList></AggregateArgumentType>"#;
    let defaults = |initial: &str| {
        let (bundle, _) = validated_go(
            types,
            &format!(r#"<Argument name="T" argumentTypeRef="Outer" initialValue='{initial}'/>"#),
            &argument_entry("T"),
        );
        bundle["catalog"]["commands"]["sat.go"]["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["name"].as_str().unwrap().to_string(),
                    a["default"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        defaults(r#"{"z": 1}"#),
        [
            ("t_pos_x".to_string(), json!(4)),
            ("t_pos_y".to_string(), json!(7)),
            ("t_z".to_string(), json!(1))
        ]
    );
    // Given pos, its members come from it, else their own initial values:
    // x has none, so no default.
    assert_eq!(
        defaults(r#"{"pos": {"y": 2}, "z": 1}"#),
        [
            ("t_pos_x".to_string(), Value::Null),
            ("t_pos_y".to_string(), json!(2)),
            ("t_z".to_string(), json!(1))
        ]
    );
    // pos is an aggregate, so its value is an object.
    let text = doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(
            r#"<Argument name="T" argumentTypeRef="Outer" initialValue='{"pos": 5}'/>"#,
            &argument_entry("T"),
        ),
    ));
    let (code, message) = one_error(&text);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.starts_with("member pos of argument T is an aggregate"),
        "{message}"
    );
    // A member's initial value names only its members.
    let bad = types.replace(r#"{"x": 4}"#, r#"{"w": 4}"#);
    let text = doc(&commands(
        &format!("{ARG_U8}{bad}"),
        &go(&argument("T", "Outer"), &argument_entry("T")),
    ));
    assert_eq!(
        one_error(&text),
        (
            "xtce.invalid".into(),
            "member pos of argument T has no member w".into()
        )
    );
}

#[test]
fn records_of_two_commands_are_named_for_their_meta_commands() {
    let types = argument_array_type("Points", "Pair", "<FixedValue>1</FixedValue>", "")
        + r#"<AggregateArgumentType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="b" typeRef="U8"/></MemberList></AggregateArgumentType>"#;
    let meta = |name: &str, op: &str| {
        format!(
            r#"<MetaCommand name="{name}"><ArgumentList>{}</ArgumentList><CommandContainer name="{name}"><EntryList><FixedValueEntry name="Op" binaryValue="{op}"/>{}</EntryList></CommandContainer></MetaCommand>"#,
            argument("Points", "Points"),
            argument_entry("Points")
        )
    };
    let (bundle, warnings) = validated_doc(&doc(&commands(
        &format!("{ARG_U8}{types}"),
        &(meta("A", "01") + &meta("B", "02")),
    )));
    assert!(warnings.is_empty(), "{warnings:?}");
    let names: Vec<&String> = bundle["sets"][0]["types"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(names, ["A_Points_element", "B_Points_element"]);
}

#[test]
fn a_record_type_another_struct_type_names_is_told_apart() {
    let pair = r#"<AggregateArgumentType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="b" typeRef="U8"/></MemberList></AggregateArgumentType>"#.to_string()
        + &argument_array_type("Points", "Pair", "<FixedValue>1</FixedValue>", "");
    let meta = |name: &str, field: &str, op: &str| {
        format!(
            r#"<MetaCommand name="{name}"><ArgumentList>{}</ArgumentList><CommandContainer name="{name}"><EntryList><FixedValueEntry name="Op" binaryValue="{op}"/>{}</EntryList></CommandContainer></MetaCommand>"#,
            argument(field, "Points"),
            argument_entry(field)
        )
    };
    let names = |bundle: &Value| -> Vec<String> {
        bundle["sets"][0]["types"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    // A_B's Points and A's B_Points both join to A_B_Points.
    let (bundle, _) = validated_doc(&doc(&commands(
        &format!("{ARG_U8}{pair}"),
        &(meta("A_B", "Points", "01") + &meta("A", "B_Points", "02")),
    )));
    assert_eq!(
        names(&bundle),
        ["Sat_A_B_Points_element", "Sat_A_B__Points_element"]
    );
    // A telemetry array of aggregates A_Points has A_Points_element.
    let telemetry_types = format!(
        r#"{U8}<AggregateParameterType name="PairT"><MemberList><Member name="a" typeRef="U8"/></MemberList></AggregateParameterType>
           <ArrayParameterType name="PointsT" arrayTypeRef="PairT"><DimensionList><Dimension><StartingIndex><FixedValue>0</FixedValue></StartingIndex><EndingIndex><FixedValue>1</FixedValue></EndingIndex></Dimension></DimensionList></ArrayParameterType>"#
    );
    let text = doc(&format!(
        "{}{}",
        telemetry(
            &telemetry_types,
            &param("A_Points", "PointsT"),
            &container("P", &entry("A_Points"))
        ),
        commands(&format!("{ARG_U8}{pair}"), &meta("A", "Points", "01"))
    ));
    let (bundle, warnings) = validated_doc(&text);
    assert_eq!(warnings, ["xtce.renamed"]);
    assert_eq!(names(&bundle), ["A_Points_element", "Sat_A_Points_element"]);
}

#[test]
fn an_unwritten_value_shares_a_length_and_member_initial_values_are_checked() {
    // Name and Note share L, but only Name is written.
    let text_type = r#"<StringArgumentType name="Text"><StringDataEncoding><Variable maxSizeInBits="256"><DynamicValue><ArgumentInstanceRef argumentRef="L"/><LinearAdjustment slope="8"/></DynamicValue></Variable></StringDataEncoding></StringArgumentType>"#;
    validated_go(
        text_type,
        &(argument("L", "U8") + &argument("Name", "Text") + &argument("Note", "Text")),
        &(argument_entry("L") + &argument_entry("Name")),
    );
    // pos's initial value is checked though the argument gives pos whole.
    let types = r#"<AggregateArgumentType name="Inner"><MemberList><Member name="x" typeRef="U8"/></MemberList></AggregateArgumentType>
        <AggregateArgumentType name="Outer"><MemberList><Member name="pos" typeRef="Inner" initialValue='{"w": 4}'/></MemberList></AggregateArgumentType>"#;
    let text = doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(
            r#"<Argument name="T" argumentTypeRef="Outer" initialValue='{"pos": {"x": 1}}'/>"#,
            &argument_entry("T"),
        ),
    ));
    assert_eq!(
        one_error(&text),
        (
            "xtce.invalid".into(),
            "member pos of argument T has no member w".into()
        )
    );
    // An ArrayArgumentRefEntry names an array argument.
    let text = doc(&commands(
        ARG_U8,
        &go(
            &argument("A", "U8"),
            r#"<ArrayArgumentRefEntry argumentRef="A"/>"#,
        ),
    ));
    assert_eq!(
        one_error(&text),
        (
            "xtce.invalid".into(),
            "an ArrayArgumentRefEntry names an array argument".into()
        )
    );
}

#[test]
fn sizes_are_bounded_and_fixed_as_their_arguments_say() {
    // A 32-bit count whose last index is N counts up to 2^32 values; the
    // list stops at the most a u32 holds.
    let types = r#"<IntegerArgumentType name="U32" signed="false"><IntegerDataEncoding sizeInBits="32"/></IntegerArgumentType>"#.to_string()
        + &argument_array_type(
            "Some",
            "U8",
            r#"<DynamicValue><ArgumentInstanceRef argumentRef="N"/></DynamicValue>"#,
            "",
        );
    let (bundle, _) = validated_go(
        &types,
        &(argument("N", "U32") + &argument("Values", "Some")),
        &(argument_entry("N") + &argument_entry("Values")),
    );
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"][0]["list"],
        json!({"min": 1, "max": 4_294_967_295_u32})
    );
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][3]["count"],
        json!({"kind": "field", "field": "N", "add": 1})
    );

    // An assigned length is a fixed, NUL-padded buffer.
    let text_type = r#"<StringArgumentType name="Text"><StringDataEncoding><Variable maxSizeInBits="256"><DynamicValue><ArgumentInstanceRef argumentRef="L"/><LinearAdjustment slope="8"/></DynamicValue></Variable></StringDataEncoding></StringArgumentType>"#;
    let metas = format!(
        r#"<MetaCommand name="Base" abstract="true"><ArgumentList>{}{}</ArgumentList>
             <CommandContainer name="Base"><EntryList>{}{}</EntryList></CommandContainer></MetaCommand>
           <MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
             <ArgumentAssignment argumentName="L" argumentValue="4"/>
           </ArgumentAssignmentList></BaseMetaCommand></MetaCommand>"#,
        argument("L", "U8"),
        argument("Name", "Text"),
        argument_entry("L"),
        argument_entry("Name")
    );
    let (bundle, _) = validated_doc(&doc(&commands(&format!("{ARG_U8}{text_type}"), &metas)));
    assert_eq!(
        bundle["sets"][0]["commands"][0]["entries"][1]["length"],
        json!({"kind": "fixed", "bytes": 4, "terminator": 0})
    );
}

#[test]
fn sizes_mdl_cant_take_are_unsupported() {
    let text = r#"<StringArgumentType name="Text"><StringDataEncoding><Variable maxSizeInBits="256"><DynamicValue><ArgumentInstanceRef argumentRef="L"/><LinearAdjustment slope="8"/></DynamicValue></Variable></StringDataEncoding></StringArgumentType>"#;
    let some = argument_array_type("Some", "U8", BY_ARGUMENT_N, "");
    let pair = r#"<AggregateArgumentType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="b" typeRef="U8"/></MemberList></AggregateArgumentType>"#;
    let ranged = r#"<IntegerArgumentType name="Big" signed="false"><IntegerDataEncoding sizeInBits="8"/><ValidRangeSet><ValidRange minInclusive="300" maxInclusive="400"/></ValidRangeSet></IntegerArgumentType>"#;
    let by_param = argument_array_type(
        "ByParam",
        "U8",
        r#"<DynamicValue><ParameterInstanceRef parameterRef="P"/></DynamicValue>"#,
        "",
    );
    let flat = |arguments: &str, entries: &str| {
        doc(&commands(
            &format!("{ARG_U8}{text}{some}{pair}{ranged}{by_param}"),
            &go(arguments, entries),
        ))
    };
    let cases = [
        // One argument as both a count and a length.
        (
            flat(
                &(argument("N", "U8") + &argument("Values", "Some") + &argument("Name", "Text")),
                &(argument_entry("N") + &argument_entry("Values") + &argument_entry("Name")),
            )
            .replace(r#"argumentRef="L""#, r#"argumentRef="N""#),
            "gives both a count and a length",
        ),
        // A length for two values.
        (
            flat(
                &(argument("L", "U8") + &argument("Name", "Text") + &argument("Note", "Text")),
                &(argument_entry("L") + &argument_entry("Name") + &argument_entry("Note")),
            ),
            "gives the length of two values",
        ),
        // An aggregate as a size.
        (
            flat(
                &(argument("N", "Pair") + &argument("Values", "Some")),
                &(argument_entry("N") + &argument_entry("Values")),
            ),
            "not an aggregate's or a list's",
        ),
        // A size of nothing written.
        (
            flat(
                &(argument("N", "U8") + &argument("Values", "Some")),
                &argument_entry("N"),
            ),
            "gives the size of an argument no entry writes",
        ),
        // A size whose range its field can't hold.
        (
            flat(
                &(argument("N", "Big") + &argument("Values", "Some")),
                &(argument_entry("N") + &argument_entry("Values")),
            ),
            "its valid range lies outside the raw values its field holds",
        ),
        // A size a parameter gives.
        (
            flat(&argument("Values", "ByParam"), &argument_entry("Values")),
            "a size a parameter gives isn't supported in a command",
        ),
    ];
    for (text, expected) in cases {
        let errors: Vec<String> = {
            let (sources, result) = import_all(&[("sat.xml", &text)]);
            shown(&sources, &result.unwrap_err())
                .into_iter()
                .filter(|(severity, ..)| *severity == Severity::Error)
                .map(|(_, _, _, message)| message)
                .collect()
        };
        assert!(
            errors.len() == 1 && errors[0].contains(expected),
            "{expected}: {errors:#?}"
        );
    }
}

#[test]
fn array_argument_shapes_mdl_cant_write_are_unsupported() {
    let pair = r#"<AggregateArgumentType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="b" typeRef="U8"/></MemberList></AggregateArgumentType>"#;
    let cases = [
        (
            argument_array_type("Three", "U8", "<FixedValue>2</FixedValue>", "")
                + r#"<AggregateArgumentType name="A"><MemberList><Member name="list" typeRef="Three"/></MemberList></AggregateArgumentType>"#,
            "an array inside an aggregate argument",
        ),
        (
            r#"<ArrayArgumentType name="A" arrayTypeRef="U8"/>"#.to_string(),
            "has no DimensionList",
        ),
        (
            format!(
                "{pair}{}",
                argument_array_type(
                    "A",
                    "Pair",
                    "<FixedValue>1</FixedValue>",
                    r#" initialValue='[1, 2]'"#
                )
            ),
            "which isn't an object of its elements' members",
        ),
        (
            format!(
                "{pair}{}",
                argument_array_type(
                    "A",
                    "Pair",
                    "<FixedValue>1</FixedValue>",
                    r#" initialValue='[{"a": 1}, {"a": 2}]'"#
                )
            ),
            "gives value 0 no b, and the member has no initial value",
        ),
        (
            argument_array_type(
                "A",
                "U8",
                "<FixedValue>1</FixedValue>",
                r#" initialValue='{"a": 1}'"#,
            ),
            "isn't a JSON array of argument A's values",
        ),
    ];
    for (types, expected) in cases {
        let (_, message) = one_error(&go_with(&types, "A"));
        assert!(message.contains(expected), "{expected}: {message}");
    }
}

proptest! {
    #[test]
    fn any_text_never_panics(text in "\\PC{0,200}") {
        let _ = import_all(&[("any.xml", &text)]);
    }

    #[test]
    fn any_cut_of_a_real_document_never_panics(cut in 0_usize..15000, length in 0_usize..400) {
        let text = include_str!("../../../examples/xtce/demosat.xml");
        let mut start = cut.min(text.len());
        while !text.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + length).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let damaged = format!("{}{}", &text[..start], &text[end..]);
        let _ = import_all(&[("demosat.xml", &damaged)]);
    }
}

/// `Go`'s arguments for the referring tests: an enumerated mode listing
/// NOMINAL before SAFE, a delay in seconds with an initial value, a pulse
/// in milliseconds without one, and a wait in seconds.
const REFERRED_TYPES: &str = r#"<EnumeratedArgumentType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="1" label="NOMINAL"/><Enumeration value="0" label="SAFE"/></EnumerationList></EnumeratedArgumentType>
<IntegerArgumentType name="Delay" signed="false" initialValue="5"><UnitSet><Unit>s</Unit></UnitSet><IntegerDataEncoding sizeInBits="8"/><ValidRangeSet><ValidRange minInclusive="0" maxInclusive="10"/></ValidRangeSet></IntegerArgumentType>
<IntegerArgumentType name="Pulse" signed="false"><UnitSet><Unit>ms</Unit></UnitSet><IntegerDataEncoding sizeInBits="16"/><ValidRangeSet><ValidRange minInclusive="50" maxInclusive="1000"/></ValidRangeSet></IntegerArgumentType>
<FloatArgumentType name="Wait"><UnitSet><Unit>s</Unit></UnitSet><FloatDataEncoding sizeInBits="32"/><ValidRangeSet><ValidRange minInclusive="0" maxInclusive="60"/></ValidRangeSet></FloatArgumentType>"#;

/// A referring import of `Go` with [`REFERRED_TYPES`], against `catalog`
/// (sat.go's arguments): its text, its packet's arguments, and the bundle
/// with that catalog, as a build would validate it.
fn referred(arguments: Value) -> (Sources, String, Value, mdl::ir::Bundle) {
    let names = ["Mode", "Delay", "Pulse", "Wait"];
    let declared: String = names.iter().map(|name| argument(name, name)).collect();
    let written: String = names.iter().map(|name| argument_entry(name)).collect();
    let text = doc(&commands(
        &format!("{ARG_U8}{REFERRED_TYPES}"),
        &go(&declared, &written).replace(
            r#"<MetaCommand name="Go">"#,
            r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="MDL" alias="sat.go"/></AliasSet>"#,
        ),
    ));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let catalog = catalog_of(json!({ "commands": { "sat.go": { "arguments": arguments } } }));
    let options = Options::new().with_catalog(CatalogRole::Refer);
    let parsed = read_with(
        sources.iter(),
        &options,
        Context::new().with_catalog(&catalog),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    let limits = json["sets"][0]["commands"][0]["arguments"].clone();
    assert_eq!(json["catalog"], json!({}));
    let mut bundle = parsed.bundle;
    bundle.catalog = catalog;
    (sources, text, limits, bundle)
}

#[test]
fn a_referring_import_writes_what_the_vendor_says_beyond_the_catalog() {
    let arguments = |mode_states: Value| {
        json!([
            { "name": "mode", "type": "enum", "states": mode_states },
            { "name": "delay", "type": "u64", "unit": "s" },
            { "name": "pulse", "type": "u64", "unit": "ms", "default": 200 },
            { "name": "wait", "type": "f64", "unit": "min" }
        ])
    };
    // The vendor's mode lacks DETUMBLE, so the packet accepts the others,
    // in the catalog's order. Limits in the catalog argument's unit don't
    // write it, and the wait's, in another, do. A pulse without an initial
    // value is required, since the catalog's default is the other
    // vendors'; the delay's initial value is the packet's default instead.
    let (_, _, limits, bundle) = referred(arguments(json!(["SAFE", "NOMINAL", "DETUMBLE"])));
    assert_eq!(
        limits,
        json!({
            "mode": { "states": ["SAFE", "NOMINAL"] },
            "delay": { "range": { "min": 0, "max": 10 }, "default": 5 },
            "pulse": { "range": { "min": 50, "max": 1000 }, "required": true },
            "wait": { "unit": "s", "range": { "min": 0, "max": 60 } }
        })
    );
    assert_eq!(bundle.mdl_version.to_string(), "2.3");
    assert!(validate(bundle).is_ok());
    // Listing every state, the packet accepts every state, as without a
    // list.
    let (_, _, limits, bundle) = referred(arguments(json!(["SAFE", "NOMINAL"])));
    assert_eq!(limits.get("mode"), None, "{limits}");
    assert!(validate(bundle).is_ok());
    // Listing one the catalog lacks, the field's own states say so, where
    // the vendor lists it.
    let (_, text, limits, bundle) = referred(arguments(json!(["SAFE", "DETUMBLE"])));
    assert_eq!(limits.get("mode"), None, "{limits}");
    let parsed_map = {
        let mut again = Sources::new();
        again.add("sat.xml", text.as_str());
        let catalog = bundle.catalog.clone();
        read_with(
            again.iter(),
            &Options::new().with_catalog(CatalogRole::Refer),
            Context::new().with_catalog(&catalog),
        )
        .unwrap()
        .map
    };
    let located = parsed_map.locate_all(&validate(bundle).unwrap_err());
    let codes: Vec<&str> = located.iter().map(|d| d.code).collect();
    assert_eq!(codes, ["canonical_type"]);
    let span = located[0].span.unwrap();
    assert_eq!(
        Some(span.start),
        text.find(r#"<Enumeration value="1" label="NOMINAL"/>"#)
    );
    // A catalog default the vendor gives no initial value requires the
    // argument, beside the states it accepts; one the vendor gives an
    // initial value is the packet's default instead.
    let mut defaulted = arguments(json!(["SAFE", "NOMINAL", "DETUMBLE"]));
    defaulted[0]["default"] = json!("SAFE");
    defaulted[1]["default"] = json!(3);
    let (_, _, limits, bundle) = referred(defaulted);
    assert_eq!(
        limits["mode"],
        json!({ "states": ["SAFE", "NOMINAL"], "required": true })
    );
    assert_eq!(
        limits["delay"],
        json!({ "range": { "min": 0, "max": 10 }, "default": 5 })
    );
    assert!(validate(bundle).is_ok());
    // Either IR 2.3 key alone states 2.3.
    let mut states_only = arguments(json!(["SAFE", "NOMINAL", "DETUMBLE"]));
    states_only[2].as_object_mut().unwrap().remove("default");
    let (_, _, limits, bundle) = referred(states_only);
    assert_eq!(
        limits["pulse"],
        json!({ "range": { "min": 50, "max": 1000 } })
    );
    assert_eq!(bundle.mdl_version.to_string(), "2.3");
    let (_, _, limits, bundle) = referred(arguments(json!(["SAFE", "NOMINAL"])));
    assert_eq!(limits["pulse"]["required"], true);
    assert_eq!(bundle.mdl_version.to_string(), "2.3");
}

#[test]
fn a_referring_import_is_given_the_catalog() {
    let text = go_with("", "U8").replace(
        r#"<MetaCommand name="Go">"#,
        r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="MDL" alias="sat.go"/></AliasSet>"#,
    );
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let options = Options::new().with_catalog(CatalogRole::Refer);
    let errors = shown(&sources, &read(sources.iter(), &options).unwrap_err());
    assert_eq!(
        errors,
        [(
            Severity::Error,
            "xtce.options".to_string(),
            "1:1".to_string(),
            "the import refers to another input's catalog, but isn't given it".to_string()
        )]
    );
}

/// A housekeeping packet of one big-endian 16-bit voltage.
fn housekeeping() -> String {
    doc(&telemetry(
        U16,
        &param("Volts", "U16"),
        &container("HK", &entry("Volts")),
    ))
}

/// Importing `text` with `options`, beside `families`: the bundle as JSON,
/// or each problem's message.
fn joining(text: &str, options: &Options, families: Value) -> Result<Value, Vec<String>> {
    let families: Vec<mdl::ir::Family> = serde_json::from_value(families).unwrap();
    let mut sources = Sources::new();
    sources.add("sat.xml", text);
    match read_with(
        sources.iter(),
        options,
        Context::new().with_families(&families),
    ) {
        Ok(parsed) => Ok(serde_json::to_value(&parsed.bundle).unwrap()),
        Err(diagnostics) => Err(shown(&sources, &diagnostics)
            .into_iter()
            .map(|(_, code, at, message)| {
                // At the import's root SpaceSystem, which says which
                // import it is.
                assert_eq!((code.as_str(), at.as_str()), ("xtce.options", "1:1"));
                message
            })
            .collect()),
    }
}

fn vendor_x(byte_order: &str) -> Value {
    json!([{
        "name": "vendor_x", "encoding": "binary", "byte_order": byte_order,
        "alias": { "kind": "fixed", "value": "X-1" }
    }])
}

#[test]
fn an_import_joins_a_family_another_input_defines() {
    let text = housekeeping();
    let options = Options::new().with_join("vendor_x").with_set("vendor_x_v2");
    // The set is the family's, which the import doesn't write, and its
    // fields take the family's byte order: a big-endian one in a
    // little-endian family says so, and in a big-endian one needn't.
    let little = joining(&text, &options, vendor_x("little")).unwrap();
    assert_eq!(little["families"], json!(null), "{little}");
    assert_eq!(little["sets"][0]["name"], "vendor_x_v2");
    assert_eq!(little["sets"][0]["family"], "vendor_x");
    let volts = &little["sets"][0]["packets"][0]["entries"][0];
    assert_eq!(volts["byte_order"], "big", "{volts}");
    let big = joining(&text, &options, vendor_x("big")).unwrap();
    let volts = &big["sets"][0]["packets"][0]["entries"][0];
    assert_eq!(volts.get("byte_order"), None, "{volts}");
    // The family's alias may be restated.
    let restated = options.clone().with_alias(mdl::ir::Locator::fixed("X-1"));
    assert!(joining(&text, &restated, vendor_x("big")).is_ok());
    // A family that reads each payload's layout version chooses the set
    // by its version.
    let mut versioned = vendor_x("big");
    versioned[0]["version"] = json!({ "kind": "bits", "offset_bits": 0, "size_bits": 8 });
    let with_version = options.clone().with_set_version(mdl::ir::Scalar::Int(2));
    let joined = joining(&text, &with_version, versioned.clone()).unwrap();
    assert_eq!(joined["sets"][0]["version"], 2, "{joined}");
    // An import that defines its family is as before.
    let own = joining(&text, &Options::new(), json!([])).unwrap();
    assert_eq!(own["families"][0]["name"], "sat");
}

#[test]
fn a_join_the_import_cant_follow_is_refused_with_every_reason() {
    let text = housekeeping();
    let options = || Options::new().with_join("vendor_x").with_set("vendor_x_v2");
    let refused =
        |options: Options, families: Value| joining(&text, &options, families).unwrap_err();
    assert_eq!(
        refused(
            Options::new().with_join("vendor_xx").with_set("v2"),
            vendor_x("big")
        ),
        ["set v2 joins family vendor_xx, which no other input defines; did you mean vendor_x?"]
    );
    assert_eq!(
        refused(Options::new().with_join("vendor_x"), vendor_x("big")),
        ["the import joins family vendor_x, so it names the set it adds to it"]
    );
    assert_eq!(
        refused(options().with_family("other"), vendor_x("big")),
        ["the import names family other and joins family vendor_x; give one"]
    );
    let mut json_family = vendor_x("big");
    json_family[0]["encoding"] = json!("json");
    json_family[0].as_object_mut().unwrap().remove("byte_order");
    assert_eq!(
        refused(options(), json_family),
        [
            "set vendor_x_v2 can't join family vendor_x: the family is JSON, and an XTCE import is binary"
        ]
    );
    // XTCE counts an entry's location from the most significant bit of a
    // byte, so in a family that counts from the least it would be another.
    for byte_order in ["big", "little"] {
        let mut lsb_first = vendor_x(byte_order);
        lsb_first[0]["bit_order"] = json!("lsb_first");
        assert_eq!(
            refused(options(), lsb_first),
            [
                "set vendor_x_v2 can't join family vendor_x: the family's bit_order is lsb_first, \
                 and XTCE locations count bits from each byte's most significant"
            ]
        );
    }
    assert_eq!(
        refused(
            options().with_alias(mdl::ir::Locator::fixed("X-2")),
            vendor_x("big")
        ),
        ["set vendor_x_v2 joins family vendor_x, whose alias is \
             {\"kind\":\"fixed\",\"value\":\"X-1\"}, but the alias option is \
             {\"kind\":\"fixed\",\"value\":\"X-2\"}; leave it out to take the family's"]
    );
    let mut versioned = vendor_x("big");
    versioned[0]["version"] = json!({ "kind": "bits", "offset_bits": 0, "size_bits": 8 });
    assert_eq!(
        refused(options(), versioned),
        [
            "family vendor_x reads each payload's layout version, so set vendor_x_v2, joining it, \
             gives set_version"
        ]
    );
    assert_eq!(
        refused(
            options().with_set_version(mdl::ir::Scalar::Int(2)),
            vendor_x("big")
        ),
        [
            "family vendor_x has no version locator, so set vendor_x_v2, joining it, gives no \
             set_version"
        ]
    );
    assert_eq!(
        refused(
            Options::new().with_set_version(mdl::ir::Scalar::Int(2)),
            json!([])
        ),
        [
            "set_version is for a set that joins a family with a version locator, and the \
             import joins none"
        ]
    );
    // Every reason at once.
    assert_eq!(
        refused(
            Options::new()
                .with_join("vendor_x")
                .with_family("other")
                .with_alias(mdl::ir::Locator::fixed("X-2")),
            vendor_x("big")
        )
        .len(),
        3
    );
}

const XTCE_1_3: &str = "http://www.omg.org/spec/XTCE/20250214";

/// One of these tests' documents, written in XTCE 1.2's namespace, as an
/// XTCE 1.3 document.
fn in_1_3(text: &str) -> String {
    text.replace(XTCE, XTCE_1_3)
}

#[test]
fn time_units_are_mdl_units_in_either_spelling() {
    let relative = |units: &str| {
        doc(&telemetry(
            &format!(
                r#"<RelativeTimeParameterType name="T"><Encoding units="{units}"><IntegerDataEncoding sizeInBits="16"/></Encoding></RelativeTimeParameterType>"#
            ),
            &param("X", "T"),
            &container("P", &entry("X")),
        ))
    };
    // XTCE 1.3's units, and 1.2's spelling of picoseconds.
    for (xtce, mdl) in [
        ("seconds", "s"),
        ("milliseconds", "ms"),
        ("microseconds", "us"),
        ("nanoseconds", "ns"),
        ("picoseconds", "ps"),
        ("picoSeconds", "ps"),
        ("minutes", "min"),
        ("hours", "h"),
        ("days", "d"),
    ] {
        let (packets, _) = valid(&in_1_3(&relative(xtce)));
        assert_eq!(packets[0]["entries"][0]["unit"], mdl, "{xtce}");
    }
    let (code, _) = one_problem(&in_1_3(&relative("years")));
    assert_eq!(code, "xtce.ignored");
    assert_eq!(
        one_error(&relative("fortnights")),
        (
            "xtce.invalid".to_string(),
            "units is \"fortnights\", not an XTCE time unit".to_string()
        )
    );
}

#[test]
fn a_disabled_alarm_gives_no_limits() {
    let text = |disabled: &str| {
        in_1_3(&doc(&telemetry(
            &format!(
                r#"<FloatParameterType name="T"><UnitSet><Unit>V</Unit></UnitSet><IntegerDataEncoding sizeInBits="16"/><DefaultAlarm disabled="{disabled}"><StaticAlarmRanges><WarningRange maxInclusive="32"/></StaticAlarmRanges></DefaultAlarm></FloatParameterType>"#
            ),
            &param("X", "T"),
            &container("P", &entry("X")),
        )))
    };
    let disabled = text("true");
    let (sources, result) = import_all(&[("sat.xml", &disabled)]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let catalog = serde_json::to_value(&parsed.bundle.catalog).unwrap();
    assert_eq!(catalog["params"]["sat.x"].get("limits"), None, "{catalog}");
    let at = sources
        .iter()
        .next()
        .unwrap()
        .location(disabled.find("\"true\"").unwrap() + 1);
    assert_eq!(
        shown(&sources, &parsed.warnings),
        [(
            Severity::Warning,
            "xtce.ignored".to_string(),
            format!("{}:{}", at.line, at.column),
            "a disabled alarm isn't imported as limits: no alarm applies to the value".to_string()
        )]
    );
    // An alarm that isn't disabled is as one without the attribute.
    let (sources, result) = import_all(&[("sat.xml", &text("false"))]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    assert!(parsed.warnings.is_empty());
    let catalog = serde_json::to_value(&parsed.bundle.catalog).unwrap();
    assert_eq!(
        catalog["params"]["sat.x"]["limits"],
        json!({ "yellow_high": 32.0 })
    );
}

#[test]
fn a_space_systems_type_is_left_out() {
    let text = in_1_3(&doc(&telemetry(
        U8,
        &param("A", "U8"),
        &container("P", &entry("A")),
    )))
    .replacen(
        r#"<SpaceSystem name="Sat""#,
        r#"<SpaceSystem name="Sat" systemType="asset" assetType="spacecraft""#,
        1,
    );
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let found = shown(&sources, &parsed.warnings);
    assert_eq!(found.len(), 2, "{found:#?}");
    for ((_, code, _, message), attribute) in found.iter().zip(["systemType", "assetType"]) {
        assert_eq!(code, "xtce.ignored");
        assert!(
            message.contains(attribute)
                && message.ends_with("it describes the system, and decodes nothing"),
            "{message}"
        );
    }
}

#[test]
fn a_reference_into_an_array_or_an_arguments_member_is_unsupported() {
    let element = doc(&telemetry(
        U8,
        &param("A", "U8"),
        &container("P", r#"<ParameterRefEntry parameterRef="A[2]"/>"#),
    ));
    let (code, message) = one_error(&in_1_3(&element));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("A[2] names an array's element, which isn't supported"),
        "{message}"
    );
    let member = doc(&commands(
        ARG_U8,
        &go(&argument("A", "U8"), &argument_entry("A.x")),
    ));
    let (code, message) = one_error(&in_1_3(&member));
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.starts_with("A.x names a member or element of an argument, which isn't supported"),
        "{message}"
    );
    // A name that's simply missing is still one that names nothing.
    let missing = doc(&commands(
        ARG_U8,
        &go(&argument("A", "U8"), &argument_entry("B")),
    ));
    assert_eq!(one_error(&missing).0, "xtce.reference");
}

/// An aggregate argument type in XTCE 1.3, whose own initial value gives
/// its members defaults beneath their own and the argument's.
#[test]
fn an_aggregate_argument_types_initial_value_gives_its_members_defaults() {
    let types = |initial: &str| {
        format!(
            r#"<AggregateArgumentType name="Pos" initialValue='{initial}'><MemberList>
              <Member name="x" typeRef="U8"/><Member name="y" typeRef="U8" initialValue="5"/><Member name="z" typeRef="U8"/>
            </MemberList></AggregateArgumentType>"#
        )
    };
    let text = |types: &str, argument: &str| {
        doc(&commands(
            &format!("{ARG_U8}{types}"),
            &go(
                &format!(r#"<Argument name="T" argumentTypeRef="Pos"{argument}/>"#),
                &argument_entry("T"),
            ),
        ))
    };
    let defaults = |text: &str| {
        let (bundle, codes) = validated_doc(text);
        let defaults: Vec<(String, Value)> = bundle["catalog"]["commands"]["sat.go"]["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["name"].as_str().unwrap().to_string(),
                    a["default"].clone(),
                )
            })
            .collect();
        (defaults, codes)
    };
    let named = |values: [Value; 3]| -> Vec<(String, Value)> {
        ["t_x", "t_y", "t_z"]
            .iter()
            .map(|name| name.to_string())
            .zip(values)
            .collect()
    };
    let spread = types(r#"{"x": 1, "y": 2, "z": 3}"#);
    // The type gives x and z; y's own initial value takes precedence.
    let (found, codes) = defaults(&in_1_3(&text(&spread, "")));
    assert_eq!(found, named([json!(1), json!(5), json!(3)]));
    assert!(codes.is_empty(), "{codes:?}");
    // The argument's own initial value takes precedence over both.
    let (found, _) = defaults(&in_1_3(&text(
        &spread,
        r#" initialValue='{"y": 9, "z": 8}'"#,
    )));
    assert_eq!(found, named([json!(1), json!(9), json!(8)]));
    // Before XTCE 1.3 there's none, as Yamcs reads it: left out, named.
    let (found, codes) = defaults(&text(&spread, ""));
    assert_eq!(found, named([Value::Null, json!(5), Value::Null]));
    assert_eq!(codes, ["xtce.ignored"]);
    // A nested aggregate's type gives its members theirs.
    let nested = r#"<AggregateArgumentType name="Inner" initialValue='{"a": 4}'><MemberList>
          <Member name="a" typeRef="U8"/></MemberList></AggregateArgumentType>
        <AggregateArgumentType name="Pos"><MemberList><Member name="inner" typeRef="Inner"/></MemberList></AggregateArgumentType>"#;
    let (bundle, _) = validated_doc(&in_1_3(&text(nested, "")));
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"][0]["default"],
        4
    );
    // What isn't an object of its members, names a member it lacks, or
    // holds what isn't a value of its member's type is refused, at the
    // type's attribute; a value outside the member's range is validation's
    // to refuse, as any default is.
    for (initial, expected) in [
        ("[1]", "isn't a JSON object of"),
        (r#"{"w": 1}"#, "has no member w"),
        (r#"{"x": "many"}"#, "many"),
        // Even where the member's own initial value overrides it.
        (r#"{"y": "many"}"#, "many"),
    ] {
        let (code, message) = one_error(&in_1_3(&text(&types(initial), "")));
        assert_eq!(code, "xtce.invalid", "{initial}: {message}");
        assert!(message.contains(expected), "{initial}: {message}");
    }
}

/// A referring import's member that its aggregate type gives a default
/// isn't required: the vendor gave it a value.
#[test]
fn a_member_its_type_gives_a_default_isnt_required() {
    let text = in_1_3(&doc(&commands(
        &format!(
            r#"{ARG_U8}<AggregateArgumentType name="Pos" initialValue='{{"x": 1}}'><MemberList>
              <Member name="x" typeRef="U8"/><Member name="y" typeRef="U8"/>
            </MemberList></AggregateArgumentType>"#
        ),
        &go(
            r#"<Argument name="T" argumentTypeRef="Pos"/>"#,
            &argument_entry("T"),
        )
        .replace(
            r#"<MetaCommand name="Go">"#,
            r#"<MetaCommand name="Go"><AliasSet><Alias nameSpace="MDL" alias="sat.go"/></AliasSet>"#,
        ),
    )));
    let catalog = catalog_of(json!({ "commands": { "sat.go": { "arguments": [
        { "name": "t_x", "type": "u64", "default": 0 },
        { "name": "t_y", "type": "u64", "default": 0 }
    ] } } }));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let parsed = read_with(
        sources.iter(),
        &Options::new().with_catalog(CatalogRole::Refer),
        Context::new().with_catalog(&catalog),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    assert_eq!(
        json["sets"][0]["commands"][0]["arguments"],
        json!({ "t_x": { "default": 1 }, "t_y": { "required": true } })
    );
}

/// A binary type's context alarms are left out under either name: XTCE 1.0
/// to 1.2's BinaryContextAlarmList and 1.3's ContextAlarmList.
#[test]
fn a_binary_types_context_alarms_are_left_out_in_either_version() {
    let text = |list: &str| {
        doc(&telemetry(
            &format!(
                r#"<BinaryParameterType name="Blob"><BinaryDataEncoding><SizeInBits><FixedValue>24</FixedValue></SizeInBits></BinaryDataEncoding><{list}/></BinaryParameterType>"#
            ),
            &param("B", "Blob"),
            &container("P", &entry("B")),
        ))
    };
    for (list, text) in [
        ("BinaryContextAlarmList", text("BinaryContextAlarmList")),
        ("ContextAlarmList", in_1_3(&text("ContextAlarmList"))),
    ] {
        let (code, message) = one_problem(&text);
        assert_eq!(code, "xtce.ignored", "{list}: {message}");
        assert!(
            message.contains(list) && message.ends_with("alarms aren't imported"),
            "{message}"
        );
    }
}

/// A sequence container with a BinaryEncoding holding `encoding` (none
/// when it's empty), these entries, and a BaseContainer (or nothing).
fn encoded(name: &str, encoding: &str, entries: &str, base: &str) -> String {
    let encoding = if encoding.is_empty() {
        String::new()
    } else {
        format!("<BinaryEncoding>{encoding}</BinaryEncoding>")
    };
    format!(
        r#"<SequenceContainer name="{name}">{encoding}<EntryList>{entries}</EntryList>{base}</SequenceContainer>"#
    )
}

fn size(bits: i64) -> String {
    format!("<SizeInBits><FixedValue>{bits}</FixedValue></SizeInBits>")
}

/// An abstract header of an 8-bit `Id`, sized `header` bits, and a packet
/// `Hk` built on it holding a 16-bit `Value`, sized `packet` bits.
fn sized_packet(header: &str, packet: &str) -> String {
    let header = encoded("Header", header, &entry("Id"), "")
        .replace(r#"name="Header""#, r#"name="Header" abstract="true""#);
    let hk = encoded(
        "Hk",
        packet,
        &entry("Value"),
        r#"<BaseContainer containerRef="Header"/>"#,
    );
    doc(&telemetry(
        &format!("{U8}{U16}"),
        &format!("{}{}", param("Id", "U8"), param("Value", "U16")),
        &format!("{header}{hk}"),
    ))
}

/// A container's size counts from the start of the packet, as its
/// entries' locations do, so a header's says where the next container's
/// entries start and a packet's is the whole packet. XTCE 1.0 to 1.2 give
/// a container a BinaryDataEncoding, and 1.3 a type of its own.
#[test]
fn a_containers_size_pads_it_from_the_start_of_the_packet() {
    let text = sized_packet(&size(16), &size(48));
    let padded = json!([
        { "kind": "field", "name": "Id", "type": "uint", "size_bits": 8, "canonical": "sat.id" },
        { "kind": "padding", "size_bits": 8 },
        { "kind": "field", "name": "Value", "type": "uint", "size_bits": 16, "canonical": "sat.value" },
        { "kind": "padding", "size_bits": 16 },
    ]);
    // Yamcs reads a size only where a container is embedded, so padding
    // in an inheritance chain differs from what it reads.
    for text in [text.clone(), in_1_3(&text)] {
        let (json, warnings) = warned(&text);
        assert_eq!(json["sets"][0]["packets"][0]["entries"], padded);
        assert_eq!(
            codes(&warnings, "which Yamcs leaves out"),
            [
                ("xtce.differs".to_string(), true),
                ("xtce.differs".to_string(), true)
            ]
        );
    }
    // A size the entries fill adds nothing.
    let filled = sized_packet(&size(8), &size(24));
    assert_eq!(
        first_packet(&filled)["entries"].as_array().map(Vec::len),
        Some(2)
    );
    // Entries placed from the start count where they end.
    let placed = doc(&telemetry(
        U8,
        &param("Id", "U8"),
        &encoded("P", &size(32), &entry_at("Id", 16), ""),
    ));
    let (json, warnings) = warned(&placed);
    assert_eq!(
        json["sets"][0]["packets"][0]["entries"][1],
        json!({ "kind": "padding", "size_bits": 8 })
    );
    assert_eq!(warnings.len(), 1);
}

/// An embedded container's size counts from its own start, as Yamcs
/// reads it, so its struct type ends with the padding.
#[test]
fn an_embedded_containers_size_pads_its_struct_type() {
    let inner = encoded("Inner", &size(24), &entry("Id"), "")
        .replace(r#"name="Inner""#, r#"name="Inner" abstract="true""#);
    let text = doc(&telemetry(
        &format!("{U8}{U16}"),
        &format!("{}{}", param("Id", "U8"), param("Value", "U16")),
        &format!(
            "{inner}{}",
            container(
                "P",
                &format!(
                    r#"{}<ContainerRefEntry containerRef="Inner"/>"#,
                    entry("Value")
                )
            )
        ),
    ));
    let json = bundle(&text);
    assert_eq!(
        json["sets"][0]["types"]["Inner"]["entries"],
        json!([
            { "kind": "field", "name": "Id", "type": "uint", "size_bits": 8, "canonical": "sat.id" },
            { "kind": "padding", "size_bits": 16 },
        ])
    );
}

/// A command container's size pads the command packet, which encoding
/// writes as zeros.
#[test]
fn a_command_containers_size_pads_the_command() {
    let text = doc(&commands(
        ARG_U8,
        &format!(
            r#"<MetaCommand name="Go"><ArgumentList>{}</ArgumentList>
                 <CommandContainer name="Go"><BinaryEncoding>{}</BinaryEncoding><EntryList>
                   <FixedValueEntry name="Op" binaryValue="07" sizeInBits="8"/>{}
                 </EntryList></CommandContainer></MetaCommand>"#,
            argument("A", "U8"),
            size(32),
            argument_entry("A")
        ),
    ));
    let (sets, warnings) = family_sets_warned(&text);
    let encoded = sets
        .encode(&CommandRequest::new("sat", "sat.go").with_argument("a", 5_u64))
        .unwrap();
    assert_eq!(encoded.payload, [7, 5, 0, 0]);
    // Yamcs sizes a command by its entries.
    assert_eq!(
        codes(&warnings, "adds 16 bits of padding"),
        [("xtce.differs".to_string(), true)]
    );
}

#[test]
fn container_sizes_mdl_cant_pad_to_are_refused() {
    let refused = |header: &str, packet: &str| one_error(&sized_packet(header, packet));
    let (code, message) = refused(&size(4), "");
    assert_eq!(code, "xtce.invalid", "{message}");
    assert!(
        message.contains("take 8 bits, more than its SizeInBits of 4"),
        "{message}"
    );
    let (code, message) = refused(&size(0), "");
    assert_eq!(code, "xtce.invalid", "{message}");
    // XTCE 1.0 to 1.2 require a size.
    let (code, message) = one_error(&sized_packet(&size(16), "").replace(&size(16), ""));
    assert_eq!(code, "xtce.invalid", "{message}");
    assert!(message.contains("has a SizeInBits"), "{message}");
    for (encoding, wanted) in [
        (
            r#"<SizeInBits><DynamicValue><ParameterInstanceRef parameterRef="Id"/></DynamicValue></SizeInBits>"#,
            "another value gives",
        ),
        (
            r#"<SizeInBits><DiscreteLookupList><DiscreteLookup value="16"><Comparison parameterRef="Id" value="1"/></DiscreteLookup></DiscreteLookupList></SizeInBits>"#,
            "lookup list",
        ),
        (
            &format!(
                r#"{}<FromBinaryTransformAlgorithm name="X"><AlgorithmText language="java">x</AlgorithmText></FromBinaryTransformAlgorithm>"#,
                size(16)
            ),
            "FromBinaryTransformAlgorithm",
        ),
    ] {
        let (code, message) = refused(encoding, "");
        assert_eq!(code, "xtce.unsupported", "{message}");
        assert!(message.contains(wanted), "{message}");
    }
    // Before 1.3 a container's encoding has a value's byte and bit order,
    // which mean nothing but their defaults; 1.3's has neither.
    let ordered = |order: &str| {
        sized_packet(&size(16), "").replace(
            "<BinaryEncoding><SizeInBits><FixedValue>16",
            &format!("<BinaryEncoding {order}><SizeInBits><FixedValue>16"),
        )
    };
    let (json, _) = warned(&ordered(
        r#"byteOrder="mostSignificantByteFirst" bitOrder="mostSignificantBitFirst""#,
    ));
    assert_eq!(
        json["sets"][0]["packets"][0]["entries"][1],
        json!({ "kind": "padding", "size_bits": 8 })
    );
    let (code, message) = one_error(&ordered(r#"byteOrder="leastSignificantByteFirst""#));
    assert_eq!(code, "xtce.unsupported", "{message}");
    let (code, _) = one_error(&ordered(r#"bitOrder="sideways""#));
    assert_eq!(code, "xtce.invalid");
    let (code, message) = one_error(&in_1_3(&ordered(r#"byteOrder="mostSignificantByteFirst""#)));
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(message.contains("attribute byteOrder"), "{message}");
    // A size after an entry a condition can leave out has no fixed place.
    let conditional = doc(&telemetry(
        &format!("{U8}{U16}"),
        &format!("{}{}", param("Id", "U8"), param("Value", "U16")),
        &encoded(
            "P",
            &size(32),
            &format!(
                r#"{}<ParameterRefEntry parameterRef="Value"><IncludeCondition><Comparison parameterRef="Id" value="1"/></IncludeCondition></ParameterRefEntry>"#,
                entry("Id")
            ),
            "",
        ),
    ));
    let (code, message) = one_error(&conditional);
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(message.contains("whose end varies"), "{message}");
}

const U32: &str = r#"<IntegerParameterType name="U32" signed="false"><IntegerDataEncoding sizeInBits="32"/></IntegerParameterType>"#;
const NINE: &str = r#"<BinaryParameterType name="Nine"><BinaryDataEncoding><SizeInBits><FixedValue>72</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>"#;

/// An XTCE 1.3 packet `P` of nine bytes of `Data` and then `held`, whose
/// container's ErrorDetectCorrect holds `checks`; the parameters are those
/// of `held`, each of type `U8`, `U16` or `U32` as its name ends.
fn checked(checks: &str, held: &[&str]) -> String {
    let params: String = held
        .iter()
        .map(|name| {
            let ty = if name.ends_with("32") {
                "U32"
            } else if name.ends_with("16") {
                "U16"
            } else {
                "U8"
            };
            param(name, ty)
        })
        .collect();
    let entries: String = held.iter().map(|name| entry(name)).collect();
    in_1_3(&doc(&telemetry(
        &format!("{U8}{U16}{U32}{NINE}"),
        &format!("{}{params}", param("Data", "Nine")),
        &encoded(
            "P",
            &format!("<ErrorDetectCorrect>{checks}</ErrorDetectCorrect>"),
            &format!("{}{entries}", entry("Data")),
            "",
        ),
    )))
}

/// A document imported without a warning, validated and built, its one
/// family's sets ready to decode and encode with.
fn family_sets(text: &str) -> FamilySets {
    let (sets, warnings) = family_sets_warned(text);
    assert!(warnings.is_empty(), "{warnings:#?}");
    sets
}

/// A document imported, validated and built, and its warnings as (code,
/// message).
fn family_sets_warned(text: &str) -> (FamilySets, Vec<(String, String)>) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let warnings = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(_, code, _, message)| (code, message))
        .collect();
    let validated = validate(parsed.bundle)
        .unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &parsed.map.locate_all(&d))));
    (built(&validated), warnings)
}

/// A validated bundle's one family's sets.
fn built(validated: &Validated) -> FamilySets {
    let artifacts = build(validated).unwrap();
    let load = |written: &Written| read_artifact(written.canonical.as_bytes()).unwrap();
    let sets: Vec<_> = artifacts.sets.values().map(load).collect();
    let family = artifacts.families.values().next().unwrap();
    FamilySets::new(&load(family), &sets, &[load(&artifacts.catalog)]).unwrap()
}

/// The document's one asset, bound to its set.
fn sat_bindings() -> Bindings {
    Bindings::from_toml(
        r#"
mdl_version = "2.0"

[[binding]]
family = "sat"
native_id = "Sat"
asset = "SAT-1"
set = "sat"
effective_from = "2026-01-01T00:00:00Z"
"#,
    )
    .unwrap()
}

/// Decoding `payload` from the document's one asset: each entry's raw
/// unsigned value by name, or the error's code.
fn raw_values(sets: &FamilySets, payload: &[u8]) -> Result<Vec<(String, u64)>, &'static str> {
    let ground = "2026-06-01T12:00:00Z".parse().unwrap();
    let decoded = sets
        .decode(
            &Message::new(Payload::Binary(payload), ground),
            &sat_bindings(),
        )
        .map_err(|e| e.code())?;
    Ok(decoded
        .record
        .iter()
        .filter_map(|(name, value)| match value {
            Raw::Uint(n) => Some((name.to_string(), *n)),
            _ => None,
        })
        .collect())
}

/// The CRC catalogue's check input.
const CHECK: &[u8] = b"123456789";

/// `CHECK` and then each value, big-endian in `bytes` bytes.
fn check_payload(values: &[(u64, usize)]) -> Vec<u8> {
    let mut payload = CHECK.to_vec();
    for (value, bytes) in values {
        payload.extend_from_slice(&value.to_be_bytes()[8 - bytes..]);
    }
    payload
}

/// A check naming the parameter holding its value (XTCE 1.3) makes that
/// field a checksum entry, verified on decoding, with MDL's parameters for
/// it; the parameter leaves the catalog, since no field maps it. Each CRC
/// gives the CRC catalogue's check value for its input.
#[test]
fn a_check_makes_the_parameter_holding_it_a_checksum() {
    // CRC-16/IBM-3740: unreflected, from 0xFFFF.
    let text = checked(
        r#"<CRC width="16" parameterRef="Crc16"><Polynomial>1021</Polynomial><InitRemainder>FFFF</InitRemainder></CRC>"#,
        &["Crc16"],
    );
    let json = bundle(&text);
    assert_eq!(
        json["sets"][0]["packets"][0]["entries"][1],
        json!({
            "kind": "checksum",
            "name": "Crc16",
            "algorithm": {
                "kind": "crc", "width": 16, "poly": 4129, "init": 65535,
                "reflect_in": false, "reflect_out": false, "xor_out": 0
            }
        })
    );
    assert_eq!(
        json["catalog"]["params"]
            .as_object()
            .map(|params| params.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["sat.data".to_string()])
    );
    let sets = family_sets(&text);
    assert_eq!(
        raw_values(&sets, &check_payload(&[(0x29B1, 2)])),
        Ok(vec![("Crc16".to_string(), 0x29B1)])
    );
    let mut damaged = check_payload(&[(0x29B1, 2)]);
    damaged[4] ^= 0x10;
    assert_eq!(raw_values(&sets, &damaged), Err("bad_checksum"));
    // Each reflection is its own.
    let one_way = bundle(&checked(
        r#"<CRC width="16" reflectData="true" parameterRef="Crc16"><Polynomial>1021</Polynomial></CRC>"#,
        &["Crc16"],
    ));
    let algorithm = &one_way["sets"][0]["packets"][0]["entries"][1]["algorithm"];
    assert_eq!(
        (&algorithm["reflect_in"], &algorithm["reflect_out"]),
        (&json!(true), &json!(false))
    );
    // A little-endian check counts toward the family's byte order, which
    // it's then in.
    let little = r#"<IntegerParameterType name="L16" signed="false"><IntegerDataEncoding sizeInBits="16" byteOrder="leastSignificantByteFirst"/></IntegerParameterType>"#;
    let text = in_1_3(&doc(&telemetry(
        &format!("{NINE}{little}"),
        &format!("{}{}", param("Data", "Nine"), param("Crc", "L16")),
        &encoded(
            "P",
            r#"<ErrorDetectCorrect><CRC width="16" parameterRef="Crc"><Polynomial>1021</Polynomial><InitRemainder>FFFF</InitRemainder></CRC></ErrorDetectCorrect>"#,
            &format!("{}{}", entry("Data"), entry("Crc")),
            "",
        ),
    )));
    assert_eq!(bundle(&text)["families"][0]["byte_order"], json!("little"));
    let mut payload = CHECK.to_vec();
    payload.extend_from_slice(&0x29B1_u16.to_le_bytes());
    assert_eq!(
        raw_values(&family_sets(&text), &payload),
        Ok(vec![("Crc".to_string(), 0x29B1)])
    );

    // CRC-16/ARC reflects each byte in and the result; CRC-32/ISO-HDLC
    // also ends with a FinalXOR.
    for (check, width, value) in [
        (
            r#"<CRC width="16" reflectData="true" reflectRemainder="true" parameterRef="Crc16"><Polynomial>8005</Polynomial></CRC>"#,
            "Crc16",
            0xBB3D,
        ),
        (
            r#"<CRC width="32" reflectData="true" reflectRemainder="true" parameterRef="Crc32"><Polynomial>04C11DB7</Polynomial><InitRemainder>FFFFFFFF</InitRemainder><FinalXOR>FFFFFFFF</FinalXOR></CRC>"#,
            "Crc32",
            0xCBF4_3926,
        ),
    ] {
        let bytes = if width == "Crc32" { 4 } else { 2 };
        let sets = family_sets(&checked(check, &[width]));
        assert_eq!(
            raw_values(&sets, &check_payload(&[(value, bytes)])),
            Ok(vec![(width.to_string(), value)]),
            "{check}"
        );
    }
}

/// `sum8` adds the bytes modulo 256 and XOR exclusive-ors them; a check
/// covers the bytes from `bitsFromReference` up to its own value, and two
/// checks may end a packet, the second covering the first.
#[test]
fn sums_xors_and_two_checks_end_a_packet() {
    let sum: u64 = CHECK.iter().map(|b| u64::from(*b)).sum::<u64>() % 256;
    let xor = CHECK.iter().fold(0_u8, |x, b| x ^ b);
    assert_eq!((sum, xor), (0xDD, 0x31));
    let text = checked(
        r#"<Checksum name="sum8" parameterRef="Sum8"/><XOR bitsFromReference="8" parameterRef="Xor8"/>"#,
        &["Sum8", "Xor8"],
    );
    let entries = &bundle(&text)["sets"][0]["packets"][0]["entries"];
    assert_eq!(
        entries[1]["algorithm"],
        json!({ "kind": "sum", "width": 8 })
    );
    assert_eq!(entries[2]["algorithm"], json!({ "kind": "xor" }));
    assert_eq!(entries[2]["from_bits"], json!(8));
    let sets = family_sets(&text);
    // The XOR covers the bytes after the first, and the sum before it.
    let xor_after = CHECK[1..].iter().fold(sum as u8, |x, b| x ^ b);
    assert_eq!(
        raw_values(
            &sets,
            &check_payload(&[(sum, 1), (u64::from(xor_after), 1)])
        ),
        Ok(vec![
            ("Sum8".to_string(), sum),
            ("Xor8".to_string(), u64::from(xor_after))
        ])
    );
    assert_eq!(
        raw_values(&sets, &check_payload(&[(sum, 1), (u64::from(xor), 1)])),
        Err("bad_checksum")
    );
}

/// A command container's check is worked out when encoding.
#[test]
fn a_command_containers_check_is_written_when_encoding() {
    let text = in_1_3(&doc(&format!(
        "{}{}",
        telemetry(U16, &param("Crc16", "U16"), ""),
        commands(
            ARG_U8,
            &format!(
                r#"<MetaCommand name="Go"><ArgumentList>{}</ArgumentList>
                     <CommandContainer name="Go"><BinaryEncoding><ErrorDetectCorrect>
                       <CRC width="16" parameterRef="Crc16"><Polynomial>1021</Polynomial><InitRemainder>FFFF</InitRemainder></CRC>
                     </ErrorDetectCorrect></BinaryEncoding><EntryList>
                       <FixedValueEntry name="Op" binaryValue="3132333435363738" sizeInBits="64"/>{}
                       <ParameterRefEntry parameterRef="Crc16"/>
                     </EntryList></CommandContainer></MetaCommand>"#,
                argument("A", "U8"),
                argument_entry("A")
            ),
        )
    )));
    let sets = family_sets(&text);
    let encoded = sets
        .encode(&CommandRequest::new("sat", "sat.go").with_argument("a", 0x39_u64))
        .unwrap();
    assert_eq!(encoded.payload, check_payload(&[(0x29B1, 2)]));
}

/// A check that names no parameter holding its value has nothing to be
/// checked against, so it's left out: always so before XTCE 1.3.
#[test]
fn a_check_naming_no_parameter_is_left_out() {
    let crc = r#"<CRC width="16"><Polynomial>1021</Polynomial></CRC>"#;
    let older = sized_packet(
        &format!("<ErrorDetectCorrect>{crc}</ErrorDetectCorrect>{}", size(8)),
        "",
    );
    let newer = in_1_3(&sized_packet(
        &format!("<ErrorDetectCorrect>{crc}</ErrorDetectCorrect>"),
        "",
    ));
    for text in [older, newer] {
        let (code, message) = one_problem(&text);
        assert_eq!(code, "xtce.ignored", "{message}");
        assert!(message.contains("names no parameter"), "{message}");
    }
}

#[test]
fn checks_mdl_cant_compute_are_refused() {
    let crc = |attrs: &str, poly: &str| {
        format!(r#"<CRC {attrs} parameterRef="Crc16"><Polynomial>{poly}</Polynomial></CRC>"#)
    };
    for (check, code, wanted) in [
        (
            r#"<Parity type="Even" parameterRef="Crc16"/>"#.to_string(),
            "xtce.unsupported",
            "one bit",
        ),
        (
            r#"<Checksum name="sum16" parameterRef="Crc16"/>"#.to_string(),
            "xtce.unsupported",
            "bytes or words",
        ),
        (
            r#"<Checksum name="fletcher16" parameterRef="Crc16"/>"#.to_string(),
            "xtce.unsupported",
            "ISO 8473-1",
        ),
        (
            r#"<Checksum name="sum8" hashSizeInBits="16" parameterRef="Crc16"/>"#.to_string(),
            "xtce.unsupported",
            "which of them",
        ),
        (
            r#"<Checksum name="custom" parameterRef="Crc16"><InputAlgorithm name="X"/></Checksum>"#
                .to_string(),
            "xtce.unsupported",
            "InputAlgorithm",
        ),
        (
            r#"<Checksum name="sum9" parameterRef="Crc16"/>"#.to_string(),
            "xtce.invalid",
            "isn't one XTCE names",
        ),
        (crc(r#"width="12""#, "80F"), "xtce.unsupported", "12 bits"),
        (
            crc(r#"width="16" direction="leastSignificantBitFirst""#, "1021"),
            "xtce.unsupported",
            "least significant bit first",
        ),
        (
            crc(r#"width="16" reference="end""#, "1021"),
            "xtce.unsupported",
            "container's end",
        ),
        (
            crc(r#"width="16" bitsFromReference="4""#, "1021"),
            "xtce.unsupported",
            "whole bytes",
        ),
        (crc(r#"width="16""#, "011021"), "xtce.invalid", "top bit"),
        (
            crc(r#"width="16""#, "10G1"),
            "xtce.invalid",
            "isn't hexadecimal digits",
        ),
        (
            crc(r#"width="16""#, "0x1021"),
            "xtce.invalid",
            "hexadecimal digits without 0x",
        ),
        (
            crc(r#"width="16""#, "1021").replace("Crc16", "Nothing"),
            "xtce.reference",
            "Nothing",
        ),
    ] {
        let (got, message) = one_error(&checked(&check, &["Crc16"]));
        assert_eq!(got, code, "{check}: {message}");
        assert!(message.contains(wanted), "{check}: {message}");
    }
    // An embedded container's bytes aren't a packet's.
    let inner = encoded(
        "Inner",
        r#"<ErrorDetectCorrect><XOR parameterRef="X"/></ErrorDetectCorrect>"#,
        &entry("X"),
        "",
    )
    .replace(r#"name="Inner""#, r#"name="Inner" abstract="true""#);
    let text = in_1_3(&doc(&telemetry(
        U8,
        &param("X", "U8"),
        &format!(
            r#"{inner}{}"#,
            container("P", r#"<ContainerRefEntry containerRef="Inner"/>"#)
        ),
    )));
    let (code, message) = one_error(&text);
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(message.contains("embedded container"), "{message}");
}

/// The parameter holding a check is a field at the packet's top level, an
/// unsigned integer of the check's width whose raw value is its value, and
/// only other checks follow it.
#[test]
fn a_checks_parameter_is_a_field_mdl_can_check() {
    let xor = r#"<XOR parameterRef="X"/>"#;
    let refused = |text: &str, code: &str, wanted: &str| {
        let (got, message) = one_error(text);
        assert_eq!(got, code, "{message}");
        assert!(message.contains(wanted), "{message}");
    };
    let with = |types: &str, params: &str, entries: &str| {
        in_1_3(&doc(&telemetry(
            &format!("{U8}{U16}{types}"),
            &format!("{}{params}", param("Id", "U8")),
            &encoded(
                "P",
                &format!("<ErrorDetectCorrect>{xor}</ErrorDetectCorrect>"),
                entries,
                "",
            ),
        )))
    };
    // Something other than a check follows it.
    refused(
        &with(
            "",
            &param("X", "U8"),
            &format!("{}{}", entry("X"), entry("Id")),
        ),
        "xtce.unsupported",
        "entry Id follows it",
    );
    // Too wide, signed, enumerated, or on a condition.
    refused(
        &with(
            "",
            &param("X", "U16"),
            &format!("{}{}", entry("Id"), entry("X")),
        ),
        "xtce.unsupported",
        "it's 16 bits, and the check's value is 8",
    );
    let signed = r#"<IntegerParameterType name="S8" signed="true"><IntegerDataEncoding sizeInBits="8" encoding="twosComplement"/></IntegerParameterType>"#;
    refused(
        &with(
            signed,
            &param("X", "S8"),
            &format!("{}{}", entry("Id"), entry("X")),
        ),
        "xtce.unsupported",
        "a signed integer",
    );
    let labeled = r#"<EnumeratedParameterType name="Labeled"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="0" label="OFF"/><Enumeration value="1" label="ON"/></EnumerationList></EnumeratedParameterType>"#;
    refused(
        &with(
            labeled,
            &param("X", "Labeled"),
            &format!("{}{}", entry("Id"), entry("X")),
        ),
        "xtce.unsupported",
        "its values are labels",
    );
    refused(
        &with(
            "",
            &param("X", "U8"),
            &format!(
                r#"{}<ParameterRefEntry parameterRef="X"><IncludeCondition><Comparison parameterRef="Id" value="1"/></IncludeCondition></ParameterRefEntry>"#,
                entry("Id")
            ),
        ),
        "xtce.unsupported",
        "on a condition",
    );
    // Two checks held by one parameter.
    refused(
        &with(
            "",
            &param("X", "U8"),
            &format!("{}{}", entry("Id"), entry("X")),
        )
        .replace(xor, &format!("{xor}{xor}")),
        "xtce.invalid",
        "two checks are held by",
    );
}

/// CRC-32/ISO-HDLC as XTCE writes it, with `extra` attributes.
fn crc32(extra: &str) -> String {
    format!(
        r#"<CRC width="32" reflectData="true" reflectRemainder="true"{extra}><Polynomial>04C11DB7</Polynomial><InitRemainder>FFFFFFFF</InitRemainder><FinalXOR>FFFFFFFF</FinalXOR></CRC>"#
    )
}

/// A packet in a vendor's shape: a big-endian 16-bit `Apid`, a
/// little-endian 32-bit `Count`, and `Crc`, a 32-bit value in `order` whose
/// type's encoding holds `inside` (a check in the value's encoding) and
/// whose container's holds `outside` (an XTCE 1.3 check).
fn crc_packet(order: &str, inside: &str, outside: &str) -> String {
    let crc_type = format!(
        r#"<IntegerParameterType name="C32" signed="false"><IntegerDataEncoding sizeInBits="32" byteOrder="{order}">{inside}</IntegerDataEncoding></IntegerParameterType>"#
    );
    let little = r#"<IntegerParameterType name="L32" signed="false"><IntegerDataEncoding sizeInBits="32" byteOrder="leastSignificantByteFirst"/></IntegerParameterType>"#;
    let types = format!("{U16}{little}{crc_type}");
    let params = format!(
        "{}{}{}",
        param("Apid", "U16"),
        param("Count", "L32"),
        param("Crc", "C32")
    );
    let entries = format!("{}{}{}", entry("Apid"), entry("Count"), entry("Crc"));
    if outside.is_empty() {
        doc(&telemetry(&types, &params, &container("P", &entries)))
    } else {
        in_1_3(&doc(&telemetry(
            &types,
            &params,
            &encoded(
                "P",
                &format!("<ErrorDetectCorrect>{outside}</ErrorDetectCorrect>"),
                &entries,
                "",
            ),
        )))
    }
}

/// The CRC-32/ISO-HDLC of `bytes`, by the book, apart from MDL.
fn iso_hdlc(bytes: &[u8]) -> u32 {
    let mut register: u32 = 0xFFFF_FFFF;
    for byte in bytes {
        register ^= u32::from(*byte);
        for _ in 0..8 {
            register = if register & 1 == 1 {
                (register >> 1) ^ 0xEDB8_8320
            } else {
                register >> 1
            };
        }
    }
    !register
}

/// A check whose parameter is in the other byte order from its family's
/// names its own (IR 2.6), in a container's ErrorDetectCorrect (1.3) and
/// in the value's encoding (1.0 to 1.2) alike: a vendor's big-endian
/// header, little-endian data and a little-endian CRC-32 over all of it.
#[test]
fn a_check_in_the_other_byte_order_names_its_own() {
    assert_eq!(iso_hdlc(b"123456789"), 0xCBF4_3926);
    let little = "leastSignificantByteFirst";
    let covered = [0x01, 0x23, 0x07, 0x00, 0x00, 0x00];
    let crc = iso_hdlc(&covered);
    let mut payload = covered.to_vec();
    payload.extend_from_slice(&crc.to_le_bytes());
    for text in [
        crc_packet(little, "", &crc32(r#" parameterRef="Crc""#)),
        crc_packet(
            little,
            &format!("<ErrorDetectCorrect>{}</ErrorDetectCorrect>", crc32("")),
            "",
        ),
    ] {
        let (json, _) = bundle_warned(&text);
        assert_eq!(json["mdl_version"], "2.6");
        assert_eq!(json["families"][0]["byte_order"], "big");
        let entries = &json["sets"][0]["packets"][0]["entries"];
        assert_eq!(entries[1]["byte_order"], "little");
        assert_eq!(entries[2]["kind"], "checksum");
        assert_eq!(entries[2]["byte_order"], "little");
        let (sets, _) = family_sets_warned(&text);
        assert_eq!(
            raw_values(&sets, &payload),
            Ok(vec![
                ("Apid".to_string(), 0x0123),
                ("Count".to_string(), 7),
                ("Crc".to_string(), u64::from(crc))
            ])
        );
        let mut swapped = covered.to_vec();
        swapped.extend_from_slice(&crc.to_be_bytes());
        assert_eq!(raw_values(&sets, &swapped), Err("bad_checksum"));
    }

    // In its family's order, it names none, and the import keeps the
    // version it had.
    let same = crc_packet(
        "mostSignificantByteFirst",
        "",
        &crc32(r#" parameterRef="Crc""#),
    );
    let (json, _) = bundle_warned(&same);
    assert_eq!(
        json["sets"][0]["packets"][0]["entries"][2].get("byte_order"),
        None
    );
    assert_ne!(json["mdl_version"], "2.6");

    // A big-endian check in a little-endian family it joins.
    let joined = joining(
        &same,
        &Options::new().with_join("vendor_x").with_set("vendor_x_v2"),
        vendor_x("little"),
    )
    .unwrap();
    assert_eq!(joined["mdl_version"], "2.6");
    let entries = &joined["sets"][0]["packets"][0]["entries"];
    assert_eq!(entries[0]["byte_order"], "big");
    assert_eq!(entries[1].get("byte_order"), None);
    assert_eq!(entries[2]["byte_order"], "big");
}

/// A command's check in the other byte order names its own too: a
/// little-endian CRC argument behind a big-endian one, worked out when
/// encoding and written low byte first.
#[test]
fn a_commands_check_in_the_other_byte_order_names_its_own() {
    let crc_argument = format!(
        r#"<IntegerArgumentType name="CrcArg" signed="false"><IntegerDataEncoding sizeInBits="16" byteOrder="leastSignificantByteFirst"><ErrorDetectCorrect>{CCITT}</ErrorDetectCorrect></IntegerDataEncoding></IntegerArgumentType>"#
    );
    let u16_argument = r#"<IntegerArgumentType name="U16" signed="false"><IntegerDataEncoding sizeInBits="16"/></IntegerArgumentType>"#;
    let text = doc(&commands(
        &format!("{u16_argument}{crc_argument}"),
        &format!(
            r#"<MetaCommand name="Go"><ArgumentList>{}{}</ArgumentList>
                 <CommandContainer name="Go"><EntryList>
                   <FixedValueEntry name="Op" binaryValue="31323334353637" sizeInBits="56"/>{}{}
                 </EntryList></CommandContainer></MetaCommand>"#,
            argument("A", "U16"),
            argument("Crc", "CrcArg"),
            argument_entry("A"),
            argument_entry("Crc")
        ),
    ));
    let (json, _) = bundle_warned(&text);
    assert_eq!(json["mdl_version"], "2.6");
    assert_eq!(json["families"][0]["byte_order"], "big");
    let entries = &json["sets"][0]["commands"][0]["entries"];
    assert_eq!(entries[2]["kind"], "checksum");
    assert_eq!(entries[2]["byte_order"], "little");
    // The covered bytes are 123456789, whose CRC-16/IBM-3740 is 0x29b1.
    let (sets, _) = family_sets_warned(&text);
    let encoded = sets
        .encode(&CommandRequest::new("sat", "sat.go").with_argument("a", 0x3839_u64))
        .unwrap();
    let mut expected = b"123456789".to_vec();
    expected.extend_from_slice(&0x29B1_u16.to_le_bytes());
    assert_eq!(encoded.payload, expected);
}

/// A check of one byte has no byte order, whatever its parameter's
/// encoding says.
#[test]
fn a_check_of_one_byte_names_no_byte_order() {
    let byte = r#"<IntegerParameterType name="L8" signed="false"><IntegerDataEncoding sizeInBits="8" byteOrder="leastSignificantByteFirst"/></IntegerParameterType>"#;
    let text = in_1_3(&doc(&telemetry(
        &format!("{U16}{byte}"),
        &format!("{}{}", param("Id", "U16"), param("X", "L8")),
        &encoded(
            "P",
            r#"<ErrorDetectCorrect><XOR parameterRef="X"/></ErrorDetectCorrect>"#,
            &format!("{}{}", entry("Id"), entry("X")),
            "",
        ),
    )));
    let json = bundle(&text);
    assert_eq!(
        json["sets"][0]["packets"][0]["entries"][1].get("byte_order"),
        None
    );
    assert_ne!(json["mdl_version"], "2.6");
}

/// A check on a container covers each packet built on it; one that
/// doesn't hold the check's parameter has nothing to check it against, so
/// it's imported without the check.
#[test]
fn a_packet_without_the_checks_parameter_is_imported_without_the_check() {
    let base = encoded(
        "Base",
        r#"<ErrorDetectCorrect><XOR parameterRef="X"/></ErrorDetectCorrect>"#,
        &entry("Id"),
        "",
    );
    let child = container("Child", &entry("X")).replace(
        "</SequenceContainer>",
        r#"<BaseContainer containerRef="Base"><RestrictionCriteria><Comparison parameterRef="Id" value="1"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#,
    );
    let text = in_1_3(&doc(&telemetry(
        U8,
        &format!("{}{}", param("Id", "U8"), param("X", "U8")),
        &format!("{base}{child}"),
    )));
    let (json, warnings) = warned(&text);
    let packets = &json["sets"][0]["packets"];
    assert_eq!(packets[0]["name"], json!("Base"));
    assert_eq!(packets[0]["entries"].as_array().map(Vec::len), Some(1));
    assert_eq!(packets[1]["entries"][1]["kind"], json!("checksum"));
    assert_eq!(
        codes(&warnings, "container Base doesn't hold /Sat/X"),
        [("xtce.ignored".to_string(), true)]
    );
}

/// Where entries are placed from the start of the packet, only other
/// checks follow a check in bits, whatever order they're listed in.
#[test]
fn a_check_is_last_by_where_entries_are_placed() {
    let text = |entries: &str| {
        in_1_3(&doc(&telemetry(
            U8,
            &format!(
                "{}{}{}",
                param("A", "U8"),
                param("B", "U8"),
                param("X", "U8")
            ),
            &encoded(
                "P",
                r#"<ErrorDetectCorrect><XOR parameterRef="X"/></ErrorDetectCorrect>"#,
                entries,
                "",
            ),
        )))
    };
    // Listed last, but placed first: it would cover nothing.
    let (code, message) = one_error(&text(&format!(
        "{}{}{}",
        entry_at("A", 8),
        entry_at("B", 16),
        entry_at("X", 0)
    )));
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(message.contains("entry A follows it"), "{message}");
    // Listed first, but placed last: it covers the bytes before it.
    let sets = family_sets(&text(&format!(
        "{}{}{}",
        entry_at("X", 16),
        entry_at("A", 0),
        entry_at("B", 8)
    )));
    assert_eq!(
        raw_values(&sets, &[0x0F, 0xF0, 0xFF]),
        Ok(vec![
            ("X".to_string(), 0xFF),
            ("A".to_string(), 0x0F),
            ("B".to_string(), 0xF0)
        ])
    );
    assert_eq!(raw_values(&sets, &[0x0F, 0xF0, 0x00]), Err("bad_checksum"));
    // Placed from the start, but not all at fixed places.
    let (code, message) = one_error(&text(&format!(
        r#"{}<ParameterRefEntry parameterRef="B"><IncludeCondition><Comparison parameterRef="A" value="1"/></IncludeCondition></ParameterRefEntry>{}"#,
        entry_at("A", 0),
        entry("X")
    )));
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(message.contains("not all at fixed places"), "{message}");
}

/// A size follows the last entry listed, as MDL places it, so that one
/// reaches furthest.
#[test]
fn a_size_after_entries_placed_out_of_order_is_refused() {
    for (a, size) in [(40, 64), (56, 64)] {
        let text = doc(&telemetry(
            U8,
            &format!("{}{}", param("A", "U8"), param("B", "U8")),
            &encoded(
                "P",
                &self::size(size),
                &format!("{}{}", entry_at("A", a), entry_at("B", 0)),
                "",
            ),
        ));
        let (code, message) = one_error(&text);
        assert_eq!(code, "xtce.unsupported", "{message}");
        assert!(message.contains("placed out of order"), "{message}");
    }
}

/// An unsigned integer type `name` of `bits` bits whose encoding holds
/// `checks` in an ErrorDetectCorrect, as XTCE 1.0 to 1.2 write a check.
fn check_type(name: &str, bits: u32, checks: &str) -> String {
    format!(
        r#"<IntegerParameterType name="{name}" signed="false"><IntegerDataEncoding sizeInBits="{bits}"><ErrorDetectCorrect>{checks}</ErrorDetectCorrect></IntegerDataEncoding></IntegerParameterType>"#
    )
}

/// CRC-16/IBM-3740 (CCITT-FALSE), counted from the start of the container
/// as the check's attributes can say outright.
const CCITT: &str = r#"<CRC width="16" reflectData="false" reflectRemainder="false" bitsFromReference="0" reference="start"><Polynomial>1021</Polynomial><InitRemainder>FFFF</InitRemainder><FinalXOR>0000</FinalXOR></CRC>"#;

/// An XTCE 1.2 packet `P` of nine bytes of `Data` and then `Crc`, a
/// 16-bit value whose type's encoding holds `checks`, and `after` after
/// it, which may read a byte, `Next`.
fn value_checked_then(checks: &str, after: &str) -> String {
    let next = if after.is_empty() {
        String::new()
    } else {
        param("Next", "U8")
    };
    doc(&telemetry(
        &format!("{U8}{NINE}{}", check_type("C16", 16, checks)),
        &format!("{}{}{next}", param("Data", "Nine"), param("Crc", "C16")),
        &container("P", &format!("{}{}{after}", entry("Data"), entry("Crc"))),
    ))
}

fn value_checked(checks: &str) -> String {
    value_checked_then(checks, "")
}

/// The bundle, as JSON, and the warnings, as (code, message), from a
/// document that imports.
fn bundle_warned(text: &str) -> (Value, Vec<(String, String)>) {
    let (sources, result) = import_all(&[("sat.xml", text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let warnings = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(_, code, _, message)| (code, message))
        .collect();
    (serde_json::to_value(&parsed.bundle).unwrap(), warnings)
}

/// How a check in a value's encoding is read, over a packet's bytes up to
/// `bytes`.
fn inferred(holder: &str, bytes: &str) -> (String, String) {
    (
        "xtce.inferred".to_string(),
        format!(
            "{holder} holds this check, read as one over {bytes}: XTCE doesn't say what a check \
             in a value's encoding covers, and one as wide as its value covers the bytes before \
             it"
        ),
    )
}

/// A check in a value's encoding (XTCE 1.0 to 1.2's place for one) as wide
/// as the value, counted from the container's start, has one reading: the
/// value holds a check over the packet's bytes before it, which is an MDL
/// checksum entry. The parameter leaves the catalog, and a warning says
/// how the check was read.
#[test]
fn a_check_as_wide_as_its_value_makes_the_value_a_checksum() {
    let text = value_checked(CCITT);
    let (json, warnings) = bundle_warned(&text);
    assert_eq!(
        json["sets"][0]["packets"][0]["entries"][1],
        json!({
            "kind": "checksum",
            "name": "Crc",
            "algorithm": {
                "kind": "crc", "width": 16, "poly": 4129, "init": 65535,
                "reflect_in": false, "reflect_out": false, "xor_out": 0
            }
        })
    );
    assert_eq!(
        json["catalog"]["params"]
            .as_object()
            .map(|params| params.keys().cloned().collect::<Vec<_>>()),
        Some(vec!["sat.data".to_string()])
    );
    assert_eq!(
        warnings,
        vec![inferred("/Sat/Crc", "bytes 0 to 8 of container P")]
    );
    let (sets, _) = family_sets_warned(&text);
    assert_eq!(
        raw_values(&sets, &check_payload(&[(0x29B1, 2)])),
        Ok(vec![("Crc".to_string(), 0x29B1)])
    );
    let mut damaged = check_payload(&[(0x29B1, 2)]);
    damaged[4] ^= 0x10;
    assert_eq!(raw_values(&sets, &damaged), Err("bad_checksum"));

    // Left out, the start and its offset are the same ones.
    let plain = value_checked(
        r#"<CRC width="16"><Polynomial>1021</Polynomial><InitRemainder>FFFF</InitRemainder></CRC>"#,
    );
    assert_eq!(
        bundle_warned(&plain).0["sets"][0]["packets"][0]["entries"][1],
        json["sets"][0]["packets"][0]["entries"][1]
    );

    // A sum8 in an 8-bit value's encoding, and XOR in XTCE 1.3's, which
    // deprecates the place but still has it.
    let sum: u64 = CHECK.iter().map(|b| u64::from(*b)).sum::<u64>() % 256;
    let xor = u64::from(CHECK.iter().fold(0_u8, |x, b| x ^ b));
    for (check, value, older) in [
        (r#"<Checksum name="sum8"/>"#, sum, true),
        ("<XOR/>", xor, false),
    ] {
        let text = doc(&telemetry(
            &format!("{NINE}{}", check_type("C8", 8, check)),
            &format!("{}{}", param("Data", "Nine"), param("Sum", "C8")),
            &container("P", &format!("{}{}", entry("Data"), entry("Sum"))),
        ));
        let text = if older { text } else { in_1_3(&text) };
        let (sets, warnings) = family_sets_warned(&text);
        assert_eq!(
            warnings,
            vec![inferred("/Sat/Sum", "bytes 0 to 8 of container P")],
            "{check}"
        );
        assert_eq!(
            raw_values(&sets, &check_payload(&[(value, 1)])),
            Ok(vec![("Sum".to_string(), value)]),
            "{check}"
        );
        assert_eq!(
            raw_values(&sets, &check_payload(&[(value ^ 1, 1)])),
            Err("bad_checksum"),
            "{check}"
        );
    }
}

/// A packet that ends in a CRC-16/IBM-3740 over every byte before it, given
/// as XTCE 1.2 gives one, in the encoding of its value. The bytes are
/// worked out apart from MDL.
#[test]
fn a_packet_ending_in_a_crc_in_its_encoding_decodes() {
    let text = doc(&telemetry(
        &format!(
            r#"{U8}{U16}<IntegerParameterType name="I32" signed="true"><IntegerDataEncoding sizeInBits="32" encoding="twosComplement"/></IntegerParameterType>{}"#,
            check_type("C16", 16, CCITT)
        ),
        &format!(
            "{}{}{}{}",
            param("Mark", "U8"),
            param("Turns", "U16"),
            param("Depth", "I32"),
            param("Crc", "C16")
        ),
        &container(
            "Winch",
            &format!(
                "{}{}{}{}",
                entry("Mark"),
                entry("Turns"),
                entry("Depth"),
                entry("Crc")
            ),
        ),
    ));
    let (sets, warnings) = family_sets_warned(&text);
    assert_eq!(
        warnings,
        vec![inferred("/Sat/Crc", "bytes 0 to 6 of container Winch")]
    );
    let payload = [0x2A, 0x01, 0x07, 0xFF, 0xFE, 0xEE, 0x90, 0x4D, 0xF6];
    assert_eq!(
        raw_values(&sets, &payload),
        Ok(vec![
            ("Mark".to_string(), 0x2A),
            ("Turns".to_string(), 0x0107),
            ("Crc".to_string(), 0x4DF6)
        ])
    );
    let mut damaged = payload;
    damaged[8] = 0xF7;
    assert_eq!(raw_values(&sets, &damaged), Err("bad_checksum"));
}

/// Where the value's place varies, the warning says the check covers the
/// bytes before it without counting them.
#[test]
fn a_check_after_entries_whose_end_varies_is_read_without_counting_bytes() {
    let text = doc(&telemetry(
        &format!("{U8}{}", check_type("C16", 16, CCITT)),
        &format!(
            "{}{}{}",
            param("Flag", "U8"),
            param("Opt", "U8"),
            param("Crc", "C16")
        ),
        &container(
            "P",
            &format!(
                r#"{}<ParameterRefEntry parameterRef="Opt"><IncludeCondition><Comparison parameterRef="Flag" value="1"/></IncludeCondition></ParameterRefEntry>{}"#,
                entry("Flag"),
                entry("Crc")
            ),
        ),
    ));
    let (_, warnings) = bundle_warned(&text);
    assert_eq!(
        warnings,
        vec![inferred("/Sat/Crc", "the bytes of container P before it")]
    );
}

/// An argument whose type's encoding holds a check is the command packet's
/// checksum, which the encoder works out: no request gives it, and the
/// catalog command has no such argument. A parameter's in a command
/// container is worked out the same way. The bytes are worked out apart
/// from MDL.
#[test]
fn a_check_in_an_arguments_or_parameters_encoding_is_worked_out_when_encoding() {
    let crc_argument = r#"<IntegerArgumentType name="CrcArg" signed="false"><IntegerDataEncoding sizeInBits="16"><ErrorDetectCorrect>CHECK</ErrorDetectCorrect></IntegerDataEncoding></IntegerArgumentType>"#
        .replace("CHECK", CCITT);
    let u16_argument = r#"<IntegerArgumentType name="U16" signed="false"><IntegerDataEncoding sizeInBits="16"/></IntegerArgumentType>"#;
    let text = doc(&commands(
        &format!("{u16_argument}{crc_argument}"),
        r#"<MetaCommand name="Base" abstract="true">
             <ArgumentList><Argument name="Length" argumentTypeRef="U16"/><Argument name="Opcode" argumentTypeRef="U16"/></ArgumentList>
             <CommandContainer name="Base"><EntryList>
               <FixedValueEntry name="Header" binaryValue="5A" sizeInBits="8"/>
               <ArgumentRefEntry argumentRef="Length"/><ArgumentRefEntry argumentRef="Opcode"/>
             </EntryList></CommandContainer>
           </MetaCommand>
           <MetaCommand name="Wake">
             <BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
               <ArgumentAssignment argumentName="Length" argumentValue="2"/>
               <ArgumentAssignment argumentName="Opcode" argumentValue="33"/>
             </ArgumentAssignmentList></BaseMetaCommand>
             <ArgumentList><Argument name="Crc" argumentTypeRef="CrcArg"/></ArgumentList>
             <CommandContainer name="Wake"><EntryList><ArgumentRefEntry argumentRef="Crc"/></EntryList>
               <BaseContainer containerRef="Base"/></CommandContainer>
           </MetaCommand>"#,
    ));
    let (json, warnings) = bundle_warned(&text);
    assert_eq!(
        warnings,
        vec![inferred(
            "argument Crc",
            "bytes 0 to 4 of meta-command Wake"
        )]
    );
    assert_eq!(
        json["catalog"]["commands"]["sat.wake"]["arguments"],
        json!(null)
    );
    let (sets, _) = family_sets_warned(&text);
    let encoded = sets
        .encode(&CommandRequest::new("sat", "sat.wake"))
        .unwrap();
    assert_eq!(encoded.payload, [0x5A, 0x00, 0x02, 0x00, 0x21, 0x18, 0xB3]);
    // An initial value, the argument's or its type's, is left out: no
    // request gives the argument.
    let left_out = (
        "xtce.ignored".to_string(),
        "argument Crc's initial value isn't imported: it holds a check in its type's encoding, \
         which the encoder works out, so no request gives it"
            .to_string(),
    );
    for initial in [
        text.replace(
            r#"<Argument name="Crc" argumentTypeRef="CrcArg"/>"#,
            r#"<Argument name="Crc" argumentTypeRef="CrcArg" initialValue="5"/>"#,
        ),
        text.replace(
            r#"<IntegerArgumentType name="CrcArg" signed="false">"#,
            r#"<IntegerArgumentType name="CrcArg" signed="false" initialValue="5">"#,
        ),
    ] {
        assert_ne!(initial, text);
        // Reported in file order: the type's initial value is before its
        // check, the argument's after it.
        let (sets, mut warnings) = family_sets_warned(&initial);
        warnings.sort();
        assert_eq!(
            warnings,
            vec![
                left_out.clone(),
                inferred("argument Crc", "bytes 0 to 4 of meta-command Wake")
            ]
        );
        let encoded = sets
            .encode(&CommandRequest::new("sat", "sat.wake"))
            .unwrap();
        assert_eq!(encoded.payload, [0x5A, 0x00, 0x02, 0x00, 0x21, 0x18, 0xB3]);
    }
    let given =
        sets.encode(&CommandRequest::new("sat", "sat.wake").with_argument("crc", 0x18B3_u64));
    assert_eq!(given.map_err(|e| e.code()).err(), Some("unknown_argument"));

    // A parameter entry in a command container.
    let text = doc(&format!(
        "{}{}",
        telemetry(&check_type("C16", 16, CCITT), &param("Crc", "C16"), ""),
        commands(
            ARG_U8,
            &format!(
                r#"<MetaCommand name="Go"><ArgumentList>{}</ArgumentList>
                     <CommandContainer name="Go"><EntryList>
                       <FixedValueEntry name="Op" binaryValue="3132333435363738" sizeInBits="64"/>{}
                       <ParameterRefEntry parameterRef="Crc"/>
                     </EntryList></CommandContainer></MetaCommand>"#,
                argument("A", "U8"),
                argument_entry("A")
            ),
        )
    ));
    let (sets, warnings) = family_sets_warned(&text);
    assert_eq!(
        warnings,
        vec![inferred("/Sat/Crc", "bytes 0 to 8 of meta-command Go")]
    );
    let encoded = sets
        .encode(&CommandRequest::new("sat", "sat.go").with_argument("a", 0x39_u64))
        .unwrap();
    assert_eq!(encoded.payload, check_payload(&[(0x29B1, 2)]));
}

/// A check in a value's encoding is read only where it has one reading,
/// and only where MDL can hold it: anything else is refused, saying why.
#[test]
fn checks_in_a_values_encoding_with_no_one_reading_are_refused() {
    let crc = |attrs: &str| format!(r#"<CRC {attrs}><Polynomial>1021</Polynomial></CRC>"#);
    let older = value_checked(&crc(r#"width="16""#)).replace(XTCE, "http://www.omg.org/space/xtce");
    let older = older.replace(
        r#"<CRC width="16"><Polynomial>1021</Polynomial></CRC>"#,
        r#"<CRC><Polynomial><Term coefficient="1" exponent="16"/></Polynomial></CRC>"#,
    );
    let float = doc(&telemetry(
        &format!(
            r#"{NINE}<FloatParameterType name="F"><FloatDataEncoding sizeInBits="32"><ErrorDetectCorrect>{}</ErrorDetectCorrect></FloatDataEncoding></FloatParameterType>"#,
            crc(r#"width="32""#)
        ),
        &format!("{}{}", param("Data", "Nine"), param("Crc", "F")),
        &container("P", &format!("{}{}", entry("Data"), entry("Crc"))),
    ));
    let typed = |ty: &str| {
        doc(&telemetry(
            &format!("{U8}{NINE}{ty}"),
            &format!(
                "{}{}{}",
                param("Flag", "U8"),
                param("Data", "Nine"),
                param("Crc", "C16")
            ),
            &container(
                "P",
                &format!("{}{}{}", entry("Flag"), entry("Data"), entry("Crc")),
            ),
        ))
    };
    let signed = typed(&format!(
        r#"<IntegerParameterType name="C16"><IntegerDataEncoding sizeInBits="16" encoding="twosComplement"><ErrorDetectCorrect>{CCITT}</ErrorDetectCorrect></IntegerDataEncoding></IntegerParameterType>"#
    ));
    let labelled = typed(&format!(
        r#"<EnumeratedParameterType name="C16"><IntegerDataEncoding sizeInBits="16"><ErrorDetectCorrect>{CCITT}</ErrorDetectCorrect></IntegerDataEncoding><EnumerationList><Enumeration value="0" label="ZERO"/></EnumerationList></EnumeratedParameterType>"#
    ));
    let conditional = doc(&telemetry(
        &format!("{U8}{NINE}{}", check_type("C16", 16, CCITT)),
        &format!(
            "{}{}{}",
            param("Flag", "U8"),
            param("Data", "Nine"),
            param("Crc", "C16")
        ),
        &container(
            "P",
            &format!(
                r#"{}{}<ParameterRefEntry parameterRef="Crc"><IncludeCondition><Comparison parameterRef="Flag" value="1"/></IncludeCondition></ParameterRefEntry>"#,
                entry("Flag"),
                entry("Data")
            ),
        ),
    ));
    let held = |types: &str, params: &str, containers: &str| {
        doc(&telemetry(
            &format!("{U8}{}{types}", check_type("C16", 16, CCITT)),
            &format!("{}{params}", param("Crc", "C16")),
            containers,
        ))
    };
    let aggregate = held(
        r#"<AggregateParameterType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="c" typeRef="C16"/></MemberList></AggregateParameterType>"#,
        &param("X", "Pair"),
        &container("P", &entry("X")),
    );
    let array = held(
        &array_type("Arr", "C16", "<FixedValue>1</FixedValue>"),
        &param("X", "Arr"),
        &container("P", &entry("X")),
    );
    let embedded = held(
        "",
        &param("A", "U8"),
        &format!(
            r#"<SequenceContainer name="Inner"><EntryList>{}{}</EntryList></SequenceContainer>
               <SequenceContainer name="P"><EntryList><ContainerRefEntry containerRef="Inner"/></EntryList></SequenceContainer>"#,
            entry("A"),
            entry("Crc")
        ),
    );
    let twice = in_1_3(&doc(&telemetry(
        &format!("{NINE}{}", check_type("C16", 16, CCITT)),
        &format!("{}{}", param("Data", "Nine"), param("Crc", "C16")),
        &encoded(
            "P",
            r#"<ErrorDetectCorrect><CRC width="16" parameterRef="Crc"><Polynomial>1021</Polynomial></CRC></ErrorDetectCorrect>"#,
            &format!("{}{}", entry("Data"), entry("Crc")),
            "",
        ),
    )));
    let crc_argument = format!(
        r#"<IntegerArgumentType name="CrcArg" signed="false"><IntegerDataEncoding sizeInBits="16"><ErrorDetectCorrect>{CCITT}</ErrorDetectCorrect></IntegerDataEncoding></IntegerArgumentType>"#
    );
    let assigned = doc(&commands(
        &format!("{ARG_U8}{crc_argument}"),
        r#"<MetaCommand name="Base" abstract="true">
             <ArgumentList><Argument name="Crc" argumentTypeRef="CrcArg"/></ArgumentList>
             <CommandContainer name="Base"><EntryList>
               <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
               <ArgumentRefEntry argumentRef="Crc"/>
             </EntryList></CommandContainer>
           </MetaCommand>
           <MetaCommand name="Go">
             <BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
               <ArgumentAssignment argumentName="Crc" argumentValue="7"/>
             </ArgumentAssignmentList></BaseMetaCommand>
             <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"/></CommandContainer>
           </MetaCommand>"#,
    ));
    for (text, code, wanted) in [
        (
            value_checked(&crc(r#"width="16" reference="end""#)),
            "xtce.unsupported",
            "a CRC in a value's encoding counted from the container's end isn't supported",
        ),
        (
            value_checked(&crc(r#"width="16" bitsFromReference="8""#)),
            "xtce.unsupported",
            "a CRC in a value's encoding counted from bit 8 isn't supported: XTCE doesn't say \
             whether that's where the bytes it covers start or where its value is",
        ),
        (
            value_checked(&crc(r#"width="16" bitsFromReference="-8""#)),
            "xtce.invalid",
            "bitsFromReference is -8, not a number of bits",
        ),
        (
            value_checked(&crc("")),
            "xtce.unsupported",
            "a CRC in a value's encoding without a width isn't supported",
        ),
        (
            value_checked(r#"<CRC width="8"><Polynomial>07</Polynomial></CRC>"#),
            "xtce.unsupported",
            "/Sat/Crc can't hold this check's value as an MDL checksum: it's 16 bits, and the \
             check's value is 8",
        ),
        (
            older,
            "xtce.unsupported",
            "a CRC in XTCE 1.0 or 1.1 isn't supported: it gives only its polynomial",
        ),
        (
            value_checked(r#"<Parity type="Even" bitsFromReference="0"/>"#),
            "xtce.unsupported",
            "a parity check isn't supported",
        ),
        (
            value_checked(r#"<Checksum name="sum16"/>"#),
            "xtce.unsupported",
            "checksum sum16 isn't supported",
        ),
        (
            value_checked(""),
            "xtce.invalid",
            "an ErrorDetectCorrect holds a check",
        ),
        (
            in_1_3(&value_checked(&format!("{}<XOR/>", crc(r#"width="16""#)))),
            "xtce.unsupported",
            "more than one check in a value's encoding isn't supported",
        ),
        (
            in_1_3(&value_checked(&crc(r#"width="16" parameterRef="Crc""#))),
            "xtce.unsupported",
            "a CRC in a value's encoding that names a parameter (parameterRef) isn't supported",
        ),
        (
            float,
            "xtce.unsupported",
            "a check in a float's encoding isn't supported",
        ),
        (
            value_checked_then(CCITT, &entry("Next")),
            "xtce.unsupported",
            "/Sat/Crc holds this check's value, and entry Next follows it",
        ),
        (
            conditional,
            "xtce.unsupported",
            "it's included on a condition",
        ),
        (signed, "xtce.unsupported", "it's a signed integer"),
        (labelled, "xtce.unsupported", "its values are labels"),
        (
            aggregate,
            "xtce.unsupported",
            "a check in the encoding of a value an aggregate, an array or an embedded container \
             holds isn't supported",
        ),
        (
            array,
            "xtce.unsupported",
            "a check in the encoding of a value an aggregate",
        ),
        (
            embedded,
            "xtce.unsupported",
            "a check in the encoding of a value an aggregate",
        ),
        (twice, "xtce.invalid", "two checks are held by /Sat/Crc"),
        (
            assigned,
            "xtce.unsupported",
            "argument Crc holds a check in its type's encoding, which MDL works out, and an \
             ArgumentAssignment gives it a value",
        ),
    ] {
        let (found, message) = one_error(&text);
        assert_eq!(found, code, "{message}");
        assert!(message.contains(wanted), "{message}");
    }
}

/// More refusals of checks in a value's encoding, each reported with the
/// errors the rest of the document then gives.
#[test]
fn checks_in_a_values_encoding_mdl_cant_hold_are_refused_in_commands() {
    let crc_argument = format!(
        r#"<IntegerArgumentType name="CrcArg" signed="false"><IntegerDataEncoding sizeInBits="16"><ErrorDetectCorrect>{CCITT}</ErrorDetectCorrect></IntegerDataEncoding></IntegerArgumentType>"#
    );
    let errors = |text: &str| -> Vec<(String, String)> {
        let (sources, result) = import_all(&[("sat.xml", text)]);
        shown(&sources, &result.unwrap_err())
            .into_iter()
            .filter(|(severity, ..)| *severity == Severity::Error)
            .map(|(_, code, _, message)| (code, message))
            .collect()
    };
    // A member of an aggregate argument.
    let member = doc(&commands(
        &format!(
            r#"{ARG_U8}{crc_argument}<AggregateArgumentType name="Pair"><MemberList><Member name="a" typeRef="U8"/><Member name="c" typeRef="CrcArg"/></MemberList></AggregateArgumentType>"#
        ),
        &go(&argument("P", "Pair"), &argument_entry("P")),
    ));
    let found = errors(&member);
    assert!(
        found
            .iter()
            .any(|(code, message)| code == "xtce.unsupported"
                && message.starts_with("a check in the encoding of a value an aggregate")),
        "{found:#?}"
    );
    // An argument giving another's size.
    let text = r#"<StringArgumentType name="Text"><StringDataEncoding><Variable maxSizeInBits="256"><DynamicValue><ArgumentInstanceRef argumentRef="L"/><LinearAdjustment slope="8"/></DynamicValue></Variable></StringDataEncoding></StringArgumentType>"#;
    let sizing = doc(&commands(
        &format!("{ARG_U8}{crc_argument}{text}"),
        &go(
            &(argument("Name", "Text") + &argument("L", "CrcArg")),
            &(argument_entry("Name") + &argument_entry("L")),
        ),
    ));
    let found = errors(&sizing);
    assert!(
        found
            .iter()
            .any(|(code, message)| code == "xtce.unsupported"
                && message.starts_with(
                    "argument L holds a check in its type's encoding and gives the size of another \
                 argument"
                )),
        "{found:#?}"
    );
    // XTCE 1.2 has no XOR, and 1.0 and 1.1 no Checksum: each is named as
    // the element it is.
    let (code, message) = one_error(&value_checked("<XOR/>"));
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(message.contains("XOR"), "{message}");
    let older = value_checked(r#"<Checksum name="sum8"/>"#)
        .replace(XTCE, "http://www.omg.org/space/xtce")
        .replace(r#"name="C16""#, r#"name="C8""#)
        .replace(r#"sizeInBits="16""#, r#"sizeInBits="8""#)
        .replace(r#"parameterTypeRef="C16""#, r#"parameterTypeRef="C8""#);
    let (code, message) = one_error(&older);
    assert_eq!(code, "xtce.unsupported", "{message}");
    assert!(
        message.contains("Checksum") && !message.contains("CRC"),
        "{message}"
    );
}

/// A value at the start of its packet has no bytes before it to cover:
/// the import says so plainly, and validation refuses the checksum, as it
/// does one over no bytes from any frontend.
#[test]
fn a_check_first_in_its_packet_covers_nothing_and_is_refused() {
    let text = doc(&telemetry(
        &format!("{U8}{}", check_type("C16", 16, CCITT)),
        &format!("{}{}", param("Crc", "C16"), param("A", "U8")),
        &container("P", &entry("Crc")),
    ));
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let warnings: Vec<(String, String)> = shown(&sources, &parsed.warnings)
        .into_iter()
        .map(|(_, code, _, message)| (code, message))
        .filter(|(code, _)| code == "xtce.inferred")
        .collect();
    assert_eq!(
        warnings,
        vec![inferred("/Sat/Crc", "the bytes of container P before it")]
    );
    let diagnostics = parsed.map.locate_all(&validate(parsed.bundle).unwrap_err());
    let shown = shown(&sources, &diagnostics);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert_eq!(shown[0].1, "checksum", "{shown:#?}");
    assert!(
        shown[0]
            .3
            .starts_with("a checksum covers at least one byte before its own start"),
        "{shown:#?}"
    );
}

/// A check counted from where its own value starts covers no bytes. The
/// import writes it as the document says, and validation refuses it at
/// bitsFromReference, as it would a checksum from any frontend.
#[test]
fn a_check_over_no_bytes_is_refused_where_its_start_is_given() {
    let text = checked(
        r#"<CRC width="16" bitsFromReference="72" parameterRef="Crc16"><Polynomial>1021</Polynomial></CRC>"#,
        &["Crc16"],
    );
    let (sources, result) = import_all(&[("sat.xml", &text)]);
    let parsed = result.unwrap_or_else(|d| panic!("{:#?}", shown(&sources, &d)));
    let diagnostics = parsed.map.locate_all(&validate(parsed.bundle).unwrap_err());
    let shown = shown(&sources, &diagnostics);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert_eq!(
        (shown[0].1.as_str(), shown[0].3.as_str()),
        (
            "checksum",
            "a checksum covers at least one byte before its own start (bit 72), so from_bits \
             can't be 72"
        )
    );
    let span = diagnostics[0].span.unwrap();
    assert_eq!(&text[span.start..span.end], "72");
    assert!(text[..span.start].ends_with(r#"<CRC width="16" bitsFromReference=""#));
}

// ---- Composites (§4.1) ----

const RATE: &str = r#"<FloatParameterType name="Rate"><UnitSet><Unit>rad/s</Unit></UnitSet><FloatDataEncoding sizeInBits="32"/></FloatParameterType>"#;

/// An AncillaryDataSet of (name, text).
fn ancillary(items: &[(&str, &str)]) -> String {
    let data: String = items
        .iter()
        .map(|(name, text)| format!(r#"<AncillaryData name="{name}">{text}</AncillaryData>"#))
        .collect();
    format!("<AncillaryDataSet>{data}</AncillaryDataSet>")
}

/// An aggregate parameter type of (member, type), with `extra` children
/// (its ancillary data) before its members.
fn aggregate(name: &str, members: &[(&str, &str)], extra: &str) -> String {
    let members: String = members
        .iter()
        .map(|(member, ty)| format!(r#"<Member name="{member}" typeRef="{ty}"/>"#))
        .collect();
    format!(
        r#"<AggregateParameterType name="{name}">{extra}<MemberList>{members}</MemberList></AggregateParameterType>"#
    )
}

/// A parameter of `ty` with `children` (an alias, ancillary data).
fn param_with(name: &str, ty: &str, children: &str) -> String {
    format!(r#"<Parameter name="{name}" parameterTypeRef="{ty}">{children}</Parameter>"#)
}

/// A document whose one packet, ADCS, holds parameter `Rate` of the
/// three-member rate vector `Vec`, given `children`.
fn rate_vector(children: &str) -> String {
    let types =
        RATE.to_string() + &aggregate("Vec", &[("x", "Rate"), ("y", "Rate"), ("z", "Rate")], "");
    let params = param_with("Rate", "Vec", children);
    doc(&telemetry(
        &types,
        &params,
        &container("ADCS", &entry("Rate")),
    ))
}

#[test]
fn an_aggregate_marked_with_a_frame_is_one_composite_sample() {
    let text = rate_vector(&ancillary(&[("MDL.frame", "BODY")]));
    let (packets, _) = valid(&text);
    let packet = &packets[0];
    // The members are fields in document order, each mapped to no param of
    // its own: the composite is the one sample.
    let entries = packet["entries"].as_array().unwrap();
    let names: Vec<&str> = entries
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Rate_x", "Rate_y", "Rate_z"]);
    assert!(
        entries.iter().all(|e| e.get("canonical").is_none()),
        "{packet:#}"
    );
    assert_eq!(
        packet["composites"],
        json!([{ "canonical": "sat.rate", "frame": "BODY",
                 "members": ["Rate_x", "Rate_y", "Rate_z"] }])
    );
    // An import that owns its catalog defines the param, in the source's
    // frame and the members' unit, and none for the members.
    assert_eq!(
        bundle(&text)["catalog"]["params"],
        json!({ "sat.rate": { "type": "vec3", "unit": "rad/s", "frame": "BODY" } })
    );
}

#[test]
fn mdl_members_orders_a_scalar_last_quaternion() {
    // The type orders its members as MDL's quaternion is, scalar first;
    // the parameter gives the frame, over the type's none.
    let q =
        r#"<FloatParameterType name="Q"><FloatDataEncoding sizeInBits="32"/></FloatParameterType>"#;
    let quat = aggregate(
        "Quat",
        &[("q1", "Q"), ("q2", "Q"), ("q3", "Q"), ("q4", "Q")],
        &ancillary(&[("MDL.members", "q4 q1 q2 q3")]),
    );
    let params = param_with("Att", "Quat", &ancillary(&[("MDL.frame", "ECI_J2000")]));
    let text = doc(&telemetry(
        &(q.to_string() + &quat),
        &params,
        &container("ADCS", &entry("Att")),
    ));
    let (packets, _) = valid(&text);
    let names: Vec<&str> = packets[0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Att_q1", "Att_q2", "Att_q3", "Att_q4"]);
    assert_eq!(
        packets[0]["composites"],
        json!([{ "canonical": "sat.att", "frame": "ECI_J2000",
                 "members": ["Att_q4", "Att_q1", "Att_q2", "Att_q3"] }])
    );
    assert_eq!(
        bundle(&text)["catalog"]["params"],
        json!({ "sat.att": { "type": "quat", "frame": "ECI_J2000" } })
    );
}

#[test]
fn a_member_aggregate_whose_type_is_marked_is_a_composite_of_its_own() {
    let floats = |name: &str, unit: &str| {
        format!(
            r#"<FloatParameterType name="{name}"><UnitSet><Unit>{unit}</Unit></UnitSet><FloatDataEncoding sizeInBits="32"/></FloatParameterType>"#
        )
    };
    let ecef = ancillary(&[("MDL.frame", "ECEF")]);
    let types = floats("Pos", "m")
        + &floats("Speed", "m/s")
        + &aggregate("PosVec", &[("x", "Pos"), ("y", "Pos"), ("z", "Pos")], &ecef)
        + &aggregate(
            "VelVec",
            &[("x", "Speed"), ("y", "Speed"), ("z", "Speed")],
            &ecef,
        )
        + &aggregate("State", &[("pos", "PosVec"), ("vel", "VelVec")], "");
    let text = doc(&telemetry(
        &types,
        &param("State", "State"),
        &container("NAV", &entry("State")),
    ));
    let (packets, _) = valid(&text);
    assert_eq!(
        packets[0]["composites"],
        json!([
            { "canonical": "sat.state.pos", "frame": "ECEF",
              "members": ["State_pos_x", "State_pos_y", "State_pos_z"] },
            { "canonical": "sat.state.vel", "frame": "ECEF",
              "members": ["State_vel_x", "State_vel_y", "State_vel_z"] }
        ])
    );
    assert_eq!(
        bundle(&text)["catalog"]["params"],
        json!({
            "sat.state.pos": { "type": "vec3", "unit": "m", "frame": "ECEF" },
            "sat.state.vel": { "type": "vec3", "unit": "m/s", "frame": "ECEF" }
        })
    );
}

#[test]
fn a_referring_import_maps_a_composite_onto_the_catalogs_vector_by_its_alias() {
    // GEODETIC positions, latitude and longitude in degrees and altitude in
    // metres, into the owner's ECI_J2000 position.
    let floats = |name: &str, unit: &str| {
        format!(
            r#"<FloatParameterType name="{name}"><UnitSet><Unit>{unit}</Unit></UnitSet><FloatDataEncoding sizeInBits="64"/></FloatParameterType>"#
        )
    };
    let types = floats("Angle", "deg")
        + &floats("Height", "m")
        + &aggregate(
            "Geo",
            &[("lat", "Angle"), ("lon", "Angle"), ("alt", "Height")],
            "",
        );
    let children = format!(
        r#"<AliasSet><Alias nameSpace="MDL" alias="nav.position"/></AliasSet>{}"#,
        ancillary(&[("MDL.frame", "GEODETIC")])
    );
    let text = doc(&telemetry(
        &types,
        &param_with("Where", "Geo", &children),
        &container("NAV", &entry("Where")),
    ));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let owners = catalog_of(json!({
        "params": { "nav.position": { "type": "vec3", "unit": "m", "frame": "ECI_J2000" } }
    }));
    let parsed = read_with(
        sources.iter(),
        &Options::new().with_catalog(CatalogRole::Refer),
        Context::new().with_catalog(&owners),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let mut bundle = parsed.bundle;
    let json = serde_json::to_value(&bundle).unwrap();
    assert_eq!(json["catalog"], json!({}));
    assert_eq!(
        json["sets"][0]["packets"][0]["composites"],
        json!([{ "canonical": "nav.position", "frame": "GEODETIC",
                 "members": ["Where_lat", "Where_lon", "Where_alt"] }])
    );
    bundle.catalog = owners.clone();
    if let Err(diagnostics) = validate(bundle) {
        panic!(
            "{:#?}",
            shown(&sources, &parsed.map.locate_all(&diagnostics))
        );
    }

    // An import that defines its catalog maps it the same way by a refer
    // namespace, and the vector must be the other owner's.
    let partly = Options::new()
        .with_alias_namespaces(["VENDOR"])
        .with_refer_namespaces(["MDL"]);
    let (mixed, warnings) = named_with(&text, &partly, Some(&owners)).unwrap();
    assert_eq!(warnings, Vec::new());
    assert_eq!(
        mixed["sets"][0]["packets"][0]["composites"],
        json["sets"][0]["packets"][0]["composites"]
    );
    assert_eq!(mixed["catalog"], json!({}));
    let nowhere = catalog_of(json!({ "params": { "nav.speed": { "type": "f64" } } }));
    assert_eq!(
        named_with(&text, &partly, Some(&nowhere)).unwrap_err(),
        [(
            "xtce.catalog".to_string(),
            "the alias names param nav.position, which the catalog the import is given doesn't \
             have: an alias in a refer namespace names a param of an input read before this one"
                .to_string()
        )]
    );
}

#[test]
fn a_composite_is_refused_where_it_cant_be_one() {
    let frame = |name: &str| ancillary(&[("MDL.frame", name)]);
    let cases: Vec<(String, &str, &str)> = vec![
        (
            rate_vector(&ancillary(&[("MDL.frame", "SIDEWAYS")])),
            "xtce.invalid",
            "MDL.frame \"SIDEWAYS\" isn't a frame",
        ),
        (
            rate_vector(&ancillary(&[("MDL.members", "x y z")])),
            "xtce.invalid",
            "MDL.members orders a composite's members, and /Sat/Rate is no composite",
        ),
        (
            rate_vector(&ancillary(&[
                ("MDL.frame", "BODY"),
                ("MDL.members", "x y w"),
            ])),
            "xtce.invalid",
            "MDL.members names w, which /Sat/Rate has no member of",
        ),
        (
            rate_vector(&ancillary(&[
                ("MDL.frame", "BODY"),
                ("MDL.members", "x x y"),
            ])),
            "xtce.invalid",
            "MDL.members names x twice",
        ),
        (
            rate_vector(&ancillary(&[("MDL.frame", "BODY"), ("MDL.members", "z y")])),
            "xtce.invalid",
            "MDL.members names each of /Sat/Rate's members once, and leaves out x",
        ),
        (
            rate_vector(&ancillary(&[("MDL.frame", "BODY"), ("MDL.frame", "ECEF")])),
            "xtce.invalid",
            "gives MDL.frame once",
        ),
        (
            rate_vector(&ancillary(&[("MDL.Frame", "BODY")])),
            "xtce.invalid",
            "MDL.Frame isn't MDL ancillary data, which is MDL.frame or MDL.members",
        ),
        (
            rate_vector(&frame("GEODETIC")),
            "xtce.unsupported",
            "/Sat/Rate is a composite of GEODETIC positions, whose param is in ECEF or \
             ECI_J2000, so an import that owns its catalog can't define its param",
        ),
    ];
    for (text, code, message) in cases {
        let (got_code, got) = one_error(&text);
        assert_eq!(got_code, code, "{got}");
        assert!(got.contains(message), "{got}");
    }

    // Two members, a member that isn't a number, members in two units.
    let two = doc(&telemetry(
        &(RATE.to_string() + &aggregate("Pair", &[("x", "Rate"), ("y", "Rate")], "")),
        &param_with("P", "Pair", &frame("BODY")),
        &container("C", &entry("P")),
    ));
    let (code, message) = one_error(&two);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.contains("a vec3 of 3 members or a quat of 4, and it has 2"),
        "{message}"
    );
    let flag = r#"<BooleanParameterType name="Flag"><IntegerDataEncoding sizeInBits="8"/></BooleanParameterType>"#;
    let mixed_kinds = doc(&telemetry(
        &(RATE.to_string()
            + flag
            + &aggregate("V", &[("x", "Rate"), ("y", "Rate"), ("ok", "Flag")], "")),
        &param_with("P", "V", &frame("BODY")),
        &container("C", &entry("P")),
    ));
    let (code, message) = one_error(&mixed_kinds);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.contains("member ok of /Sat/P isn't a number"),
        "{message}"
    );
    let metres = r#"<FloatParameterType name="Len"><UnitSet><Unit>m</Unit></UnitSet><FloatDataEncoding sizeInBits="32"/></FloatParameterType>"#;
    let mixed_units = doc(&telemetry(
        &(RATE.to_string()
            + metres
            + &aggregate("V", &[("x", "Rate"), ("y", "Rate"), ("z", "Len")], "")),
        &param_with("P", "V", &frame("BODY")),
        &container("C", &entry("P")),
    ));
    let (code, message) = one_error(&mixed_units);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.contains("members are in different units (rad/s, rad/s, m)"),
        "{message}"
    );

    // A scalar parameter, and an array parameter, marked.
    let scalar = doc(&telemetry(
        RATE,
        &param_with("R", "Rate", &frame("BODY")),
        &container("C", &entry("R")),
    ));
    let (code, message) = one_error(&scalar);
    assert_eq!(code, "xtce.invalid");
    assert!(message.contains("isn't an aggregate"), "{message}");
    let pair = doc(&telemetry(
        &(RATE.to_string() + &array_type("Rates", "Rate", "<FixedValue>1</FixedValue>")),
        &param_with("R", "Rates", &frame("BODY")),
        &container("C", &entry("R")),
    ));
    let (code, message) = one_error(&pair);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.contains("a vec3 of 3 elements or a quat of 4, and it has 2"),
        "{message}"
    );

    // A referring import's composite needs its alias.
    let mut sources = Sources::new();
    let referred = rate_vector(&frame("BODY"));
    sources.add("sat.xml", referred.as_str());
    let owners = catalog_of(json!({
        "params": { "sat.rate": { "type": "vec3", "unit": "rad/s", "frame": "BODY" } }
    }));
    let errors = read_with(
        sources.iter(),
        &Options::new().with_catalog(CatalogRole::Refer),
        Context::new().with_catalog(&owners),
    )
    .map(|_| ())
    .unwrap_err();
    let shown = shown(&sources, &errors);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert_eq!(shown[0].1, "xtce.invalid");
    assert!(
        shown[0].3.contains("give parameter Rate one"),
        "{}",
        shown[0].3
    );
}

#[test]
fn a_composite_in_a_repeat_or_an_embedded_container_isnt_supported() {
    let marked = param_with("Rate", "Vec", &ancillary(&[("MDL.frame", "BODY")]));
    let types =
        RATE.to_string() + &aggregate("Vec", &[("x", "Rate"), ("y", "Rate"), ("z", "Rate")], "");
    let repeated = doc(&telemetry(
        &types,
        &marked,
        &container(
            "C",
            r#"<ParameterRefEntry parameterRef="Rate"><RepeatEntry><Count><FixedValue>2</FixedValue></Count></RepeatEntry></ParameterRefEntry>"#,
        ),
    ));
    let (code, message) = one_error(&repeated);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.contains("is a composite in a repeated entry"),
        "{message}"
    );
    let embedded = doc(&telemetry(
        &types,
        &marked,
        &(container("Inner", &entry("Rate"))
            + &container("Outer", r#"<ContainerRefEntry containerRef="Inner"/>"#)),
    ));
    let (code, message) = one_error(&embedded);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.contains("is in embedded container Inner"),
        "{message}"
    );
    // MDL.members without a frame is refused on a repeated entry too.
    let ordered = doc(&telemetry(
        &types,
        &param_with("Rate", "Vec", &ancillary(&[("MDL.members", "z y x")])),
        &container(
            "C",
            r#"<ParameterRefEntry parameterRef="Rate"><RepeatEntry><Count><FixedValue>2</FixedValue></Count></RepeatEntry></ParameterRefEntry>"#,
        ),
    ));
    let (code, message) = one_error(&ordered);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.contains("MDL.members orders a composite's members, and /Sat/Rate is no composite"),
        "{message}"
    );
}

#[test]
fn ancillary_data_outside_the_mdl_namespace_is_left_out_with_a_warning() {
    let text = rate_vector(&ancillary(&[
        ("MDL.frame", "BODY"),
        ("Vendor.colour", "red"),
    ]));
    let (json, warnings) = warned(&text);
    assert_eq!(
        warnings,
        [(
            "xtce.ignored".to_string(),
            "Parameter Rate's ancillary data outside the MDL namespace isn't imported".to_string()
        )]
    );
    assert_eq!(
        json["sets"][0]["packets"][0]["composites"][0]["canonical"],
        "sat.rate"
    );
}

/// A float type `Q` and an array type `Quat` of four of them numbered
/// `start` to `start + 3`, with `extra` children (its ancillary data).
fn quaternion_array(start: i64, extra: &str) -> String {
    let end = start + 3;
    format!(
        r#"<FloatParameterType name="Q"><FloatDataEncoding sizeInBits="32"/></FloatParameterType><ArrayParameterType name="Quat" arrayTypeRef="Q">{extra}<DimensionList><Dimension><StartingIndex><FixedValue>{start}</FixedValue></StartingIndex><EndingIndex><FixedValue>{end}</FixedValue></EndingIndex></Dimension></DimensionList></ArrayParameterType>"#
    )
}

#[test]
fn a_marked_array_is_a_composite_of_its_elements() {
    // Numbered 1 to 4, scalar last: MDL.members names XTCE's own indices.
    let types = quaternion_array(1, &ancillary(&[("MDL.frame", "ECI_J2000")]));
    let params = param_with("Att", "Quat", &ancillary(&[("MDL.members", "4 1 2 3")]));
    let text = doc(&telemetry(
        &types,
        &params,
        &container("ADCS", &entry("Att")),
    ));
    let (packets, _) = valid(&text);
    let packet = &packets[0];
    // One array entry, its elements mapped to no param of their own.
    let entries = packet["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{packet:#}");
    assert_eq!(entries[0]["name"], "Att");
    assert_eq!(entries[0].get("canonical"), None, "{packet:#}");
    assert_eq!(
        packet["composites"],
        json!([{ "canonical": "sat.att", "frame": "ECI_J2000",
                 "members": ["Att[3]", "Att[0]", "Att[1]", "Att[2]"] }])
    );
    assert_eq!(
        bundle(&text)["catalog"]["params"],
        json!({ "sat.att": { "type": "quat", "frame": "ECI_J2000" } })
    );
}

#[test]
fn an_xtce_1_1_array_sized_by_its_entry_and_a_member_array_are_composites() {
    // XTCE 1.1: no DimensionList on the type; the entry sizes it.
    let types = RATE.to_string()
        + r#"<ArrayParameterType name="Rates" arrayTypeRef="Rate" numberOfDimensions="1"/>"#;
    let params = param_with("R", "Rates", &ancillary(&[("MDL.frame", "BODY")]));
    let sized = r#"<ArrayParameterRefEntry parameterRef="R"><DimensionList><Dimension><StartingIndex><FixedValue>0</FixedValue></StartingIndex><EndingIndex><FixedValue>2</FixedValue></EndingIndex></Dimension></DimensionList></ArrayParameterRefEntry>"#;
    let text = doc(&telemetry(&types, &params, &container("C", sized)));
    let (packets, _) = valid(&text);
    assert_eq!(
        packets[0]["composites"],
        json!([{ "canonical": "sat.r", "frame": "BODY", "members": ["R[0]", "R[1]", "R[2]"] }])
    );

    // A member whose type is a marked array is a composite of its own.
    let types = quaternion_array(0, &ancillary(&[("MDL.frame", "BODY")]))
        + U8
        + &aggregate("Nav", &[("mode", "U8"), ("att", "Quat")], "");
    let text = doc(&telemetry(
        &types,
        &param("Nav", "Nav"),
        &container("C", &entry("Nav")),
    ));
    let (packets, _) = valid(&text);
    assert_eq!(
        packets[0]["composites"],
        json!([{ "canonical": "sat.nav.att", "frame": "BODY",
                 "members": ["Nav_att[0]", "Nav_att[1]", "Nav_att[2]", "Nav_att[3]"] }])
    );
    // The scalar member keeps its own param.
    let entries = packets[0]["entries"].as_array().unwrap();
    assert_eq!(entries[0]["canonical"], "sat.nav.mode");
}

#[test]
fn a_marked_array_is_refused_where_it_cant_be_a_composite() {
    let members = |names: &str| {
        let types = quaternion_array(1, &ancillary(&[("MDL.frame", "BODY")]));
        let params = param_with("Att", "Quat", &ancillary(&[("MDL.members", names)]));
        doc(&telemetry(&types, &params, &container("C", &entry("Att"))))
    };
    for (names, message) in [
        (
            "4 1 2 0",
            "MDL.members names 0, which isn't an index of /Sat/Att: its indices are 1 to 4",
        ),
        ("4 1 2 x", "MDL.members names x, which isn't an index"),
        ("4 4 2 3", "MDL.members names 4 twice"),
        (
            "4 1 2",
            "MDL.members names each of /Sat/Att's indices once, and leaves out 3",
        ),
    ] {
        let (code, got) = one_error(&members(names));
        assert_eq!(code, "xtce.invalid", "{got}");
        assert!(got.contains(message), "{got}");
    }

    // A count another parameter gives, and elements that aren't numbers.
    let counted = doc(&telemetry(
        &(RATE.to_string() + U8 + &array_type("Rates", "Rate", BY_N)),
        &(N.to_string() + &param_with("R", "Rates", &ancillary(&[("MDL.frame", "BODY")]))),
        &container("C", &(entry("N") + &entry("R"))),
    ));
    let (code, message) = one_error(&counted);
    assert_eq!(code, "xtce.invalid");
    assert!(message.contains("its count isn't fixed"), "{message}");
    let flag = r#"<BooleanParameterType name="Flag"><IntegerDataEncoding sizeInBits="8"/></BooleanParameterType>"#;
    let flags = doc(&telemetry(
        &(flag.to_string() + &array_type("Flags", "Flag", "<FixedValue>2</FixedValue>")),
        &param_with("F", "Flags", &ancillary(&[("MDL.frame", "BODY")])),
        &container("C", &entry("F")),
    ));
    let (code, message) = one_error(&flags);
    assert_eq!(code, "xtce.invalid");
    assert!(message.contains("elements aren't numbers"), "{message}");

    // On a repeated entry.
    let repeated = doc(&telemetry(
        &quaternion_array(0, &ancillary(&[("MDL.frame", "BODY")])),
        &param("Att", "Quat"),
        &container(
            "C",
            r#"<ParameterRefEntry parameterRef="Att"><RepeatEntry><Count><FixedValue>2</FixedValue></Count></RepeatEntry></ParameterRefEntry>"#,
        ),
    ));
    let (code, message) = one_error(&repeated);
    assert_eq!(code, "xtce.unsupported");
    assert!(
        message.contains("is a composite in a repeated entry"),
        "{message}"
    );

    // An XTCE 1.1 array its entry gives no size: the missing size is the
    // problem, as for any array.
    let unsized_array = doc(&telemetry(
        &(RATE.to_string()
            + r#"<ArrayParameterType name="Rates" arrayTypeRef="Rate" numberOfDimensions="1"/>"#),
        &param_with("R", "Rates", &ancillary(&[("MDL.frame", "BODY")])),
        &container("C", &entry("R")),
    ));
    let (code, message) = one_error(&unsized_array);
    assert_eq!(code, "xtce.invalid");
    assert!(
        message.contains("has no DimensionList, and its entry gives it no size"),
        "{message}"
    );
}

#[test]
fn an_array_ending_at_the_largest_index_maps_its_members() {
    // Indices i64::MAX - 2 to i64::MAX: the last index is the document's,
    // worked out without overflowing.
    let max = i64::MAX;
    let types = format!(
        r#"{RATE}<ArrayParameterType name="Rates" arrayTypeRef="Rate"><AncillaryDataSet><AncillaryData name="MDL.frame">BODY</AncillaryData></AncillaryDataSet><DimensionList><Dimension><StartingIndex><FixedValue>{}</FixedValue></StartingIndex><EndingIndex><FixedValue>{max}</FixedValue></EndingIndex></Dimension></DimensionList></ArrayParameterType>"#,
        max - 2
    );
    let params = param_with(
        "R",
        "Rates",
        &ancillary(&[("MDL.members", &format!("{max} {} {}", max - 2, max - 1))]),
    );
    let text = doc(&telemetry(&types, &params, &container("C", &entry("R"))));
    let (packets, _) = valid(&text);
    assert_eq!(
        packets[0]["composites"][0]["members"],
        json!(["R[2]", "R[0]", "R[1]"])
    );
}

// ---- Absolute times as the set's event time (§4) ----

/// An absolute time type `name` with this `Encoding` and `ReferenceTime`.
fn time_type(name: &str, encoding: &str, reference: &str) -> String {
    format!(
        r#"<AbsoluteTimeParameterType name="{name}">{encoding}{reference}</AbsoluteTimeParameterType>"#
    )
}

fn epoch(text: &str) -> String {
    format!("<ReferenceTime><Epoch>{text}</Epoch></ReferenceTime>")
}

/// 4 bytes of seconds and 2 of binary fraction, from TAI's epoch.
fn cuc_type() -> String {
    time_type(
        "Cuc",
        r#"<Encoding units="seconds" scale="1.52587890625E-5"><IntegerDataEncoding sizeInBits="48"/></Encoding>"#,
        &epoch("TAI"),
    )
}

/// Container `name` on Header, told apart by Id, holding `entries`.
fn on_header(name: &str, id: u8, entries: &str) -> String {
    format!(
        r#"<SequenceContainer name="{name}"><EntryList>{entries}</EntryList><BaseContainer containerRef="Header"><RestrictionCriteria><Comparison parameterRef="Id" value="{id}"/></RestrictionCriteria></BaseContainer></SequenceContainer>"#
    )
}

/// Packets A and B on an abstract Header that holds Id then `header`,
/// with these types and parameters besides U8 and U16, Id and V, and
/// these containers besides.
fn timed(types: &str, params: &str, header: &str, more: &str) -> String {
    doc(&telemetry(
        &format!("{U8}{U16}{types}"),
        &format!("{}{}{params}", param("Id", "U8"), param("V", "U16")),
        &format!(
            r#"<SequenceContainer name="Header" abstract="true"><EntryList>{}{header}</EntryList></SequenceContainer>{}{}{more}"#,
            entry("Id"),
            on_header("A", 1, &entry("V")),
            on_header("B", 2, &entry("V")),
        ),
    ))
}

/// Containers on an abstract Header that holds Id, with these types and
/// parameters besides U8, U16 and Id.
fn headed(types: &str, params: &str, containers: &str) -> String {
    doc(&telemetry(
        &format!("{U8}{U16}{types}"),
        &format!("{}{params}", param("Id", "U8")),
        &format!(
            r#"<SequenceContainer name="Header" abstract="true"><EntryList>{}</EntryList></SequenceContainer>{containers}"#,
            entry("Id")
        ),
    ))
}

/// The bundle a document imports to with `options`, which validates, and
/// its warnings as `code: message`.
fn timed_bundle(text: &str, options: &Options) -> (Value, Vec<String>) {
    let mut sources = Sources::new();
    sources.add("sat.xml", text);
    let parsed =
        read(sources.iter(), options).unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let warnings = parsed
        .warnings
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    let json = serde_json::to_value(&parsed.bundle).unwrap();
    if let Err(diagnostics) = validate(parsed.bundle) {
        panic!("{diagnostics:#?}");
    }
    (json, warnings)
}

/// The conversion `cuc_type`'s count is read through.
fn cuc_conversion() -> Value {
    json!({ "kind": "time", "epoch": "1958-01-01T00:00:00Z", "scale": "tai", "unit": "s",
            "fraction_bits": 16 })
}

/// What decoding `payload` from the document's one asset gives: its event
/// time, and each time param's value.
fn times(sets: &FamilySets, payload: &[u8]) -> (mdl::decode::EventTime, Vec<(String, String)>) {
    let ground = "2026-06-01T12:00:00Z".parse().unwrap();
    let decoded = sets
        .decode(
            &Message::new(Payload::Binary(payload), ground),
            &sat_bindings(),
        )
        .unwrap();
    let samples = decoded
        .samples
        .iter()
        .filter_map(|sample| match &sample.value {
            mdl::decode::SampleValue::Time(at) => Some((sample.param.to_string(), at.to_string())),
            _ => None,
        })
        .collect();
    (decoded.event_time, samples)
}

fn at(text: &str) -> mdl::time::Timestamp {
    text.parse().unwrap()
}

fn event_at(text: &str) -> mdl::decode::EventTime {
    mdl::decode::EventTime::At(at(text))
}

/// Its field maps a time param, and the time code reads the same bits. The
/// values were worked out apart from MDL: 0x749e3fa5 s and 0x8000/2^16 s
/// from 1958-01-01 TAI is 2020-01-01T00:00:37.5 TAI, 2020-01-01T00:00:00.5Z.
#[test]
fn a_cuc_time_code_is_the_sets_event_time_and_a_time_param() {
    let text = timed(&cuc_type(), &param("Time", "Cuc"), &entry("Time"), "");
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(bundle["mdl_version"], "2.6");
    let set = &bundle["sets"][0];
    assert_eq!(
        set["time"],
        json!({ "kind": "cuc", "offset_bits": 8, "coarse_bytes": 4, "fine_bytes": 2,
                "epoch": "1958-01-01T00:00:00Z", "scale": "tai" })
    );
    for packet in set["packets"].as_array().unwrap() {
        assert_eq!(
            packet["entries"][1],
            json!({ "kind": "field", "name": "Time", "type": "uint", "size_bits": 48,
                    "conversion": cuc_conversion(), "canonical": "sat.time" })
        );
        assert!(packet.get("time_field").is_none());
    }
    assert_eq!(
        bundle["catalog"]["params"]["sat.time"],
        json!({ "type": "time" })
    );
    let sets = family_sets(&text);
    let payload = [0x01, 0x74, 0x9e, 0x3f, 0xa5, 0x80, 0x00, 0x00, 0x2a];
    let noted = "2020-01-01T00:00:00.5Z";
    assert_eq!(
        times(&sets, &payload),
        (
            event_at(noted),
            vec![("sat.time".to_string(), noted.to_string())]
        )
    );
    // The event time alone encodes it.
    let request =
        mdl::encode::TelemetryRequest::new("sat", "A", mdl::bindings::NativeId::from_text("Sat"))
            .with_param("sat.v", mdl::decode::SampleValue::U64(42))
            .with_at(at(noted));
    assert_eq!(sets.encode_telemetry(&request).unwrap().payload, payload);
}

/// XTCE's scale is an `xs:double`, so 2^-24 is what most tools write for
/// it, its double's shortest text. Three fine bytes of 0x800000 are half a
/// second.
#[test]
fn a_scale_is_read_as_the_double_it_is() {
    let code = |element: &str, name: &str| {
        time_type(
            name,
            r#"<Encoding scale="5.960464477539063E-8"><IntegerDataEncoding sizeInBits="56"/></Encoding>"#,
            &epoch("TAI"),
        )
        .replace("AbsoluteTimeParameterType", element)
    };
    let text = timed(
        &code("AbsoluteTimeParameterType", "Cuc"),
        &param("Time", "Cuc"),
        &entry("Time"),
        "",
    );
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(
        bundle["sets"][0]["time"],
        json!({ "kind": "cuc", "offset_bits": 8, "coarse_bytes": 4, "fine_bytes": 3,
                "epoch": "1958-01-01T00:00:00Z", "scale": "tai" })
    );
    let payload = [1, 0x74, 0x9e, 0x3f, 0xa5, 0x80, 0, 0, 0, 42];
    let half = "2020-01-01T00:00:00.5Z";
    assert_eq!(
        times(&family_sets(&text), &payload),
        (
            event_at(half),
            vec![("sat.time".to_string(), half.to_string())]
        )
    );
    let (sets, _) = family_sets_warned(&go_with(&code("AbsoluteTimeArgumentType", "At"), "At"));
    let request = mdl::encode::CommandRequest::new("sat", "sat.go").with_argument("a", at(half));
    assert_eq!(sets.encode(&request).unwrap().payload[3..], payload[1..8]);
}

#[test]
fn a_count_from_an_epoch_is_read_from_each_packets_time_field() {
    let read = |encoding: &str, reference: &str| {
        let text = timed(
            &time_type("Clock", encoding, reference),
            &param("Time", "Clock"),
            &entry("Time"),
            "",
        );
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(
            bundle["catalog"]["params"]["sat.time"],
            json!({ "type": "time" })
        );
        let set = bundle["sets"][0].clone();
        let field = set["packets"][0]["entries"][1].clone();
        for packet in set["packets"].as_array().unwrap() {
            assert_eq!(packet["time_field"], "Time");
            assert_eq!(packet["entries"][1], field);
        }
        // The field is a time that restates the count its source reads.
        let mut restated = field["conversion"].clone();
        restated["kind"] = json!("elapsed");
        assert_eq!(set["time"], restated);
        assert_eq!(field["canonical"], "sat.time");
        (set["time"].clone(), field)
    };
    // Milliseconds since Unix time's epoch.
    assert_eq!(
        read(
            r#"<Encoding scale="0.001"><IntegerDataEncoding sizeInBits="64"/></Encoding>"#,
            &epoch("UNIX")
        ),
        (
            json!({ "kind": "elapsed", "unit": "ms", "epoch": "1970-01-01T00:00:00Z",
                    "scale": "utc" }),
            json!({ "kind": "field", "name": "Time", "type": "uint", "size_bits": 64,
                    "conversion": { "kind": "time", "epoch": "1970-01-01T00:00:00Z",
                                    "scale": "utc", "unit": "ms" },
                    "canonical": "sat.time" })
        )
    );
    // Seconds as a float since J2000, on TT.
    assert_eq!(
        read(
            r#"<Encoding><FloatDataEncoding sizeInBits="64"/></Encoding>"#,
            &epoch("J2000")
        )
        .0,
        json!({ "kind": "elapsed", "unit": "s", "epoch": "2000-01-01T12:00:00Z", "scale": "tt" })
    );
    // Thousands of picoseconds (XTCE 1.2's spelling or 1.3's) are
    // nanoseconds; GPS time counts every second.
    for units in ["picoSeconds", "picoseconds"] {
        assert_eq!(
            read(
                &format!(
                    r#"<Encoding units="{units}" scale="1e3"><IntegerDataEncoding sizeInBits="64"/></Encoding>"#
                ),
                &epoch("GPS")
            )
            .0,
            json!({ "kind": "elapsed", "unit": "ns", "epoch": "1980-01-06T00:00:00Z",
                    "scale": "gps" })
        );
    }
    // Microseconds, signed.
    let (time, field) = read(
        r#"<Encoding units="microseconds"><IntegerDataEncoding sizeInBits="64" encoding="twosComplement"/></Encoding>"#,
        &epoch("TAI"),
    );
    assert_eq!(
        time,
        json!({ "kind": "elapsed", "unit": "us", "epoch": "1958-01-01T00:00:00Z",
                "scale": "tai" })
    );
    assert_eq!(field["type"], "int");
    // A date's UTC instant, on by its offset, counted every second: its
    // label on TAI, which ran 32 s ahead in 2000.
    assert_eq!(
        read(
            r#"<Encoding units="milliseconds" offset="500"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            &epoch("2000-01-01T00:00:00Z")
        )
        .0,
        json!({ "kind": "elapsed", "unit": "ms", "epoch": "2000-01-01T00:00:32.5Z",
                "scale": "tai" })
    );
}

#[test]
fn several_absolute_times_need_the_one_that_is_the_event_time_named() {
    let clock = time_type(
        "Clock",
        r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
        &epoch("UNIX"),
    );
    let text = timed(
        &clock,
        &format!("{}{}", param("Time", "Clock"), param("Sent", "Clock")),
        &format!("{}{}", entry("Time"), entry("Sent")),
        "",
    );
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let refused = |options: &Options| {
        let errors = read(sources.iter(), options).unwrap_err();
        let messages: Vec<String> = errors
            .iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect();
        messages
    };
    assert_eq!(
        refused(&Options::new()),
        [
            "xtce.options: the packets hold absolute time parameters /Sat/Sent and /Sat/Time, and \
          a set has one event time: name the one it is with time_parameter"
        ]
    );
    assert_eq!(
        refused(&Options::new().with_time_parameter("/Sat/Uptime")),
        [
            "xtce.options: time_parameter names /Sat/Uptime, which no packet holds as an absolute \
          time parameter a field reads; they hold /Sat/Sent and /Sat/Time"
        ]
    );
    // Either way, both are times.
    for named in ["/Sat/Time", "Time"] {
        let (bundle, warnings) = timed_bundle(&text, &Options::new().with_time_parameter(named));
        let packet = &bundle["sets"][0]["packets"][0];
        assert_eq!(packet["time_field"], "Time");
        assert_eq!(packet["entries"][1]["canonical"], "sat.time");
        assert_eq!(packet["entries"][2]["canonical"], "sat.sent");
        assert_eq!(
            bundle["catalog"]["params"]["sat.sent"],
            json!({ "type": "time" })
        );
        assert_eq!(warnings, Vec::<String>::new());
    }
}

#[test]
fn a_count_no_time_conversion_says_is_a_raw_count() {
    let seconds = r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#;
    let inexact = |count: &str| {
        format!(
            "its count, {count}, isn't one of whole seconds, milliseconds, microseconds or \
             nanoseconds, nor an integer of binary fractions (2^-1 to 2^-64) of one"
        )
    };
    let cases = [
        (
            seconds,
            r#"<ReferenceTime><OffsetFrom parameterRef="Id"/></ReferenceTime>"#.to_string(),
            "its count runs on from another parameter's time (OffsetFrom), which no time \
             conversion counts from"
                .to_string(),
        ),
        (
            seconds,
            String::new(),
            "it has no ReferenceTime, so nothing says what its count counts from".to_string(),
        ),
        (
            r#"<Encoding units="minutes"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            epoch("UNIX"),
            "its count is in minutes, which no time conversion counts in".to_string(),
        ),
        (
            r#"<Encoding><IntegerDataEncoding sizeInBits="32"><DefaultCalibrator><PolynomialCalibrator><Term coefficient="2" exponent="1"/></PolynomialCalibrator></DefaultCalibrator></IntegerDataEncoding></Encoding>"#,
            epoch("UNIX"),
            "its count has a calibrator, which no time conversion applies".to_string(),
        ),
        (
            r#"<Encoding offset="1e-10"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            epoch("UNIX"),
            "its offset, 1e-10 seconds, isn't a whole number of nanoseconds".to_string(),
        ),
        (
            r#"<Encoding scale="2"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            epoch("UNIX"),
            inexact("a 32-bit uint scaled by 2 seconds"),
        ),
        // 2^-24 to three digits, which isn't it.
        (
            r#"<Encoding scale="5.96E-8"><IntegerDataEncoding sizeInBits="56"/></Encoding>"#,
            epoch("TAI"),
            inexact("a 56-bit uint scaled by 5.96E-8 seconds"),
        ),
        // A float holds its own fraction.
        (
            r#"<Encoding scale="0.5"><FloatDataEncoding sizeInBits="64"/></Encoding>"#,
            epoch("TAI"),
            inexact("a 64-bit float scaled by 0.5 seconds"),
        ),
    ];
    for (encoding, reference, why) in cases {
        let text = timed(
            &time_type("Clock", encoding, &reference),
            &param("Time", "Clock"),
            &entry("Time"),
            "",
        );
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        assert_eq!(
            warnings,
            [format!(
                "xtce.differs: absolute time parameter /Sat/Time isn't read as a time: {why}; its \
                 fields hold its raw count, which maps to no param"
            )]
        );
        assert_eq!(bundle["mdl_version"], "2.0");
        assert!(bundle["sets"][0].get("time").is_none(), "{encoding}");
        assert!(
            bundle["catalog"]["params"].get("sat.time").is_none(),
            "{encoding}"
        );
        let field = &bundle["sets"][0]["packets"][0]["entries"][1];
        assert!(field.get("canonical").is_none(), "{encoding}");
        assert_ne!(field["conversion"]["kind"], "time", "{encoding}");
    }
}

/// Why a set's event time isn't /Sat/Time, whose values are times all the
/// same.
fn not_the_event_time(why: &str) -> String {
    format!(
        "xtce.differs: absolute time parameter /Sat/Time isn't the set's event time: {why}; its \
         values are times all the same, and packets are timed by when they arrive"
    )
}

#[test]
fn a_time_no_event_time_reads_is_a_time_all_the_same() {
    let read = |encoding: &str, reference: &str| {
        let text = timed(
            &time_type("Clock", encoding, reference),
            &param("Time", "Clock"),
            &entry("Time"),
            "",
        );
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        assert!(bundle["sets"][0].get("time").is_none(), "{encoding}");
        assert_eq!(
            bundle["catalog"]["params"]["sat.time"],
            json!({ "type": "time" })
        );
        let field = bundle["sets"][0]["packets"][0]["entries"][1].clone();
        assert_eq!(field["canonical"], "sat.time");
        (warnings, field["conversion"].clone())
    };
    let neither = |count: &str| {
        [not_the_event_time(&format!(
            "its count, {count}, is neither a CUC time code (1 to 4 bytes of seconds then 1 to 3 \
             of binary fraction, unsigned and big-endian) nor a count of whole units"
        ))]
    };
    let fraction = |unit: &str, bits: u8| {
        json!({ "kind": "time", "epoch": "1958-01-01T00:00:00Z", "scale": "tai", "unit": unit,
                "fraction_bits": bits })
    };
    for (encoding, count, conversion) in [
        // Six bytes of seconds.
        (
            r#"<Encoding scale="1.52587890625E-5"><IntegerDataEncoding sizeInBits="64"/></Encoding>"#,
            "a 64-bit uint in steps of 2^-16 s",
            fraction("s", 16),
        ),
        // A time code is unsigned and big-endian, of whole bytes.
        (
            r#"<Encoding scale="1.52587890625E-5"><IntegerDataEncoding sizeInBits="48" encoding="twosComplement"/></Encoding>"#,
            "a 48-bit int in steps of 2^-16 s",
            fraction("s", 16),
        ),
        (
            r#"<Encoding scale="1.52587890625E-5"><IntegerDataEncoding sizeInBits="48" byteOrder="leastSignificantByteFirst"/></Encoding>"#,
            "a 48-bit uint in steps of 2^-16 s",
            fraction("s", 16),
        ),
        (
            r#"<Encoding scale="0.0625"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            "a 32-bit uint in steps of 2^-4 s",
            fraction("s", 4),
        ),
        (
            r#"<Encoding scale="0.000244140625"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            "a 32-bit uint in steps of 2^-12 s",
            fraction("s", 12),
        ),
        (
            r#"<Encoding scale="0.00390625"><IntegerDataEncoding sizeInBits="36"/></Encoding>"#,
            "a 36-bit uint in steps of 2^-8 s",
            fraction("s", 8),
        ),
        // Four bytes of fraction, NTP's, and a binary fraction of another
        // unit.
        (
            r#"<Encoding scale="2.3283064365386962890625E-10"><IntegerDataEncoding sizeInBits="64"/></Encoding>"#,
            "a 64-bit uint in steps of 2^-32 s",
            fraction("s", 32),
        ),
        (
            r#"<Encoding units="milliseconds" scale="0.00390625"><IntegerDataEncoding sizeInBits="40"/></Encoding>"#,
            "a 40-bit uint in steps of 2^-8 ms",
            fraction("ms", 8),
        ),
    ] {
        assert_eq!(
            read(encoding, &epoch("TAI")),
            (neither(count).to_vec(), conversion),
            "{encoding}"
        );
    }
}

/// An aggregate's members and an array's elements are times, and neither
/// is the event time, which a field of its own is.
#[test]
fn members_and_elements_are_times() {
    let clock = time_type(
        "Clock",
        r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
        &epoch("UNIX"),
    );
    let types = format!(
        r#"{clock}<AggregateParameterType name="Pair"><MemberList><Member name="At" typeRef="Clock"/><Member name="N" typeRef="U8"/></MemberList></AggregateParameterType>{}"#,
        array_type("Clocks", "Clock", "<FixedValue>1</FixedValue>")
    );
    let text = timed(
        &types,
        &format!("{}{}", param("P", "Pair"), param("Times", "Clocks")),
        &format!("{}{}", entry("P"), entry("Times")),
        "",
    );
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    assert_eq!(warnings, Vec::<String>::new());
    assert!(bundle["sets"][0].get("time").is_none());
    let sets = family_sets(&text);
    // 1 s, then 2 and 3 s, after 1970.
    let payload = [1, 0, 0, 0, 1, 9, 0, 0, 0, 2, 0, 0, 0, 3, 0, 42];
    let (event_time, samples) = times(&sets, &payload);
    assert_eq!(event_time, mdl::decode::EventTime::Ground);
    assert_eq!(
        samples,
        [
            ("sat.p.at", "1970-01-01T00:00:01Z"),
            ("sat.times", "1970-01-01T00:00:02Z"),
            ("sat.times", "1970-01-01T00:00:03Z"),
        ]
        .map(|(param, time)| (param.to_string(), time.to_string()))
    );
}

#[test]
fn an_event_time_under_a_condition_times_that_packet_by_arrival() {
    let clock = time_type(
        "Clock",
        r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
        &epoch("UNIX"),
    );
    let conditional = r#"<ParameterRefEntry parameterRef="Time"><IncludeCondition><Comparison parameterRef="Id" value="3"/></IncludeCondition></ParameterRefEntry>"#;
    let text = headed(
        &clock,
        &param("Time", "Clock"),
        &format!(
            "{}{}",
            on_header("A", 1, &entry("Time")),
            on_header("B", 2, conditional)
        ),
    );
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    let packets = &bundle["sets"][0]["packets"];
    assert_eq!(packets[0]["time_field"], "Time");
    assert!(packets[1].get("time_field").is_none());
    assert_eq!(
        warnings,
        [
            "xtce.differs: packet B holds event time /Sat/Time under a condition, and a packet's \
          event time is read from a field always there, so its event time is when it arrives"
        ]
    );
}

#[test]
fn an_epoch_xtce_doesnt_have_is_an_error() {
    let text = timed(
        &time_type(
            "Clock",
            r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
            &epoch("POSIX"),
        ),
        &param("Time", "Clock"),
        &entry("Time"),
        "",
    );
    assert_eq!(
        one_error(&text),
        (
            "xtce.invalid".to_string(),
            "POSIX isn't one of XTCE's epochs, which are TAI, J2000, UNIX and GPS, or a date or \
             dateTime; XTCE calls Unix time UNIX"
                .to_string()
        )
    );
}

#[test]
fn an_event_time_is_read_only_where_a_packet_holds_it_in_a_field() {
    let clock = time_type(
        "Clock",
        r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
        &epoch("UNIX"),
    );
    let sec = format!(
        r#"<SequenceContainer name="Sec" abstract="true"><EntryList>{}</EntryList></SequenceContainer>"#,
        entry("Time")
    );
    let embed = r#"<ContainerRefEntry containerRef="Sec"/>"#;
    let in_sec = |ty: &str, a: &str, b: &str| {
        headed(
            ty,
            &format!("{}{}", param("V", "U16"), param("Time", ty_name(ty))),
            &format!(
                "{sec}{}{}",
                on_header("A", 1, &format!("{a}{}", entry("V"))),
                on_header("B", 2, b)
            ),
        )
    };

    // A packet that holds it only in a struct is timed by when it arrives.
    let (bundle, warnings) = timed_bundle(&in_sec(&clock, &entry("Time"), embed), &Options::new());
    let packets = &bundle["sets"][0]["packets"];
    assert_eq!(packets[0]["time_field"], "Time");
    assert!(packets[1].get("time_field").is_none());
    assert_eq!(
        warnings,
        [
            "xtce.differs: struct type Sec holds event time /Sat/Time, and a packet's event time \
             is read from a field at its top level, so a packet that holds it only there is \
             timed by when it arrives"
        ]
    );
    // With no packet holding it at its top level there's no event time,
    // and that's all the import says.
    let (bundle, warnings) = timed_bundle(&in_sec(&clock, embed, &entry("V")), &Options::new());
    assert!(bundle["sets"][0].get("time").is_none());
    assert_eq!(
        warnings,
        [not_the_event_time(
            "no packet holds it in a field at its top level, always there"
        )]
    );

    // A time code is read at one position in every packet.
    let conditional = r#"<ParameterRefEntry parameterRef="Time"><IncludeCondition><Comparison parameterRef="Id" value="3"/></IncludeCondition></ParameterRefEntry>"#;
    let cases = [
        (
            in_sec(&cuc_type(), embed, embed),
            "it's a CUC time code, which is read at one position in every packet, and struct \
             type Sec holds it",
        ),
        (
            in_sec(&cuc_type(), &entry("Time"), conditional),
            "it's a CUC time code, read from every packet, and packet B holds it under a \
             condition",
        ),
        (
            timed(
                &format!("{U4}{}", cuc_type()),
                &format!(
                    "{}{}{}",
                    param("F", "U4"),
                    param("G", "U4"),
                    param("Time", "Cuc")
                ),
                &format!("{}{}{}", entry("F"), entry("Time"), entry("G")),
                "",
            ),
            "it's a CUC time code, which starts on a byte, and it starts at bit 12",
        ),
        // In only some packets.
        (
            headed(
                &cuc_type(),
                &format!("{}{}", param("V", "U16"), param("Time", "Cuc")),
                &format!(
                    "{}{}{}",
                    on_header("A", 1, &entry("Time")),
                    on_header("B", 2, &entry("Time")),
                    on_header("C", 3, &entry("V"))
                ),
            ),
            "it's a CUC time code, which is read at one position in every packet, and packet C \
             doesn't hold it",
        ),
        // At another position in another packet.
        (
            headed(
                &cuc_type(),
                &format!("{}{}", param("V", "U16"), param("Time", "Cuc")),
                &format!(
                    "{}{}",
                    on_header("A", 1, &entry("Time")),
                    on_header("B", 2, &format!("{}{}", entry("V"), entry("Time")))
                ),
            ),
            "it's a CUC time code, read at one position in every packet, and it's at bit 8 in \
             packet A but bit 24 in packet B",
        ),
        (
            timed(
                &format!("{}{}", array_type("Bytes", "U8", BY_N), cuc_type()),
                &format!("{N}{}{}", param("Data", "Bytes"), param("Time", "Cuc")),
                &format!("{}{}{}", entry("N"), entry("Data"), entry("Time")),
                "",
            ),
            "it's a CUC time code, read at one position in every packet, and in packet A its \
             position depends on what comes before it",
        ),
    ];
    for (text, why) in cases {
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        assert!(bundle["sets"][0].get("time").is_none(), "{text}");
        assert_eq!(
            bundle["catalog"]["params"]["sat.time"],
            json!({ "type": "time" })
        );
        assert_eq!(warnings, [not_the_event_time(why)], "{text}");
    }
}

/// A time code stays a field, so a condition may read it and a packet may
/// be told apart by it, by its count as criteria always compare it. Raw 5
/// is 5/2^16 s from 1958-01-01 TAI, 76,293 whole ns, and MDL's leap table
/// puts TAI 10 s ahead of UTC then.
#[test]
fn a_time_code_is_read_by_conditions_and_criteria_too() {
    let read = headed(
        &cuc_type(),
        &format!("{}{}", param("V", "U16"), param("Time", "Cuc")),
        &format!(
            "{}{}",
            on_header(
                "A",
                1,
                &format!(
                    "{}{}",
                    entry("Time"),
                    r#"<ParameterRefEntry parameterRef="V"><IncludeCondition><Comparison parameterRef="Time" value="5"/></IncludeCondition></ParameterRefEntry>"#
                )
            ),
            on_header("B", 2, &format!("{}{}", entry("Time"), entry("V")))
        ),
    );
    let told_apart = doc(&telemetry(
        &format!("{U8}{U16}{}", cuc_type()),
        &format!(
            "{}{}{}",
            param("Id", "U8"),
            param("V", "U16"),
            param("Time", "Cuc")
        ),
        &format!(
            r#"<SequenceContainer name="Header" abstract="true"><EntryList>{}{}</EntryList></SequenceContainer>
               <SequenceContainer name="A"><EntryList>{}</EntryList><BaseContainer containerRef="Header"><RestrictionCriteria><ComparisonList><Comparison parameterRef="Id" value="1"/><Comparison parameterRef="Time" value="5"/></ComparisonList></RestrictionCriteria></BaseContainer></SequenceContainer>
               {}"#,
            entry("Id"),
            entry("Time"),
            entry("V"),
            on_header("B", 2, &entry("V"))
        ),
    ));
    for text in [read, told_apart] {
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(bundle["sets"][0]["time"]["kind"], "cuc");
        let sets = family_sets(&text);
        let payload = [1, 0, 0, 0, 0, 0, 5, 0, 42];
        assert_eq!(
            raw_values(&sets, &payload),
            Ok([("Id", 1), ("Time", 5), ("V", 42)]
                .map(|(name, raw)| (name.to_string(), raw))
                .to_vec())
        );
        assert_eq!(
            times(&sets, &payload).0,
            event_at("1957-12-31T23:59:50.000076293Z")
        );
    }
}

/// The name of the type `ty` defines.
fn ty_name(ty: &str) -> &str {
    ty.split("name=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default()
}

const U4: &str = r#"<IntegerParameterType name="U4" signed="false"><IntegerDataEncoding sizeInBits="4"/></IntegerParameterType>"#;

/// A time code placed from its container's start is read there, and so is
/// what follows it. Its value is
/// `a_cuc_time_code_is_the_sets_event_time_and_a_time_param`'s.
#[test]
fn a_placed_time_code_keeps_its_place() {
    let placed = r#"<ParameterRefEntry parameterRef="Time"><LocationInContainerInBits referenceLocation="containerStart"><FixedValue>16</FixedValue></LocationInContainerInBits></ParameterRefEntry>"#;
    let text = timed(&cuc_type(), &param("Time", "Cuc"), placed, "");
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    assert_eq!(warnings, Vec::<String>::new());
    let set = &bundle["sets"][0];
    assert_eq!(set["time"]["offset_bits"], 16);
    assert_eq!(set["packets"][0]["entries"][1]["offset_bits"], 16);
    let sets = family_sets(&text);
    let payload = [0x01, 0xff, 0x74, 0x9e, 0x3f, 0xa5, 0x80, 0x00, 0x00, 0x2a];
    assert_eq!(
        raw_values(&sets, &payload),
        Ok([("Id", 1), ("Time", 0x749e_3fa5_8000), ("V", 42)]
            .map(|(name, raw)| (name.to_string(), raw))
            .to_vec())
    );
    assert_eq!(times(&sets, &payload).0, event_at("2020-01-01T00:00:00.5Z"));
}

/// A referring import maps an absolute time onto the owner's param when
/// it's a time, and onto nothing, saying so, when it isn't: its field is a
/// time either way.
#[test]
fn a_referring_imports_absolute_time_maps_only_a_time_param() {
    let aliased = r#"<Parameter name="Time" parameterTypeRef="Cuc"><AliasSet><Alias nameSpace="MDL" alias="obc.time"/></AliasSet></Parameter>"#;
    let text = timed(&cuc_type(), aliased, &entry("Time"), "");
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let refer = |param: Value| {
        let params = json!({ "params": { "obc.time": param } });
        let catalog = catalog_of(params.clone());
        let parsed = read_with(
            sources.iter(),
            &Options::new().with_catalog(CatalogRole::Refer),
            Context::new().with_catalog(&catalog),
        )
        .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
        let warnings: Vec<String> = parsed
            .warnings
            .iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect();
        let mut bundle = serde_json::to_value(&parsed.bundle).unwrap();
        bundle["catalog"] = params;
        let read = mdl::read::read_bundle_value(&bundle).unwrap();
        if let Err(diagnostics) = validate(read.value) {
            panic!("{diagnostics:#?}");
        }
        assert_eq!(bundle["sets"][0]["time"]["kind"], "cuc");
        let field = bundle["sets"][0]["packets"][0]["entries"][1].clone();
        assert_eq!(field["conversion"], cuc_conversion());
        (field.get("canonical").cloned(), warnings)
    };
    assert_eq!(
        refer(json!({ "type": "time" })),
        (Some(json!("obc.time")), Vec::new())
    );
    for (param, what) in [
        (json!({ "type": "u64" }), "a u64"),
        (json!({ "type": "f64", "unit": "s" }), "an f64"),
        (json!({ "type": "vec3", "frame": "BODY" }), "a vector"),
    ] {
        assert_eq!(
            refer(param),
            (
                None,
                vec![format!(
                    "xtce.differs: absolute time parameter /Sat/Time maps to no param: catalog \
                     param obc.time is {what}, and the parameter's values are instants"
                )]
            )
        );
    }
}

// ---- Absolute time arguments (§6.2) ----

/// An absolute time argument type `At`, 4 bytes of seconds and 2 of binary
/// fraction from TAI's epoch, with these attributes besides.
fn at_type(attrs: &str) -> String {
    cuc_type()
        .replace("AbsoluteTimeParameterType", "AbsoluteTimeArgumentType")
        .replace(r#"name="Cuc""#, &format!(r#"name="At"{attrs}"#))
}

/// What an import says of an absolute time argument written as an integer.
const INTEGER_TIME_ARGUMENT: &str = "xtce.differs: Yamcs holds an absolute time argument in whole \
     milliseconds and drops the fraction of its count (12:00:00.6 in whole seconds is 12:00:00); \
     MDL holds it in nanoseconds and writes the nearest count (12:00:01)";

/// The bytes are the instant's of
/// `a_cuc_time_code_is_the_sets_event_time_and_a_time_param`.
#[test]
fn an_absolute_time_argument_is_a_time() {
    let text = go_with(
        &at_type(r#" initialValue="2026-06-01T14:00:00.250+02:00""#),
        "At",
    );
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    assert_eq!(warnings, [INTEGER_TIME_ARGUMENT]);
    assert_eq!(bundle["mdl_version"], "2.6");
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([{ "name": "a", "type": "time", "default": "2026-06-01T12:00:00.25Z" }])
    );
    let entries = &bundle["sets"][0]["commands"][0]["entries"];
    assert_eq!(
        entries[2],
        json!({ "kind": "field", "name": "A", "type": "uint", "size_bits": 48,
                "conversion": cuc_conversion(), "argument": "a" })
    );
    let (sets, _) = family_sets_warned(&text);
    let request = mdl::encode::CommandRequest::new("sat", "sat.go")
        .with_argument("a", at("2020-01-01T00:00:00.5Z"));
    assert_eq!(
        sets.encode(&request).unwrap().payload,
        [0xeb, 0x90, 0x07, 0x74, 0x9e, 0x3f, 0xa5, 0x80, 0x00]
    );
    // A float count's difference is another: 0.5 s after 1970 is 0.5.
    let float = time_type(
        "At",
        r#"<Encoding><FloatDataEncoding sizeInBits="64"/></Encoding>"#,
        &epoch("UNIX"),
    )
    .replace("AbsoluteTimeParameterType", "AbsoluteTimeArgumentType");
    let (sets, warnings) = family_sets_warned(&go_with(&float, "At"));
    assert_eq!(
        warnings,
        [(
            "xtce.differs".to_string(),
            "Yamcs holds an absolute time argument in whole milliseconds; MDL holds it in \
             nanoseconds, and writes the count nearest it"
                .to_string()
        )]
    );
    let request = mdl::encode::CommandRequest::new("sat", "sat.go")
        .with_argument("a", at("1970-01-01T00:00:00.5Z"));
    assert_eq!(
        sets.encode(&request).unwrap().payload[3..],
        0.5_f64.to_be_bytes()
    );
}

/// A list's values and an aggregate's members are times too, with the
/// defaults their initial values give: 2020-01-01T00:00:00.5Z is
/// 0x749e3fa5 s and 0x8000/2^16 s from 1958-01-01 TAI.
#[test]
fn absolute_times_are_list_values_and_members() {
    let types = format!(
        r#"{}<ArrayArgumentType name="Ats" arrayTypeRef="At"><DimensionList><Dimension><StartingIndex><FixedValue>0</FixedValue></StartingIndex><EndingIndex><FixedValue>1</FixedValue></EndingIndex></Dimension></DimensionList></ArrayArgumentType>
           <AggregateArgumentType name="Slot"><MemberList><Member name="At" typeRef="At" initialValue="2020-01-01T00:00:00.5Z"/><Member name="N" typeRef="U8"/></MemberList></AggregateArgumentType>"#,
        at_type("")
    );
    let text = doc(&commands(
        &format!("{ARG_U8}{types}"),
        &go(
            r#"<Argument name="When" argumentTypeRef="Ats" initialValue="[&quot;2020-01-01T00:00:00.5Z&quot;, &quot;2020-01-01T00:00:01.5Z&quot;]"/><Argument name="Slot" argumentTypeRef="Slot"/>"#,
            &format!("{}{}", argument_entry("When"), argument_entry("Slot")),
        ),
    ));
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    assert_eq!(warnings, [INTEGER_TIME_ARGUMENT]);
    assert_eq!(
        bundle["catalog"]["commands"]["sat.go"]["arguments"],
        json!([
            { "name": "when", "type": "time", "list": { "min": 2, "max": 2 },
              "default": ["2020-01-01T00:00:00.5Z", "2020-01-01T00:00:01.5Z"] },
            { "name": "slot_at", "type": "time", "default": "2020-01-01T00:00:00.5Z" },
            { "name": "slot_n", "type": "u64", "range": { "max": 255 } },
        ])
    );
    let request = mdl::encode::CommandRequest::new("sat", "sat.go").with_argument("slot_n", 9_u64);
    let half = [0x74, 0x9e, 0x3f, 0xa5, 0x80, 0x00];
    let next = [0x74, 0x9e, 0x3f, 0xa6, 0x80, 0x00];
    assert_eq!(
        family_sets_warned(&text)
            .0
            .encode(&request)
            .unwrap()
            .payload,
        [&[0xeb, 0x90, 0x07][..], &half, &next, &half, &[9]].concat()
    );
}

#[test]
fn an_absolute_time_argument_mdl_cant_encode_is_an_error() {
    // A command takes its arguments' values, so there's no raw count to
    // fall back on.
    let minutes = at_type("").replace(r#"units="seconds""#, r#"units="minutes""#);
    assert_eq!(
        one_error(&go_with(&minutes, "At")),
        (
            "xtce.unsupported".to_string(),
            "absolute time argument type At isn't supported: its count is in minutes, which no \
             time conversion counts in"
                .to_string()
        )
    );
    assert_eq!(
        one_error(&go_with(&at_type(r#" initialValue="noon""#), "At")),
        (
            "xtce.invalid".to_string(),
            "argument A's initial value: \"noon\" isn't a dateTime within years 0001 to 9999"
                .to_string()
        )
    );
    // An assigned value is a constant, which is a raw integer or text.
    let assigned = doc(&commands(
        &format!("{ARG_U8}{}", at_type("")),
        &go("", "")
            .replace(
                r#"name="Opcode" argumentTypeRef="U8""#,
                r#"name="Opcode" argumentTypeRef="At""#,
            )
            .replace(
                r#"argumentValue="7""#,
                r#"argumentValue="2026-06-01T12:00:00Z""#,
            ),
    ));
    assert_eq!(
        one_error(&assigned),
        (
            "xtce.unsupported".to_string(),
            "a value assigned to argument Opcode isn't supported: MDL constants are integers, \
             text and fixed-length bytes, and the argument is a time"
                .to_string()
        )
    );
}

// ---- Significance and verifiers (§6.4) ----

/// Telemetry on an abstract Header holding Id: HK (Id 1) with Mode, Volts,
/// Count and Temp, and Ack (Id 2) with Count.
fn verified_telemetry() -> String {
    let types = r#"<EnumeratedParameterType name="Mode"><IntegerDataEncoding sizeInBits="8"/><EnumerationList><Enumeration value="0" label="SAFE"/><Enumeration value="1" label="NOMINAL"/></EnumerationList></EnumeratedParameterType>
        <FloatParameterType name="Volts"><UnitSet><Unit>V</Unit></UnitSet><FloatDataEncoding sizeInBits="32"/></FloatParameterType>
        <FloatParameterType name="Temp"><IntegerDataEncoding sizeInBits="8"><DefaultCalibrator><PolynomialCalibrator><Term coefficient="0.5" exponent="1"/></PolynomialCalibrator></DefaultCalibrator></IntegerDataEncoding></FloatParameterType>"#;
    let params = [
        param("Id", "U8"),
        param("Mode", "Mode"),
        param("Volts", "Volts"),
        param("Count", "U16"),
        param("Temp", "Temp"),
    ]
    .concat();
    let hk = ["Mode", "Volts", "Count", "Temp"].map(entry).concat();
    telemetry(
        &format!("{U8}{U16}{types}"),
        &params,
        &format!(
            r#"<SequenceContainer name="Header" abstract="true"><EntryList>{}</EntryList></SequenceContainer>{}{}"#,
            entry("Id"),
            on_header("HK", 1, &hk),
            on_header("Ack", 2, &entry("Count"))
        ),
    )
}

/// Meta-command `Go` writing a sync word, with `more` after its container.
fn verified_go(more: &str) -> String {
    format!(
        r#"<MetaCommand name="Go"><CommandContainer name="Go"><EntryList>
             <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
           </EntryList></CommandContainer>{more}</MetaCommand>"#
    )
}

fn window(stop: &str) -> String {
    format!(r#"<CheckWindow timeToStopChecking="{stop}"/>"#)
}

/// The command packet a document imports, and its warnings.
fn verified_packet(metas: &str) -> (Value, Vec<String>) {
    let text = doc(&(verified_telemetry() + &commands("", metas)));
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    (bundle["sets"][0]["commands"][0].clone(), warnings)
}

#[test]
fn a_meta_commands_significance_and_verifiers_are_its_packets() {
    let verifiers = format!(
        r#"<VerifierSet>
           <TransferredToRangeVerifier><BooleanExpression><Condition><ParameterInstanceRef parameterRef="Count"/><ComparisonOperator>==</ComparisonOperator><ParameterInstanceRef parameterRef="Id"/></Condition></BooleanExpression>{}</TransferredToRangeVerifier>
           <SentFromRangeVerifier><Comparison parameterRef="Count" value="3" useCalibratedValue="false"/>{}</SentFromRangeVerifier>
           <ReceivedVerifier><Comparison parameterRef="Temp" value="3" useCalibratedValue="false"/>{}</ReceivedVerifier>
           <AcceptedVerifier name="ack" shortDescription="The acknowledgement"><ContainerRef containerRef="Ack"/><CheckWindow timeToStopChecking="PT2S" timeWindowIsRelativeTo="commandRelease"/></AcceptedVerifier>
           <QueuedVerifier><CustomAlgorithm name="Queued"/>{}</QueuedVerifier>
           <ExecutionVerifier><Comparison parameterRef="Mode" value="SAFE"/><CheckWindow timeToStartChecking="PT0.5S" timeToStopChecking="PT10S"/></ExecutionVerifier>
           <CompleteVerifier><BooleanExpression><ANDedConditions>
             <Condition><ParameterInstanceRef parameterRef="Volts"/><ComparisonOperator>&gt;=</ComparisonOperator><Value>6.5</Value></Condition>
             <Condition><ParameterInstanceRef parameterRef="Count"/><ComparisonOperator>!=</ComparisonOperator><Value>0x10</Value></Condition>
           </ANDedConditions></BooleanExpression>{}<ReturnParmRef parameterRef="Count"/></CompleteVerifier>
           <FailedVerifier><ParameterValueChange><ParameterRef parameterRef="Count"/><Change value="-1"/></ParameterValueChange><CheckWindow timeToStopChecking="PT5S" timeWindowIsRelativeTo="timeLastVerifierPassed"/></FailedVerifier>
         </VerifierSet>"#,
        window("PT1S"),
        window("PT1S"),
        window("PT1S"),
        window("PT1S"),
        window("PT1M"),
    );
    let significance =
        r#"<DefaultSignificance consequenceLevel="vital" reasonForWarning="Moves the arm"/>"#;
    let (packet, warnings) = verified_packet(&verified_go(&format!("{significance}{verifiers}")));
    assert_eq!(
        packet["significance"],
        json!({ "level": "distress", "reason": "Moves the arm" })
    );
    // Windows are milliseconds, as doubles.
    let release = |stop: f64| json!({ "start_ms": 0.0, "stop_ms": stop, "relative_to": "release" });
    let last = |start: f64, stop: f64| json!({ "start_ms": start, "stop_ms": stop, "relative_to": "last_passed" });
    let compare = |param: &str, op: &str, value: Value| json!({ "kind": "compare", "param": param, "op": op, "value": value });
    assert_eq!(
        packet["verifiers"],
        json!([
            // A raw value is the value decoding gives where nothing
            // calibrates it.
            { "stage": "sent_from_range", "when": compare("sat.count", "eq", json!(3)),
              "window": last(0.0, 1000.0) },
            { "stage": "accepted", "name": "ack", "description": "The acknowledgement",
              "when": { "kind": "packet", "packet": "Ack" }, "window": release(2000.0) },
            { "stage": "execution", "when": compare("sat.mode", "eq", json!("SAFE")),
              "window": last(500.0, 10_000.0) },
            { "stage": "complete", "when": { "kind": "all", "conditions": [
                compare("sat.volts", "ge", json!(6.5)),
                compare("sat.count", "ne", json!(16)),
              ] }, "window": last(0.0, 60_000.0) },
            { "stage": "failed", "when": { "kind": "change", "param": "sat.count", "by": -1.0 },
              "window": last(0.0, 5000.0) },
        ])
    );
    let left_out = |what: &str, why: &str| {
        format!("xtce.ignored: {what} of meta-command Go isn't imported: {why}")
    };
    let expected = [
        left_out(
            "TransferredToRangeVerifier",
            "it compares two parameters, and a verifier compares a param with a value",
        ),
        left_out(
            "ReceivedVerifier",
            "it compares Temp's raw value, and a verifier compares the value decoding gives \
             its param",
        ),
        left_out("QueuedVerifier", "it runs an algorithm, which MDL doesn't"),
    ];
    for warning in &expected {
        assert!(warnings.contains(warning), "{warning}\n{warnings:#?}");
    }
    assert!(
        warnings.iter().any(|w| w.starts_with("xtce.ignored: ")
            && w.contains(
                "ReturnParmRef isn't imported: MDL's verifiers name no parameter a \
                           command's result is returned in"
            )),
        "{warnings:#?}"
    );
    assert_eq!(warnings.len(), 4, "{warnings:#?}");
}

/// A meta-command takes its base's significance unless it gives one, and
/// its verifiers follow its base's, root first, its own of a stage XTCE
/// allows once taking the place of the one it inherits.
#[test]
fn a_meta_command_inherits_its_bases_significance_and_verifiers() {
    let verifier = |element: &str, name: &str, when: &str| {
        format!(
            r#"<{element} name="{name}">{when}{}</{element}>"#,
            window("PT1S")
        )
    };
    let base = format!(
        r#"<MetaCommand name="Base" abstract="true"><CommandContainer name="Base"><EntryList>
             <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
           </EntryList></CommandContainer>
           <DefaultSignificance consequenceLevel="watch"/>
           <VerifierSet>{}{}</VerifierSet></MetaCommand>"#,
        verifier(
            "AcceptedVerifier",
            "base_ack",
            r#"<ContainerRef containerRef="Ack"/>"#
        ),
        verifier(
            "CompleteVerifier",
            "base_done",
            r#"<Comparison parameterRef="Mode" value="NOMINAL"/>"#
        ),
    );
    let go = |more: &str| {
        format!(
            r#"<MetaCommand name="Go"><BaseMetaCommand metaCommandRef="Base"/>
                 <CommandContainer name="Go"><EntryList/><BaseContainer containerRef="Base"/></CommandContainer>
                 {more}</MetaCommand>"#
        )
    };
    let own = format!(
        "<VerifierSet>{}{}</VerifierSet>",
        verifier(
            "AcceptedVerifier",
            "ack",
            r#"<ContainerRef containerRef="HK"/>"#
        ),
        verifier(
            "CompleteVerifier",
            "done",
            r#"<Comparison parameterRef="Mode" value="SAFE"/>"#
        ),
    );
    let names = |packet: &Value| -> Vec<String> {
        packet["verifiers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                format!(
                    "{} {}",
                    v["stage"].as_str().unwrap(),
                    v["name"].as_str().unwrap()
                )
            })
            .collect()
    };
    let (packet, warnings) = verified_packet(&(base.clone() + &go(&own)));
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(packet["significance"], json!({ "level": "watch" }));
    assert_eq!(
        names(&packet),
        ["complete base_done", "accepted ack", "complete done"]
    );
    // Its own significance, in XTCE 1.1's words, in place of its base's.
    let (packet, _) = verified_packet(
        &(base.clone()
            + &go(&format!(
                r#"<DefaultSignificance consequenceLevel="Severe"/>{own}"#
            ))),
    );
    assert_eq!(packet["significance"], json!({ "level": "severe" }));
    // Its own accepted verifier replaces its base's even left out, so the
    // packet has none.
    let algorithm = format!(
        r#"<VerifierSet><AcceptedVerifier><CustomAlgorithm name="Check"/>{}</AcceptedVerifier></VerifierSet>"#,
        window("PT1S")
    );
    let (packet, warnings) = verified_packet(&(base + &go(&algorithm)));
    assert_eq!(names(&packet), ["complete base_done"]);
    assert_eq!(
        warnings,
        [
            "xtce.ignored: AcceptedVerifier of meta-command Go isn't imported: it runs an \
             algorithm, which MDL doesn't",
            "xtce.ignored: meta-command Go's accepted verifier takes the place of the one it \
             inherits, which is left out too, so its command packet has no accepted verifier",
        ]
    );
}

/// A ComparisonList, ANDedConditions or ORedConditions holds conditions,
/// as XTCE's schema says.
#[test]
fn a_verifiers_condition_lists_hold_conditions() {
    for (condition, message) in [
        ("<ComparisonList/>", "a ComparisonList holds comparisons"),
        (
            "<BooleanExpression><ANDedConditions/></BooleanExpression>",
            "ANDedConditions holds conditions",
        ),
        (
            "<BooleanExpression><ORedConditions/></BooleanExpression>",
            "ORedConditions holds conditions",
        ),
    ] {
        let verifier = format!(
            "<VerifierSet><AcceptedVerifier>{condition}{}</AcceptedVerifier></VerifierSet>",
            window("PT1S")
        );
        let text = doc(&(verified_telemetry() + &commands("", &verified_go(&verifier))));
        assert_eq!(
            one_error(&text),
            ("xtce.invalid".to_string(), message.to_string()),
            "{condition}"
        );
    }
}

#[test]
fn a_consequence_level_is_one_xtce_has() {
    let levels = [
        ("normal", "none"),
        ("user1", "watch"),
        ("user2", "warning"),
        ("vital", "distress"),
        ("critical", "critical"),
        ("forbidden", "severe"),
        ("none", "none"),
        ("WATCH", "watch"),
        ("warning", "warning"),
        ("distress", "distress"),
        ("severe", "severe"),
    ];
    for (written, level) in levels {
        let significance = format!(r#"<DefaultSignificance consequenceLevel="{written}"/>"#);
        let (packet, _) = verified_packet(&verified_go(&significance));
        assert_eq!(
            packet["significance"],
            json!({ "level": level }),
            "{written}"
        );
    }
    // XTCE 1.2's default, normal.
    let (packet, _) = verified_packet(&verified_go("<DefaultSignificance/>"));
    assert_eq!(packet["significance"], json!({ "level": "none" }));
    let text = doc(&(verified_telemetry()
        + &commands(
            "",
            &verified_go(r#"<DefaultSignificance consequenceLevel="dangerous"/>"#),
        )));
    assert_eq!(
        one_error(&text),
        (
            "xtce.invalid".to_string(),
            "\"dangerous\" isn't a consequence level: XTCE 1.2 and 1.3 have normal, vital, \
             critical, forbidden, user1 and user2, and 1.1 none, watch, warning, distress, \
             critical and severe"
                .to_string()
        )
    );
}

/// Referring to another input's catalog, a verifier's value is typed by
/// the owner's param, and one in another unit than the owner's is left
/// out: the document's values are in its own.
#[test]
fn a_referring_imports_verifiers_read_the_owners_params() {
    let alias =
        |name: &str| format!(r#"<AliasSet><Alias nameSpace="MDL" alias="{name}"/></AliasSet>"#);
    let mut telemetry = verified_telemetry()
        .replace(
            "</ParameterTypeSet>",
            &format!(
                "{}</ParameterTypeSet>",
                time_type(
                    "Clock",
                    r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
                    &epoch("UNIX")
                )
            ),
        )
        .replace(
            "</ParameterSet>",
            &format!("{}</ParameterSet>", param("Time", "Clock")),
        )
        .replace(
            &on_header("Ack", 2, &entry("Count")),
            &on_header("Ack", 2, &(entry("Count") + &entry("Time"))),
        );
    for (name, ty, canonical) in [
        ("Mode", "Mode", "eps.mode"),
        ("Volts", "Volts", "eps.volts"),
        ("Count", "U16", "eps.count"),
        ("Time", "Clock", "obc.time"),
    ] {
        telemetry = telemetry.replace(
            &param(name, ty),
            &format!(
                r#"<Parameter name="{name}" parameterTypeRef="{ty}">{}</Parameter>"#,
                alias(canonical)
            ),
        );
    }
    let verifiers = format!(
        r#"<VerifierSet>
           <ExecutionVerifier><Comparison parameterRef="Mode" value="SAFE"/>{}</ExecutionVerifier>
           <CompleteVerifier><Comparison parameterRef="Volts" value="6.5" comparisonOperator="&gt;="/>{}</CompleteVerifier>
           <CompleteVerifier><Comparison parameterRef="Count" value="12"/>{}</CompleteVerifier>
           <CompleteVerifier><Comparison parameterRef="Time" value="2026-06-01T12:00:00Z" comparisonOperator="&lt;"/>{}</CompleteVerifier>
         </VerifierSet>"#,
        window("PT1S"),
        window("PT1S"),
        window("PT1S"),
        window("PT1S"),
    );
    let go = verified_go(&verifiers).replace(
        r#"<MetaCommand name="Go">"#,
        &format!(r#"<MetaCommand name="Go">{}"#, alias("sat.go")),
    );
    let text = doc(&(telemetry + &commands("", &go)));
    let owners = catalog_of(json!({
        "params": {
            "eps.mode": { "type": "enum", "states": ["SAFE", "NOMINAL"] },
            "eps.volts": { "type": "f64", "unit": "mV" },
            "eps.count": { "type": "f64" },
            "obc.time": { "type": "time" }
        },
        "commands": { "sat.go": {} }
    }));
    let mut sources = Sources::new();
    sources.add("sat.xml", text.as_str());
    let parsed = read_with(
        sources.iter(),
        &Options::new().with_catalog(CatalogRole::Refer),
        Context::new().with_catalog(&owners),
    )
    .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
    let bundle = serde_json::to_value(&parsed.bundle).unwrap();
    let verifiers = &bundle["sets"][0]["commands"][0]["verifiers"];
    // The owner's eps.count is an f64, so 12 is one.
    assert_eq!(
        verifiers
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["when"].clone())
            .collect::<Vec<_>>(),
        [
            json!({ "kind": "compare", "param": "eps.mode", "op": "eq", "value": "SAFE" }),
            json!({ "kind": "compare", "param": "eps.count", "op": "eq", "value": 12 }),
            json!({ "kind": "compare", "param": "obc.time", "op": "lt",
                    "value": "2026-06-01T12:00:00Z" }),
        ]
    );
    let warnings: Vec<String> = parsed
        .warnings
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert_eq!(
        warnings,
        [
            "xtce.ignored: CompleteVerifier of meta-command Go isn't imported: its values are in \
             V, and catalog param eps.volts is in mV"
        ]
    );

    // An import that defines its catalog and reads MDL as a refer
    // namespace compares against the owner's params all the same.
    let partly = Options::new()
        .with_alias_namespaces(["VENDOR"])
        .with_refer_namespaces(["MDL"]);
    let read = |text: &str| {
        let mut sources = Sources::new();
        sources.add("sat.xml", text);
        let parsed = read_with(
            sources.iter(),
            &partly,
            Context::new().with_catalog(&owners),
        )
        .unwrap_or_else(|e| panic!("{:#?}", shown(&sources, &e)));
        let warnings: Vec<String> = parsed
            .warnings
            .iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect();
        (serde_json::to_value(&parsed.bundle).unwrap(), warnings)
    };
    let (mixed, mixed_warnings) = read(&text);
    assert_eq!(&mixed["sets"][0]["commands"][0]["verifiers"], verifiers);
    assert_eq!(mixed_warnings, warnings);
    // A parameter the import defines is compared as its own: without its
    // alias, Count is the import's u64 and Volts its f64 in V, so the
    // verifier the owner's unit left out is read.
    let own = text
        .replace(&alias("eps.count"), "")
        .replace(&alias("eps.volts"), "");
    let (mixed, mixed_warnings) = read(&own);
    assert_eq!(mixed_warnings, Vec::<String>::new());
    assert_eq!(
        mixed["sets"][0]["commands"][0]["verifiers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["when"].clone())
            .collect::<Vec<_>>(),
        [
            json!({ "kind": "compare", "param": "eps.mode", "op": "eq", "value": "SAFE" }),
            json!({ "kind": "compare", "param": "sat.volts", "op": "ge", "value": 6.5 }),
            json!({ "kind": "compare", "param": "sat.count", "op": "eq", "value": 12 }),
            json!({ "kind": "compare", "param": "obc.time", "op": "lt",
                    "value": "2026-06-01T12:00:00Z" }),
        ]
    );
    assert_eq!(mixed["catalog"]["params"]["sat.count"]["type"], "u64");
}

/// What a verifier says is read in its catalog param's type: a boolean by
/// its type's labels or as xs:boolean, a whole number for an f64 as an
/// integer, text as written, bytes in lowercase hex; a ComparisonList is
/// all of its comparisons, one alone itself, and ORedConditions any.
#[test]
fn a_verifiers_values_are_read_in_their_params_type() {
    let telemetry = verified_telemetry()
        .replace(
            "</ParameterTypeSet>",
            r#"<BooleanParameterType name="Flag" oneStringValue="ON" zeroStringValue="OFF"><IntegerDataEncoding sizeInBits="8"/></BooleanParameterType>
               <StringParameterType name="Label"><StringDataEncoding encoding="US-ASCII"><SizeInBits><Fixed><FixedValue>32</FixedValue></Fixed></SizeInBits></StringDataEncoding></StringParameterType>
               <BinaryParameterType name="Blob"><BinaryDataEncoding><SizeInBits><FixedValue>16</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType>
               <FloatParameterType name="Precise"><FloatDataEncoding sizeInBits="64"/></FloatParameterType></ParameterTypeSet>"#,
        )
        .replace(
            "</ParameterSet>",
            &format!(
                "{}{}{}{}</ParameterSet>",
                param("Flag", "Flag"),
                param("Label", "Label"),
                param("Blob", "Blob"),
                param("Precise", "Precise")
            ),
        )
        .replace(
            &entry("Temp"),
            &[
                entry("Temp"),
                entry("Flag"),
                entry("Label"),
                entry("Blob"),
                entry("Precise"),
            ]
            .concat(),
        );
    let comparison = |param: &str, value: &str| {
        format!(r#"<Comparison parameterRef="{param}" value="{value}"/>"#)
    };
    let verifiers = format!(
        r#"<VerifierSet>
           <ExecutionVerifier><ComparisonList>{}{}</ComparisonList>{}</ExecutionVerifier>
           <ExecutionVerifier><ComparisonList>{}</ComparisonList>{}</ExecutionVerifier>
           <CompleteVerifier><BooleanExpression><ORedConditions>
             <Condition><ParameterInstanceRef parameterRef="Label"/><ComparisonOperator>==</ComparisonOperator><Value>ready</Value></Condition>
             <Condition><ParameterInstanceRef parameterRef="Blob"/><ComparisonOperator>!=</ComparisonOperator><Value>00FF</Value></Condition>
           </ORedConditions></BooleanExpression>{}</CompleteVerifier>
         </VerifierSet>"#,
        comparison("Flag", "ON") + &comparison("Volts", "0.1") + &comparison("Precise", "0.1"),
        comparison("Volts", "0x10"),
        window("PT1S"),
        comparison("Flag", "false"),
        window("PT1S"),
        window("PT1S"),
    );
    let text = doc(&(telemetry + &commands("", &verified_go(&verifiers))));
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    // A boolean's labels aren't the param's values, but a verifier reads
    // them.
    assert_eq!(
        warnings,
        [
            "xtce.ignored: type Flag's labels (ON, OFF) aren't imported: MDL booleans are true and \
          false"
        ]
    );
    let compare = |param: &str, op: &str, value: Value| json!({ "kind": "compare", "param": param, "op": op, "value": value });
    let conditions: Vec<Value> = bundle["sets"][0]["commands"][0]["verifiers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["when"].clone())
        .collect();
    assert_eq!(
        conditions,
        [
            // A 32-bit float's value is the nearest 32-bit float, widened,
            // as decoding gives it; a 64-bit one's the nearest double.
            json!({ "kind": "all", "conditions": [
                compare("sat.flag", "eq", json!(true)),
                compare("sat.volts", "eq", json!(f64::from(0.1_f32))),
                compare("sat.precise", "eq", json!(0.1)),
                compare("sat.volts", "eq", json!(16)),
            ] }),
            compare("sat.flag", "eq", json!(false)),
            json!({ "kind": "any", "conditions": [
                compare("sat.label", "eq", json!("ready")),
                compare("sat.blob", "ne", json!("00ff")),
            ] }),
        ]
    );
}

/// A time param's values compare with instants, in time order; one whose
/// count no conversion says maps to no param to compare.
#[test]
fn a_verifier_compares_an_absolute_time_with_an_instant() {
    let packet = |encoding: &str| {
        let text = doc(&(verified_telemetry()
            .replace(
                "</ParameterTypeSet>",
                &format!(
                    "{}</ParameterTypeSet>",
                    time_type("Clock", encoding, &epoch("UNIX"))
                ),
            )
            .replace(
                "</ParameterSet>",
                &format!("{}</ParameterSet>", param("Time", "Clock")),
            )
            .replace(
                &on_header("Ack", 2, &entry("Count")),
                &on_header("Ack", 2, &(entry("Count") + &entry("Time"))),
            )
            + &commands(
                "",
                &verified_go(&format!(
                    r#"<VerifierSet><AcceptedVerifier><Comparison parameterRef="Time" comparisonOperator="&gt;=" value="2026-06-01T14:00:00+02:00"/>{}</AcceptedVerifier></VerifierSet>"#,
                    window("PT1S")
                )),
            )));
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        let verifiers = bundle["sets"][0]["commands"][0].get("verifiers").cloned();
        (verifiers, warnings)
    };
    let (verifiers, warnings) =
        packet(r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#);
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(
        verifiers.unwrap()[0]["when"],
        json!({ "kind": "compare", "param": "sat.time", "op": "ge",
                "value": "2026-06-01T12:00:00Z" })
    );
    let (verifiers, warnings) =
        packet(r#"<Encoding units="hours"><IntegerDataEncoding sizeInBits="32"/></Encoding>"#);
    assert_eq!(verifiers, None);
    assert!(
        warnings.iter().any(|w| w.ends_with(
            "AcceptedVerifier of meta-command Go isn't imported: Time maps to no catalog param"
        )),
        "{warnings:#?}"
    );
}

/// A verifier MDL can't hold as written is left out, and the import says
/// why; a name it can't keep, or one an earlier verifier has, is left out
/// of it, and so is a blank reason.
#[test]
fn a_verifier_mdl_cant_hold_is_left_out_saying_why() {
    // Lonely is in no packet; Time, an absolute time, is Ack's event time.
    let telemetry = verified_telemetry()
        .replace(
            "</ParameterTypeSet>",
            &format!(
                "{}</ParameterTypeSet>",
                time_type(
                    "Clock",
                    r#"<Encoding><IntegerDataEncoding sizeInBits="32"/></Encoding>"#,
                    &epoch("UNIX")
                )
            ),
        )
        .replace(
            "</ParameterTypeSet>",
            r#"<BinaryParameterType name="Blob"><BinaryDataEncoding><SizeInBits><FixedValue>16</FixedValue></SizeInBits></BinaryDataEncoding></BinaryParameterType></ParameterTypeSet>"#,
        )
        .replace(
            "</ParameterSet>",
            &format!(
                "{}{}{}</ParameterSet>",
                param("Lonely", "U8"),
                param("Time", "Clock"),
                param("Blob", "Blob")
            ),
        )
        .replace(&entry("Temp"), &(entry("Temp") + &entry("Blob")))
        .replace(
            &on_header("Ack", 2, &entry("Count")),
            &on_header("Ack", 2, &(entry("Count") + &entry("Time"))),
        );
    let left_out = |verifier: &str| {
        let text = doc(&(telemetry.clone()
            + &commands(
                "",
                &verified_go(&format!("<VerifierSet>{verifier}</VerifierSet>")),
            )));
        let (bundle, warnings) = timed_bundle(&text, &Options::new());
        assert!(
            bundle["sets"][0]["commands"][0].get("verifiers").is_none(),
            "{verifier}"
        );
        let warnings: Vec<String> = warnings
            .into_iter()
            .filter(|w| {
                !w.contains("Lonely is in no packet") && !w.contains("parameter /Sat/Lonely")
            })
            .collect();
        assert_eq!(warnings.len(), 1, "{verifier}\n{warnings:#?}");
        warnings[0].clone()
    };
    let accepted = |inner: &str| format!("<AcceptedVerifier>{inner}</AcceptedVerifier>");
    let with = |condition: &str| accepted(&format!("{condition}{}", window("PT1S")));
    let count = r#"<Comparison parameterRef="Count" value="1"/>"#;
    let cases = [
        (
            accepted(&format!(
                r#"{count}{}<ArgumentRestrictionList><ArgumentAssignment argumentName="X" argumentValue="1"/></ArgumentRestrictionList>"#,
                window("PT1S")
            )),
            "it applies only to some argument values, and a command packet's verifiers apply to \
             every command it sends",
        ),
        (
            accepted(&format!(
                "{count}<CheckWindowAlgorithms><StartCheck/><StopTime/></CheckWindowAlgorithms>"
            )),
            "an algorithm works out its window, and MDL's windows are times",
        ),
        (
            with(r#"<Comparison parameterRef="Count" value="1" instance="-1"/>"#),
            "it compares an earlier instance of a parameter, and a verifier compares the value \
             decoding gives now",
        ),
        (
            with(r#"<Comparison parameterRef="Lonely" value="1"/>"#),
            "Lonely isn't a field of any packet, so no catalog param holds its values",
        ),
        (
            with(r#"<Comparison parameterRef="Time" value="1"/>"#),
            "its value \"1\" for Time isn't a dateTime within years 0001 to 9999",
        ),
        (
            with(r#"<Comparison parameterRef="Time" value="1" useCalibratedValue="false"/>"#),
            "it compares Time's raw value, and a verifier compares the value decoding gives its \
             param",
        ),
        (
            with(
                r#"<ParameterValueChange><ParameterRef parameterRef="Time"/><Change value="1"/></ParameterValueChange>"#,
            ),
            "catalog param sat.time is time, and only a number changes by an amount",
        ),
        (
            with(r#"<ContainerRef containerRef="Header"/>"#),
            "container Header isn't one of the set's packets, which a ground sees arrive",
        ),
        (
            with(
                r#"<ParameterValueChange><ParameterRef parameterRef="Mode"/><Change value="1"/></ParameterValueChange>"#,
            ),
            "catalog param sat.mode is enum, and only a number changes by an amount",
        ),
        (
            with(
                r#"<ParameterValueChange><ParameterRef parameterRef="Count"/><Change value="0"/></ParameterValueChange>"#,
            ),
            "a change of 0 is no change",
        ),
        (
            with(r#"<Comparison parameterRef="Mode" value="SAFE" comparisonOperator="&lt;"/>"#),
            "it orders Mode's values, and catalog param sat.mode, enum, has no order",
        ),
        (
            with(r#"<Comparison parameterRef="Mode" value="OFF"/>"#),
            "its value \"OFF\" for Mode isn't one of catalog param sat.mode's states",
        ),
        (
            with(r#"<Comparison parameterRef="Count" value="1.5"/>"#),
            "its value \"1.5\" for Count isn't an integer",
        ),
        (
            with(r#"<Comparison parameterRef="Count" value="-1"/>"#),
            "its value \"-1\" for Count is outside catalog param sat.count's u64",
        ),
        (
            with(r#"<Comparison parameterRef="Volts" value="INF"/>"#),
            "its value \"INF\" for Volts isn't a finite number",
        ),
        (
            with(r#"<Comparison parameterRef="Blob" value="zz"/>"#),
            "its value \"zz\" for Blob isn't hexadecimal bytes",
        ),
        (
            accepted(&format!(
                r#"{count}<CheckWindow timeToStopChecking="P1M"/>"#
            )),
            "its window is P1M, in years or months, whose lengths vary",
        ),
        (
            accepted(&format!(
                r#"{count}<CheckWindow timeToStartChecking="-PT1S" timeToStopChecking="PT1S"/>"#
            )),
            "its window is -PT1S, before the instant it counts from",
        ),
        (
            accepted(&format!(
                r#"{count}<CheckWindow timeToStartChecking="PT1.0005S" timeToStopChecking="PT1S"/>"#
            )),
            "its window closes at 1000 ms, before it opens at 1000.5 ms",
        ),
    ];
    for (verifier, why) in cases {
        assert_eq!(
            left_out(&verifier),
            format!("xtce.ignored: AcceptedVerifier of meta-command Go isn't imported: {why}"),
            "{verifier}"
        );
    }

    // Names: one it can't keep, and one an earlier verifier has.
    let named = |name: &str| {
        format!(
            r#"<ExecutionVerifier name="{name}">{count}{}</ExecutionVerifier>"#,
            window("PT1S")
        )
    };
    let text = doc(&(verified_telemetry()
        + &commands(
            "",
            &verified_go(&format!(
                r#"<DefaultSignificance consequenceLevel="watch" reasonForWarning="  "/><VerifierSet>{}{}{}</VerifierSet>"#,
                named("step"),
                named("step"),
                named(" step"),
            )),
        )));
    let (bundle, warnings) = timed_bundle(&text, &Options::new());
    let packet = &bundle["sets"][0]["commands"][0];
    assert_eq!(packet["significance"], json!({ "level": "watch" }));
    let names: Vec<Value> = packet["verifiers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.get("name").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(names, [json!("step"), Value::Null, Value::Null]);
    // In document order.
    assert_eq!(
        warnings,
        [
            "xtce.ignored: meta-command Go has two execution verifiers named step; the later's \
             name isn't imported, as a command packet's verifiers have names of their own",
            "xtce.ignored: ExecutionVerifier \" step\"'s name isn't imported: a verifier's name is \
             one line of text with no whitespace at its ends, and \" step\" isn't",
        ]
    );
}

fn alias_in(namespace: &str, alias: &str) -> String {
    format!(r#"<Alias nameSpace="{namespace}" alias="{alias}"/>"#)
}

/// A vendor's document some of whose items are another input's, named by
/// aliases in `OWNER`: parameter `X` (`eps.x`) and meta-command `Go`
/// (`cge.go`) with its argument `A` (`level`). The rest is the vendor's
/// own: `Y`, with an `MDL` alias, `Z`, with none, and `Halt`. `Base`'s
/// argument `Gain`, which both commands inherit, has an alias in each.
/// `more` is added to `X`'s aliases.
fn partly_owned(more: &str) -> String {
    let aliased = |name: &str, aliases: &str| {
        format!(
            r#"<Parameter name="{name}" parameterTypeRef="U8"><AliasSet>{aliases}</AliasSet></Parameter>"#
        )
    };
    let command = |name: &str, opcode: u8, aliases: &str, arguments: &str, entries: &str| {
        format!(
            r#"<MetaCommand name="{name}">{aliases}
                 <BaseMetaCommand metaCommandRef="Base"><ArgumentAssignmentList>
                   <ArgumentAssignment argumentName="Opcode" argumentValue="{opcode}"/>
                 </ArgumentAssignmentList></BaseMetaCommand>
                 <ArgumentList>{arguments}</ArgumentList>
                 <CommandContainer name="{name}"><EntryList>{entries}</EntryList></CommandContainer>
               </MetaCommand>"#
        )
    };
    let base = format!(
        r#"<MetaCommand name="Base" abstract="true">
             <ArgumentList>
               <Argument name="Opcode" argumentTypeRef="U8"/>
               <Argument name="Gain" argumentTypeRef="U8"><AliasSet>{}{}</AliasSet></Argument>
             </ArgumentList>
             <CommandContainer name="Base"><EntryList>
               <FixedValueEntry name="Sync" binaryValue="EB90" sizeInBits="16"/>
               <ArgumentRefEntry argumentRef="Opcode"/>
               <ArgumentRefEntry argumentRef="Gain"/>
             </EntryList></CommandContainer>
           </MetaCommand>"#,
        alias_in("OWNER", "gain"),
        alias_in("MDL", "vendor_gain")
    );
    let go = command(
        "Go",
        7,
        &format!("<AliasSet>{}</AliasSet>", alias_in("OWNER", "cge.go")),
        &format!(
            r#"<Argument name="A" argumentTypeRef="U8"><AliasSet>{}</AliasSet></Argument>"#,
            alias_in("OWNER", "level")
        ),
        &argument_entry("A"),
    );
    let halt = command("Halt", 8, "", "", "");
    doc(&(telemetry(
        U8,
        &format!(
            "{}{}{}",
            aliased("X", &format!("{}{more}", alias_in("OWNER", "eps.x"))),
            aliased("Y", &alias_in("MDL", "sat.why")),
            param("Z", "U8")
        ),
        &container("P", &format!("{}{}{}", entry("X"), entry("Y"), entry("Z"))),
    ) + &commands(ARG_U8, &format!("{base}{go}{halt}"))))
}

/// The catalog another owner defines, which `partly_owned` names.
fn other_owners() -> mdl::ir::Catalog {
    catalog_of(json!({
        "params": {"eps.x": {"type": "u64"}, "eps.volts": {"type": "u64"}},
        "commands": {"cge.go": {"arguments": [
            {"name": "gain", "type": "u64"}, {"name": "level", "type": "u64"}
        ]}}
    }))
}

fn names_of(map: &Value) -> Vec<String> {
    map.as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}

/// An import that defines its catalog maps the items with an alias in a
/// refer namespace onto another input's, exactly as a referring import
/// maps them, and defines the rest as it would without one.
#[test]
fn refer_namespaces_map_some_items_onto_another_catalog() {
    let owners = other_owners();
    let mixed = Options::new().with_refer_namespaces(["OWNER"]);
    let (bundle, warnings) = named_with(&partly_owned(""), &mixed, Some(&owners)).unwrap();
    assert_eq!(warnings, Vec::new());
    // The catalog holds what the import defines and no more.
    assert_eq!(names_of(&bundle["catalog"]["params"]), ["sat.why", "sat.z"]);
    assert_eq!(names_of(&bundle["catalog"]["commands"]), ["sat.halt"]);
    let set = &bundle["sets"][0];
    let mapped: Vec<&Value> = set["packets"][0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["canonical"])
        .collect();
    assert_eq!(mapped, ["eps.x", "sat.why", "sat.z"]);
    let packet = |bundle: &Value, name: &str| {
        bundle["sets"][0]["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|packet| packet["name"] == name)
            .cloned()
            .unwrap()
    };
    let arguments = |packet: &Value| -> Vec<Value> {
        packet["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|entry| entry.get("argument").cloned())
            .collect()
    };
    // The inherited argument is named as each command is: by the refer
    // namespace for the command that's another owner's, and as the
    // import names its own for the one it defines.
    let go = packet(&bundle, "Go");
    assert_eq!(go["canonical"], "cge.go");
    assert_eq!(arguments(&go), ["gain", "level"]);
    let halt = packet(&bundle, "Halt");
    assert_eq!(halt["canonical"], "sat.halt");
    assert_eq!(arguments(&halt), ["vendor_gain"]);
    assert_eq!(
        bundle["catalog"]["commands"]["sat.halt"]["arguments"],
        json!([{ "name": "vendor_gain", "type": "u64", "range": { "max": 255 } }])
    );

    // What refers is what a referring import reading OWNER gives.
    let refer = Options::new()
        .with_catalog(CatalogRole::Refer)
        .with_alias_namespaces(["OWNER"]);
    let (referring, _) = named_with(&partly_owned(""), &refer, Some(&owners)).unwrap();
    assert_eq!(packet(&referring, "Go"), go);
    assert_eq!(
        referring["sets"][0]["packets"][0]["entries"][0],
        set["packets"][0]["entries"][0]
    );
    // What's defined is what the import gives without refer namespaces,
    // where OWNER is one more namespace it doesn't read.
    let (defining, warnings) = named_with(&partly_owned(""), &Options::new(), None).unwrap();
    assert_eq!(packet(&defining, "Halt"), halt);
    assert_eq!(
        defining["catalog"]["params"]["sat.why"],
        bundle["catalog"]["params"]["sat.why"]
    );
    assert_eq!(
        defining["catalog"]["commands"]["sat.halt"],
        bundle["catalog"]["commands"]["sat.halt"]
    );
    assert_eq!(packet(&defining, "Go")["canonical"], "sat.go");
    assert!(
        warnings.iter().any(|(code, message)| code == "xtce.ignored"
            && message
                == "aliases in OWNER aren't imported: the import reads only the MDL \
                           namespace"),
        "{warnings:#?}"
    );

    // A command the import defines takes no limits from another owner's
    // of the same name: it's the import's own, restated.
    let mut restated = other_owners();
    restated.commands.insert(
        "sat.halt".to_string(),
        serde_json::from_value(json!({ "arguments": [
            { "name": "vendor_gain", "type": "u64", "default": 1 }
        ] }))
        .unwrap(),
    );
    let (bundle, _) = named_with(&partly_owned(""), &mixed, Some(&restated)).unwrap();
    assert_eq!(packet(&bundle, "Halt"), halt);

    // An item with an alias in each refers, and its other alias isn't
    // read; an alias in a namespace the import reads neither way is left
    // out, naming both it does.
    let both = format!("{}{}", alias_in("MDL", "sat.ex"), alias_in("OPS", "X1"));
    let (bundle, warnings) = named_with(&partly_owned(&both), &mixed, Some(&owners)).unwrap();
    assert_eq!(
        bundle["sets"][0]["packets"][0]["entries"][0]["canonical"],
        "eps.x"
    );
    assert_eq!(names_of(&bundle["catalog"]["params"]), ["sat.why", "sat.z"]);
    assert_eq!(
        warnings,
        [(
            "xtce.ignored".to_string(),
            "aliases in OPS aren't imported: the import reads only the OWNER and MDL namespaces"
                .to_string()
        )]
    );
}

/// An alias in a refer namespace names another owner's item: one the
/// catalog the import is given lacks is an error at the alias, with the
/// closest name it has, whether or not the import itself defines it.
#[test]
fn a_refer_namespaces_alias_names_another_owners_item() {
    let owners = other_owners();
    let mixed = Options::new().with_refer_namespaces(["OWNER"]);
    let refused =
        |text: &str, options: &Options| named_with(text, options, Some(&owners)).unwrap_err();
    let wrong = |from: &str, to: &str| partly_owned("").replace(from, to);
    let unknown = |kind: &str, name: &str, hint: &str| {
        vec![(
            "xtce.catalog".to_string(),
            format!(
                "the alias names {kind} {name}, which the catalog the import is given doesn't \
                 have: an alias in a refer namespace names a {kind} of an input read before this \
                 one{hint}"
            ),
        )]
    };
    assert_eq!(
        refused(&wrong(r#"alias="eps.x""#, r#"alias="eps.y""#), &mixed),
        unknown("param", "eps.y", "; did you mean eps.x?")
    );
    assert_eq!(
        refused(&wrong(r#"alias="cge.go""#, r#"alias="cge.stop""#), &mixed),
        unknown("command", "cge.stop", "")
    );
    // `sat.why` is the import's own, from Y.
    assert_eq!(
        refused(&wrong(r#"alias="eps.x""#, r#"alias="sat.why""#), &mixed),
        unknown("param", "sat.why", "")
    );
    // A param isn't a command, nor the other way.
    assert_eq!(
        refused(&wrong(r#"alias="eps.x""#, r#"alias="cge.go""#), &mixed),
        unknown("param", "cge.go", "")
    );

    // Each is reported, where it's written.
    let both = wrong(r#"alias="eps.x""#, r#"alias="eps.y""#)
        .replace(r#"alias="cge.go""#, r#"alias="cge.stop""#);
    let mut found = refused(&both, &mixed);
    found.sort();
    let mut wanted = unknown("command", "cge.stop", "");
    wanted.extend(unknown("param", "eps.y", "; did you mean eps.x?"));
    assert_eq!(found, wanted);

    // Two aliases in one refer namespace, as in an alias namespace.
    let twice = partly_owned(&alias_in("OWNER", "eps.volts"));
    assert_eq!(
        refused(&twice, &mixed),
        [(
            "xtce.invalid".to_string(),
            "a parameter has one alias in the OWNER namespace".to_string()
        )]
    );
    // The options' aliases define what they name, so one for an item the
    // document says is another owner's contradicts it.
    let named = mixed
        .clone()
        .with_aliases(Aliases::new().with_parameter("/Sat/X", "sat.ex"));
    assert_eq!(
        refused(&partly_owned(""), &named),
        [(
            "xtce.invalid".to_string(),
            "the import's aliases name parameter /Sat/X sat.ex, and its alias here, in a refer \
             namespace, names eps.x in another input's catalog: it's named one way, so leave it \
             out of the aliases"
                .to_string()
        )]
    );
}

/// Refer namespaces are for an import that defines its catalog and is
/// given another: each is named once, as it's written, and none is also a
/// namespace the import's own names are read from.
#[test]
fn refer_namespaces_are_checked_as_options() {
    let owners = other_owners();
    let options_error = |options: &Options, owners: Option<&mdl::ir::Catalog>| {
        let found = named_with(&partly_owned(""), options, owners).unwrap_err();
        assert!(
            found.iter().all(|(code, _)| code == "xtce.options"),
            "{found:#?}"
        );
        found
            .into_iter()
            .map(|(_, message)| message)
            .collect::<Vec<_>>()
    };
    let mixed = |namespaces: &[&str]| Options::new().with_refer_namespaces(namespaces.to_vec());
    assert_eq!(
        options_error(&mixed(&["OWNER"]), None),
        [
            "the import's refer namespaces name items of another input's catalog, but it isn't \
          given it"
        ]
    );
    assert_eq!(
        options_error(
            &mixed(&["OWNER"]).with_catalog(CatalogRole::Refer),
            Some(&owners)
        ),
        [
            "the import refers to another input's catalog throughout, so it takes no refer \
          namespaces: name them among its alias namespaces"
        ]
    );
    assert_eq!(
        options_error(
            &mixed(&["OWNER", " OPS", "", "OWNER", "MDL"]),
            Some(&owners)
        ),
        [
            "a refer namespace is empty",
            "refer namespace \" OPS\" has whitespace at an end, and namespaces compare exactly",
            "the refer namespaces name OWNER twice",
            "MDL is an alias namespace and a refer namespace: an alias there names an item the \
             import defines, or another input's, not both",
        ]
    );
    // None is the default, and reads as it always did.
    let (plain, _) = named_with(&partly_owned(""), &Options::new(), None).unwrap();
    let (none, _) = named_with(&partly_owned(""), &mixed(&[]), None).unwrap();
    assert_eq!(plain, none);
}

/// An aggregate parameter that's another owner's maps each member onto
/// the param its name and the member's make, which the catalog must have.
#[test]
fn a_refer_namespaces_alias_names_each_members_param() {
    let text = doc(&telemetry(
        &format!(
            r#"{U8}<AggregateParameterType name="Pair"><MemberList><Member name="x" typeRef="U8"/><Member name="y" typeRef="U8"/></MemberList></AggregateParameterType>"#
        ),
        &format!(
            r#"<Parameter name="Rate" parameterTypeRef="Pair"><AliasSet>{}</AliasSet></Parameter>"#,
            alias_in("OWNER", "adcs.rate")
        ),
        &container("P", &entry("Rate")),
    ));
    let mixed = Options::new().with_refer_namespaces(["OWNER"]);
    let owners = |names: &[&str]| {
        let params: serde_json::Map<String, Value> = names
            .iter()
            .map(|name| (name.to_string(), json!({ "type": "u64" })))
            .collect();
        catalog_of(json!({ "params": params }))
    };
    let (bundle, warnings) = named_with(
        &text,
        &mixed,
        Some(&owners(&["adcs.rate.x", "adcs.rate.y"])),
    )
    .unwrap();
    assert_eq!(warnings, Vec::new());
    assert_eq!(names_of(&bundle["catalog"]["params"]), Vec::<String>::new());
    let mapped: Vec<&Value> = bundle["sets"][0]["packets"][0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["canonical"])
        .collect();
    assert_eq!(mapped, ["adcs.rate.x", "adcs.rate.y"]);
    assert_eq!(
        named_with(&text, &mixed, Some(&owners(&["adcs.rate.x", "adcs.rate"]))).unwrap_err(),
        [(
            "xtce.catalog".to_string(),
            "the alias names param adcs.rate.y, which the catalog the import is given doesn't \
             have: an alias in a refer namespace names a param of an input read before this one; \
             did you mean adcs.rate.x?"
                .to_string()
        )]
    );
}

/// A parameter that only holds a check maps onto no param, so its alias
/// in a refer namespace names nothing that has to be in the catalog, as
/// in a referring import.
#[test]
fn a_refer_namespaces_alias_on_a_check_names_nothing() {
    let aliased = |name: &str, alias: &str| {
        (
            param(name, if name == "Apid" { "U16" } else { "C32" }),
            format!(
                r#"<Parameter name="{name}" parameterTypeRef="{}"><AliasSet>{}</AliasSet></Parameter>"#,
                if name == "Apid" { "U16" } else { "C32" },
                alias_in("OWNER", alias)
            ),
        )
    };
    let mut text = crc_packet(
        "mostSignificantByteFirst",
        "",
        &crc32(r#" parameterRef="Crc""#),
    );
    for (plain, with_alias) in [aliased("Apid", "sat.apid"), aliased("Crc", "sat.crc")] {
        assert!(text.contains(&plain), "{text}");
        text = text.replace(&plain, &with_alias);
    }
    let owners = catalog_of(json!({ "params": { "sat.apid": { "type": "u64" } } }));
    let mixed = Options::new().with_refer_namespaces(["OWNER"]);
    let (bundle, _) = named_with(&text, &mixed, Some(&owners)).unwrap();
    let entries = bundle["sets"][0]["packets"][0]["entries"]
        .as_array()
        .unwrap();
    assert_eq!(entries[0]["canonical"], "sat.apid");
    assert_eq!(entries[2]["kind"], "checksum", "{bundle}");
    let refer = Options::new()
        .with_catalog(CatalogRole::Refer)
        .with_alias_namespaces(["OWNER"]);
    let (referring, _) = named_with(&text, &refer, Some(&owners)).unwrap();
    let theirs = referring["sets"][0]["packets"][0]["entries"]
        .as_array()
        .unwrap();
    assert_eq!((&theirs[0], &theirs[2]), (&entries[0], &entries[2]));

    // Where another packet holds the check's parameter as a field, a
    // field maps its name, which then has to be there.
    assert!(text.contains("</ContainerSet>"), "{text}");
    let held = text.replace(
        "</ContainerSet>",
        &format!("{}</ContainerSet>", container("Q", &entry("Crc"))),
    );
    let found = named_with(&held, &mixed, Some(&owners)).unwrap_err();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0, "xtce.catalog");
    assert!(
        found[0].1.starts_with("the alias names param sat.crc, "),
        "{found:#?}"
    );
    let both = catalog_of(json!({ "params": {
        "sat.apid": { "type": "u64" }, "sat.crc": { "type": "u64" }
    } }));
    let (bundle, _) = named_with(&held, &mixed, Some(&both)).unwrap();
    assert_eq!(
        bundle["sets"][0]["packets"][1]["entries"][0]["canonical"],
        "sat.crc"
    );

    // A field that maps it has to find it there: the same alias on Count.
    let (plain, with_alias) = (
        param("Count", "L32"),
        format!(
            r#"<Parameter name="Count" parameterTypeRef="L32"><AliasSet>{}</AliasSet></Parameter>"#,
            alias_in("OWNER", "sat.count")
        ),
    );
    assert!(text.contains(&plain), "{text}");
    let found = named_with(&text.replace(&plain, &with_alias), &mixed, Some(&owners)).unwrap_err();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0, "xtce.catalog");
    assert!(
        found[0].1.starts_with("the alias names param sat.count, "),
        "{found:#?}"
    );
}
