//! Overlays: what an operator adds to definitions they don't write.
//!
//! An imported vendor's set says what the vendor's file says. An operator
//! often knows more: the catalog param an unaliased field means, the raw
//! values that mean it has no reading or the condition that does, the
//! member values that together mean a vector has none, where a packet's
//! event time is,
//! which field the link fills in when it sends a command, a param's
//! limits. An overlay says that much, about sets,
//! packets, entries and catalog names the definitions already have, and
//! [`apply_overlays`] lays it on the merged bundle before validation
//! (`spec/frontends.md` §8).
//!
//! An overlay adds and never replaces: a key the definitions hold with
//! another value is an error, so a vendor's mapping stands and an overlay
//! that has gone stale fails the build. The one replacement is a command
//! field the vendor gave a fixed value, a placeholder for what the link
//! supplies, for the asset's id or for the packet's length, whose value
//! an overlay's `link` or `target`, or the `length` field it names, takes
//! the place of when the overlay restates it: so naming the wrong field
//! fails too, rather than changing what a command sends.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Parsed, SourceDiagnostic, SourceMap};
use crate::diagnostics::{Code, escape_pointer_token};
use crate::ir::{
    Composite, Condition, Element, Entry, Field, IrVersion, Length, Limits, Scalar, Significance,
    Time, Verifier,
};
use crate::read::{ReadError, document_value, typed};

/// The version that has link values (`encoding.md` §3.7).
const LINK: IrVersion = IrVersion::new(2, 4);

/// The version that has a packet's length a field holds, a command
/// packet's length (`decoding.md` §5.1), and its significance and
/// verifiers (`encoding.md` §10).
const LENGTH: IrVersion = IrVersion::new(2, 5);

/// The version that has a field's `invalid_when` and a composite's
/// `invalid` (`decoding.md` §7.2, §7.4).
const NO_READING: IrVersion = IrVersion::new(2, 6);

/// What one overlay file says, in the IR's keys and nesting: each family,
/// set, struct type, packet, command packet, entry, param and command it
/// names is one the definitions have, by name, and it gives only the keys
/// listed here.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Overlay {
    /// The IR version the file is written in, which covers what it gives:
    /// a `link` needs 2.4, a packet's `field` length and a command
    /// packet's `length`, `significance` and `verifiers` 2.5, a field's
    /// `invalid_when` and a composite's `invalid` 2.6.
    pub mdl_version: IrVersion,
    #[serde(default)]
    pub catalog: OverlayCatalog,
    #[serde(default)]
    pub families: Vec<FamilyOverlay>,
    #[serde(default)]
    pub sets: Vec<SetOverlay>,
}

/// Notes on catalog names: what changes neither decoding nor encoding.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct OverlayCatalog {
    #[serde(default)]
    pub params: BTreeMap<String, ParamNotes>,
    #[serde(default)]
    pub commands: BTreeMap<String, CommandNotes>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ParamNotes {
    pub limits: Option<Limits>,
    pub description: Option<String>,
    pub deprecated: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct CommandNotes {
    pub description: Option<String>,
}

/// The names of the values a family's link supplies (IR 2.4), added to
/// those it has.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct FamilyOverlay {
    pub name: String,
    #[serde(default)]
    pub link: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct SetOverlay {
    pub name: String,
    /// How event time is found, for a set that doesn't say.
    pub time: Option<Time>,
    #[serde(default)]
    pub types: BTreeMap<String, TypeOverlay>,
    #[serde(default)]
    pub packets: Vec<PacketOverlay>,
    #[serde(default)]
    pub commands: Vec<CommandOverlay>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct TypeOverlay {
    #[serde(default)]
    pub entries: Vec<EntryOverlay>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct PacketOverlay {
    pub name: String,
    /// How long the packet is, or the field that says (IR 2.5).
    pub length: Option<Length>,
    /// The entry holding the packet's clock, for a set's event time.
    pub time_field: Option<String>,
    #[serde(default)]
    pub entries: Vec<EntryOverlay>,
    #[serde(default)]
    pub composites: Vec<CompositeOverlay>,
}

/// The raw member values that together mean a composite has no reading
/// (IR 2.6, `decoding.md` §7.4), for one of the packet's composites, named
/// by its param, that lists none.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct CompositeOverlay {
    pub canonical: String,
    #[serde(default)]
    pub invalid: Vec<Vec<Scalar>>,
}

/// A field's or array's catalog param, for one that has none, and the raw
/// values that mean no reading (`decoding.md` §7.2), for one that lists
/// none: an array's are its innermost scalar elements'. A field's
/// `invalid_when` (IR 2.6), for one that has none.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct EntryOverlay {
    pub name: String,
    pub canonical: Option<String>,
    #[serde(default)]
    pub invalid: Vec<Scalar>,
    pub invalid_when: Option<Condition>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct CommandOverlay {
    pub name: String,
    /// How long the packet is, or the field that says (IR 2.5).
    pub length: Option<Length>,
    /// How much harm the command can do (IR 2.5).
    pub significance: Option<Significance>,
    /// Verifiers to add to the packet's (IR 2.5).
    #[serde(default)]
    pub verifiers: Vec<Verifier>,
    #[serde(default)]
    pub entries: Vec<CommandEntryOverlay>,
}

impl CommandOverlay {
    /// The field the overlay's `length` names, for a `field` length.
    fn length_field(&self) -> Option<&str> {
        self.length
            .as_ref()
            .and_then(Length::length_field)
            .map(|from| from.field.as_str())
    }
}

/// The link value a command packet's field holds (IR 2.4), or that it
/// holds the asset's id (`target`), and the fixed value that replaces,
/// restated as the definitions write it, for a field the vendor gave a
/// placeholder; or, for the field the command packet's `length` names
/// (IR 2.5), only the placeholder the length replaces.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct CommandEntryOverlay {
    pub name: String,
    pub link: Option<String>,
    /// `Some(true)`: the field holds the native id of the asset the
    /// command is sent to. `Some(false)` is the default spelled out, which
    /// reading an overlay refuses.
    pub target: Option<bool>,
    pub value: Option<Scalar>,
}

/// An overlay as a frontend reads it, with where each of its values came
/// from, by JSON Pointer into the overlay.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ParsedOverlay {
    pub overlay: Overlay,
    pub map: SourceMap,
}

impl ParsedOverlay {
    pub fn new(overlay: Overlay, map: SourceMap) -> Self {
        ParsedOverlay { overlay, map }
    }
}

/// An overlay from the JSON a frontend built, read as a bundle is up to
/// its keys: a version this release reads, the keys an overlay takes and
/// no others, a `target` only as `true` and never beside a `link`, a
/// restated `value` only beside the `link` or `target` or for the length
/// field that replaces it, neither of the two on that length field, and
/// no feature newer than the version it states.
pub fn read_overlay_value(value: &Value) -> Result<Overlay, ReadError> {
    let (value, _) = document_value(value)?;
    let overlay: Overlay = typed(&value)?;
    if let Some((path, message)) = misplaced_target(&overlay) {
        return Err(ReadError::Shape {
            path,
            message: message.to_string(),
        });
    }
    if let Some(path) = value_alone(&overlay) {
        return Err(ReadError::Shape {
            path,
            message: "value restates the fixed value a link, the asset's id or the packet's \
                      length replaces, so it comes with link or target, or names the field the \
                      command packet's length does"
                .to_string(),
        });
    }
    if let Some((path, message)) = filled_length_field(&overlay) {
        return Err(ReadError::Shape {
            path,
            message: message.to_string(),
        });
    }
    if !overlay.mdl_version.can_read(LINK)
        && let Some(path) = first_link(&overlay)
    {
        return Err(ReadError::FeatureVersion {
            path,
            feature: "link",
            needed: LINK,
            stated: overlay.mdl_version,
        });
    }
    if !overlay.mdl_version.can_read(LENGTH)
        && let Some((path, feature)) = first_length(&overlay)
    {
        return Err(ReadError::FeatureVersion {
            path,
            feature,
            needed: LENGTH,
            stated: overlay.mdl_version,
        });
    }
    if !overlay.mdl_version.can_read(NO_READING)
        && let Some((path, feature)) = first_no_reading(&overlay)
    {
        return Err(ReadError::FeatureVersion {
            path,
            feature,
            needed: NO_READING,
            stated: overlay.mdl_version,
        });
    }
    Ok(overlay)
}

/// Where an overlay first gives what says when there's no reading (IR
/// 2.6), as `Set::needs` finds it: an entry's `invalid_when` in a set's
/// struct types, by name, then in its packets, each packet's entries
/// before its composites' `invalid`.
fn first_no_reading(overlay: &Overlay) -> Option<(String, &'static str)> {
    let given = |entries: &[EntryOverlay]| {
        entries
            .iter()
            .position(|entry| entry.invalid_when.is_some())
    };
    overlay.sets.iter().enumerate().find_map(|(s, set)| {
        let in_types = set.types.iter().find_map(|(name, ty)| {
            let e = given(&ty.entries)?;
            let name = escape_pointer_token(name);
            Some(format!("/sets/{s}/types/{name}/entries/{e}/invalid_when"))
        });
        let in_types = in_types.map(|path| (path, "invalid_when"));
        in_types.or_else(|| {
            set.packets.iter().enumerate().find_map(|(p, packet)| {
                if let Some(e) = given(&packet.entries) {
                    let path = format!("/sets/{s}/packets/{p}/entries/{e}/invalid_when");
                    return Some((path, "invalid_when"));
                }
                let c = packet
                    .composites
                    .iter()
                    .position(|composite| !composite.invalid.is_empty())?;
                let path = format!("/sets/{s}/packets/{p}/composites/{c}/invalid");
                Some((path, "composite invalid"))
            })
        })
    })
}

/// Where an overlay first gives a `target` it can't: `false`, the default,
/// which the IR never writes, or one beside a `link`, since a field holds
/// one of the two. With why.
fn misplaced_target(overlay: &Overlay) -> Option<(String, &'static str)> {
    overlay.sets.iter().enumerate().find_map(|(s, set)| {
        set.commands.iter().enumerate().find_map(|(c, command)| {
            command.entries.iter().enumerate().find_map(|(e, entry)| {
                let why = match (entry.target?, &entry.link) {
                    (false, _) => "false is the default for target; omit it",
                    (true, Some(_)) => {
                        "a field holds a link value or the asset's id, so an entry gives link \
                         or target, not both"
                    }
                    (true, None) => return None,
                };
                Some((format!("/sets/{s}/commands/{c}/entries/{e}/target"), why))
            })
        })
    })
}

/// Where an overlay first restates a field's value without a link or a
/// target, for a field other than the one its command packet's length
/// names.
fn value_alone(overlay: &Overlay) -> Option<String> {
    overlay.sets.iter().enumerate().find_map(|(s, set)| {
        set.commands.iter().enumerate().find_map(|(c, command)| {
            let length_field = command.length_field();
            command
                .entries
                .iter()
                .position(|entry| {
                    entry.value.is_some()
                        && entry.link.is_none()
                        && entry.target.is_none()
                        && length_field != Some(entry.name.as_str())
                })
                .map(|e| format!("/sets/{s}/commands/{c}/entries/{e}/value"))
        })
    })
}

/// Where an overlay first gives a link value or the asset's id to the
/// field its own command packet's length names, with why it can't.
fn filled_length_field(overlay: &Overlay) -> Option<(String, &'static str)> {
    overlay.sets.iter().enumerate().find_map(|(s, set)| {
        set.commands.iter().enumerate().find_map(|(c, command)| {
            let field = command.length_field()?;
            command.entries.iter().enumerate().find_map(|(e, entry)| {
                let (key, why) = match (&entry.link, entry.target) {
                    _ if entry.name != field => return None,
                    (Some(_), _) => (
                        "link",
                        "the field this overlay's length names holds the packet's length, so it \
                         takes no link value",
                    ),
                    (None, Some(_)) => (
                        "target",
                        "the field this overlay's length names holds the packet's length, so it \
                         doesn't hold the asset's id",
                    ),
                    (None, None) => return None,
                };
                Some((format!("/sets/{s}/commands/{c}/entries/{e}/{key}"), why))
            })
        })
    })
}

/// Where an overlay first gives what needs IR 2.5, as `Set::needs` names
/// it: a packet's `field` length (at its kind), then a command packet's
/// length, significance or verifiers, in that order for each.
fn first_length(overlay: &Overlay) -> Option<(String, &'static str)> {
    let packet = || {
        overlay.sets.iter().enumerate().find_map(|(s, set)| {
            set.packets
                .iter()
                .position(|packet| matches!(packet.length, Some(Length::Field(_))))
                .map(|p| (format!("/sets/{s}/packets/{p}/length/kind"), "field"))
        })
    };
    let command = || {
        overlay.sets.iter().enumerate().find_map(|(s, set)| {
            set.commands.iter().enumerate().find_map(|(c, command)| {
                let features = [
                    ("length", command.length.is_some()),
                    ("significance", command.significance.is_some()),
                    ("verifiers", !command.verifiers.is_empty()),
                ];
                features
                    .into_iter()
                    .find(|(_, given)| *given)
                    .map(|(feature, _)| (format!("/sets/{s}/commands/{c}/{feature}"), feature))
            })
        })
    };
    packet().or_else(command)
}

/// Where an overlay first gives a link value: a family's, then a field's.
fn first_link(overlay: &Overlay) -> Option<String> {
    let family = overlay
        .families
        .iter()
        .position(|family| !family.link.is_empty())
        .map(|index| format!("/families/{index}/link"));
    let field = || {
        overlay.sets.iter().enumerate().find_map(|(s, set)| {
            set.commands.iter().enumerate().find_map(|(c, command)| {
                command
                    .entries
                    .iter()
                    .position(|entry| entry.link.is_some())
                    .map(|e| format!("/sets/{s}/commands/{c}/entries/{e}/link"))
            })
        })
    };
    family.or_else(field)
}

/// The bundle with each overlay laid on it, in order: a later overlay
/// sees what an earlier one added. Every value an overlay adds keeps its
/// span, so a problem with it is reported in the overlay's file. What an
/// overlay names that the definitions don't have is an error
/// ([`overlay_target`](Code::OverlayTarget)), and so is a value it gives
/// that they hold differently ([`overlay_conflict`](Code::OverlayConflict)).
/// The bundle's IR version is the newest of its own and the overlays'.
///
/// On failure, the bundle's warnings are returned with the errors, by
/// file, then position.
pub fn apply_overlays(
    mut base: Parsed,
    overlays: impl IntoIterator<Item = ParsedOverlay>,
) -> Result<Parsed, Vec<SourceDiagnostic>> {
    let mut errors = Vec::new();
    for parsed in overlays {
        let overlay = &parsed.overlay;
        base.bundle.mdl_version = base.bundle.mdl_version.max(overlay.mdl_version);
        let mut lay = Lay {
            map: &mut base.map,
            from: &parsed.map,
            errors: &mut errors,
        };
        lay.catalog(&mut base.bundle.catalog, &overlay.catalog);
        lay.families(&mut base.bundle.families, &overlay.families);
        for (index, set) in overlay.sets.iter().enumerate() {
            lay.set(&mut base.bundle.sets, set, index);
        }
    }
    if errors.is_empty() {
        return Ok(base);
    }
    let mut diagnostics = std::mem::take(&mut base.warnings);
    diagnostics.extend(errors);
    diagnostics.sort_by_key(|d| d.span.map(|span| (span.source, span.start)));
    Err(diagnostics)
}

/// Lays one overlay on the bundle: `map` is the bundle's, `from` the
/// overlay's.
struct Lay<'a> {
    map: &'a mut SourceMap,
    from: &'a SourceMap,
    errors: &'a mut Vec<SourceDiagnostic>,
}

impl Lay<'_> {
    /// Something the overlay names at `from` that the definitions don't
    /// have, or that can't take what it gives.
    fn target(&mut self, from: &str, message: String) {
        let mut diagnostic = SourceDiagnostic::error(Code::OverlayTarget.as_str(), message);
        if let Some(span) = self.from.find(from) {
            diagnostic = diagnostic.with_span(span);
        }
        self.errors.push(diagnostic);
    }

    /// A value the overlay gives at `from` that the definitions hold at
    /// `at` otherwise. The diagnostic's path is `at`, the bundle's value;
    /// a target's has none, as what it names isn't in the bundle.
    fn conflict(&mut self, at: &str, from: &str, message: String) {
        let mut diagnostic =
            SourceDiagnostic::error(Code::OverlayConflict.as_str(), message).with_path(at);
        if let Some(span) = self.from.find(from) {
            diagnostic = diagnostic.with_span(span);
        }
        if let Some(first) = self.map.get(at) {
            diagnostic = diagnostic.with_first(first);
        }
        self.errors.push(diagnostic);
    }

    /// `given`, the overlay's value at `from`, where the definitions have
    /// none at `at`; nothing where they hold it already; a conflict where
    /// they hold another. `what` names the key for a message.
    fn add<T: Clone + PartialEq + Serialize>(
        &mut self,
        slot: &mut Option<T>,
        given: Option<&T>,
        (at, from): (&str, &str),
        what: &str,
    ) {
        let Some(given) = given else {
            return;
        };
        match slot {
            None => {
                *slot = Some(given.clone());
                if let Some(span) = self.from.get(from) {
                    self.map.insert(at, span);
                }
            }
            Some(held) if held == given => {}
            Some(held) => {
                let message = format!(
                    "{what} is {} in the definitions, and this overlay gives {}; an overlay adds \
                     what they leave out and never replaces it",
                    shown(held),
                    shown(given)
                );
                self.conflict(at, from, message);
            }
        }
    }

    fn catalog(&mut self, catalog: &mut crate::ir::Catalog, overlay: &OverlayCatalog) {
        for (name, notes) in &overlay.params {
            let at = format!("/catalog/params/{}", escape_pointer_token(name));
            let Some(param) = catalog.params.get_mut(name) else {
                self.target(&at, format!("the catalog has no param {name}"));
                continue;
            };
            let what = |key: &str| format!("param {name}'s {key}");
            let key = |key: &str| format!("{at}/{key}");
            let limits = key("limits");
            self.add(
                &mut param.limits,
                notes.limits.as_ref(),
                (&limits, &limits),
                &what("limits"),
            );
            let description = key("description");
            self.add(
                &mut param.description,
                notes.description.as_ref(),
                (&description, &description),
                &what("description"),
            );
            let deprecated = key("deprecated");
            self.add(
                &mut param.deprecated,
                notes.deprecated.as_ref(),
                (&deprecated, &deprecated),
                &what("deprecation note"),
            );
        }
        for (name, notes) in &overlay.commands {
            let at = format!("/catalog/commands/{}", escape_pointer_token(name));
            let Some(command) = catalog.commands.get_mut(name) else {
                self.target(&at, format!("the catalog has no command {name}"));
                continue;
            };
            let description = format!("{at}/description");
            self.add(
                &mut command.description,
                notes.description.as_ref(),
                (&description, &description),
                &format!("command {name}'s description"),
            );
        }
    }

    /// Each family's link names, added to those it has, in sorted order
    /// (the list means a set), each name keeping where it came from.
    fn families(&mut self, families: &mut [crate::ir::Family], overlay: &[FamilyOverlay]) {
        for (index, given) in overlay.iter().enumerate() {
            let from = format!("/families/{index}");
            let Some(at) = families.iter().position(|f| f.name == given.name) else {
                self.target(
                    &from,
                    format!("the definitions have no family {}", given.name),
                );
                continue;
            };
            let family = &mut families[at];
            let at = format!("/families/{at}/link");
            let had = family.link.len();
            let mut names: Vec<(String, Option<super::Span>)> = family
                .link
                .iter()
                .enumerate()
                .map(|(k, name)| (name.clone(), self.map.get(&format!("{at}/{k}"))))
                .collect();
            for (k, name) in given.link.iter().enumerate() {
                if let Err(position) = names.binary_search_by(|(held, _)| held.cmp(name)) {
                    let span = self.from.get(&format!("{from}/link/{k}"));
                    names.insert(position, (name.clone(), span));
                }
            }
            if names.len() == had {
                continue;
            }
            if had == 0
                && let Some(span) = self.from.get(&format!("{from}/link"))
            {
                self.map.insert(at.clone(), span);
            }
            for k in 0..had {
                self.map.remove(&format!("{at}/{k}"));
            }
            family.link = names.iter().map(|(name, _)| name.clone()).collect();
            for (k, (_, span)) in names.into_iter().enumerate() {
                if let Some(span) = span {
                    self.map.insert(format!("{at}/{k}"), span);
                }
            }
        }
    }

    fn set(&mut self, sets: &mut [crate::ir::Set], overlay: &SetOverlay, index: usize) {
        let from = format!("/sets/{index}");
        let Some(at) = sets.iter().position(|s| s.name == overlay.name) else {
            self.target(
                &from,
                format!("the definitions have no set {}", overlay.name),
            );
            return;
        };
        let set = &mut sets[at];
        let at = format!("/sets/{at}");
        let name = set.name.clone();
        self.add(
            &mut set.time,
            overlay.time.as_ref(),
            (&format!("{at}/time"), &format!("{from}/time")),
            &format!("set {name}'s time"),
        );
        for (type_name, given) in &overlay.types {
            let token = escape_pointer_token(type_name);
            let (at, from) = (
                format!("{at}/types/{token}"),
                format!("{from}/types/{token}"),
            );
            let Some(ty) = set.types.get_mut(type_name) else {
                self.target(&from, format!("set {name} has no struct type {type_name}"));
                continue;
            };
            let holder = format!("struct type {type_name} of set {name}");
            self.entries(&mut ty.entries, &given.entries, (&at, &from), &holder);
        }
        for (k, given) in overlay.packets.iter().enumerate() {
            let from = format!("{from}/packets/{k}");
            let Some(p) = set.packets.iter().position(|p| p.name == given.name) else {
                self.target(&from, format!("set {name} has no packet {}", given.name));
                continue;
            };
            let packet = &mut set.packets[p];
            let at = format!("{at}/packets/{p}");
            self.add(
                &mut packet.length,
                given.length.as_ref(),
                (&format!("{at}/length"), &format!("{from}/length")),
                &format!("packet {}'s length", given.name),
            );
            self.add(
                &mut packet.time_field,
                given.time_field.as_ref(),
                (&format!("{at}/time_field"), &format!("{from}/time_field")),
                &format!("packet {}'s time_field", given.name),
            );
            let holder = format!("packet {} of set {name}", given.name);
            self.entries(&mut packet.entries, &given.entries, (&at, &from), &holder);
            self.composites(
                &mut packet.composites,
                &given.composites,
                (&at, &from),
                &holder,
            );
        }
        for (k, given) in overlay.commands.iter().enumerate() {
            let from = format!("{from}/commands/{k}");
            let Some(c) = set.commands.iter().position(|c| c.name == given.name) else {
                self.target(
                    &from,
                    format!("set {name} has no command packet {}", given.name),
                );
                continue;
            };
            let at = format!("{at}/commands/{c}");
            let holder = format!("command packet {} of set {name}", given.name);
            let command = &mut set.commands[c];
            let added = command.length.is_none() && given.length.is_some();
            self.add(
                &mut command.length,
                given.length.as_ref(),
                (&format!("{at}/length"), &format!("{from}/length")),
                &format!("command packet {}'s length", given.name),
            );
            self.add(
                &mut command.significance,
                given.significance.as_ref(),
                (
                    &format!("{at}/significance"),
                    &format!("{from}/significance"),
                ),
                &format!("command packet {}'s significance", given.name),
            );
            self.verifiers(&mut command.verifiers, &given.verifiers, (&at, &from));
            self.fills(&mut command.entries, &given.entries, (&at, &from), &holder);
            if let (true, Some(field)) = (added, given.length_field()) {
                let field = Placeholder {
                    name: field,
                    given: &given.entries,
                };
                self.length_field(&mut command.entries, field, (&at, &from), &holder);
            }
        }
    }

    /// A command packet's verifiers, with each of the overlay's it doesn't
    /// hold already added after them, in the overlay's order, keeping its
    /// span. One it holds already is left as it is.
    fn verifiers(
        &mut self,
        held: &mut Vec<Verifier>,
        given: &[Verifier],
        (at, from): (&str, &str),
    ) {
        for (k, verifier) in given.iter().enumerate() {
            if held.contains(verifier) {
                continue;
            }
            if let Some(span) = self.from.get(&format!("{from}/verifiers/{k}")) {
                self.map
                    .insert(format!("{at}/verifiers/{}", held.len()), span);
            }
            held.push(verifier.clone());
        }
    }

    /// The catalog params a container's fields and arrays map to, the raw
    /// values that mean no reading in them, and a field's `invalid_when`.
    fn entries(
        &mut self,
        entries: &mut [Entry],
        overlay: &[EntryOverlay],
        (at, from): (&str, &str),
        holder: &str,
    ) {
        for (k, given) in overlay.iter().enumerate() {
            let from = format!("{from}/entries/{k}");
            let Some((e, entry)) = entry_named(entries, &given.name) else {
                self.target(&from, format!("{holder} has no entry {}", given.name));
                continue;
            };
            let at = format!("{at}/entries/{e}");
            if let Some(canonical) = &given.canonical {
                let (at, from) = (format!("{at}/canonical"), format!("{from}/canonical"));
                let what = format!("entry {}'s canonical", given.name);
                match &mut *entry {
                    Entry::Field(field) => {
                        self.add(&mut field.canonical, Some(canonical), (&at, &from), &what);
                    }
                    Entry::Array(array) => {
                        self.add(&mut array.canonical, Some(canonical), (&at, &from), &what);
                    }
                    Entry::Checksum(_) => self.target(
                        &from,
                        format!(
                            "entry {} of {holder} is a checksum, which maps to no catalog param",
                            given.name
                        ),
                    ),
                    _ => self.target(
                        &from,
                        format!(
                            "entry {} of {holder} is a struct entry, which maps to no catalog \
                             param; its struct type's fields map to them",
                            given.name
                        ),
                    ),
                }
            }
            if !given.invalid.is_empty() {
                let from = format!("{from}/invalid");
                let lists_none = match &*entry {
                    Entry::Checksum(_) => "a checksum, which lists no invalid values",
                    Entry::Array(_) => {
                        "an array of structs, which lists no invalid values; its struct type's \
                         fields list their own"
                    }
                    _ => {
                        "a struct entry, which lists no invalid values; its struct type's fields \
                         list their own"
                    }
                };
                match sentinels_of(entry) {
                    Some((element, held)) => {
                        let at = format!("{at}{element}/invalid");
                        self.sentinels(held, &given.invalid, (&at, &from), &given.name);
                    }
                    None => self.target(
                        &from,
                        format!("entry {} of {holder} is {lists_none}", given.name),
                    ),
                }
            }
            if let Some(invalid_when) = &given.invalid_when {
                let (at, from) = (format!("{at}/invalid_when"), format!("{from}/invalid_when"));
                let takes_none = match &mut *entry {
                    Entry::Field(field) => {
                        let what = format!("entry {}'s invalid_when", given.name);
                        self.add(
                            &mut field.invalid_when,
                            Some(invalid_when),
                            (&at, &from),
                            &what,
                        );
                        continue;
                    }
                    Entry::Checksum(_) => "a checksum, which takes no invalid_when",
                    Entry::Array(_) => "an array, which takes no invalid_when; a field does",
                    _ => {
                        "a struct entry, which takes no invalid_when; its struct type's fields \
                         take their own"
                    }
                };
                self.target(
                    &from,
                    format!("entry {} of {holder} is {takes_none}", given.name),
                );
            }
        }
    }

    /// The raw values that mean no reading in a field, or in an array's
    /// elements, `held` at `at`: the overlay's, given at `from`, where the
    /// definitions list none, each keeping its span; nothing where they
    /// list the same values as the IR writes them, in any order or
    /// repeated, as a list of sentinels means the values in it; a conflict
    /// where they list others.
    fn sentinels(
        &mut self,
        held: &mut Vec<Scalar>,
        given: &[Scalar],
        (at, from): (&str, &str),
        name: &str,
    ) {
        if held.is_empty() {
            *held = given.to_vec();
            if let Some(span) = self.from.get(from) {
                self.map.insert(at, span);
            }
            for k in 0..given.len() {
                if let Some(span) = self.from.get(&format!("{from}/{k}")) {
                    self.map.insert(format!("{at}/{k}"), span);
                }
            }
            return;
        }
        let same = held.iter().all(|value| given.contains(value))
            && given.iter().all(|value| held.contains(value));
        if !same {
            let message = format!(
                "entry {name}'s invalid values are {} in the definitions, and this overlay gives \
                 {}; an overlay adds what they leave out and never replaces it",
                shown(held),
                shown(&given)
            );
            self.conflict(at, from, message);
        }
    }

    /// The raw member values that together mean no reading in a packet's
    /// composites, each named by its param: the overlay's, given at
    /// `from`, where a composite lists none, each keeping its span;
    /// nothing where it lists the same lists, in any order or repeated, as
    /// a list of them means the lists in it; a conflict where it lists
    /// others. An empty `invalid` gives nothing.
    fn composites(
        &mut self,
        composites: &mut [Composite],
        overlay: &[CompositeOverlay],
        (at, from): (&str, &str),
        holder: &str,
    ) {
        for (k, given) in overlay.iter().enumerate() {
            let from = format!("{from}/composites/{k}");
            let Some(c) = composites
                .iter()
                .position(|composite| composite.canonical == given.canonical)
            else {
                self.target(
                    &from,
                    format!("{holder} has no composite of param {}", given.canonical),
                );
                continue;
            };
            if given.invalid.is_empty() {
                continue;
            }
            let (at, from) = (
                format!("{at}/composites/{c}/invalid"),
                format!("{from}/invalid"),
            );
            let held = &mut composites[c].invalid;
            if held.is_empty() {
                *held = given.invalid.clone();
                if let Some(span) = self.from.get(&from) {
                    self.map.insert(at.as_str(), span);
                }
                for (j, values) in given.invalid.iter().enumerate() {
                    let pointers = std::iter::once(format!("/{j}"))
                        .chain((0..values.len()).map(|m| format!("/{j}/{m}")));
                    for pointer in pointers {
                        if let Some(span) = self.from.get(&format!("{from}{pointer}")) {
                            self.map.insert(format!("{at}{pointer}"), span);
                        }
                    }
                }
                continue;
            }
            let same = held.iter().all(|values| given.invalid.contains(values))
                && given.invalid.iter().all(|values| held.contains(values));
            if !same {
                let message = format!(
                    "composite {}'s invalid values are {} in the definitions, and this overlay \
                     gives {}; an overlay adds what they leave out and never replaces it",
                    given.canonical,
                    shown(held),
                    shown(&given.invalid)
                );
                self.conflict(&at, &from, message);
            }
        }
    }

    /// What an overlay puts in a command packet's fields: a link value, or
    /// the asset's id. Either is added to a field with no value of its
    /// own, or takes the place of a fixed value, the vendor's placeholder
    /// for it. A field that encodes an argument keeps it, and one that
    /// holds either of the two doesn't take the other.
    fn fills(
        &mut self,
        entries: &mut [Entry],
        overlay: &[CommandEntryOverlay],
        (at, from): (&str, &str),
        holder: &str,
    ) {
        for (k, given) in overlay.iter().enumerate() {
            let from = format!("{from}/entries/{k}");
            let Some((e, entry)) = entry_named(entries, &given.name) else {
                self.target(&from, format!("{holder} has no entry {}", given.name));
                continue;
            };
            let places = (format!("{at}/entries/{e}"), from);
            if let Some(link) = &given.link {
                self.link(entry, given, link, &places, holder);
            }
            if given.target == Some(true) {
                self.id(entry, given, &places, holder);
            }
        }
    }

    /// The link value an overlay's entry gives the field it names.
    fn link(
        &mut self,
        entry: &mut Entry,
        given: &CommandEntryOverlay,
        link: &str,
        (at, entry_from): &(String, String),
        holder: &str,
    ) {
        let from = format!("{entry_from}/link");
        let name = &given.name;
        let Entry::Field(field) = entry else {
            self.target(
                &from,
                format!("entry {name} of {holder} isn't a field, and a link value is a field's"),
            );
            return;
        };
        match (&field.link, &field.argument, field.target) {
            (Some(held), ..) if held == link => return,
            (Some(held), ..) => {
                return self.conflict(
                    &format!("{at}/link"),
                    &from,
                    format!(
                        "field {name} holds link value {held} in the definitions, and this \
                         overlay gives {link}; an overlay adds what they leave out and never \
                         replaces it"
                    ),
                );
            }
            (None, Some(argument), _) => {
                return self.conflict(
                    &format!("{at}/argument"),
                    &from,
                    format!(
                        "field {name} encodes argument {argument}; an overlay gives a link value \
                         only to a field the vendor gave a fixed value, as a placeholder, or none"
                    ),
                );
            }
            (None, None, Some(true)) => {
                return self.conflict(
                    &format!("{at}/target"),
                    &from,
                    format!(
                        "field {name} holds the asset's id; an overlay gives a link value only \
                         to a field the vendor gave a fixed value, as a placeholder, or none"
                    ),
                );
            }
            (None, None, _) => {}
        }
        let filling = Filling {
            what: "a link value",
            stands_for: "the link fills in",
        };
        if !self.gives_way(field, given, filling, (at, entry_from, &from), holder) {
            return;
        }
        // The link supplies what the fixed value stood in for.
        if field.value.take().is_some() {
            self.map.remove(&format!("{at}/value"));
        }
        field.link = Some(link.to_string());
        if let Some(span) = self.from.get(&from) {
            self.map.insert(format!("{at}/link"), span);
        }
    }

    /// The field an overlay's entry says holds the asset's id.
    fn id(
        &mut self,
        entry: &mut Entry,
        given: &CommandEntryOverlay,
        (at, entry_from): &(String, String),
        holder: &str,
    ) {
        let from = format!("{entry_from}/target");
        let name = &given.name;
        let Entry::Field(field) = entry else {
            self.target(
                &from,
                format!("entry {name} of {holder} isn't a field, and the asset's id is a field's"),
            );
            return;
        };
        let only = "an overlay makes a field hold the asset's id only where the vendor gave it a \
                    fixed value, as a placeholder, or none";
        match (field.target, &field.argument, &field.link) {
            (Some(true), ..) => return,
            (Some(false), ..) => {
                return self.conflict(
                    &format!("{at}/target"),
                    &from,
                    format!(
                        "field {name} gives target = false in the definitions, and this overlay \
                         gives true; an overlay adds what they leave out and never replaces it"
                    ),
                );
            }
            (None, Some(argument), _) => {
                return self.conflict(
                    &format!("{at}/argument"),
                    &from,
                    format!("field {name} encodes argument {argument}; {only}"),
                );
            }
            (None, None, Some(link)) => {
                return self.conflict(
                    &format!("{at}/link"),
                    &from,
                    format!("field {name} holds link value {link}; {only}"),
                );
            }
            (None, None, None) => {}
        }
        let filling = Filling {
            what: "the asset's id",
            stands_for: "for the asset's id",
        };
        if !self.gives_way(field, given, filling, (at, entry_from, &from), holder) {
            return;
        }
        // The asset's id is written where the fixed value stood in for it.
        if field.value.take().is_some() {
            self.map.remove(&format!("{at}/value"));
        }
        field.target = Some(true);
        if let Some(span) = self.from.get(&from) {
            self.map.insert(format!("{at}/target"), span);
        }
    }

    /// Whether `field`'s fixed value gives way to what an overlay's entry
    /// puts in its place: it holds none and the entry restates none, or
    /// the entry restates the one it holds. Anything else is reported, at
    /// the restated value, or at `from` where there's none.
    fn gives_way(
        &mut self,
        field: &Field,
        given: &CommandEntryOverlay,
        filling: Filling,
        (at, entry_from, from): (&str, &str, &str),
        holder: &str,
    ) -> bool {
        let name = &given.name;
        let restated = format!("{entry_from}/value");
        let Filling { what, stands_for } = filling;
        match (&field.value, &given.value) {
            (Some(held), Some(value)) if held == value => true,
            (None, None) => true,
            (Some(held), Some(value)) => {
                let message = format!(
                    "field {name} holds fixed value {} in the definitions, and this overlay \
                     restates {}; {what} replaces only the placeholder it restates",
                    shown(held),
                    shown(value)
                );
                self.conflict(&format!("{at}/value"), &restated, message);
                false
            }
            (Some(held), None) => {
                let held = shown(held);
                let message = format!(
                    "field {name} holds fixed value {held} in the definitions; if {held} is a \
                     placeholder {stands_for}, restate it as value = {held}"
                );
                self.conflict(&format!("{at}/value"), from, message);
                false
            }
            (None, Some(value)) => {
                let message = format!(
                    "field {name} of {holder} holds no fixed value, and this overlay restates {}",
                    shown(value)
                );
                self.target(&restated, message);
                false
            }
        }
    }
}

/// What an overlay puts in a placeholder's place, as its messages name it.
#[derive(Clone, Copy)]
struct Filling {
    /// "a link value", "the asset's id".
    what: &'static str,
    /// What a placeholder for it is: one "the link fills in".
    stands_for: &'static str,
}

/// The field a command packet's `length` an overlay gives names, and the
/// overlay's entries, which may restate its placeholder.
struct Placeholder<'o> {
    name: &'o str,
    given: &'o [CommandEntryOverlay],
}

impl Lay<'_> {
    /// The field the command packet's length an overlay just gave names
    /// (IR 2.5): one with no value of its own, or the fixed value the
    /// overlay restates, the vendor's placeholder for the length, which the
    /// length takes the place of. A field that encodes an argument, holds
    /// the asset's id or a link value keeps it. A field the packet doesn't
    /// have, or that isn't one, is validation's to report, at the length.
    fn length_field(
        &mut self,
        entries: &mut [Entry],
        placeholder: Placeholder<'_>,
        (at, from): (&str, &str),
        holder: &str,
    ) {
        let Placeholder { name, given } = placeholder;
        let length_from = format!("{from}/length");
        let restated = given
            .iter()
            .enumerate()
            .find(|(_, entry)| entry.name == name && entry.link.is_none())
            .and_then(|(k, entry)| {
                Some((format!("{from}/entries/{k}/value"), entry.value.as_ref()?))
            });
        let Some((e, Entry::Field(field))) = entry_named(entries, name) else {
            return;
        };
        let at = format!("{at}/entries/{e}");
        let keeps = |what: String| {
            format!(
                "field {name} {what}; an overlay makes a field the packet's length only where the \
                 vendor gave it a fixed value, as a placeholder, or none"
            )
        };
        if let Some(argument) = &field.argument {
            let message = keeps(format!("encodes argument {argument}"));
            self.conflict(&format!("{at}/argument"), &length_from, message);
            return;
        }
        if field.target == Some(true) {
            let message = keeps("holds the asset's id".to_string());
            self.conflict(&format!("{at}/target"), &length_from, message);
            return;
        }
        if let Some(link) = &field.link {
            let message = keeps(format!("holds link value {link}"));
            self.conflict(&format!("{at}/link"), &length_from, message);
            return;
        }
        match (&field.value, restated) {
            (Some(held), Some((_, value))) if held == value => {
                // The length takes the place of what stood in for it.
                field.value = None;
                self.map.remove(&format!("{at}/value"));
            }
            (Some(held), Some((restated, value))) => {
                let message = format!(
                    "field {name} holds fixed value {} in the definitions, and this overlay \
                     restates {}; the packet's length replaces only the placeholder it restates",
                    shown(held),
                    shown(value)
                );
                self.conflict(&format!("{at}/value"), &restated, message);
            }
            (Some(held), None) => {
                let held = shown(held);
                let message = format!(
                    "field {name} holds fixed value {held} in the definitions; if {held} is a \
                     placeholder the packet's length fills in, restate it as value = {held} in \
                     this overlay's entries"
                );
                self.conflict(&format!("{at}/value"), &length_from, message);
            }
            (None, Some((restated, value))) => {
                let message = format!(
                    "field {name} of {holder} holds no fixed value, and this overlay restates {}",
                    shown(value)
                );
                self.target(&restated, message);
            }
            (None, None) => {}
        }
    }
}

/// The entry of `entries` named `name`, with its index.
fn entry_named<'e>(entries: &'e mut [Entry], name: &str) -> Option<(usize, &'e mut Entry)> {
    entries.iter_mut().enumerate().find(|(_, entry)| {
        let held = match entry {
            Entry::Field(field) => Some(field.name.as_str()),
            Entry::Array(array) => Some(array.name.as_str()),
            Entry::Struct(inner) => Some(inner.name.as_str()),
            Entry::Checksum(checksum) => Some(checksum.name.as_str()),
            Entry::Padding(_) | Entry::Align(_) => None,
        };
        held == Some(name)
    })
}

/// The raw values that mean no reading in a field, or in an array's
/// innermost elements where they're scalars, with the pointer from the
/// entry to the element holding them (empty for a field). `None` for an
/// entry that lists none: a struct entry, a checksum, or an array of
/// structs, whose struct type's fields list their own.
fn sentinels_of(entry: &mut Entry) -> Option<(String, &mut Vec<Scalar>)> {
    match entry {
        Entry::Field(field) => Some((String::new(), &mut field.invalid)),
        Entry::Array(array) => element_sentinels(&mut array.element, "/element".to_string()),
        _ => None,
    }
}

fn element_sentinels(element: &mut Element, at: String) -> Option<(String, &mut Vec<Scalar>)> {
    match element {
        Element::Scalar(scalar) => Some((at, &mut scalar.invalid)),
        Element::Array(inner) => element_sentinels(&mut inner.element, format!("{at}/element")),
        _ => None,
    }
}

/// A value as the IR writes it, for a message.
fn shown<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

#[cfg(test)]
mod tests;
