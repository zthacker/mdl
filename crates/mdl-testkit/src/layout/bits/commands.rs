//! Command packets laid out as bits (`spec/encoding.md` §4, §7), in the
//! orders and with the aligns the telemetry layouts have: constants and
//! arguments of any width, bytes, and arrays whose records end wherever
//! their last bit does or on the byte an align takes them to. A packet is
//! told apart by its first field and names its target in the second, where
//! the telemetry layouts have their id and alias.
//!
//! Arguments go into their fields as they are: the layouts of
//! `layout::command` cover conversions, lengths and the rest, and here it's
//! the places that are new. Requests that are refused leave something out or give a
//! value one past what its bits hold. Damaged payloads are cut anywhere,
//! or hold another id, or a constant with one bit changed.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Map, Value, json};

use super::{
    Bits, Catalog, Count, Draw, Each, Element, Entry, Filler, ID, Keyed, Laid, NODE, Namer, Node,
    Num, Number, Order, Shape, Values, Written, assemble, draw, exact_end, header, header_bits,
    header_values, orders, seeds,
};
use crate::layout::command::{
    Arg, Commands, Decoded, Encoding, Fault, Garbled, GarbledKind, Given, Refused, RefusedKind,
    Request, Stage, Target,
};
use crate::layout::{Raw, integer_json};

const SET: &str = "fam_v1";

/// What's drawn, as a command can hold it: an array of one record for a
/// struct, at least one element in an array, and an argument wherever a
/// constant can't be (a float, an array of numbers).
fn encodable(draw: Draw) -> Draw {
    let argument = |number: Number| Number {
        mapped: true,
        ..number
    };
    let records = |draws: Vec<Draw>| Each::Struct(draws.into_iter().map(encodable).collect());
    let shape = match draw.shape {
        Shape::Number(number) if matches!(number.kind, Num::Float(_)) => {
            Shape::Number(argument(number))
        }
        Shape::Struct(draws) => Shape::Array(1, None, Box::new(records(draws))),
        Shape::Array(count, field, each) => {
            let each = match *each {
                Each::Number(number) => Each::Number(argument(number)),
                Each::Struct(draws) => records(draws),
            };
            Shape::Array(count.max(1), field, Box::new(each))
        }
        shape => shape,
    };
    Draw { shape, ..draw }
}

/// The numbers of a packet that are constants, and the values `words` give
/// them, by the prefix its arguments' names have and their own. What's
/// neither a constant nor an argument counts an array's elements.
fn constants(holder: &str, entries: &[Entry], words: &mut impl Iterator<Item = u64>) -> Values {
    let counts: Vec<&String> = entries
        .iter()
        .filter_map(|entry| match &entry.node {
            Node::Array(_, Count::Field { name, .. }, _) => Some(name),
            _ => None,
        })
        .collect();
    let mut found = Values::new();
    for entry in entries {
        match &entry.node {
            Node::Number(name, number)
                if !number.mapped && ![ID, NODE].contains(&name.as_str()) =>
            {
                if !counts.contains(&name) {
                    let of = (holder.to_string(), name.clone());
                    found.insert(of, words.next().unwrap_or(0));
                }
            }
            Node::Array(_, _, Element::Struct(ty)) => {
                found.extend(constants(&ty.name, &ty.entries, words));
            }
            _ => {}
        }
    }
    found
}

/// An argument's name: its container's prefix, then its field's or array's.
fn argument(holder: &str, name: &str) -> String {
    format!("{holder}_{name}")
}

/// The arguments a command's entries take, as they're written, and the
/// constants they hold.
pub(super) struct Arguments<'a> {
    constants: &'a Values,
    catalog: &'a mut Vec<Value>,
    /// The count of the array whose elements are being written.
    pub(super) list: Option<Count>,
}

impl Arguments<'_> {
    pub(super) fn number(&mut self, number: Number, holder: &str, name: &str) -> Keyed {
        let of = (holder.to_string(), name.to_string());
        if number.mapped {
            let range = span(number.kind)
                .map(|(low, high)| json!({ "min": integer_json(low), "max": integer_json(high) }));
            return Some(("argument", self.add(&of, number.kind.param(), range)));
        }
        if name == NODE {
            return Some(("target", json!(true)));
        }
        let (_, raw) = number.kind.value(*self.constants.get(&of)?);
        let value = match raw {
            Raw::Int(n) => integer_json(i128::from(n)),
            Raw::Uint(n) => integer_json(i128::from(n)),
            other => json!(u8::from(other == Raw::Bool(true))),
        };
        Some(("value", value))
    }

    pub(super) fn bytes(&mut self, holder: &str, name: &str) -> Value {
        self.add(&(holder.to_string(), name.to_string()), "bytes", None)
    }

    /// Adds an argument to the catalog: a list of as many values as its
    /// array's count can say, if it's in one. Its name.
    fn add(&mut self, (holder, name): &(String, String), ty: &str, range: Option<Value>) -> Value {
        let name = json!(argument(holder, name));
        let mut added = json!({ "name": name, "type": ty });
        if let Some(range) = range {
            added["range"] = range;
        }
        if let Some(count) = &self.list {
            let least = match count {
                Count::Fixed(count) => *count,
                Count::Field { add, .. } => *add,
                Count::Rest => 0,
            };
            added["list"] = count
                .most()
                .map_or(json!({}), |most| json!({ "max": most }));
            if least > 0 {
                added["list"]["min"] = json!(least);
            }
        }
        self.catalog.push(added);
        name
    }
}

/// The integers a field of this kind holds, where they're fewer than its
/// argument's type has, which then needs a range (§3.1).
fn span(kind: Num) -> Option<(i128, i128)> {
    match kind {
        Num::Uint(bits) if bits < 64 => Some((0, (1 << bits) - 1)),
        Num::Int(bits) if bits < 64 => Some((-(1 << (bits - 1)), (1 << (bits - 1)) - 1)),
        _ => None,
    }
}

fn command(index: usize) -> String {
    format!("run.c{index}")
}

fn bundle(order: Order, alias: &Value, packets: &[Packet]) -> Value {
    let (mut commands, mut types) = (Map::new(), Map::new());
    let packets: Vec<Value> = packets
        .iter()
        .enumerate()
        .map(|(index, packet)| {
            let (name, entries) = &packet.laid;
            let mut catalog = Vec::new();
            let mut written = Written {
                order,
                catalog: Catalog::Arguments(Arguments {
                    constants: &packet.constants,
                    catalog: &mut catalog,
                    list: None,
                }),
                types: &mut types,
            };
            let entries = written.entries(&name.to_lowercase(), entries);
            commands.insert(command(index), json!({ "arguments": catalog }));
            json!({ "name": name, "canonical": command(index), "entries": entries })
        })
        .collect();
    let set = json!({ "name": SET, "family": "fam", "commands": packets });
    assemble(order, alias, json!({ "commands": commands }), set, types)
}

/// A command packet, and what its constants hold, its id among them.
struct Packet {
    laid: Laid,
    constants: Values,
}

impl Packet {
    fn new(order: Order, index: usize, draws: Vec<Draw>, words: &[u64], header: &[Entry]) -> Self {
        let name = format!("C{index}");
        let params = name.to_lowercase();
        let mut namer = Namer {
            packet: params.clone(),
            types: 0,
            order,
            valid: true,
            conditions: false,
        };
        let draws = draws.into_iter().map(encodable).collect();
        let entries = namer.container(header.to_vec(), draws);
        let mut constants = constants(&params, &entries, &mut words.iter().copied().cycle());
        constants.insert((params, ID.to_string()), index as u64 + 1);
        Packet {
            laid: (name, entries),
            constants,
        }
    }

    /// Which of its constants are keys: those at static positions (§7.2),
    /// each with where it ends.
    fn keys(&self) -> Vec<(&str, u64)> {
        let mut at = Some(0);
        let mut keys = Vec::new();
        for entry in &self.laid.1 {
            let start = entry.offset.or(at);
            at = start.and_then(|start| exact_end(entry, start));
            if let (Some(end), Node::Number(name, _)) = (at, &entry.node)
                && self
                    .constants
                    .contains_key(&(self.laid.0.to_lowercase(), name.clone()))
            {
                keys.push((name.as_str(), end));
            }
        }
        keys
    }
}

/// Every argument a container's entries take, in the order they take them,
/// with the values its record holds.
fn arguments(holder: &str, entries: &[Entry], record: &[(String, Raw)]) -> Vec<(String, Arg)> {
    let held = |record: &[(String, Raw)], name: &str| {
        record
            .iter()
            .find_map(|(held, raw)| (held == name).then(|| raw.clone()))
    };
    let mut found = Vec::new();
    for entry in entries {
        match &entry.node {
            Node::Number(name, _) | Node::Bytes(name, _) if entry.node.mapped() => {
                found.extend(held(record, name).map(|raw| (argument(holder, name), arg(&raw))));
            }
            Node::Array(name, _, element) => {
                let Some(Raw::Array(elements)) = held(record, name) else {
                    continue;
                };
                match element {
                    Element::Number(_) => {
                        let values = elements.iter().map(arg).collect();
                        found.push((argument(holder, name), Arg::List(values)));
                    }
                    Element::Struct(ty) => {
                        for entry in ty.entries.iter().filter(|entry| entry.node.mapped()) {
                            let (Node::Number(name, _) | Node::Bytes(name, _)) = &entry.node else {
                                continue;
                            };
                            let values = elements
                                .iter()
                                .filter_map(|element| match element {
                                    Raw::Record(record) => held(record, name),
                                    _ => None,
                                })
                                .map(|raw| arg(&raw))
                                .collect();
                            found.push((argument(&ty.name, name), Arg::List(values)));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    found
}

fn arg(raw: &Raw) -> Arg {
    match raw {
        Raw::Uint(n) => Arg::U64(*n),
        Raw::Int(n) => Arg::I64(*n),
        Raw::Float(x) => Arg::F64(*x),
        Raw::Bool(b) => Arg::Bool(*b),
        Raw::Bytes(bytes) => Arg::Bytes(bytes.clone()),
        other => Arg::Text(format!("not generated: {other:?}")),
    }
}

fn given(arg: &Arg) -> Given {
    match arg {
        Arg::U64(n) => Given::Uint(*n),
        Arg::I64(n) => Given::Int(*n),
        Arg::F64(x) => Given::Float(*x),
        Arg::Bool(b) => Given::Bool(*b),
        Arg::Bytes(bytes) => Given::Bytes(bytes.clone()),
        Arg::List(values) => Given::List(values.iter().map(given).collect()),
        other => Given::Text(format!("not generated: {other:?}")),
    }
}

/// What a request is made of: its values and the noise around them, the
/// target, and what picks its refused and damaged copies.
type Seeds = (super::Seeds, u64, [Index; 5]);

/// One request of a packet, the `index`th of its set, the same with
/// something wrong, and its payload damaged.
fn request(
    order: Order,
    (index, packet): (usize, &Packet),
    node_bits: u32,
    ((words, noise, extra, _), node, picks): &Seeds,
) -> (Request, Refused, Garbled) {
    let (name, entries) = &packet.laid;
    let params = name.to_lowercase();
    let node = node & ((1 << node_bits) - 1);
    let mut values = header_values(&params, index, node);
    values.extend(packet.constants.clone());
    let mut filler = Filler::new(order, words, &values);
    let (record, end) = filler.packet(&params, entries);
    let bytes = end.div_ceil(8) as usize;
    let payload = filler.bits.over(vec![0; bytes]);
    let decoded = arguments(&params, entries, &record);
    let request = Request {
        command: command(index),
        arguments: decoded
            .iter()
            .map(|(name, arg)| (name.clone(), given(arg)))
            .collect(),
        target: Some(Target::Int(i128::from(node))),
        link: Vec::new(),
        metadata: Vec::new(),
        again: payload.clone(),
        record,
        defaulted: Vec::new(),
        decoded: Decoded {
            arguments: decoded,
            defaulted: Vec::new(),
            target: Some(Target::Int(i128::from(node))),
            link: Vec::new(),
        },
        respelled: None,
        // What no entry reads, set at random, and bytes after the packet.
        longer: {
            let noise = noise.iter().copied().cycle().take(bytes + extra).collect();
            Some(filler.bits.over(noise))
        },
        payload,
    };
    let refused = refused(&request, packet, node_bits, picks);
    let garbled = garbled(&request, packet, &filler, picks);
    (request, refused, garbled)
}

/// The request with a value one past its bits, or something left out.
fn refused(request: &Request, packet: &Packet, node_bits: u32, picks: &[Index; 5]) -> Refused {
    let fault = |kind, code, stage, argument, at: &str| Fault {
        kind,
        code,
        stage,
        argument,
        at: Some(at.to_string()),
    };
    let target = Stage::Field {
        entry: 1,
        element: None,
    };
    let past = Target::Int(1 << node_bits);
    let given = |fault: Fault, arguments: &[(String, Given)], target: Option<Target>| Refused {
        set: SET.to_string(),
        command: request.command.clone(),
        arguments: arguments.to_vec(),
        target,
        link: Vec::new(),
        code: fault.code,
        at: fault.at.clone(),
        faults: vec![fault],
    };
    let mut choices = vec![
        given(
            fault(RefusedKind::Target, "missing_target", target, None, NODE),
            &request.arguments,
            None,
        ),
        given(
            fault(RefusedKind::Target, "raw_range", target, None, NODE),
            &request.arguments,
            Some(past),
        ),
    ];
    if !request.arguments.is_empty() {
        let index = picks[0].index(request.arguments.len());
        let mut left = request.arguments.clone();
        let (name, _) = left.remove(index);
        let stage = Stage::Argument(index);
        let missing = fault(
            RefusedKind::Missing,
            "missing_argument",
            stage,
            Some(index),
            &name,
        );
        choices.push(given(missing, &left, request.target.clone()));
    }
    let spans = spans(&packet.laid.0.to_lowercase(), &packet.laid.1);
    let bounded: Vec<(usize, (i128, i128))> = request
        .arguments
        .iter()
        .enumerate()
        .filter(|(_, (_, value))| *value != Given::List(Vec::new()))
        .filter_map(|(index, (name, _))| {
            let (_, span) = spans.iter().find(|(spanned, _)| spanned == name)?;
            Some((index, *span))
        })
        .collect();
    if !bounded.is_empty() {
        let (index, (low, high)) = bounded[picks[1].index(bounded.len())];
        let past = if picks[2].index(2) == 0 {
            low - 1
        } else {
            high + 1
        };
        let past = match (i64::try_from(past), u64::try_from(past)) {
            (Ok(n), _) => Given::Int(n),
            (_, Ok(n)) => Given::Uint(n),
            _ => Given::Bool(false),
        };
        let mut arguments = request.arguments.clone();
        let (name, value) = &mut arguments[index];
        let (kind, at) = match value {
            Given::List(values) => {
                let item = picks[3].index(values.len());
                values[item] = past;
                (RefusedKind::ListValue, format!("{name}[{item}]"))
            }
            value => {
                *value = past;
                (RefusedKind::Value, name.clone())
            }
        };
        let stage = Stage::Argument(index);
        let out = fault(kind, "out_of_range", stage, Some(index), &at);
        choices.push(given(out, &arguments, request.target.clone()));
    }
    let choice = picks[4].index(choices.len());
    choices.swap_remove(choice)
}

/// The arguments that have ranges, and those.
fn spans(holder: &str, entries: &[Entry]) -> Vec<(String, (i128, i128))> {
    let of = |holder: &str, name: &str, number: &Number| {
        let span = span(number.kind).filter(|_| number.mapped)?;
        Some((argument(holder, name), span))
    };
    entries
        .iter()
        .flat_map(|entry| match &entry.node {
            Node::Number(name, number) | Node::Array(name, _, Element::Number(number)) => {
                of(holder, name, number).into_iter().collect()
            }
            Node::Array(_, _, Element::Struct(ty)) => spans(&ty.name, &ty.entries),
            _ => Vec::new(),
        })
        .collect()
}

/// The request's payload cut short, or with a bit of a constant changed.
fn garbled(request: &Request, packet: &Packet, filler: &Filler<'_>, picks: &[Index; 5]) -> Garbled {
    let keys = packet.keys();
    let (kind, payload, code, at, planted) = if picks[0].index(2) == 0 {
        let kept = picks[1].index(request.payload.len());
        let available = 8 * kept as u64;
        // A key that can't be read matches nothing (§7.2).
        let unread = keys.iter().any(|&(_, end)| end > available);
        let past = filler.reaches.iter().find(|reach| reach.needs > available);
        let (code, at) = match past {
            Some(reach) if !unread => ("past_end", Some(reach.path.clone())),
            _ => ("no_packet", None),
        };
        (
            GarbledKind::Cut,
            request.payload[..kept].to_vec(),
            code,
            at,
            format!("cut to {kept} of {} bytes", request.payload.len()),
        )
    } else {
        // Not the target, which may be anything.
        let held: Vec<&(String, usize)> = filler
            .held
            .iter()
            .filter(|(path, _)| path != NODE)
            .collect();
        let (path, value) = held[picks[1].index(held.len())];
        let (start, size, bits, order) = filler.bits.values[*value];
        let mut changed = Bits::default();
        // An id is 0 in no packet; one bit changed could be another's.
        let flipped = if path == ID {
            0
        } else {
            bits ^ (1 << picks[2].index(size as usize))
        };
        changed.values.push((start, size, flipped, order));
        let key = keys.iter().any(|(name, _)| name == path);
        let (kind, code, at) = match (path == ID, key) {
            (true, _) => (GarbledKind::NoPacket, "no_packet", None),
            (_, true) => (GarbledKind::Constant, "no_packet", None),
            (_, false) if path.contains('[') => (
                GarbledKind::RecordConstant,
                "wrong_constant",
                Some(path.clone()),
            ),
            (_, false) => (GarbledKind::Constant, "wrong_constant", Some(path.clone())),
        };
        (
            kind,
            changed.over(request.payload.clone()),
            code,
            at,
            format!("{path} holding {flipped:#x} for {bits:#x}"),
        )
    };
    Garbled {
        set: SET.to_string(),
        payload,
        encoding: Encoding::Binary,
        metadata: Vec::new(),
        code,
        at,
        kind,
        planted,
    }
}

/// Command packets of families that number bits from either end of a byte,
/// with aligns (IR 2.6): constants, arguments, the target and arrays'
/// counts wherever their order lets them be, with requests, refused
/// requests and damaged payloads.
pub fn bits_commands() -> BoxedStrategy<Commands> {
    let packets = vec(
        (
            vec(draw(1), 0..9),
            vec(any::<u64>(), 8),
            vec((seeds(), any::<u64>(), any::<[Index; 5]>()), 1..4),
        ),
        1..4,
    );
    (orders(), any::<(u32, u32)>(), packets)
        .prop_map(|(order, widths, packets)| {
            let (header, alias) = header(order, widths);
            let (_, node_bits) = header_bits(order, widths);
            let mut laid = Vec::new();
            let mut made = Vec::new();
            for (index, (draws, words, seeds)) in packets.into_iter().enumerate() {
                let packet = Packet::new(order, index, draws, &words, &header);
                for seeds in &seeds {
                    made.push(request(order, (index, &packet), node_bits, seeds));
                }
                laid.push(packet);
            }
            let mut case = Commands {
                bundle: bundle(order, &alias, &laid),
                family: "fam".to_string(),
                set: SET.to_string(),
                requests: Vec::new(),
                refused: Vec::new(),
                garbled: Vec::new(),
            };
            for (request, refused, garbled) in made {
                case.requests.push(request);
                case.refused.push(refused);
                case.garbled.push(garbled);
            }
            case
        })
        .boxed()
}

#[cfg(test)]
mod tests;
