//! The bundle written out as JSON, with the span of each value.

use std::cell::Cell;
use std::collections::BTreeMap;

use mdl::ir::{Catalog, IrVersion, ParamType, is_vendor_text};
use mdl::source::{SourceMap, Span};
use mdl::units::version_of;
use serde_json::Value;

use super::commands::{Argument, Command};
use super::conditions::Validity;
use super::values::{KeyValue, Matched};
use super::{Element, Entry, Packet, Param, ParamKind, StructType, TypeId};
use crate::out::{List, Object, integer_json};
use crate::types::{ArgumentRange, Order, Scalar, hex};
use crate::xml::El;

/// Everything the bundle is made of, once worked out.
pub(super) struct Bundle<'a, 'd> {
    pub(super) root: Span,
    pub(super) params: &'a BTreeMap<String, Param<'d>>,
    /// The set's family, which the import defines or joins.
    pub(super) family: &'a str,
    pub(super) order: Order,
    /// The family's alias, when the import defines the family; a joining
    /// import writes no family.
    pub(super) alias: Option<Value>,
    /// The metadata name a metadata alias reads, which the family
    /// declares.
    pub(super) metadata: Option<String>,
    pub(super) set: &'a str,
    pub(super) set_version: Option<Value>,
    /// The set's event time (§4), as the IR writes it.
    pub(super) time: Option<Object>,
    pub(super) packets: &'a [Packet<'d>],
    pub(super) structs: &'a BTreeMap<TypeId<'d>, StructType<'d>>,
    pub(super) commands: &'a [Command<'d>],
    /// The owner's catalog, when the import refers to it
    /// ([`CatalogRole::Refer`](crate::CatalogRole::Refer)): command
    /// packets encode its commands, so none is written here, and each
    /// packet carries what the vendor says of its arguments, beyond what
    /// the catalog does, as its own limits.
    pub(super) refer: Option<&'a Catalog>,
}

pub(super) fn bundle(parts: Bundle<'_, '_>) -> (Value, SourceMap) {
    let writer = Writer {
        order: parts.order,
        structs: parts.structs,
        signed: Cell::new(false),
        refer: parts.refer,
        limited: Cell::new(false),
        accepts: Cell::new(false),
        buffered: Cell::new(false),
        nested: Cell::new(false),
        vendor: Cell::new(false),
        checks: Cell::new(false),
        timed: Cell::new(false),
        sets: Cell::new(false),
        ordered: Cell::new(false),
        bytes: Cell::new(false),
        marked: Cell::new(false),
        pieced: Cell::new(false),
        units: Cell::new(false),
        trailing: Cell::new(false),
    };
    let mut params = Object::default();
    for (name, param) in parts.params {
        params.put_object(name, param_object(&writer, param));
    }
    let mut catalog = Object::at(parts.root);
    catalog.put_object("params", params);
    // The commands the import defines: one it maps onto another input's
    // is that input's.
    if parts.commands.iter().any(|command| !command.referred) {
        let mut commands = Object::default();
        for command in parts.commands.iter().filter(|command| !command.referred) {
            commands.put_object(&command.canonical.0, command_object(&writer, command));
        }
        catalog.put_object("commands", commands);
    }

    // A bytes alias locator is IR 2.6.
    let bytes_alias = parts
        .alias
        .as_ref()
        .is_some_and(|alias| alias["kind"] == "bytes");
    let mut families = List::default();
    if let Some(alias) = parts.alias {
        let mut family = Object::at(parts.root);
        family.put("name", parts.family, None);
        family.put("encoding", "binary", None);
        family.put("byte_order", parts.order.as_str(), None);
        family.put("alias", alias, None);
        if let Some(name) = parts.metadata {
            let mut metadata = List::default();
            metadata.push(name, None);
            family.put_list("metadata", metadata);
        }
        families.push_object(family);
    }

    let mut set = Object::at(parts.root);
    set.put("name", parts.set, None);
    set.put("family", parts.family, None);
    if let Some(version) = parts.set_version {
        set.put("version", version, None);
    }
    if let Some(time) = parts.time {
        set.put_object("time", time);
    }
    if !parts.structs.is_empty() {
        let mut types = Object::default();
        for ty in parts.structs.values() {
            let mut object = Object::at(ty.span);
            let vendor_name = ty.xtce.filter(|xtce| *xtce != ty.name);
            writer.vendor_name(&mut object, vendor_name, None);
            object.put_list("entries", writer.validated(&ty.entries, &ty.validity));
            types.put_object(&ty.name, object);
        }
        set.put_object("types", types);
    }
    let mut packets = List::default();
    for packet in parts.packets {
        packets.push_object(writer.packet(packet));
    }
    set.put_list("packets", packets);
    if !parts.commands.is_empty() {
        let mut commands = List::default();
        for command in parts.commands {
            commands.push_object(writer.command(command));
        }
        set.put_list("commands", commands);
    }
    let mut sets = List::default();
    sets.push_object(set);

    // The version the bundle needs, as a document states it.
    let version = if writer.timed.get()
        || writer.sets.get()
        || writer.ordered.get()
        || writer.bytes.get()
        || writer.marked.get()
        || writer.pieced.get()
        || writer.units.get()
        || bytes_alias
    {
        IrVersion::new(2, 6)
    } else if writer.buffered.get()
        || writer.nested.get()
        || writer.trailing.get()
        || writer.vendor.get()
        || writer.checks.get()
    {
        IrVersion::new(2, 5)
    } else if writer.accepts.get() {
        IrVersion::new(2, 3)
    } else if writer.limited.get() {
        IrVersion::new(2, 2)
    } else if writer.signed.get() {
        IrVersion::new(2, 1)
    } else {
        IrVersion::V2_0
    };
    let mut bundle = Object::at(parts.root);
    bundle.put("mdl_version", version.to_string(), None);
    bundle.put_object("catalog", catalog);
    bundle.put_list("families", families);
    bundle.put_list("sets", sets);
    bundle.finish()
}

fn param_object(writer: &Writer<'_, '_>, param: &Param<'_>) -> Object {
    let mut object = Object::at(param.el.span());
    match &param.kind {
        ParamKind::Scalar(scalar) => scalar_param(writer, &mut object, scalar),
        // A composite's param (§4.1), in its source's frame.
        ParamKind::Vector { ty, frame, unit } => {
            object.put("type", *ty, Some(frame.1));
            writer.unit(&mut object, unit.as_ref());
            object.put("frame", frame.0.as_str(), Some(frame.1));
        }
    }
    if let Some((text, span)) = &param.description {
        object.put("description", text.as_str(), Some(*span));
    }
    object
}

/// A scalar param's type, unit, states and limits.
fn scalar_param(writer: &Writer<'_, '_>, object: &mut Object, scalar: &Scalar<'_>) {
    object.put("type", scalar.param, Some(scalar.el.span()));
    writer.unit(object, scalar.unit.as_ref());
    if !scalar.states.is_empty() {
        let mut states = List::default();
        for (state, span) in &scalar.states {
            states.push(state.as_str(), Some(*span));
        }
        object.put_list("states", states);
    }
    if let Some(limits) = &scalar.limits {
        let mut object_limits = Object::at(limits.span);
        for (key, value) in [
            ("red_low", limits.red_low),
            ("yellow_low", limits.yellow_low),
            ("yellow_high", limits.yellow_high),
            ("red_high", limits.red_high),
        ] {
            if let Some((value, span)) = value {
                object_limits.put(key, value, Some(span));
            }
        }
        object.put_object("limits", object_limits);
    }
}

fn command_object(writer: &Writer<'_, '_>, command: &Command<'_>) -> Object {
    let mut object = Object::at(command.el.span());
    if !command.arguments.is_empty() {
        let mut arguments = List::default();
        for argument in &command.arguments {
            arguments.push_object(argument_object(writer, argument));
        }
        object.put_list("arguments", arguments);
    }
    if let Some((text, span)) = &command.description {
        object.put("description", text.as_str(), Some(*span));
    }
    object
}

fn argument_object(writer: &Writer<'_, '_>, argument: &Argument<'_>) -> Object {
    let scalar = &argument.scalar;
    let mut object = Object::at(argument.el.span());
    object.put("name", argument.name.0.as_str(), Some(argument.name.1));
    object.put("type", scalar.param, Some(scalar.el.span()));
    writer.unit(&mut object, scalar.unit.as_ref());
    if !scalar.states.is_empty() {
        let mut states = List::default();
        for (state, span) in &scalar.states {
            states.push(state.as_str(), Some(*span));
        }
        object.put_list("states", states);
    }
    // A list of lists' bounds nest, a level for each, the outermost
    // first.
    let mut list = None;
    for &(min, max) in argument.list.iter().flatten().rev() {
        let mut level = Object::at(argument.el.span());
        if let Some(min) = min.filter(|min| *min > 0) {
            level.put("min", min, None);
        }
        if let Some(max) = max {
            level.put("max", max, None);
        }
        if let Some(each) = list.take() {
            level.put_object("each", each);
        }
        list = Some(level);
    }
    if let Some(list) = list {
        object.put_object("list", list);
    }
    if let Some(range) = &scalar.range {
        object.put_object("range", range_object(range, scalar.el.span()));
    }
    if let Some((value, span)) = &argument.default {
        object.put("default", value.clone(), Some(*span));
    }
    if let Some((text, span)) = &argument.description {
        object.put("description", text.as_str(), Some(*span));
    }
    object
}

/// An argument's range, at its type.
fn range_object(range: &ArgumentRange, at: Span) -> Object {
    let mut object = Object::at(at);
    match range {
        ArgumentRange::Number(range) => {
            for (key, end) in [("min", range.min), ("max", range.max)] {
                if let Some((value, span)) = end {
                    object.put(key, value, Some(span));
                }
            }
        }
        // A decimal string past ±(2^53 - 1), as the IR writes integers.
        ArgumentRange::Integer(range) => {
            for (key, end) in [("min", range.min), ("max", range.max)] {
                if let Some((value, span)) = end {
                    object.put(key, integer_json(value), Some(span));
                }
            }
        }
    }
    object
}

/// The catalog argument's states a vendor's enumerated type lists, in the
/// catalog's order, each where the vendor lists it, when they're some of
/// its states and not all. Listing them all, the packet accepts every
/// state, as it does without a list; listing one the catalog lacks, the
/// field's own states say so, and validation reports it at the vendor's
/// label.
fn accepted_states<'s>(
    scalar: &'s Scalar<'_>,
    theirs: &mdl::ir::Argument,
) -> Option<Vec<(&'s str, Span)>> {
    if theirs.ty != ParamType::Enum || scalar.states.is_empty() {
        return None;
    }
    if scalar
        .states
        .iter()
        .any(|(label, _)| !theirs.states.contains(label))
    {
        return None;
    }
    let accepted: Vec<(&str, Span)> = theirs
        .states
        .iter()
        .filter_map(|state| {
            scalar
                .states
                .iter()
                .find(|(label, _)| label == state)
                .map(|(label, span)| (label.as_str(), *span))
        })
        .collect();
    (accepted.len() < theirs.states.len()).then_some(accepted)
}

/// Writes entries, knowing the family's byte order and the struct types'
/// names.
struct Writer<'a, 'd> {
    order: Order,
    structs: &'a BTreeMap<TypeId<'d>, StructType<'d>>,
    /// Whether a scalar written spells `signed`, which IR 2.1 has.
    signed: Cell<bool>,
    /// The catalog command packets refer to, when it's another input's.
    refer: Option<&'a Catalog>,
    /// Whether a command packet has limits of its own, which IR 2.2 has.
    limited: Cell<bool>,
    /// Whether one accepts some of an argument's states or requires an
    /// argument, which IR 2.3 has.
    accepts: Cell<bool>,
    /// Whether a length has a size tag inside its buffer, or a terminator
    /// inside a buffer a field gives the length of, which IR 2.5 has.
    buffered: Cell<bool>,
    /// Whether an array's elements are arrays, which IR 2.5 has.
    nested: Cell<bool>,
    /// Whether an entry comes after one that reads to the end of its
    /// packet, which IR 2.5 has.
    trailing: Cell<bool>,
    /// Whether something is written with what the document calls it,
    /// where its name differs, which IR 2.5 has.
    vendor: Cell<bool>,
    /// Whether a command packet has a significance or verifiers, which IR
    /// 2.5 has.
    checks: Cell<bool>,
    /// Whether a scalar is read through a `time` conversion, which IR 2.6
    /// has, as a param or argument it gives is a `time` one.
    timed: Cell<bool>,
    /// Whether an identify key matches a set of values, which IR 2.6 has.
    sets: Cell<bool>,
    /// Whether a checksum names its own byte order, which IR 2.6 has.
    ordered: Cell<bool>,
    /// Whether a bytes field is an identify key or holds a constant,
    /// which IR 2.6 has.
    bytes: Cell<bool>,
    /// Whether a field has an `invalid_when`, which IR 2.6 has.
    marked: Cell<bool>,
    /// Whether a conversion is piecewise, which IR 2.6 has.
    pieced: Cell<bool>,
    /// Whether a unit names one IR 2.0 didn't have: the gauss, which IR
    /// 2.6 has.
    units: Cell<bool>,
}

impl Writer<'_, '_> {
    /// What something is in, if its type gives a unit.
    fn unit(&self, object: &mut Object, unit: Option<&(String, Span)>) {
        if let Some((unit, span)) = unit {
            object.put("unit", unit.as_str(), Some(*span));
            if version_of(unit).is_ok_and(|version| version > IrVersion::V2_0) {
                self.units.set(true);
            }
        }
    }

    /// What the document calls something, where its name differs: its
    /// `vendor_name`, which IR 2.5 has. A name the IR can't take as one
    /// ([`is_vendor_text`]), with a character that doesn't show as itself
    /// or whitespace at its ends, is left out; the rename's warning shows
    /// it.
    fn vendor_name(&self, object: &mut Object, vendor_name: Option<&str>, span: Option<Span>) {
        if let Some(vendor_name) = vendor_name.filter(|name| is_vendor_text(name)) {
            object.put("vendor_name", vendor_name, span);
            self.vendor.set(true);
        }
    }

    /// The `name` an element's own attribute gives, as its vendor's name
    /// where it differs from `name`.
    fn named(&self, object: &mut Object, el: El<'_>, name: &str) {
        let attr = el.attr("name").filter(|attr| attr.value != name);
        self.vendor_name(
            object,
            attr.map(|attr| attr.value),
            attr.map(|attr| attr.span),
        );
    }

    /// Notes a length that needs IR 2.5: a size tag inside a buffer, or a
    /// terminator inside one a field gives the length of.
    fn note_length(&self, length: &Value) {
        let tagged = length.get("leading_size_bits").is_some();
        let field_terminated =
            length.get("kind") == Some(&Value::from("field")) && length.get("terminator").is_some();
        if tagged || field_terminated {
            self.buffered.set(true);
        }
    }

    /// An array's element, at `span`.
    fn element(&self, element: &Element<'_>, span: Span) -> Object {
        let mut object = Object::at(span);
        match element {
            Element::Scalar(scalar) => {
                object.put("kind", "scalar", None);
                self.scalar(&mut object, scalar);
                if let Some(crate::types::Length::Written(length, span)) = &scalar.length {
                    self.note_length(length);
                    object.put("length", length.clone(), Some(*span));
                }
            }
            Element::Struct(ty) => {
                object.put("kind", "struct", None);
                object.put("name", self.type_name(ty), None);
            }
            Element::Array(inner) => {
                self.nested.set(true);
                object.put("kind", "array", None);
                object.put("count", inner.count.0.clone(), Some(inner.count.1));
                object.put_object("element", self.element(&inner.element, span));
            }
        }
        object
    }

    /// A value an identify key names: an integer as the IR writes one, or
    /// a bytes field's bytes in lowercase hex, which IR 2.6 has.
    fn key_value(&self, value: &KeyValue) -> Value {
        match value {
            KeyValue::Integer(value) => integer_json(*value),
            KeyValue::Bytes(bytes) => {
                self.bytes.set(true);
                Value::String(hex(bytes))
            }
        }
    }

    /// Notes a packet with an entry after one that reads to its end, which
    /// is IR 2.5.
    fn note_trailing(&self, entries: &[Entry<'_>]) {
        let to_the_end = |entry: &Entry<'_>| match entry {
            Entry::Field(field) => field
                .length
                .as_ref()
                .is_some_and(|(length, _)| length["kind"] == "remaining"),
            _ => false,
        };
        let before_last = entries.split_last().map_or(&[][..], |(_, before)| before);
        if before_last.iter().any(to_the_end) {
            self.trailing.set(true);
        }
    }

    fn packet(&self, packet: &Packet<'_>) -> Object {
        let mut object = Object::at(packet.el.span());
        object.put(
            "name",
            packet.name.as_str(),
            packet.el.attr("name").map(|a| a.span),
        );
        self.named(&mut object, packet.el, &packet.name);
        if !packet.identify.is_empty() {
            let mut identify = Object::default();
            for (key, (matched, span)) in &packet.identify {
                // A set of values is written as `decoding.md` §4 spells it.
                let mut set = Object::at(*span);
                match matched {
                    Matched::Is(value) => {
                        identify.put(key, self.key_value(value), Some(*span));
                        continue;
                    }
                    Matched::In(values) => {
                        set.put("kind", "in", None);
                        let mut list = List::default();
                        for value in values {
                            list.push(self.key_value(value), None);
                        }
                        set.put_list("values", list);
                    }
                    Matched::Ne(value) => {
                        set.put("kind", "ne", None);
                        set.put("value", self.key_value(value), None);
                    }
                    Matched::Range { min, max } => {
                        set.put("kind", "range", None);
                        if let Some(min) = min {
                            set.put("min", integer_json(*min), None);
                        }
                        if let Some(max) = max {
                            set.put("max", integer_json(*max), None);
                        }
                    }
                }
                self.sets.set(true);
                identify.put_object(key, set);
            }
            object.put_object("identify", identify);
        }
        if let Some((field, span)) = &packet.time_field {
            object.put("time_field", field.as_str(), Some(*span));
        }
        self.note_trailing(&packet.entries);
        object.put_list("entries", self.validated(&packet.entries, &packet.validity));
        if !packet.composites.is_empty() {
            let mut composites = List::default();
            for composite in &packet.composites {
                let (frame, frame_span) = composite.frame;
                let mut written = Object::at(frame_span);
                let (canonical, canonical_span) = &composite.canonical;
                written.put("canonical", canonical.as_str(), Some(*canonical_span));
                written.put("frame", frame.as_str(), Some(frame_span));
                let mut members = List::default();
                for (member, span) in &composite.members {
                    members.push(member.as_str(), Some(*span));
                }
                written.put_list("members", members);
                composites.push_object(written);
            }
            object.put_list("composites", composites);
        }
        object
    }

    fn command(&self, command: &Command<'_>) -> Object {
        let mut object = Object::at(command.el.span());
        object.put(
            "name",
            command.name.as_str(),
            command.el.attr("name").map(|a| a.span),
        );
        self.named(&mut object, command.el, &command.name);
        object.put(
            "canonical",
            command.canonical.0.as_str(),
            Some(command.canonical.1),
        );
        if command.referred
            && let Some(catalog) = self.refer
            && let Some(arguments) = self.packet_arguments(command, catalog)
        {
            object.put_object("arguments", arguments);
        }
        if let Some(significance) = &command.significance {
            self.checks.set(true);
            object.put_object("significance", significance.clone());
        }
        if !command.verifiers.is_empty() {
            self.checks.set(true);
            let mut verifiers = List::default();
            for verifier in &command.verifiers {
                let mut body = verifier.body.clone();
                if let Some((name, span)) = &verifier.name {
                    body.put("name", name.as_str(), Some(*span));
                }
                verifiers.push_object(body);
            }
            object.put_list("verifiers", verifiers);
        }
        if !command.entries.is_empty() {
            self.note_trailing(&command.entries);
            object.put_list("entries", self.entries(&command.entries));
        }
        object
    }

    /// What a referring import's command packet accepts of its
    /// arguments, by name: what the vendor says beyond the owner's
    /// catalog. An argument type's stated range and its initial value are
    /// the packet's own range and default (IR 2.2), in the type's unit
    /// where that isn't the catalog argument's; an enumerated type that
    /// lists some of the catalog argument's states gives the states the
    /// packet accepts; and an argument with no initial value is required
    /// where the catalog's has a default, as Yamcs requires a value for it
    /// (both IR 2.3). `None` when no argument needs any. A range worked
    /// out from the encoding isn't one: validation checks the catalog's
    /// against what each field holds anyway.
    fn packet_arguments(&self, command: &Command<'_>, catalog: &Catalog) -> Option<Object> {
        let cataloged = catalog.commands.get(&command.canonical.0);
        let mut arguments = Object::at(command.el.span());
        let mut any = false;
        for argument in &command.arguments {
            let theirs = cataloged.and_then(|cataloged| {
                cataloged
                    .arguments
                    .iter()
                    .find(|theirs| theirs.name == argument.name.0)
            });
            let scalar = &argument.scalar;
            let range = scalar
                .stated
                .as_ref()
                .map(|range| range_object(range, scalar.el.span()));
            let values = range.is_some() || argument.default.is_some();
            let states = theirs.and_then(|theirs| accepted_states(scalar, theirs));
            let required =
                argument.default.is_none() && theirs.is_some_and(|theirs| theirs.default.is_some());
            if !values && states.is_none() && !required {
                continue;
            }
            let mut object = Object::at(argument.el.span());
            // Without a unit, a packet's limits are in the catalog
            // argument's, so that one isn't written.
            let own = theirs.and_then(|theirs| theirs.unit.as_deref());
            let unit = scalar
                .unit
                .as_ref()
                .filter(|(unit, _)| values && own != Some(unit.as_str()));
            self.unit(&mut object, unit);
            if let Some(range) = range {
                object.put_object("range", range);
            }
            if let Some((value, span)) = &argument.default {
                object.put("default", value.clone(), Some(*span));
            }
            if let Some(states) = states {
                let mut list = List::default();
                for (state, span) in states {
                    list.push(state, Some(span));
                }
                object.put_list("states", list);
                self.accepts.set(true);
            }
            if required {
                object.put("required", true, Some(argument.el.span()));
                self.accepts.set(true);
            }
            arguments.put_object(&argument.name.0, object);
            any = true;
        }
        if any {
            self.limited.set(true);
        }
        any.then_some(arguments)
    }

    fn entries(&self, entries: &[Entry<'_>]) -> List {
        let mut list = List::default();
        for entry in entries {
            list.push_object(self.entry(entry));
        }
        list
    }

    /// A packet's or embedded container's entries, each field with the
    /// raw values, or the condition, under which it has no reading: its
    /// parameter's ValidityCondition (§5).
    fn validated(&self, entries: &[Entry<'_>], validity: &BTreeMap<usize, Validity>) -> List {
        let mut list = List::default();
        for (index, entry) in entries.iter().enumerate() {
            let mut object = self.entry(entry);
            match validity.get(&index) {
                Some(Validity::Sentinels(values)) => {
                    let mut invalid = List::default();
                    for (value, span) in values {
                        invalid.push(integer_json(*value), Some(*span));
                    }
                    object.put_list("invalid", invalid);
                }
                Some(Validity::When(condition, _)) => {
                    self.marked.set(true);
                    object.put_object("invalid_when", condition.clone());
                }
                None => {}
            }
            list.push_object(object);
        }
        list
    }

    fn type_name(&self, ty: &TypeId<'_>) -> String {
        self.structs
            .get(ty)
            .map(|t| t.name.clone())
            .unwrap_or_default()
    }

    fn entry(&self, entry: &Entry<'_>) -> Object {
        match entry {
            Entry::Padding { bits, span, when } => {
                let mut object = Object::at(*span);
                object.put("kind", "padding", None);
                object.put("size_bits", *bits, Some(*span));
                if let Some(when) = when {
                    object.put_object("when", when.clone());
                }
                object
            }
            Entry::Field(field) => {
                let mut object = Object::at(field.span);
                object.put("kind", "field", None);
                object.put("name", field.name.as_str(), None);
                self.vendor_name(&mut object, field.vendor_name.as_deref(), None);
                if let Some((bits, span)) = field.offset {
                    object.put("offset_bits", bits, Some(span));
                }
                self.scalar(&mut object, &field.scalar);
                if let Some((length, span)) = &field.length {
                    self.note_length(length);
                    object.put("length", length.clone(), Some(*span));
                }
                if let Some((canonical, span)) = &field.canonical {
                    object.put("canonical", canonical.as_str(), Some(*span));
                }
                if let Some((argument, span)) = &field.argument {
                    object.put("argument", argument.as_str(), Some(*span));
                }
                if let Some((value, span)) = &field.value {
                    if field.scalar.ty.0 == "bytes" {
                        self.bytes.set(true);
                    }
                    object.put("value", value.clone(), Some(*span));
                }
                if let Some(when) = &field.when {
                    object.put_object("when", when.clone());
                }
                object
            }
            Entry::Array(array) => {
                let mut object = Object::at(array.span);
                object.put("kind", "array", None);
                object.put("name", array.name.as_str(), None);
                self.vendor_name(&mut object, array.vendor_name.as_deref(), None);
                if let Some((bits, span)) = array.offset {
                    object.put("offset_bits", bits, Some(span));
                }
                object.put("count", array.count.0.clone(), Some(array.count.1));
                object.put_object("element", self.element(&array.element, array.span));
                if let Some((canonical, span)) = &array.canonical {
                    object.put("canonical", canonical.as_str(), Some(*span));
                }
                if let Some((argument, span)) = &array.argument {
                    object.put("argument", argument.as_str(), Some(*span));
                }
                if let Some(when) = &array.when {
                    object.put_object("when", when.clone());
                }
                object
            }
            Entry::Struct(inner) => {
                let mut object = Object::at(inner.span);
                object.put("kind", "struct", None);
                object.put("name", inner.name.as_str(), None);
                self.vendor_name(&mut object, inner.vendor_name.as_deref(), None);
                if let Some((bits, span)) = inner.offset {
                    object.put("offset_bits", bits, Some(span));
                }
                object.put("struct", self.type_name(&inner.ty), None);
                if let Some(when) = &inner.when {
                    object.put_object("when", when.clone());
                }
                object
            }
            Entry::Checksum(checksum) => {
                let mut object = Object::at(checksum.span);
                object.put("kind", "checksum", None);
                object.put("name", checksum.name.as_str(), None);
                self.vendor_name(&mut object, checksum.vendor_name.as_deref(), None);
                if let Some((bits, span)) = checksum.offset {
                    object.put("offset_bits", bits, Some(span));
                }
                if let Some((bits, span)) = checksum.from_bits {
                    object.put("from_bits", bits, Some(span));
                }
                object.put(
                    "algorithm",
                    checksum.algorithm.clone(),
                    Some(checksum.check),
                );
                // A check in the other byte order from its family's names
                // its own, as a field does; one of a byte has none.
                if let Some((own, span)) = checksum.scalar.order
                    && own != self.order
                {
                    object.put("byte_order", own.as_str(), Some(span));
                    self.ordered.set(true);
                }
                object
            }
        }
    }

    /// What a field and a scalar element share: type, size, byte order,
    /// text, conversion and unit.
    fn scalar(&self, object: &mut Object, scalar: &Scalar<'_>) {
        object.put("type", scalar.ty.0, Some(scalar.ty.1));
        if let Some((bits, span)) = scalar.size_bits {
            object.put("size_bits", bits, Some(span));
        }
        if let Some((own, span)) = scalar.order
            && own != self.order
        {
            object.put("byte_order", own.as_str(), Some(span));
        }
        if let Some((form, span)) = scalar.signed {
            object.put("signed", form, Some(span));
            self.signed.set(true);
        }
        if let Some((text, span)) = scalar.text {
            object.put("text", text, Some(span));
        }
        if let Some(conversion) = &scalar.conversion {
            object.put_object("conversion", conversion.clone());
            if scalar.param == "time" {
                self.timed.set(true);
            }
            if conversion.is_kind("piecewise") {
                self.pieced.set(true);
            }
        }
        if let Some(inverse) = &scalar.inverse {
            object.put_object("inverse", inverse.clone());
        }
        self.unit(object, scalar.unit.as_ref());
    }
}
