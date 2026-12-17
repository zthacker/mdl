//! A meta-command's significance and verifiers (§6.4), as its command
//! packet's (`encoding.md` §10).
//!
//! A meta-command's `DefaultSignificance` is its packet's significance,
//! the last one its chain of base meta-commands gives. Its `VerifierSet`
//! gives verifiers, root first: a later meta-command's verifier of a
//! stage XTCE allows once (all but execution and complete) takes the
//! place of the one it inherits, as XTCE says, even where it's left out. A verifier compares the values decoding
//! gives a param, in the catalog param's type and unit, so one that reads
//! anything else (a raw value, two parameters, an algorithm, a value in
//! another unit than the catalog's) is left out, and the import says why:
//! leaving one out changes no decoded or encoded value.

use std::collections::BTreeSet;

use mdl::ir::{ParamType, is_vendor_text};
use mdl::source::Span;
use mdl::validate::MAX_NESTING;
use serde_json::Value;

use super::commands::Command;
use super::{CatalogRole, Import, Packet, ParamKind, id};
use crate::Code;
use crate::calibration::{DurationError, duration};
use crate::out::{List, Object, integer_json};
use crate::space::Kind;
use crate::time::date_time;
use crate::types::{Raw, description};
use crate::xml::{self, El, Expect};

/// The verifier elements of a `VerifierSet`, in the schema's order, and
/// the stage each shows.
const STAGES: [(&str, &str); 8] = [
    ("TransferredToRangeVerifier", "transferred_to_range"),
    ("SentFromRangeVerifier", "sent_from_range"),
    ("ReceivedVerifier", "received"),
    ("AcceptedVerifier", "accepted"),
    ("QueuedVerifier", "queued"),
    ("ExecutionVerifier", "execution"),
    ("CompleteVerifier", "complete"),
    ("FailedVerifier", "failed"),
];

/// What shows a verifier's stage is reached, one of them.
const CONDITIONS: [&str; 6] = [
    "ComparisonList",
    "ContainerRef",
    "ParameterValueChange",
    "CustomAlgorithm",
    "BooleanExpression",
    "Comparison",
];

/// A verifier as its command packet writes it: its stage, its name, kept
/// apart so a name two verifiers share can be left out of the later, and
/// the rest.
pub(super) struct ImportedVerifier {
    pub(super) stage: &'static str,
    pub(super) name: Option<(String, Span)>,
    pub(super) body: Object,
}

/// Why a verifier, or something in it, isn't imported: a reason the
/// warning gives, or an error already reported.
enum Left {
    Out(String),
    Error,
}

type Read<T> = Result<T, Left>;

/// A catalog param, as a verifier's values are read for it.
struct CatalogParam {
    name: String,
    ty: &'static str,
    states: Vec<String>,
    unit: Option<String>,
}

impl<'d> Import<'d, '_> {
    /// Each command's significance and verifiers, read once every packet
    /// has its name, which a verifier's ContainerRef gives.
    pub(super) fn command_checks(&mut self, commands: &mut [Command<'d>], packets: &[Packet<'d>]) {
        for command in commands.iter_mut() {
            let Some(chain) = self.command_chain(command.space, command.el) else {
                continue;
            };
            let shown = format!(
                "meta-command {}",
                command.el.item_name().unwrap_or_default()
            );
            let mut verifiers: Vec<ImportedVerifier> = Vec::new();
            for (space, meta) in &chain {
                if let Some(el) = meta.child("DefaultSignificance")
                    && let Some(significance) = self.significance(el)
                {
                    command.significance = Some(significance);
                }
                let Some(set) = meta.child("VerifierSet") else {
                    continue;
                };
                for (stage, span, verifier) in self.verifier_set(*space, set, packets, &shown) {
                    if !matches!(stage, "execution" | "complete") {
                        let inherited = verifiers.iter().any(|held| held.stage == stage);
                        verifiers.retain(|held| held.stage != stage);
                        // XTCE replaces the inherited one whatever MDL makes
                        // of this one, so the stage has none.
                        if inherited && verifier.is_none() {
                            self.report.warning(
                                Code::Ignored,
                                span,
                                format!(
                                    "{shown}'s {stage} verifier takes the place of the one it \
                                     inherits, which is left out too, so its command packet has \
                                     no {stage} verifier"
                                ),
                            );
                        }
                    }
                    verifiers.extend(verifier);
                }
            }
            // Names tell a packet's verifiers apart, so a repeated one is
            // left out of the later.
            let mut names = BTreeSet::new();
            for verifier in &mut verifiers {
                if let Some((name, span)) = &verifier.name
                    && !names.insert(name.clone())
                {
                    self.report.warning(
                        Code::Ignored,
                        *span,
                        format!(
                            "{shown} has two {} verifiers named {name}; the later's name \
                             isn't imported, as a command packet's verifiers have names of \
                             their own",
                            verifier.stage
                        ),
                    );
                    verifier.name = None;
                }
            }
            command.verifiers = verifiers;
        }
    }

    /// A `DefaultSignificance` as the IR writes a significance; `None`
    /// after an error.
    fn significance(&mut self, el: El<'d>) -> Option<Object> {
        el.check(
            &Expect {
                attrs: &["consequenceLevel", "reasonForWarning"],
                children: &[],
                ignored: &["spaceSystemAtRisk"],
                text: false,
            },
            self.report,
        );
        let mut object = Object::at(el.span());
        match el.attr("consequenceLevel") {
            // XTCE 1.2 and 1.3's default, `normal`.
            None => object.put("level", "none", Some(el.span())),
            Some(attr) => {
                let Some(level) = level(attr.value.trim()) else {
                    self.report.error(
                        Code::Invalid,
                        attr.span,
                        format!(
                            "{:?} isn't a consequence level: XTCE 1.2 and 1.3 have normal, \
                             vital, critical, forbidden, user1 and user2, and 1.1 none, watch, \
                             warning, distress, critical and severe",
                            attr.value
                        ),
                    );
                    return None;
                };
                object.put("level", level, Some(attr.span));
            }
        }
        if let Some(reason) = el.attr("reasonForWarning")
            && !reason.value.trim().is_empty()
        {
            object.put("reason", reason.value, Some(reason.span));
        }
        Some(object)
    }

    /// A `VerifierSet`'s verifiers, in its order: each one's stage and
    /// element, and the verifier, `None` for one left out.
    fn verifier_set(
        &mut self,
        space: usize,
        set: El<'d>,
        packets: &[Packet<'d>],
        shown: &str,
    ) -> Vec<(&'static str, Span, Option<ImportedVerifier>)> {
        let names = STAGES.map(|(name, _)| name);
        set.check(
            &Expect {
                attrs: &[],
                children: &names,
                ignored: &[],
                text: false,
            },
            self.report,
        );
        let mut verifiers = Vec::new();
        for el in set.children() {
            let Some((_, stage)) = STAGES.iter().find(|(name, _)| *name == el.name()) else {
                continue;
            };
            let verifier = self.verifier(space, el, stage, packets, shown);
            verifiers.push((*stage, el.span(), verifier));
        }
        verifiers
    }

    fn verifier(
        &mut self,
        space: usize,
        el: El<'d>,
        stage: &'static str,
        packets: &[Packet<'d>],
        shown: &str,
    ) -> Option<ImportedVerifier> {
        let mut children = CONDITIONS.to_vec();
        children.extend([
            "CheckWindow",
            "CheckWindowAlgorithms",
            "ArgumentRestrictionList",
            "LongDescription",
        ]);
        let ignored: &[&str] = if stage == "complete" {
            &["AliasSet", "AncillaryDataSet", "ReturnParmRef"]
        } else {
            &["AliasSet", "AncillaryDataSet"]
        };
        el.check(
            &Expect {
                attrs: &["name", "shortDescription"],
                children: &children,
                ignored,
                text: false,
            },
            self.report,
        );
        let what = match el.attr("name") {
            Some(name) => format!("{} {:?}", el.name(), name.value),
            None => el.name().to_string(),
        };
        let left_out = |report: &mut crate::report::Report, why: String| {
            report.warning(
                Code::Ignored,
                el.span(),
                format!("{what} of {shown} isn't imported: {why}"),
            );
        };
        if el.child("ArgumentRestrictionList").is_some() {
            left_out(
                self.report,
                "it applies only to some argument values, and a command packet's verifiers \
                 apply to every command it sends"
                    .to_string(),
            );
            return None;
        }
        if el.child("CheckWindowAlgorithms").is_some() {
            left_out(
                self.report,
                "an algorithm works out its window, and MDL's windows are times".to_string(),
            );
            return None;
        }
        let Some(condition) = el
            .children()
            .find(|child| CONDITIONS.contains(&child.name()))
        else {
            self.report.error(
                Code::Invalid,
                el.span(),
                "a verifier has a condition: a Comparison, ComparisonList, BooleanExpression, \
                 ContainerRef, ParameterValueChange or CustomAlgorithm",
            );
            return None;
        };
        let Some(window) = el.child("CheckWindow") else {
            self.report.error(
                Code::Invalid,
                el.span(),
                "a verifier has a CheckWindow or CheckWindowAlgorithms",
            );
            return None;
        };
        let read = match self.verifier_condition(space, condition, packets, 0) {
            Ok(when) => self.window(window).map(|window| (when, window)),
            Err(left) => Err(left),
        };
        let (when, window) = match read {
            Ok(read) => read,
            Err(Left::Out(why)) => {
                left_out(self.report, why);
                return None;
            }
            Err(Left::Error) => return None,
        };
        let mut body = Object::at(el.span());
        body.put("stage", stage, None);
        if let Some((text, span)) = description(el) {
            body.put("description", text.as_str(), Some(span));
        }
        body.put_object("when", when);
        body.put_object("window", window);
        let name = match el.attr("name") {
            Some(name) if is_vendor_text(name.value) => Some((name.value.to_string(), name.span)),
            Some(name) => {
                self.report.warning(
                    Code::Ignored,
                    name.span,
                    format!(
                        "{what}'s name isn't imported: a verifier's name is one line of text \
                         with no whitespace at its ends, and {:?} isn't",
                        name.value
                    ),
                );
                None
            }
            None => None,
        };
        Some(ImportedVerifier { stage, name, body })
    }

    /// A verifier's condition as the IR writes one.
    fn verifier_condition(
        &mut self,
        space: usize,
        el: El<'d>,
        packets: &[Packet<'d>],
        depth: usize,
    ) -> Read<Object> {
        if depth > MAX_NESTING {
            self.report.error(
                Code::Unsupported,
                el.span(),
                format!("conditions nest deeper than {MAX_NESTING} levels"),
            );
            return Err(Left::Error);
        }
        match el.name() {
            "Comparison" => self.verifier_comparison(space, el, false),
            "Condition" => self.verifier_comparison(space, el, true),
            "ComparisonList" => {
                el.check(
                    &Expect {
                        attrs: &[],
                        children: &["Comparison"],
                        ignored: &[],
                        text: false,
                    },
                    self.report,
                );
                let comparisons: Vec<El<'d>> = el.all("Comparison").collect();
                if comparisons.is_empty() {
                    self.report.error(
                        Code::Invalid,
                        el.span(),
                        "a ComparisonList holds comparisons",
                    );
                    return Err(Left::Error);
                }
                let mut objects = Vec::new();
                for comparison in &comparisons {
                    objects.push(self.verifier_comparison(space, *comparison, false)?);
                }
                Ok(group("all", objects, el.span()))
            }
            "BooleanExpression" | "ANDedConditions" | "ORedConditions" => {
                let children: &[&str] = match el.name() {
                    "ANDedConditions" => &["Condition", "ORedConditions"],
                    "ORedConditions" => &["Condition", "ANDedConditions"],
                    _ => &["Condition", "ANDedConditions", "ORedConditions"],
                };
                el.check(
                    &Expect {
                        attrs: &[],
                        children,
                        ignored: &[],
                        text: false,
                    },
                    self.report,
                );
                let members: Vec<El<'d>> = el
                    .children()
                    .filter(|child| children.contains(&child.name()))
                    .collect();
                if members.is_empty() {
                    self.report.error(
                        Code::Invalid,
                        el.span(),
                        format!("{} holds conditions", el.name()),
                    );
                    return Err(Left::Error);
                }
                let mut objects = Vec::new();
                for member in &members {
                    objects.push(self.verifier_condition(space, *member, packets, depth + 1)?);
                }
                match el.name() {
                    "ANDedConditions" => Ok(group("all", objects, el.span())),
                    "ORedConditions" => Ok(group("any", objects, el.span())),
                    _ => match <[Object; 1]>::try_from(objects) {
                        Ok([one]) => Ok(one),
                        Err(_) => {
                            self.report.error(
                                Code::Invalid,
                                el.span(),
                                "a BooleanExpression holds one Condition, ANDedConditions or \
                                 ORedConditions",
                            );
                            Err(Left::Error)
                        }
                    },
                }
            }
            "ContainerRef" => self.verifier_packet(space, el, packets),
            "ParameterValueChange" => self.verifier_change(space, el),
            _ => Err(Left::Out(
                "it runs an algorithm, which MDL doesn't".to_string(),
            )),
        }
    }

    /// A `Comparison`, written as attributes, or a boolean expression's
    /// `Condition`, written as children, as a `compare` condition.
    fn verifier_comparison(&mut self, space: usize, el: El<'d>, children: bool) -> Read<Object> {
        let (reference, operator, value, calibrated) = if children {
            el.check(
                &Expect {
                    attrs: &[],
                    children: &["ParameterInstanceRef", "ComparisonOperator", "Value"],
                    ignored: &[],
                    text: false,
                },
                self.report,
            );
            let references: Vec<El<'d>> = el.all("ParameterInstanceRef").collect();
            let (Some(left), Some(op), Some(value)) = (
                references.first(),
                el.child("ComparisonOperator"),
                el.child("Value"),
            ) else {
                if references.len() == 2 {
                    return Err(Left::Out(
                        "it compares two parameters, and a verifier compares a param with a \
                         value"
                            .to_string(),
                    ));
                }
                self.report.error(
                    Code::Invalid,
                    el.span(),
                    "a Condition has a ParameterInstanceRef, a ComparisonOperator and a Value \
                     or a second ParameterInstanceRef",
                );
                return Err(Left::Error);
            };
            if references.len() > 1 {
                return Err(Left::Out(
                    "it compares two parameters, and a verifier compares a param with a value"
                        .to_string(),
                ));
            }
            left.check(
                &Expect {
                    attrs: &["parameterRef", "useCalibratedValue", "instance"],
                    children: &[],
                    ignored: &[],
                    text: false,
                },
                self.report,
            );
            let reference = left
                .required("parameterRef", self.report)
                .ok_or(Left::Error)?;
            self.current_instance(*left)?;
            let (op_text, op_span) = op.text();
            let (value_text, value_span) = value.text();
            (
                (reference.value, reference.span),
                Some((op_text.trim().to_string(), op_span)),
                (value_text.into_owned(), value_span),
                calibrated(*left, self.report)?,
            )
        } else {
            el.check(
                &Expect {
                    attrs: &[
                        "parameterRef",
                        "value",
                        "comparisonOperator",
                        "useCalibratedValue",
                        "instance",
                    ],
                    children: &[],
                    ignored: &[],
                    text: false,
                },
                self.report,
            );
            let reference = el
                .required("parameterRef", self.report)
                .ok_or(Left::Error)?;
            let value = el.required("value", self.report).ok_or(Left::Error)?;
            self.current_instance(el)?;
            (
                (reference.value, reference.span),
                el.attr("comparisonOperator")
                    .map(|attr| (attr.value.trim().to_string(), attr.span)),
                (value.value.to_string(), value.span),
                calibrated(el, self.report)?,
            )
        };
        let op = match &operator {
            None => "eq",
            Some((text, span)) => match text.as_str() {
                "==" => "eq",
                "!=" => "ne",
                "<" => "lt",
                "<=" => "le",
                ">" => "gt",
                ">=" => "ge",
                other => {
                    self.report.error(
                        Code::Invalid,
                        *span,
                        format!("{other:?} isn't a comparison operator"),
                    );
                    return Err(Left::Error);
                }
            },
        };
        let (key, param) = self.verified_param(space, reference)?;
        let label = reference.0;
        let scalar_raw = self.scalars.get(&key).map(|scalar| {
            let engineering_is_raw =
                matches!(scalar.raw, Raw::Integer) && scalar.conversion.is_none();
            (scalar.raw.clone(), engineering_is_raw)
        });
        // A 32-bit float decodes as that float, widened; nothing converts it.
        let binary32 = self.scalars.get(&key).is_some_and(|scalar| {
            scalar.ty.0 == "float"
                && scalar.size_bits.is_some_and(|(bits, _)| bits == 32)
                && scalar.conversion.is_none()
        });
        if !calibrated && !scalar_raw.as_ref().is_some_and(|(_, same)| *same) {
            return Err(Left::Out(format!(
                "it compares {label}'s raw value, and a verifier compares the value decoding \
                 gives its param"
            )));
        }
        let ordered = matches!(param.ty, "f64" | "i64" | "u64" | "time");
        if !ordered && !matches!(op, "eq" | "ne") {
            return Err(Left::Out(format!(
                "it orders {label}'s values, and catalog param {}, {}, has no order",
                param.name, param.ty
            )));
        }
        let (text, value_span) = &value;
        let raw = scalar_raw.map(|(raw, _)| raw);
        let value = match comparison_value(&param, raw.as_ref(), binary32, text) {
            Ok(value) => value,
            Err(why) => {
                return Err(Left::Out(format!("its value {text:?} for {label} {why}")));
            }
        };
        let mut object = Object::at(el.span());
        object.put("kind", "compare", None);
        object.put("param", param.name.as_str(), Some(reference.1));
        object.put("op", op, operator.as_ref().map(|(_, span)| *span));
        object.put("value", value, Some(*value_span));
        Ok(object)
    }

    /// A `ContainerRef` as a `packet` condition: the container is one of
    /// the set's packets.
    fn verifier_packet(
        &mut self,
        space: usize,
        el: El<'d>,
        packets: &[Packet<'d>],
    ) -> Read<Object> {
        el.check(
            &Expect {
                attrs: &["containerRef"],
                children: &[],
                ignored: &[],
                text: false,
            },
            self.report,
        );
        let reference = el
            .required("containerRef", self.report)
            .ok_or(Left::Error)?;
        let found = match self.tree.resolve(space, reference.value, Kind::Container) {
            Ok(found) => found,
            Err(unresolved) => {
                self.report
                    .error(unresolved.code, reference.span, unresolved.message);
                return Err(Left::Error);
            }
        };
        let Some(packet) = packets
            .iter()
            .find(|packet| id(&packet.el) == id(&found.el))
        else {
            return Err(Left::Out(format!(
                "container {} isn't one of the set's packets, which a ground sees arrive",
                reference.value
            )));
        };
        let mut object = Object::at(el.span());
        object.put("kind", "packet", None);
        object.put("packet", packet.name.as_str(), Some(reference.span));
        Ok(object)
    }

    /// A `ParameterValueChange` as a `change` condition.
    fn verifier_change(&mut self, space: usize, el: El<'d>) -> Read<Object> {
        el.check(
            &Expect {
                attrs: &[],
                children: &["ParameterRef", "Change"],
                ignored: &[],
                text: false,
            },
            self.report,
        );
        let (Some(reference), Some(change)) = (el.child("ParameterRef"), el.child("Change")) else {
            self.report.error(
                Code::Invalid,
                el.span(),
                "a ParameterValueChange has a ParameterRef and a Change",
            );
            return Err(Left::Error);
        };
        for (child, attr) in [(reference, "parameterRef"), (change, "value")] {
            child.check(
                &Expect {
                    attrs: &[attr],
                    children: &[],
                    ignored: &[],
                    text: false,
                },
                self.report,
            );
        }
        let reference = reference
            .required("parameterRef", self.report)
            .ok_or(Left::Error)?;
        let by = change.required("value", self.report).ok_or(Left::Error)?;
        let (_, param) = self.verified_param(space, (reference.value, reference.span))?;
        if !matches!(param.ty, "f64" | "i64" | "u64") {
            return Err(Left::Out(format!(
                "catalog param {} is {}, and only a number changes by an amount",
                param.name, param.ty
            )));
        }
        let amount = match xml::double(by, self.report) {
            Some(amount) => amount,
            None => return Err(Left::Error),
        };
        if !amount.is_finite() {
            return Err(Left::Out(format!(
                "its change {:?} isn't a finite number",
                by.value
            )));
        }
        if amount == 0.0 {
            return Err(Left::Out("a change of 0 is no change".to_string()));
        }
        let mut object = Object::at(el.span());
        object.put("kind", "change", None);
        object.put("param", param.name.as_str(), Some(reference.span));
        object.put("by", amount, Some(by.span));
        Ok(object)
    }

    /// The catalog param a verifier's parameter reference maps to, in a
    /// form its values can be read in: one a packet's field maps, scalar,
    /// and in a referring import, in the unit the document's values are
    /// in.
    fn verified_param(
        &mut self,
        space: usize,
        (reference, span): (&'d str, Span),
    ) -> Read<(super::ParamKey<'d>, CatalogParam)> {
        let found = match self.tree.resolve(space, reference, Kind::Parameter) {
            Ok(found) => found,
            Err(unresolved) => {
                self.report.error(unresolved.code, span, unresolved.message);
                return Err(Left::Error);
            }
        };
        let name = found.el.item_name().ok_or(Left::Error)?;
        let key = (found.space, name, found.members);
        let canonical = match self.names.get(&key) {
            Some(Some((canonical, _))) => canonical.clone(),
            Some(None) => {
                return Err(Left::Out(format!("{reference} maps to no catalog param")));
            }
            None => {
                return Err(Left::Out(format!(
                    "{reference} isn't a field of any packet, so no catalog param holds its \
                     values"
                )));
            }
        };
        let document_unit = self
            .scalars
            .get(&key)
            .and_then(|scalar| scalar.unit.as_ref())
            .map(|(unit, _)| unit.clone());
        // The param is the import's own, or another input's it maps onto.
        let role = if self.referring.contains(&key) {
            CatalogRole::Refer
        } else {
            CatalogRole::Define
        };
        let param = match role {
            CatalogRole::Define => match self.params.get(&canonical).map(|param| &param.kind) {
                Some(ParamKind::Scalar(scalar)) => CatalogParam {
                    name: canonical,
                    ty: scalar.param,
                    states: scalar
                        .states
                        .iter()
                        .map(|(state, _)| state.clone())
                        .collect(),
                    unit: scalar.unit.as_ref().map(|(unit, _)| unit.clone()),
                },
                _ => {
                    return Err(Left::Out(format!(
                        "catalog param {canonical} is a vector, and a verifier compares one \
                         value"
                    )));
                }
            },
            CatalogRole::Refer => {
                let Some(owned) = self
                    .context
                    .catalog
                    .and_then(|catalog| catalog.params.get(&canonical))
                else {
                    return Err(Left::Out(format!("the catalog has no param {canonical}")));
                };
                let Some(ty) = type_text(owned.ty) else {
                    return Err(Left::Out(format!(
                        "catalog param {canonical} is a vector, and a verifier compares one \
                         value"
                    )));
                };
                let param = CatalogParam {
                    name: canonical,
                    ty,
                    states: owned.states.clone(),
                    unit: owned.unit.clone(),
                };
                let numeric = matches!(param.ty, "f64" | "i64" | "u64");
                if numeric && param.unit != document_unit {
                    let shown = |unit: &Option<String>| {
                        unit.clone().unwrap_or_else(|| "no unit".to_string())
                    };
                    return Err(Left::Out(format!(
                        "its values are in {}, and catalog param {} is in {}",
                        shown(&document_unit),
                        param.name,
                        shown(&param.unit)
                    )));
                }
                param
            }
        };
        Ok((key, param))
    }

    /// Refuses a comparison of an earlier instance of a parameter, which
    /// a verifier can't name.
    fn current_instance(&mut self, el: El<'d>) -> Read<()> {
        match el.attr("instance") {
            None => Ok(()),
            Some(attr) => match xml::long(attr, self.report) {
                Some(0) => Ok(()),
                Some(_) => Err(Left::Out(
                    "it compares an earlier instance of a parameter, and a verifier compares \
                     the value decoding gives now"
                        .to_string(),
                )),
                None => Err(Left::Error),
            },
        }
    }

    /// A `CheckWindow` as the IR writes a window.
    fn window(&mut self, el: El<'d>) -> Read<Object> {
        el.check(
            &Expect {
                attrs: &[
                    "timeToStartChecking",
                    "timeToStopChecking",
                    "timeWindowIsRelativeTo",
                ],
                children: &[],
                ignored: &[],
                text: false,
            },
            self.report,
        );
        let stop = el
            .required("timeToStopChecking", self.report)
            .ok_or(Left::Error)?;
        let start_ms = match el.attr("timeToStartChecking") {
            Some(attr) => self.duration_ms(attr.value, attr.span)?,
            None => 0.0,
        };
        let stop_ms = self.duration_ms(stop.value, stop.span)?;
        if stop_ms < start_ms {
            return Err(Left::Out(format!(
                "its window closes at {stop_ms} ms, before it opens at {start_ms} ms"
            )));
        }
        let relative_to = match el.attr("timeWindowIsRelativeTo") {
            None => ("last_passed", None),
            Some(attr) => match attr.value.trim() {
                "commandRelease" => ("release", Some(attr.span)),
                "timeLastVerifierPassed" => ("last_passed", Some(attr.span)),
                other => {
                    self.report.error(
                        Code::Invalid,
                        attr.span,
                        format!(
                            "{other:?} isn't what a window is relative to: commandRelease or \
                             timeLastVerifierPassed"
                        ),
                    );
                    return Err(Left::Error);
                }
            },
        };
        let mut object = Object::at(el.span());
        object.put(
            "start_ms",
            start_ms,
            el.attr("timeToStartChecking").map(|a| a.span),
        );
        object.put("stop_ms", stop_ms, Some(stop.span));
        object.put("relative_to", relative_to.0, relative_to.1);
        Ok(object)
    }

    /// An `xs:duration` in milliseconds, worked out exactly from its
    /// decimal text before it's a double.
    fn duration_ms(&mut self, text: &str, span: Span) -> Read<f64> {
        let read = duration(text).map(|duration| (duration.negative, duration.ms()));
        match read {
            Ok((_, None)) => Err(Left::Out(format!(
                "its window is {text}, longer than MDL counts"
            ))),
            Ok((true, Some(ms))) if ms != 0.0 => Err(Left::Out(format!(
                "its window is {text}, before the instant it counts from"
            ))),
            Ok((_, Some(ms))) => Ok(ms),
            Err(DurationError::Invalid) => {
                self.report.error(
                    Code::Invalid,
                    span,
                    format!("{text:?} isn't an xs:duration, such as PT0.5S or PT1M30S"),
                );
                Err(Left::Error)
            }
            Err(DurationError::Varies) => Err(Left::Out(format!(
                "its window is {text}, in years or months, whose lengths vary"
            ))),
            Err(DurationError::TooLong) => Err(Left::Out(format!(
                "its window is {text}, longer than MDL counts"
            ))),
            Err(DurationError::TooFine) => Err(Left::Out(format!(
                "its window is {text}, finer than MDL counts"
            ))),
        }
    }
}

/// A `group` of conditions, as the IR writes `all` and `any`; one alone
/// stands for itself.
fn group(kind: &str, mut objects: Vec<Object>, span: Span) -> Object {
    if objects.len() == 1
        && let Some(one) = objects.pop()
    {
        return one;
    }
    let mut conditions = List::default();
    for object in objects {
        conditions.push_object(object);
    }
    let mut object = Object::at(span);
    object.put("kind", kind, None);
    object.put_list("conditions", conditions);
    object
}

/// `useCalibratedValue`, true by default.
fn calibrated(el: El<'_>, report: &mut crate::report::Report) -> Read<bool> {
    match el.attr("useCalibratedValue") {
        Some(attr) => xml::boolean(attr, report).ok_or(Left::Error),
        None => Ok(true),
    }
}

/// The IR's significance level for a `consequenceLevel`, of XTCE 1.2 and
/// 1.3 or of 1.1, read as Yamcs reads them: whatever the case, 1.2's
/// `normal`, `user1`, `user2`, `vital` and `forbidden` as `none`,
/// `watch`, `warning`, `distress` and `severe`.
fn level(text: &str) -> Option<&'static str> {
    match text.to_ascii_lowercase().as_str() {
        "none" | "normal" => Some("none"),
        "watch" | "user1" => Some("watch"),
        "warning" | "user2" => Some("warning"),
        "distress" | "vital" => Some("distress"),
        "critical" => Some("critical"),
        "severe" | "forbidden" => Some("severe"),
        _ => None,
    }
}

/// A catalog param type as the IR spells it; `None` for a vector.
fn type_text(ty: ParamType) -> Option<&'static str> {
    match ty {
        ParamType::F64 => Some("f64"),
        ParamType::I64 => Some("i64"),
        ParamType::U64 => Some("u64"),
        ParamType::Bool => Some("bool"),
        ParamType::Str => Some("str"),
        ParamType::Bytes => Some("bytes"),
        ParamType::Enum => Some("enum"),
        ParamType::Time => Some("time"),
        _ => None,
    }
}

/// A catalog param type in a message: `a u64`, `an enum`, `a vector`.
pub(super) fn param_type(ty: ParamType) -> String {
    match type_text(ty) {
        Some(ty @ ("f64" | "i64" | "enum")) => format!("an {ty}"),
        Some("bytes") => "bytes".to_string(),
        Some(ty) => format!("a {ty}"),
        None => "a vector".to_string(),
    }
}

/// A comparison's value, written as XTCE writes it for its parameter's
/// type, as the IR writes a value of `param`'s; `raw` gives a boolean's
/// labels, and `binary32` says a number is a 32-bit float's, which
/// decoding gives widened. `Err` finishes the sentence saying why it
/// can't be.
fn comparison_value(
    param: &CatalogParam,
    raw: Option<&Raw>,
    binary32: bool,
    text: &str,
) -> Result<Value, String> {
    match param.ty {
        "enum" => {
            if param.states.iter().any(|state| state == text) {
                Ok(Value::String(text.to_string()))
            } else {
                Err(format!(
                    "isn't one of catalog param {}'s states",
                    param.name
                ))
            }
        }
        "bool" => {
            let labelled = match raw {
                Some(Raw::Boolean { one, .. }) if one == text => Some(true),
                Some(Raw::Boolean { zero, .. }) if zero == text => Some(false),
                _ => None,
            };
            let read = labelled.or(match text.trim() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            });
            read.map(Value::Bool)
                .ok_or_else(|| "isn't a boolean, or a label of its type's".to_string())
        }
        "f64" => {
            // A number as XTCE writes one, in decimal or after 0x, 0o or 0b,
            // as the double nearest it, or the 32-bit float nearest it,
            // widened, as decoding a 32-bit float gives it and as Yamcs
            // compares one: its decimal text read as a float, not rounded
            // twice.
            let number = match (integer_text(text.trim()), binary32) {
                (Some(n), false) => Some(n as f64),
                (Some(n), true) => Some(f64::from(n as f32)),
                (None, false) => text.trim().parse::<f64>().ok(),
                (None, true) => text.trim().parse::<f32>().ok().map(f64::from),
            };
            match number {
                Some(x) if x.is_finite() => Ok(Value::from(x)),
                _ => Err("isn't a finite number".to_string()),
            }
        }
        "i64" | "u64" => {
            let Some(n) = integer_text(text.trim()) else {
                return Err("isn't an integer".to_string());
            };
            let fits = if param.ty == "u64" {
                u64::try_from(n).is_ok()
            } else {
                i64::try_from(n).is_ok()
            };
            if fits {
                Ok(integer_json(n))
            } else {
                Err(format!(
                    "is outside catalog param {}'s {}",
                    param.name, param.ty
                ))
            }
        }
        "str" => Ok(Value::String(text.to_string())),
        "time" => date_time(text)
            .map(|at| Value::String(at.to_string()))
            .ok_or_else(|| "isn't a dateTime within years 0001 to 9999".to_string()),
        "bytes" => {
            let hex = text.trim().to_ascii_lowercase();
            if hex.len().is_multiple_of(2) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(Value::String(hex))
            } else {
                Err("isn't hexadecimal bytes".to_string())
            }
        }
        other => Err(format!("compares a {other}, which no verifier does")),
    }
}

/// An integer written as XTCE writes one in a comparison: decimal, or
/// after `0x`, `0o` or `0b`, with an optional sign.
pub(super) fn integer_text(text: &str) -> Option<i128> {
    let (negative, digits) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (radix, digits) = match digits.get(..2) {
        Some("0x" | "0X") => (16, &digits[2..]),
        Some("0o" | "0O") => (8, &digits[2..]),
        Some("0b" | "0B") => (2, &digits[2..]),
        _ => (10, digits),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let n = i128::from_str_radix(digits, radix).ok()?;
    Some(if negative { -n } else { n })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_read_in_their_base() {
        assert_eq!(integer_text("42"), Some(42));
        assert_eq!(integer_text("-0x1F"), Some(-31));
        assert_eq!(integer_text("0o17"), Some(15));
        assert_eq!(integer_text("0b101"), Some(5));
        for bad in ["", "0x", "1.5", "0b2", "--1", "1e3"] {
            assert_eq!(integer_text(bad), None, "{bad}");
        }
    }
}
