//! The set's event time (§4.2, `decoding.md` §8): which absolute time
//! parameter is the time stamp a packet's event time is read from, and the
//! time source that reads it.
//!
//! A set has one time source. A `cuc` one reads every packet at one
//! position, so each packet holds the time code there; an `elapsed` one
//! reads each packet's `time_field`, a field at its top level, always
//! there. The parameter is a time like any other besides, through its
//! field's `time` conversion. One whose count no conversion says is a
//! field of its raw count, which maps to no param, and the import says so.

use std::collections::BTreeMap;

use mdl::ir::Set;
use mdl::layout::static_offsets;
use mdl::source::Span;
use serde_json::Value;

use super::{Element, Entry, Import, Packet, ParamKey};
use crate::Code;
use crate::out::Object;
use crate::time::{AbsoluteTime, Counted, Reading};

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

/// Each entry's static position, packet by packet, in a set written out
/// before its event time is worked out; `None` if it can't be read.
pub(super) fn written_offsets(bundle: &Value) -> Option<Vec<Vec<Option<u64>>>> {
    let set: Set = serde_json::from_value(bundle.get("sets")?.get(0)?.clone()).ok()?;
    Some(
        set.packets
            .iter()
            .map(|packet| static_offsets(&set, &packet.entries))
            .collect(),
    )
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
    /// parameter the packets hold or the options name, each packet's
    /// `time_field` set where it's a count. `offsets` are each packet's
    /// entries' static positions. An absolute time parameter that's only a
    /// raw count is reported, whichever it is. `None` after an options
    /// error.
    pub(super) fn event_time(
        &mut self,
        time_parameter: Option<&str>,
        packets: &mut [Packet<'d>],
        held: BTreeMap<ParamKey<'d>, Held>,
        offsets: Option<&[Vec<Option<u64>>]>,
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
        let mut time = None;
        for (key, item) in &held {
            let path = self.describe(key);
            let counted = match &item.time.counted {
                Ok(counted) => counted,
                Err(why) => {
                    self.report.warning(
                        Code::Differs,
                        item.span,
                        format!(
                            "absolute time parameter {path} isn't read as a time: {why}; its \
                             fields hold its raw count, which maps to no param"
                        ),
                    );
                    continue;
                }
            };
            if chosen.as_ref() != Some(key) {
                continue;
            }
            match self.read_as(counted, item, packets, offsets, &path) {
                Ok(object) => time = Some(object),
                Err(why) => self.report.warning(
                    Code::Differs,
                    item.span,
                    format!(
                        "absolute time parameter {path} isn't the set's event time: {why}; its \
                         values are times all the same, and packets are timed by when they \
                         arrive"
                    ),
                ),
            }
        }
        Some(time)
    }

    /// The time source that reads `item`, the event time, as the IR writes
    /// it, with each packet's time field set; or why none can read it.
    fn read_as(
        &mut self,
        counted: &Counted,
        item: &Held,
        packets: &mut [Packet<'d>],
        offsets: Option<&[Vec<Option<u64>>]>,
        path: &str,
    ) -> Result<Object, String> {
        let mut object = Object::at(item.time.span);
        match counted.reading.clone()? {
            Reading::Cuc { coarse, fine } => {
                let offset = time_code(item, packets, offsets)?;
                object.put("kind", "cuc", None);
                object.put("offset_bits", offset, None);
                object.put("coarse_bytes", coarse, None);
                object.put("fine_bytes", fine, None);
            }
            Reading::Elapsed => {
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
                object.put("unit", counted.step.unit, None);
            }
        }
        object.put("epoch", counted.epoch.as_str(), None);
        object.put("scale", counted.scale, None);
        Ok(object)
    }
}

/// The one position a CUC time code is at in every packet: each holds it
/// at its top level, always there, at the same static position, on a byte.
/// Or why it isn't.
fn time_code(
    item: &Held,
    packets: &[Packet<'_>],
    offsets: Option<&[Vec<Option<u64>>]>,
) -> Result<u64, String> {
    if let Some(Place::Struct(ty)) = item.places.iter().find(|p| matches!(p, Place::Struct(_))) {
        return Err(format!(
            "it's a CUC time code, which is read at one position in every packet, and struct \
             type {ty} holds it"
        ));
    }
    let offsets = offsets.ok_or("its positions in the packets can't be worked out")?;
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
                "it's a CUC time code, read from every packet, and packet {name} holds it under \
                 a condition"
            ));
        }
        let Some(at) = offsets
            .get(p)
            .and_then(|entries| entries.get(entry))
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
                    "it's a CUC time code, read at one position in every packet, and it's at bit \
                     {first} in packet {first_name} but bit {at} in packet {name}"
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
