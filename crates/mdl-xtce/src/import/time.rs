//! The set's event time (§4, `decoding.md` §8): which absolute time
//! parameter is the time stamp a packet's event time is read from, and the
//! time source that reads it.
//!
//! A set has one time source. A `cuc` one reads every packet at one
//! position, so each packet holds the time code there, which becomes
//! padding the source reads; an `elapsed` one reads each packet's
//! `time_field`, a field at its top level, always there. An absolute time
//! parameter that isn't the event time, or that no time source can read,
//! is a field of its raw count, which maps to no param, and the import
//! says so.

use std::collections::BTreeMap;

use mdl::ir::{self, ByteLength, Condition, Count, Set};
use mdl::layout::static_offsets;
use mdl::source::Span;
use serde_json::Value;

use super::{Element, Entry, Import, Packet, ParamKey};
use crate::Code;
use crate::out::Object;
use crate::time::{AbsoluteTime, Reading, TimeSource};

/// Where an absolute time parameter is read.
pub(super) enum Place {
    /// Entry `entry` of packet `packet`, at its top level.
    Top {
        packet: usize,
        entry: usize,
        conditional: bool,
    },
    /// A field of this struct type.
    Struct(String),
    /// The elements of an array.
    Element,
}

/// An absolute time parameter (or member) the packets hold: its type,
/// where it's read, and the first entry that reads it.
pub(super) struct Held {
    time: AbsoluteTime,
    places: Vec<Place>,
    span: Span,
}

impl Held {
    /// Whether a field reads it, so it can be an event time.
    fn in_a_field(&self, key: &ParamKey<'_>) -> bool {
        key.2.is_empty()
            && self
                .places
                .iter()
                .any(|place| matches!(place, Place::Top { .. } | Place::Struct(_)))
    }
}

/// A packet as the set written out before its event time is worked out
/// has it.
pub(super) struct Written {
    /// Each entry's static position.
    offsets: Vec<Option<u64>>,
    /// Each field an entry reads by name, with the first entry that reads
    /// it: `Count's condition`, `Data's count`, `Label's length`.
    readers: BTreeMap<String, String>,
}

/// Each packet of a set written out before its event time is worked out;
/// `None` if it can't be read.
pub(super) fn written_packets(bundle: &Value) -> Option<Vec<Written>> {
    let set: Set = serde_json::from_value(bundle.get("sets")?.get(0)?.clone()).ok()?;
    Some(
        set.packets
            .iter()
            .map(|packet| Written {
                offsets: static_offsets(&set, &packet.entries),
                readers: readers(&packet.entries),
            })
            .collect(),
    )
}

/// What the entries of a container read by name: the fields their
/// conditions compare, and those that give a string's or a binary's
/// length or an array's count, each with the first entry that reads it.
fn readers(entries: &[ir::Entry]) -> BTreeMap<String, String> {
    let mut readers = BTreeMap::new();
    for entry in entries {
        let (name, when) = match entry {
            ir::Entry::Field(field) => (field.name.as_str(), field.when.as_ref()),
            ir::Entry::Array(array) => (array.name.as_str(), array.when.as_ref()),
            ir::Entry::Struct(inner) => (inner.name.as_str(), inner.when.as_ref()),
            ir::Entry::Padding(padding) => ("a padding entry", padding.when.as_ref()),
            _ => continue,
        };
        let mut read = Vec::new();
        if let Some(when) = when {
            compared(when, &mut read);
        }
        let mut note = |fields: Vec<&str>, what: &str| {
            for field in fields {
                readers
                    .entry(field.to_string())
                    .or_insert_with(|| format!("{name}'s {what}"));
            }
        };
        note(read, "condition");
        match entry {
            ir::Entry::Field(field) => {
                if let Some(ByteLength::Field { from, .. }) = &field.length {
                    note(vec![from.field.as_str()], "length");
                }
            }
            ir::Entry::Array(array) => {
                let counted = array
                    .counts()
                    .into_iter()
                    .filter_map(|count| match count {
                        Some(Count::Field(from)) => Some(from.field.as_str()),
                        _ => None,
                    })
                    .collect();
                note(counted, "count");
            }
            _ => {}
        }
    }
    readers
}

/// The fields `condition` compares, added to `fields`.
fn compared<'c>(condition: &'c Condition, fields: &mut Vec<&'c str>) {
    match condition {
        Condition::Compare { field, .. } | Condition::In { field, .. } => fields.push(field),
        Condition::All { conditions, .. } | Condition::Any { conditions, .. } => {
            for inner in conditions {
                compared(inner, fields);
            }
        }
        Condition::Not { condition, .. } => compared(condition, fields),
        _ => {}
    }
}

/// Names joined for a message: `A`, `A and B`, `A, B and C`.
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

impl<'d> Import<'d, '_> {
    /// The absolute time parameters the packets hold, each where it's read.
    pub(super) fn held_times(&self, packets: &[Packet<'d>]) -> BTreeMap<ParamKey<'d>, Held> {
        let mut held: BTreeMap<ParamKey<'d>, Held> = BTreeMap::new();
        let mut note =
            |key: &Option<ParamKey<'d>>, time: &Option<Box<AbsoluteTime>>, span, place| {
                if let (Some(key), Some(time)) = (key, time) {
                    held.entry(key.clone())
                        .or_insert_with(|| Held {
                            time: time.as_ref().clone(),
                            places: Vec::new(),
                            span,
                        })
                        .places
                        .push(place);
                }
            };
        let element_time = |element: &Element<'d>| match element.innermost() {
            Element::Scalar(scalar) => scalar.time.clone(),
            _ => None,
        };
        for (p, packet) in packets.iter().enumerate() {
            for (e, entry) in packet.entries.iter().enumerate() {
                match entry {
                    Entry::Field(field) => {
                        let place = Place::Top {
                            packet: p,
                            entry: e,
                            conditional: field.when.is_some(),
                        };
                        note(&field.key, &field.scalar.time, field.span, place);
                    }
                    Entry::Array(array) => {
                        let time = element_time(&array.element);
                        note(&array.key, &time, array.span, Place::Element);
                    }
                    _ => {}
                }
            }
        }
        for ty in self.structs.values() {
            for entry in &ty.entries {
                match entry {
                    Entry::Field(field) => {
                        let place = Place::Struct(ty.name.clone());
                        note(&field.key, &field.scalar.time, field.span, place);
                    }
                    Entry::Array(array) => {
                        let time = element_time(&array.element);
                        note(&array.key, &time, array.span, Place::Element);
                    }
                    _ => {}
                }
            }
        }
        held
    }

    /// The set's event time, as the IR writes it, from the absolute time
    /// parameter the packets hold or the options name: each packet's
    /// `time_field` set, or its time code made padding. `written` is each
    /// packet as the set written out without its event time has it. Every
    /// other absolute time parameter is reported as a raw count. `None`
    /// after an options error.
    pub(super) fn event_time(
        &mut self,
        time_parameter: Option<&str>,
        packets: &mut [Packet<'d>],
        held: BTreeMap<ParamKey<'d>, Held>,
        written: Option<&[Written]>,
    ) -> Option<Option<Object>> {
        let candidates: Vec<&ParamKey<'d>> = held
            .iter()
            .filter(|(key, held)| held.in_a_field(key))
            .map(|(key, _)| key)
            .collect();
        let paths = |keys: &[&ParamKey<'d>]| -> Vec<String> {
            keys.iter().map(|key| self.describe(key)).collect()
        };
        let chosen: Option<ParamKey<'d>> = match time_parameter {
            Some(name) => {
                let matching: Vec<&ParamKey<'d>> = candidates
                    .iter()
                    .filter(|key| self.describe(key) == name || key.1 == name)
                    .copied()
                    .collect();
                match matching.as_slice() {
                    [one] => Some((*one).clone()),
                    [] => {
                        let holds = match candidates.as_slice() {
                            [] => "they hold none a field reads".to_string(),
                            some => format!("they hold {}", listed(&paths(some))),
                        };
                        self.option_error(format!(
                            "time_parameter names {name}, which no packet holds as an absolute \
                             time parameter a field reads; {holds}"
                        ));
                        return None;
                    }
                    several => {
                        self.option_error(format!(
                            "time_parameter names {name}, which several absolute time \
                             parameters are named: {}; give the path of the one that's the \
                             event time",
                            listed(&paths(several))
                        ));
                        return None;
                    }
                }
            }
            None => match candidates.as_slice() {
                [] => None,
                [one] => Some((*one).clone()),
                several => {
                    self.option_error(format!(
                        "the packets hold absolute time parameters {}, and a set has one event \
                         time: name the one it is with time_parameter",
                        listed(&paths(several))
                    ));
                    return None;
                }
            },
        };
        let chosen_path = chosen.as_ref().map(|key| self.describe(key));
        let mut time = None;
        for (key, item) in &held {
            let path = self.describe(key);
            if chosen.as_ref() == Some(key) {
                let source = match &item.time.source {
                    Ok(source) => self.read_as(source, item, packets, written, &path),
                    Err(why) => Err(why.clone()),
                };
                match source {
                    Ok(object) => time = Some(object),
                    Err(why) => self.report.warning(
                        Code::Differs,
                        item.span,
                        format!(
                            "absolute time parameter {path} isn't the set's event time: {why}; \
                             its fields hold its raw count, which maps to no param"
                        ),
                    ),
                }
                continue;
            }
            let why = if !key.2.is_empty() {
                "it's a member of an aggregate, and a set's event time is read from a \
                 parameter"
                    .to_string()
            } else if item
                .places
                .iter()
                .all(|place| matches!(place, Place::Element))
            {
                "it's an array's elements, and a set's event time is read from a field".to_string()
            } else {
                match &chosen_path {
                    Some(chosen) => format!("the set's event time is {chosen}"),
                    None => "the set has no event time".to_string(),
                }
            };
            self.report.warning(
                Code::Differs,
                item.span,
                format!(
                    "absolute time parameter {path} isn't read as a time: {why}; its fields \
                     hold its raw count, which maps to no param"
                ),
            );
        }
        Some(time)
    }

    /// The time source that reads `item`, the event time, as the IR writes
    /// it, with each packet's time field set or time code made padding; or
    /// why none can read it.
    fn read_as(
        &mut self,
        source: &TimeSource,
        item: &Held,
        packets: &mut [Packet<'d>],
        written: Option<&[Written]>,
        path: &str,
    ) -> Result<Object, String> {
        let mut object = Object::at(item.time.span);
        match source.reading {
            Reading::Cuc { coarse, fine } => {
                let offset = self.time_code(item, packets, written)?;
                let bits = 8 * (u32::from(coarse) + u32::from(fine));
                for place in &item.places {
                    if let Place::Top { packet, entry, .. } = place
                        && let Some(slot) = packets
                            .get_mut(*packet)
                            .and_then(|packet| packet.entries.get_mut(*entry))
                    {
                        let span = slot.span().unwrap_or(item.span);
                        // Placed where the field was, so what follows stays
                        // where it was too.
                        let offset = match slot {
                            Entry::Field(field) => field.offset,
                            _ => None,
                        };
                        *slot = Entry::Padding {
                            bits,
                            span,
                            offset,
                            when: None,
                        };
                    }
                }
                object.put("kind", "cuc", None);
                object.put("offset_bits", offset, None);
                object.put("coarse_bytes", coarse, None);
                object.put("fine_bytes", fine, None);
            }
            Reading::Count { unit } => {
                // Said only once the time source stands: without one, every
                // packet is timed by when it arrives, which the caller says.
                let mut by_arrival = Vec::new();
                let mut timed = 0;
                for place in &item.places {
                    match place {
                        Place::Top {
                            packet,
                            entry,
                            conditional: false,
                        } => {
                            let Some(packet) = packets.get_mut(*packet) else {
                                continue;
                            };
                            let Some(Entry::Field(field)) = packet.entries.get(*entry) else {
                                continue;
                            };
                            if packet.time_field.is_none() {
                                packet.time_field = Some((field.name.clone(), field.span));
                                timed += 1;
                            }
                        }
                        Place::Top {
                            packet,
                            conditional: true,
                            ..
                        } => {
                            let name = packets.get(*packet).map_or("", |p| p.name.as_str());
                            by_arrival.push(format!(
                                "packet {name} holds event time {path} under a condition, and a \
                                 packet's event time is read from a field always there, so its \
                                 event time is when it arrives"
                            ));
                        }
                        Place::Struct(ty) => by_arrival.push(format!(
                            "struct type {ty} holds event time {path}, and a packet's event time \
                             is read from a field at its top level, so a packet that holds it \
                             only there is timed by when it arrives"
                        )),
                        Place::Element => {}
                    }
                }
                if timed == 0 {
                    return Err(
                        "no packet holds it in a field at its top level, always there".to_string(),
                    );
                }
                for message in by_arrival {
                    self.report.warning(Code::Differs, item.span, message);
                }
                object.put("kind", "elapsed", None);
                object.put("unit", unit, None);
            }
        }
        object.put("epoch", source.epoch.as_str(), None);
        object.put("scale", source.scale, None);
        Ok(object)
    }

    /// The one position a CUC time code is at in every packet: each holds
    /// it at its top level, always there, at the same static position, on
    /// a byte, is told apart by something else, and reads it nowhere else,
    /// since its field becomes padding. Or why it isn't.
    fn time_code(
        &self,
        item: &Held,
        packets: &[Packet<'d>],
        written: Option<&[Written]>,
    ) -> Result<u64, String> {
        if let Some(Place::Struct(ty)) = item.places.iter().find(|p| matches!(p, Place::Struct(_)))
        {
            return Err(format!(
                "it's a CUC time code, which is read at one position in every packet, and struct \
                 type {ty} holds it"
            ));
        }
        let written = written.ok_or("its positions in the packets can't be worked out")?;
        let mut found: Option<(u64, &str)> = None;
        for (p, packet) in packets.iter().enumerate() {
            let name = packet.name.as_str();
            let place = item.places.iter().find_map(|place| match place {
                Place::Top {
                    packet,
                    entry,
                    conditional,
                } if *packet == p => Some((*entry, *conditional)),
                _ => None,
            });
            let Some((entry, conditional)) = place else {
                return Err(format!(
                    "it's a CUC time code, which is read at one position in every packet, and \
                     packet {name} doesn't hold it"
                ));
            };
            if conditional {
                return Err(format!(
                    "it's a CUC time code, read from every packet, and packet {name} holds it \
                     under a condition"
                ));
            }
            let row = written.get(p);
            if let Some(Entry::Field(field)) = packet.entries.get(entry) {
                if packet.identify.contains_key(&field.name) {
                    return Err(format!(
                        "it's a CUC time code, whose bits are no field's, and packet {name} is \
                         told apart by it"
                    ));
                }
                if let Some(reader) = row.and_then(|row| row.readers.get(&field.name)) {
                    return Err(format!(
                        "it's a CUC time code, whose bits are no field's, and in packet {name} \
                         {reader} reads it"
                    ));
                }
            }
            let Some(at) = row
                .and_then(|row| row.offsets.get(entry))
                .copied()
                .flatten()
            else {
                return Err(format!(
                    "it's a CUC time code, read at one position in every packet, and in packet \
                     {name} its position depends on what comes before it"
                ));
            };
            match found {
                None => found = Some((at, name)),
                Some((first, first_name)) if first != at => {
                    return Err(format!(
                        "it's a CUC time code, read at one position in every packet, and it's \
                         at bit {first} in packet {first_name} but bit {at} in packet {name}"
                    ));
                }
                Some(_) => {}
            }
        }
        let (at, _) = found.ok_or("no packet holds it")?;
        if !at.is_multiple_of(8) {
            return Err(format!(
                "it's a CUC time code, which starts on a byte, and it starts at bit {at}"
            ));
        }
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn readers_are_conditions_lengths_and_counts() {
        let entries: Vec<ir::Entry> = serde_json::from_value(json!([
            { "kind": "field", "name": "n", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "len", "type": "uint", "size_bits": 8 },
            { "kind": "field", "name": "label", "type": "string",
              "length": { "kind": "field", "field": "len" } },
            { "kind": "padding", "size_bits": 8,
              "when": { "kind": "not", "condition":
                { "kind": "any", "conditions": [
                  { "kind": "compare", "field": "a", "op": "eq", "value": 1 },
                  { "kind": "all", "conditions": [
                    { "kind": "in", "field": "b", "values": [1, 2] },
                    { "kind": "compare", "field": "n", "op": "eq", "value": 1 }
                  ] }
                ] } } },
            { "kind": "array", "name": "grid", "count": { "kind": "fixed", "count": 2 },
              "element": { "kind": "array", "count": { "kind": "field", "field": "m" },
                           "element": { "kind": "scalar", "type": "uint", "size_bits": 8 } },
              "when": { "kind": "compare", "field": "n", "op": "eq", "value": 2 } }
        ]))
        .unwrap();
        let shown: Vec<(String, String)> = readers(&entries).into_iter().collect();
        let expected = [
            ("a", "a padding entry's condition"),
            ("b", "a padding entry's condition"),
            ("len", "label's length"),
            ("m", "grid's count"),
            ("n", "a padding entry's condition"),
        ];
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(field, reader)| (field.to_string(), reader.to_string()))
            .collect();
        assert_eq!(shown, expected);
    }
}
