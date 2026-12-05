//! A command packet's significance and verifiers (IR 2.5): text people
//! can read, conditions on params the catalog has and packets the set
//! has, values of those params' types, and windows that open before they
//! close.

use std::collections::BTreeMap;

use super::catalog::integer_type;
use super::rules::{
    check_finite, check_integer_spelling, check_not_empty, check_scalar, did_you_mean,
    integer_value,
};
use crate::canonical::format_double;
use crate::diagnostics::{Code, Place, Report};
use crate::ir::{
    Catalog, CheckWindow, CommandPacket, CompareOp, Literal, Param, ParamType, Scalar, Set,
    VerifierCondition, hides_text,
};
use crate::time::Timestamp;

/// A command packet's significance: a reason, when given, is text.
pub(super) fn check_significance(packet: &CommandPacket, place: &Place, report: &mut Report) {
    if let Some(reason) = packet
        .significance
        .as_ref()
        .and_then(|significance| significance.reason.as_ref())
    {
        let place = place.key("significance").key("reason");
        check_not_empty(reason, "a significance's reason", &place, report);
    }
}

/// A command packet's verifiers: names that are one line of text and
/// differ, descriptions, conditions and windows.
pub(super) fn check_verifiers(
    packet: &CommandPacket,
    set: &Set,
    catalog: &Catalog,
    place: &Place,
    report: &mut Report,
) {
    let mut names: BTreeMap<&str, Place> = BTreeMap::new();
    for (index, verifier) in packet.verifiers.iter().enumerate() {
        let verifier_place = place.at("verifiers", index);
        if let Some(name) = &verifier.name {
            let name_place = verifier_place.key("name");
            check_label(name, &name_place, report);
            match names.get(name.as_str()) {
                Some(first) => report.duplicate(
                    Code::DuplicateName,
                    &name_place,
                    first,
                    format!(
                        "command packet {} has two verifiers named {name:?}",
                        packet.name
                    ),
                ),
                None => {
                    names.insert(name, name_place);
                }
            }
        }
        if let Some(description) = &verifier.description {
            check_not_empty(
                description,
                "a verifier's description",
                &verifier_place.key("description"),
                report,
            );
        }
        check_condition(
            &verifier.when,
            set,
            catalog,
            &verifier_place.key("when"),
            report,
        );
        check_window(&verifier.window, &verifier_place.key("window"), report);
    }
}

/// A verifier's name: one line of text for people, every character
/// showing as itself, with no whitespace at its ends, so it has one
/// spelling.
fn check_label(name: &str, place: &Place, report: &mut Report) {
    check_not_empty(name, "a verifier's name", place, report);
    if name.chars().any(hides_text) {
        report.error(
            Code::InvalidName,
            place,
            "a verifier's name holds a character that doesn't show as itself, such as a tab, a \
             line break, a zero-width space or a direction mark; it's one line of text for \
             people to read",
        );
    } else if name.trim() != name {
        report.error(
            Code::InvalidName,
            place,
            "a verifier's name starts or ends with whitespace; write it without",
        );
    }
}

fn check_condition(
    condition: &VerifierCondition,
    set: &Set,
    catalog: &Catalog,
    place: &Place,
    report: &mut Report,
) {
    match condition {
        VerifierCondition::Compare { param, op, value } => {
            if let Some(found) = known_param(param, catalog, place, report) {
                check_compare(param, found, *op, value, place, report);
            }
        }
        VerifierCondition::All { conditions } | VerifierCondition::Any { conditions } => {
            if conditions.is_empty() {
                report.error(
                    Code::Empty,
                    &place.key("conditions"),
                    "conditions lists at least one condition",
                );
            }
            for (index, inner) in conditions.iter().enumerate() {
                check_condition(inner, set, catalog, &place.at("conditions", index), report);
            }
        }
        VerifierCondition::Packet { packet } => {
            if !set.packets.iter().any(|known| &known.name == packet) {
                let close = did_you_mean(packet, set.packets.iter().map(|known| &known.name));
                report.error(
                    Code::UnknownPacket,
                    &place.key("packet"),
                    format!("the set has no telemetry packet {packet}{close}"),
                );
            }
        }
        VerifierCondition::Change { param, by } => {
            if let Some(found) = known_param(param, catalog, place, report)
                && !numeric(found.ty)
            {
                report.error(
                    Code::VerifierCondition,
                    &place.key("param"),
                    format!(
                        "param {param} is {}, and only a number changes by an amount",
                        type_name(found.ty)
                    ),
                );
            }
            let by_place = place.key("by");
            check_finite(*by, "by", &by_place, report);
            if *by == 0.0 {
                report.error(
                    Code::VerifierCondition,
                    &by_place,
                    "a change by 0 is no change; by is how far the value moves, and which way",
                );
            }
        }
    }
}

/// The catalog's param `name`, or `None` once that it has none is said.
fn known_param<'c>(
    name: &str,
    catalog: &'c Catalog,
    place: &Place,
    report: &mut Report,
) -> Option<&'c Param> {
    let found = catalog.params.get(name);
    if found.is_none() {
        let close = report.suggestion("param", name, || did_you_mean(name, catalog.params.keys()));
        report.error(
            Code::UnknownCanonical,
            &place.key("param"),
            format!("the catalog has no param {name}{close}"),
        );
    }
    found
}

/// A comparison of param `name`'s values with `value`: an operator the
/// param's values take, and a value of its type.
fn check_compare(
    name: &str,
    param: &Param,
    op: CompareOp,
    value: &Literal,
    place: &Place,
    report: &mut Report,
) {
    let op_place = place.key("op");
    match op {
        CompareOp::MaskAny | CompareOp::MaskAll => {
            report.error(
                Code::VerifierCondition,
                &op_place,
                "a verifier compares a param's value, not its bits: eq, ne, lt, le, gt or ge",
            );
        }
        CompareOp::Lt | CompareOp::Le | CompareOp::Gt | CompareOp::Ge if !ordered(param.ty) => {
            report.error(
                Code::VerifierCondition,
                &op_place,
                format!(
                    "param {name} is {}, which has no order; compare it with eq or ne",
                    type_name(param.ty)
                ),
            );
        }
        _ => {}
    }
    let value_place = place.key("value");
    let wrong = |report: &mut Report| {
        report.error(
            Code::VerifierCondition,
            &value_place,
            format!(
                "param {name} is {}, so the value it's compared with is too",
                type_name(param.ty)
            ),
        );
    };
    match (param.ty, value) {
        (ParamType::Bool, Literal::Bool(_)) | (ParamType::Str, Literal::Str(_)) => {}
        (ParamType::F64, Literal::Int(_)) => {}
        (ParamType::F64, Literal::Float(x)) => check_finite(*x, "value", &value_place, report),
        // A whole number past i64 reads as a double (`ir::Literal`).
        (ParamType::I64 | ParamType::U64, Literal::Float(x)) if x.fract() == 0.0 => {
            report.error(
                Code::UnsafeInteger,
                &value_place,
                format!(
                    "value {} is outside ±(2^53 - 1), so some JSON readers would change it; \
                     write it as a decimal string",
                    format_double(*x)
                ),
            );
        }
        (ParamType::I64 | ParamType::U64, Literal::Int(_) | Literal::Str(_)) => {
            let scalar = match value {
                Literal::Int(n) => Scalar::Int(*n),
                Literal::Str(text) => Scalar::Str(text.clone()),
                _ => return,
            };
            check_scalar(&scalar, "value", &value_place, report);
            check_integer_spelling(&scalar, "value", &value_place, report);
            let fits = integer_type(param.ty).is_some_and(|(low, high, _)| {
                integer_value(&scalar).is_some_and(|n| (low..=high).contains(&n))
            });
            if !fits {
                wrong(report);
            }
        }
        (ParamType::Bytes, Literal::Str(hex)) => {
            let lowercase_hex = hex.len() % 2 == 0
                && hex
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !lowercase_hex {
                report.error(
                    Code::VerifierCondition,
                    &value_place,
                    format!(
                        "a bytes value is lowercase hexadecimal, two digits a byte, not {hex:?}"
                    ),
                );
            }
        }
        (ParamType::Time, Literal::Str(text)) => {
            if let Err(error) = text.parse::<Timestamp>() {
                report.error(Code::VerifierCondition, &value_place, error.to_string());
            }
        }
        // An enum without states is reported on the param.
        (ParamType::Enum, Literal::Str(state)) => {
            if !param.states.is_empty() && !param.states.contains(state) {
                report.error(
                    Code::UnknownState,
                    &value_place,
                    format!("{state:?} isn't one of param {name}'s states"),
                );
            }
        }
        (ParamType::Vec3 | ParamType::Quat, _) => {
            report.error(
                Code::VerifierCondition,
                &place.key("param"),
                format!(
                    "param {name} is {}, and a verifier compares one value",
                    type_name(param.ty)
                ),
            );
        }
        _ => wrong(report),
    }
}

/// A check window opens at or after 0 and closes at or after it opens.
fn check_window(window: &CheckWindow, place: &Place, report: &mut Report) {
    let start = place.key("start_ms");
    let stop = place.key("stop_ms");
    check_finite(window.start_ms, "start_ms", &start, report);
    check_finite(window.stop_ms, "stop_ms", &stop, report);
    if !window.start_ms.is_finite() || !window.stop_ms.is_finite() {
        return;
    }
    if window.start_ms < 0.0 {
        report.error(
            Code::CheckWindow,
            &start,
            format!(
                "a check window opens at or after the instant it counts from, not {} ms before",
                format_double(-window.start_ms)
            ),
        );
    } else if window.stop_ms < window.start_ms {
        report.error(
            Code::CheckWindow,
            &stop,
            format!(
                "a check window closes at or after it opens: it opens at {} ms and closes at {} ms",
                format_double(window.start_ms),
                format_double(window.stop_ms)
            ),
        );
    }
}

fn numeric(ty: ParamType) -> bool {
    matches!(ty, ParamType::F64 | ParamType::I64 | ParamType::U64)
}

/// Whether a param's values have an order: numbers, and instants, which
/// are in time order.
fn ordered(ty: ParamType) -> bool {
    numeric(ty) || ty == ParamType::Time
}

/// A param type as messages name it.
fn type_name(ty: ParamType) -> &'static str {
    match ty {
        ParamType::F64 => "an f64",
        ParamType::I64 => "an i64",
        ParamType::U64 => "a u64",
        ParamType::Bool => "a bool",
        ParamType::Str => "a str",
        ParamType::Bytes => "bytes",
        ParamType::Enum => "an enum",
        ParamType::Vec3 => "a vec3",
        ParamType::Quat => "a quat",
        ParamType::Time => "a time",
    }
}
