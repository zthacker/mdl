//! `morphc encode`: a catalog command and its arguments as one set's
//! command packet, with the metadata a link frames it with and the
//! `def_version` to record with it; or, with `--packet`, one of a set's
//! telemetry packets, from its params' values and raw values, as an asset
//! sends it. With `--requests`, many of either from a file, the
//! definitions read once.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry as Slot;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::Args;
use mdl::bindings::NativeId;
use mdl::decode::{EventTime, SampleValue};
use mdl::encode::{ArgumentValue, CommandRequest, QUIET_NAN, RawValue, TelemetryRequest};
use mdl::ir::{
    Argument, Element, Encoding, Entry, Frame, ListBounds, Locator, Param, ParamType, ScalarType,
    StructType,
};
use mdl::route::FamilySets;
use mdl::runtime::{EncodedCommand, EncodedTelemetry, Value};
use mdl::source::SourceDiagnostic;
use mdl::time::Timestamp;
use serde::de::{DeserializeSeed, Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::decode::{numbered_lines, parse_time, read_text};
use crate::report::{Outcome, Report};
use crate::values::{Failure, hex, parse_hex};
use crate::{Opened, Origin, ReadArgs, family_sets, open};

#[derive(Debug, Args)]
pub struct EncodeArgs {
    /// The catalog command to send (`eps.set_mode`).
    #[arg(
        long,
        value_name = "COMMAND",
        required_unless_present_any = ["packet", "requests"],
        conflicts_with = "packet"
    )]
    command: Option<String>,

    /// Many requests from a file, one per line as a JSON object (`-` for
    /// stdin), in place of the flags that give one. A command's is
    /// `{"command": "eps.set_mode", "arguments": {"mode": "SAFE"}}`, with
    /// `set`, `target` and `link` (an object) as it needs them; a telemetry
    /// packet's is `{"packet": "HK", "values": {"eps.bus_voltage": 28.1}}`,
    /// with `set`, `from`, `raw` (an object), `at` and `booted`. Values
    /// are JSON as results write them, so what decode gives can be given
    /// back. Blank lines and lines starting with `#` are skipped. Every
    /// request is encoded and reported.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = [
            "command", "packet", "args", "set", "target", "link", "values", "raw", "from", "at",
            "booted"
        ]
    )]
    requests: Option<PathBuf>,

    /// A telemetry packet to encode instead, as the asset `--from` names
    /// sends it (`HK`).
    #[arg(long, value_name = "PACKET", conflicts_with_all = ["args", "target", "link"])]
    packet: Option<String>,

    /// An argument as NAME=VALUE, in the argument's units (repeat for
    /// each). The catalog's type says how VALUE reads: a number, `true` or
    /// `false`, a state's name, text, bytes in hex, or for a list argument
    /// a JSON array (`[100, 200]`). Arguments left out take their
    /// defaults.
    #[arg(long = "arg", value_name = "NAME=VALUE")]
    args: Vec<String>,

    /// The set whose command packet encodes it [default: the only set
    /// that encodes the command]
    #[arg(long, value_name = "NAME")]
    set: Option<String>,

    /// The native id of the asset it's sent to, for a packet that
    /// carries one.
    #[arg(long, value_name = "ID")]
    target: Option<String>,

    /// A value the link supplies as NAME=VALUE, by the name the family's
    /// `link` declares (repeat for each): a sequence count, say. VALUE reads
    /// as the field that holds it reads text, as for --raw.
    #[arg(long = "link", value_name = "NAME=VALUE")]
    link: Vec<String>,

    /// For --packet, a param's value as NAME=VALUE, in the param's units
    /// (repeat for each). VALUE reads as for --arg; a vec3 or quat as a
    /// JSON object (`{"frame": "BODY", "x": 1, "y": 0, "z": 0}`, a quat's
    /// with `w`), and a param the packet holds several times, such as an
    /// array's elements, as a JSON array of its values in order.
    #[arg(long = "value", value_name = "NAME=VALUE")]
    values: Vec<String>,

    /// For --packet, a raw value as ENTRY=VALUE, for a top-level entry
    /// (repeat for each): a field's as its type reads it (a number, `nan`,
    /// `inf` or `-inf`, `true` or `false`, text, bytes in hex), an array's
    /// as a JSON array, and a struct's as a JSON object of its entries' raw
    /// values by name.
    #[arg(long = "raw", value_name = "ENTRY=VALUE")]
    raw: Vec<String>,

    /// For --packet, the native id of the asset that sends it [default:
    /// the family's alias, when it's always one value]
    #[arg(long, value_name = "ID")]
    from: Option<String>,

    /// For --packet, when its values were taken, as RFC 3339
    /// (`2026-11-09T12:00:00Z`): the event time its clocks read. A packet
    /// with no clock has ground time only, so it ignores it.
    #[arg(long, value_name = "INSTANT", value_parser = parse_time)]
    at: Option<Timestamp>,

    /// For --packet, when the asset booted, as RFC 3339: with --at, what
    /// clocks that count time since boot read.
    #[arg(long, value_name = "INSTANT", value_parser = parse_time)]
    booted: Option<Timestamp>,

    // Last, since the XTCE options' heading applies to every argument
    // after them.
    #[command(flatten)]
    pub read: ReadArgs,
}

/// One kind of value a request gives: its flag, the flag's shape, and its
/// key in a `--requests` line.
struct Kind {
    flag: &'static str,
    shape: &'static str,
    key: &'static str,
}

const ARGUMENT: Kind = Kind {
    flag: "--arg",
    shape: "NAME=VALUE",
    key: "arguments",
};
const LINK: Kind = Kind {
    flag: "--link",
    shape: "NAME=VALUE",
    key: "link",
};
const VALUE: Kind = Kind {
    flag: "--value",
    shape: "NAME=VALUE",
    key: "values",
};
const RAW: Kind = Kind {
    flag: "--raw",
    shape: "ENTRY=VALUE",
    key: "raw",
};

/// A value as it was given: a flag's `NAME=VALUE`, or a member of an
/// object in a `--requests` line.
enum Given {
    Flag(String),
    Member(String, Json),
}

/// A given value's own form: a flag's text, which the definitions type, or
/// JSON as results write it.
#[derive(Clone, Copy)]
enum Form<'a> {
    Text(&'a str),
    Json(&'a Json),
}

impl Form<'_> {
    /// As text, for a name the definitions don't have: the library
    /// reports the name, and never reads the value.
    fn text(self) -> String {
        match self {
            Form::Text(text) => text.to_string(),
            Form::Json(Json::String(text)) => text.clone(),
            Form::Json(json) => json.to_string(),
        }
    }
}

impl Given {
    /// Its name, its value, and what to call it in an error.
    fn parts(&self, kind: &Kind) -> anyhow::Result<(&str, Form<'_>, String)> {
        match self {
            Given::Flag(given) => {
                let Some((name, text)) = given.split_once('=').filter(|(name, _)| !name.is_empty())
                else {
                    bail!("{} {given:?} isn't {}", kind.flag, kind.shape);
                };
                Ok((name, Form::Text(text), format!("{} {name}", kind.flag)))
            }
            Given::Member(name, json) => {
                Ok((name, Form::Json(json), format!("{}.{name}", kind.key)))
            }
        }
    }
}

/// What to encode: one request, from the flags or from a `--requests`
/// line.
struct Asked {
    /// From a `--requests` line, so errors name its keys and not flags.
    in_a_line: bool,
    command: Option<String>,
    packet: Option<String>,
    set: Option<String>,
    target: Option<String>,
    from: Option<String>,
    at: Option<Timestamp>,
    booted: Option<Timestamp>,
    arguments: Vec<Given>,
    link: Vec<Given>,
    values: Vec<Given>,
    raw: Vec<Given>,
}

impl Asked {
    fn from_flags(args: &EncodeArgs) -> Asked {
        let flags = |given: &[String]| given.iter().cloned().map(Given::Flag).collect();
        Asked {
            in_a_line: false,
            command: args.command.clone(),
            packet: args.packet.clone(),
            set: args.set.clone(),
            target: args.target.clone(),
            from: args.from.clone(),
            at: args.at,
            booted: args.booted,
            arguments: flags(&args.args),
            link: flags(&args.link),
            values: flags(&args.values),
            raw: flags(&args.raw),
        }
    }

    /// One line of a `--requests` file: a JSON object naming a command or
    /// a packet, with the keys that one takes.
    fn from_line(line: &str) -> Result<Asked, String> {
        const COMMAND: [&str; 5] = ["command", "set", "arguments", "target", "link"];
        const PACKET: [&str; 7] = ["packet", "set", "from", "values", "raw", "at", "booted"];
        // What isn't JSON is no request; what's JSON of the wrong shape
        // says which shape. The line is one line, so of serde's position
        // only the column says anything.
        let Line {
            fields,
            mut members,
        } = serde_json::from_str(line).map_err(|err| {
            let text = err.to_string();
            let why = text
                .rsplit_once(" at line ")
                .map_or(text.as_str(), |(why, _)| why);
            let why = match err.column() {
                0 => why.to_string(),
                column => format!("{why} (column {column})"),
            };
            match err.classify() {
                serde_json::error::Category::Data => why,
                _ => format!("not a JSON request: {why}"),
            }
        })?;
        let (keys, what): (&[&str], &str) = match (
            fields.contains_key("command"),
            fields.contains_key("packet"),
        ) {
            (true, false) => (&COMMAND, "a command's request"),
            (false, true) => (&PACKET, "a telemetry packet's request"),
            (true, true) => {
                return Err("a request names a command or a packet, not both".to_string());
            }
            (false, false) => {
                return Err(
                    "a request names what to encode with \"command\" or \"packet\"".to_string(),
                );
            }
        };
        if let Some(unknown) = fields
            .keys()
            .chain(members.keys())
            .find(|key| !keys.contains(&key.as_str()))
        {
            return Err(format!(
                "unknown key {unknown:?}; {what} has {}",
                keys.join(", ")
            ));
        }
        let name = |key: &str| match fields.get(key) {
            None => Ok(None),
            Some(Json::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(format!("{key} is a name, and {other} isn't text")),
        };
        // A native id, as text or as the integer it is.
        let id = |key: &str| match fields.get(key) {
            None => Ok(None),
            Some(Json::String(text)) => Ok(Some(text.clone())),
            Some(Json::Number(n)) if n.is_u64() || n.is_i64() => Ok(Some(n.to_string())),
            Some(other) => Err(format!(
                "{key} is a native id, and {other} isn't text or an integer"
            )),
        };
        let instant = |key: &str| match fields.get(key) {
            None => Ok(None),
            Some(Json::String(text)) => parse_time(text)
                .map(Some)
                .map_err(|why| format!("{key}: {why}")),
            Some(_) => Err(format!("{key} is an RFC 3339 string")),
        };
        let mut given = |key: &str| -> Vec<Given> {
            members
                .remove(key)
                .unwrap_or_default()
                .into_iter()
                .map(|(name, value)| Given::Member(name, value))
                .collect()
        };
        Ok(Asked {
            in_a_line: true,
            command: name("command")?,
            packet: name("packet")?,
            set: name("set")?,
            target: id("target")?,
            from: id("from")?,
            at: instant("at")?,
            booted: instant("booted")?,
            arguments: given("arguments"),
            link: given("link"),
            values: given("values"),
            raw: given("raw"),
        })
    }

    /// What a request calls one of its own parts: the flag, or the key of
    /// a `--requests` line.
    fn part(&self, name: &str) -> String {
        match self.in_a_line {
            false => format!("--{name}"),
            true => format!("{name:?}"),
        }
    }
}

/// A `--requests` line as it's written. A `serde_json` map keeps the last
/// of two members of one name, so a request could say two things and send
/// one: here a key given twice is refused, and `arguments`, `link`,
/// `values` and `raw` keep every member in order, a name given twice
/// among them, for the library to refuse as it refuses two flags.
struct Line {
    fields: serde_json::Map<String, Json>,
    members: BTreeMap<String, Vec<(String, Json)>>,
}

impl<'de> Deserialize<'de> for Line {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Line, D::Error> {
        struct Keys;

        impl<'de> Visitor<'de> for Keys {
            type Value = Line;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a request, which is a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Line, A::Error> {
                let mut line = Line {
                    fields: serde_json::Map::new(),
                    members: BTreeMap::new(),
                };
                while let Some(key) = map.next_key::<String>()? {
                    if line.fields.contains_key(&key) || line.members.contains_key(&key) {
                        return Err(A::Error::custom(format!("{key:?} is given twice")));
                    }
                    if matches!(key.as_str(), "arguments" | "link" | "values" | "raw") {
                        let members = map.next_value_seed(Members(&key))?;
                        line.members.insert(key, members);
                    } else {
                        line.fields.insert(key, map.next_value()?);
                    }
                }
                Ok(line)
            }
        }

        deserializer.deserialize_map(Keys)
    }
}

/// The members of the object a key holds, in the order given, each one
/// kept.
struct Members<'a>(&'a str);

impl<'de> DeserializeSeed<'de> for Members<'_> {
    type Value = Vec<(String, Json)>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Members<'_> {
    type Value = Vec<(String, Json)>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} as an object of names and values", self.0)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut members = Vec::new();
        while let Some(member) = map.next_entry()? {
            members.push(member);
        }
        Ok(members)
    }
}

/// Each family's sets, assembled the first time a request needs them.
type Assembled = BTreeMap<String, FamilySets>;

fn assembled<'a>(
    families: &'a mut Assembled,
    opened: &Opened,
    family: &str,
) -> anyhow::Result<&'a FamilySets> {
    match families.entry(family.to_string()) {
        Slot::Occupied(slot) => Ok(slot.into_mut()),
        Slot::Vacant(slot) => Ok(slot.insert(family_sets(opened, family)?)),
    }
}

pub fn run(args: &EncodeArgs) -> anyhow::Result<ExitCode> {
    let read = &args.read;
    let from_stdin = args.requests.as_deref() == Some(Path::new("-"));
    if from_stdin && read.inputs.iter().any(|input| input.as_os_str() == "-") {
        bail!("the definitions and the requests can't both come from stdin");
    }
    let origin = Origin::of(read)?;
    let sources = origin.sources()?;
    let mut report = Report::new(&sources, read.format, read.all_warnings);
    let Some(opened) = open(&origin, &sources, &mut report)? else {
        return Ok(report.finish::<Encode>(None));
    };
    let mut families = Assembled::new();
    if let Some(path) = &args.requests {
        let encodes = requests(path, &opened, &mut families)?;
        // Once for each command, however many requests send it.
        let deprecated: BTreeMap<&str, &str> = encodes
            .requests
            .iter()
            .filter_map(Encode::deprecated)
            .collect();
        report.add(deprecated.into_iter().map(deprecated_command));
        return Ok(report.finish(Some(encodes)));
    }
    let asked = Asked::from_flags(args);
    if asked.packet.is_none()
        && (!asked.values.is_empty()
            || !asked.raw.is_empty()
            || asked.from.is_some()
            || asked.at.is_some()
            || asked.booted.is_some())
    {
        bail!(
            "--value, --raw, --from, --at and --booted give a telemetry packet's values; say \
             which with --packet"
        );
    }
    let encode = encode(&asked, &opened, &mut families)?;
    report.add(encode.deprecated().map(deprecated_command));
    Ok(report.finish(Some(encode)))
}

fn deprecated_command((command, note): (&str, &str)) -> SourceDiagnostic {
    SourceDiagnostic::warning(
        "morphc.deprecated_command",
        format!("command {command} is deprecated: {note}"),
    )
}

/// Every request of a `--requests` file, each encoded whatever became of
/// the ones before it. A line that isn't a request, or that asks for what
/// the definitions don't have, fails alone, with a code of morphc's own.
fn requests(path: &Path, opened: &Opened, families: &mut Assembled) -> anyhow::Result<Encodes> {
    let text = read_text(path)?;
    let requests: Vec<Encode> = numbered_lines(&text)
        .map(|(number, line)| {
            let invalid = |why: String| Encode::failed_with("morphc.invalid_request", why);
            let encode = match Asked::from_line(line) {
                Ok(asked) => encode(&asked, opened, families)
                    .unwrap_or_else(|err| invalid(format!("{err:#}"))),
                Err(why) => invalid(why),
            };
            Encode {
                line: Some(number),
                ..encode
            }
        })
        .collect();
    Ok(Encodes {
        ok: requests.iter().all(|request| request.ok),
        requests,
    })
}

/// One request encoded. An error is a request that can't be made of what
/// was given; the library's refusal of one is an `Encode` that failed.
fn encode(asked: &Asked, opened: &Opened, families: &mut Assembled) -> anyhow::Result<Encode> {
    if let Some(packet) = &asked.packet {
        return telemetry(asked, packet, opened, families);
    }
    let Some(command_name) = asked.command.as_deref() else {
        bail!("say what to encode with --command or --packet");
    };
    let bundle = opened.validated.bundle();
    let Some(command) = bundle.catalog.commands.get(command_name) else {
        bail!("the catalog has no command {command_name}");
    };
    let set = choose_set(
        opened,
        command_name,
        asked.set.as_deref(),
        &asked.part("set"),
    )?;
    let family = bundle
        .sets
        .iter()
        .find(|s| s.name == set)
        .map(|s| s.family.clone())
        .with_context(|| format!("there's no set {set}"))?;
    let family_sets = assembled(families, opened, &family)?;

    let mut request = CommandRequest::new(set.as_str(), command_name);
    for given in &asked.arguments {
        let (name, form, at) = given.parts(&ARGUMENT)?;
        let value = match command.arguments.iter().find(|a| a.name == name) {
            Some(argument) => {
                argument_form(argument, form).map_err(|why| anyhow::anyhow!("{at}: {why}"))?
            }
            // The library reports an argument the command doesn't have.
            None => ArgumentValue::Text(form.text()),
        };
        request = request.with_argument(name, value);
    }
    if let Some(target) = &asked.target {
        request = request.with_target(NativeId::from_text(target.as_str()));
    }
    let packet = bundle
        .sets
        .iter()
        .find(|s| s.name == set)
        .and_then(|s| s.commands.iter().find(|p| p.canonical == command_name));
    for given in &asked.link {
        let (name, form, at) = given.parts(&LINK)?;
        if request.link.contains_key(name) {
            bail!("{at} is given twice");
        }
        let holder = packet
            .into_iter()
            .flat_map(|p| &p.entries)
            .find_map(|entry| match entry {
                Entry::Field(field) if field.link.as_deref() == Some(name) => Some(field),
                _ => None,
            });
        let value = match (holder, form) {
            (Some(field), Form::Text(text)) => raw_scalar(field.ty, text),
            (Some(field), Form::Json(json)) => raw_json_scalar(field.ty, json),
            // The packet doesn't write it: the library checks the family
            // declares it, and ignores its value.
            (None, form) => Ok(RawValue::Text(form.text())),
        }
        .map_err(|why| anyhow::anyhow!("{at}: {why}"))?;
        request = request.with_link(name, value);
    }
    Ok(match family_sets.encode(&request) {
        Ok(encoded) => {
            if asked.target.is_some() && !writes_target(&encoded.packet.entries, &encoded.set.types)
            {
                bail!(
                    "command packet {} carries no asset id, so {} goes nowhere; leave it out",
                    encoded.packet.name,
                    asked.part("target")
                );
            }
            let mut significance_and_verifiers = Vec::new();
            if let Some(significance) = &encoded.packet.significance {
                significance_and_verifiers.push(format!(
                    "significance {}",
                    crate::describe::significance(significance)
                ));
            }
            for verifier in &encoded.packet.verifiers {
                significance_and_verifiers
                    .push(format!("verifier {}", crate::describe::verifier(verifier)));
            }
            Encode {
                line: None,
                ok: true,
                packet: Some(EncodedCommand::of(&encoded, &family, command_name)),
                telemetry: None,
                error: None,
                json_family: family_sets.family().encoding == Encoding::Json,
                significance_and_verifiers,
            }
        }
        Err(err) => Encode::failed_with(err.code(), err.to_string()),
    })
}

/// One of a set's telemetry packets, as the asset `from` names sends it.
fn telemetry(
    asked: &Asked,
    packet: &str,
    opened: &Opened,
    families: &mut Assembled,
) -> anyhow::Result<Encode> {
    let bundle = opened.validated.bundle();
    let set = choose_packet_set(opened, packet, asked.set.as_deref(), &asked.part("set"))?;
    let Some(set_def) = bundle.sets.iter().find(|s| s.name == set) else {
        bail!("there's no set {set}");
    };
    let Some(packet_def) = set_def.packets.iter().find(|p| p.name == packet) else {
        bail!("set {set} has no packet {packet}");
    };
    let family = set_def.family.clone();
    let family_sets = assembled(families, opened, &family)?;
    let native_id = match (&asked.from, &family_sets.family().alias) {
        (Some(id), _) => NativeId::from_text(id.as_str()),
        (None, Locator::Fixed { value, .. }) => NativeId::from_text(value.as_str()),
        (None, _) => bail!(
            "say which asset sends packet {packet} with {}",
            asked.part("from")
        ),
    };
    let mut request = TelemetryRequest::new(set.as_str(), packet, native_id);
    for given in &asked.values {
        let (name, form, at) = given.parts(&VALUE)?;
        let values = match (bundle.catalog.params.get(name), form) {
            (Some(param), Form::Text(text)) => param_values(param, text),
            (Some(param), Form::Json(Json::Array(values))) => values
                .iter()
                .map(|value| param_json(param, value))
                .collect(),
            (Some(param), Form::Json(json)) => param_json(param, json).map(|value| vec![value]),
            // The library reports a param the packet doesn't map.
            (None, form) => Ok(vec![SampleValue::Str(form.text())]),
        }
        .map_err(|why| anyhow::anyhow!("{at}: {why}"))?;
        request = request.with_params(name, values);
    }
    for given in &asked.raw {
        let (name, form, at) = given.parts(&RAW)?;
        let found = packet_def
            .entries
            .iter()
            .find(|entry| entry_name(entry) == Some(name));
        let value = match (found, form) {
            (Some(entry), Form::Text(text)) => raw_value(entry, &set_def.types, text),
            (Some(entry), Form::Json(json)) => raw_json(entry, &set_def.types, json),
            // The library reports an entry the packet doesn't have.
            (None, form) => Ok(RawValue::Text(form.text())),
        }
        .map_err(|why| anyhow::anyhow!("{at}: {why}"))?;
        request = request.with_raw(name, value);
    }
    if let Some(at) = asked.at {
        request = request.with_at(at);
    }
    if let Some(booted) = asked.booted {
        request = request.with_booted(booted);
    }
    Ok(match family_sets.encode_telemetry(&request) {
        Ok(encoded) => Encode {
            line: None,
            ok: true,
            packet: None,
            telemetry: Some(EncodedTelemetry::of(&encoded, &family, &request.native_id)),
            error: None,
            json_family: family_sets.family().encoding == Encoding::Json,
            significance_and_verifiers: Vec::new(),
        },
        Err(err) => Encode::failed_with(err.code(), err.to_string()),
    })
}

/// The set named, or the only one with a telemetry packet of that name.
fn choose_packet_set(
    opened: &Opened,
    packet: &str,
    named: Option<&str>,
    how: &str,
) -> anyhow::Result<String> {
    let bundle = opened.validated.bundle();
    if let Some(set) = named {
        if !bundle.sets.iter().any(|s| s.name == set) {
            let sets: Vec<&str> = bundle.sets.iter().map(|s| s.name.as_str()).collect();
            bail!("there's no set {set}; the sets are {}", sets.join(", "));
        }
        return Ok(set.to_string());
    }
    let sets: Vec<&str> = bundle
        .sets
        .iter()
        .filter(|s| s.packets.iter().any(|p| p.name == packet))
        .map(|s| s.name.as_str())
        .collect();
    match sets.as_slice() {
        [only] => Ok((*only).to_string()),
        [] => bail!("no set has a packet {packet}"),
        _ => bail!(
            "sets {} have a packet {packet}; say which with {how}",
            sets.join(", ")
        ),
    }
}

fn entry_name(entry: &Entry) -> Option<&str> {
    match entry {
        Entry::Field(field) => Some(&field.name),
        Entry::Array(array) => Some(&array.name),
        Entry::Struct(inner) => Some(&inner.name),
        Entry::Checksum(checksum) => Some(&checksum.name),
        _ => None,
    }
}

/// A param's values from VALUE: one, or a JSON array of them in order.
fn param_values(param: &Param, text: &str) -> Result<Vec<SampleValue>, String> {
    let json = || serde_json::from_str::<Json>(text).map_err(|_| format!("{text:?} isn't JSON"));
    if text.trim_start().starts_with('[') {
        let Json::Array(values) = json()? else {
            return Err(format!("{text:?} isn't a JSON array"));
        };
        return values
            .iter()
            .map(|value| param_json(param, value))
            .collect();
    }
    match param.ty {
        ParamType::Vec3 | ParamType::Quat => Ok(vec![param_json(param, &json()?)?]),
        ty => sample(ty, text).map(|value| vec![value]),
    }
}

/// One param value from text, as its type reads it.
fn sample(ty: ParamType, text: &str) -> Result<SampleValue, String> {
    sample_of(ty, scalar_value(ty, text)?)
}

/// A value read as an argument of type `ty` reads, as a param's value.
fn sample_of(ty: ParamType, value: ArgumentValue) -> Result<SampleValue, String> {
    Ok(match value {
        ArgumentValue::Float(x) => SampleValue::F64(x),
        ArgumentValue::Int(n) => SampleValue::I64(n),
        ArgumentValue::Uint(n) => SampleValue::U64(n),
        ArgumentValue::Bool(b) => SampleValue::Bool(b),
        ArgumentValue::Text(text) if ty == ParamType::Enum => SampleValue::Enum(text),
        ArgumentValue::Text(text) => SampleValue::Str(text),
        ArgumentValue::Bytes(bytes) => SampleValue::Bytes(bytes),
        ArgumentValue::Time(at) => SampleValue::Time(at),
        other => return Err(format!("{other} isn't a param value")),
    })
}

/// One param value from its JSON form: a vector as an object, anything
/// else as a list argument's element reads.
fn param_json(param: &Param, value: &Json) -> Result<SampleValue, String> {
    // A float that isn't finite is an object too, and no vector.
    let fields = match (element_value(param.ty, value), value) {
        (Ok(ArgumentValue::List(_)), _) => return Err(format!("{value} isn't one value")),
        (Ok(single), _) => return sample_of(param.ty, single),
        // An object that isn't a vector's, for a param that isn't one.
        (Err(why), Json::Object(fields))
            if !matches!(param.ty, ParamType::Vec3 | ParamType::Quat)
                && !fields.contains_key("frame") =>
        {
            return Err(why);
        }
        (Err(_), Json::Object(fields)) => fields,
        (Err(why), _) => return Err(why),
    };
    let frame = fields
        .get("frame")
        .cloned()
        .and_then(|frame| serde_json::from_value::<Frame>(frame).ok())
        .ok_or_else(|| format!("{value} names no frame, such as \"BODY\""))?;
    // A component as a float is written, one that isn't finite included.
    let number = |key: &str| match fields.get(key).map(|x| element_value(ParamType::F64, x)) {
        Some(Ok(ArgumentValue::Float(x))) => Ok(x),
        _ => Err(format!("{value} has no number {key}")),
    };
    match param.ty {
        ParamType::Vec3 => Ok(SampleValue::Vec3 {
            frame,
            x: number("x")?,
            y: number("y")?,
            z: number("z")?,
        }),
        ParamType::Quat => Ok(SampleValue::Quat {
            frame,
            w: number("w")?,
            x: number("x")?,
            y: number("y")?,
            z: number("z")?,
        }),
        _ => Err(format!("{value} is a vector, and the param isn't")),
    }
}

/// An entry's raw value from VALUE: a field's as its type reads text, an
/// array's or struct's from JSON.
fn raw_value(
    entry: &Entry,
    types: &BTreeMap<String, StructType>,
    text: &str,
) -> Result<RawValue, String> {
    match entry {
        Entry::Field(field) => raw_scalar(field.ty, text),
        Entry::Checksum(_) => raw_scalar(ScalarType::Uint, text),
        _ => {
            let json: Json =
                serde_json::from_str(text).map_err(|_| format!("{text:?} isn't JSON"))?;
            raw_json(entry, types, &json)
        }
    }
}

fn raw_scalar(ty: ScalarType, text: &str) -> Result<RawValue, String> {
    match ty {
        ScalarType::Uint | ScalarType::Int => text
            .parse()
            .map(RawValue::Integer)
            .map_err(|_| format!("{text:?} isn't an integer")),
        ScalarType::Float => {
            let x: f64 = text
                .parse()
                .map_err(|_| format!("{text:?} isn't a number"))?;
            if !x.is_nan() {
                Ok(RawValue::Float(x))
            } else if text.eq_ignore_ascii_case("nan") {
                // Text gives a NaN no bits of its own, so it's the quiet
                // NaN (spec/api.md §1), which has no sign either.
                Ok(RawValue::Float(QUIET_NAN))
            } else {
                Err(format!(
                    "{text:?} gives a NaN a sign, which it doesn't take: write nan"
                ))
            }
        }
        ScalarType::Bool => match text {
            "true" => Ok(RawValue::Bool(true)),
            "false" => Ok(RawValue::Bool(false)),
            _ => Err(format!("{text:?} isn't true or false")),
        },
        ScalarType::String => Ok(RawValue::Text(text.to_string())),
        ScalarType::Bytes => parse_hex(text).map(RawValue::Bytes),
        _ => Err(format!("{text:?} isn't a raw value of this field")),
    }
}

/// An entry's raw value from JSON, typed by its definition: a field's by
/// its type (bytes in hex), an array's as a JSON array, a struct's as an
/// object by entry name.
fn raw_json(
    entry: &Entry,
    types: &BTreeMap<String, StructType>,
    json: &Json,
) -> Result<RawValue, String> {
    match entry {
        Entry::Field(field) => raw_json_scalar(field.ty, json),
        Entry::Checksum(_) => raw_json_scalar(ScalarType::Uint, json),
        Entry::Array(array) => raw_items(&array.element, types, json),
        Entry::Struct(inner) => raw_record(&inner.struct_type, types, json),
        _ => Err(format!("{json} isn't a raw value of this entry")),
    }
}

/// The raw elements of an array, or of one of an array of arrays' inner
/// arrays, from a JSON array of them.
fn raw_items(
    element: &Element,
    types: &BTreeMap<String, StructType>,
    json: &Json,
) -> Result<RawValue, String> {
    let Json::Array(items) = json else {
        return Err(format!("{json} isn't a JSON array"));
    };
    items
        .iter()
        .map(|item| match (element, item) {
            (_, Json::Null) => Ok(RawValue::Null),
            (Element::Scalar(element), item) => raw_json_scalar(element.ty, item),
            (Element::Struct { name, .. }, item) => raw_record(name, types, item),
            (Element::Array(inner), item) => raw_items(&inner.element, types, item),
            _ => Err(format!("{item} isn't an element of this array")),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(RawValue::List)
}

fn raw_record(
    type_name: &str,
    types: &BTreeMap<String, StructType>,
    json: &Json,
) -> Result<RawValue, String> {
    let Json::Object(members) = json else {
        return Err(format!("{json} isn't a JSON object"));
    };
    let entries = types.get(type_name).map_or(&[][..], |t| &t.entries);
    members
        .iter()
        .map(|(name, value)| {
            let raw = match entries
                .iter()
                .find(|e| entry_name(e) == Some(name.as_str()))
            {
                Some(entry) => raw_json(entry, types, value)?,
                // The library reports an entry the struct doesn't have.
                None => RawValue::Null,
            };
            Ok((name.clone(), raw))
        })
        .collect::<Result<Vec<_>, String>>()
        .map(RawValue::Record)
}

fn raw_json_scalar(ty: ScalarType, json: &Json) -> Result<RawValue, String> {
    match (ty, json) {
        (_, Json::Null) => Ok(RawValue::Null),
        (ScalarType::Uint | ScalarType::Int, Json::Number(n)) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .map(RawValue::Integer)
            .ok_or_else(|| format!("{n} isn't an integer")),
        (ScalarType::Uint | ScalarType::Int, Json::String(text)) => text
            .parse()
            .map(RawValue::Integer)
            .map_err(|_| format!("{text:?} isn't an integer")),
        (ScalarType::Float, Json::Number(n)) => n
            .as_f64()
            .map(RawValue::Float)
            .ok_or_else(|| format!("{n} isn't a number")),
        // As results write a float that isn't finite (spec/api.md §1).
        (ScalarType::Float, Json::Object(_)) => match element_value(ParamType::F64, json) {
            Ok(ArgumentValue::Float(x)) => Ok(RawValue::Float(x)),
            _ => Err(format!("{json} isn't a raw value of this field")),
        },
        (ScalarType::Bool, Json::Bool(b)) => Ok(RawValue::Bool(*b)),
        (ScalarType::String, Json::String(text)) => Ok(RawValue::Text(text.clone())),
        (ScalarType::Bytes, Json::String(text)) => parse_hex(text).map(RawValue::Bytes),
        (_, json) => Err(format!("{json} isn't a raw value of this field")),
    }
}

/// The set named, or the only one with a command packet for `command`.
fn choose_set(
    opened: &Opened,
    command: &str,
    named: Option<&str>,
    how: &str,
) -> anyhow::Result<String> {
    let bundle = opened.validated.bundle();
    if let Some(set) = named {
        if !bundle.sets.iter().any(|s| s.name == set) {
            let sets: Vec<&str> = bundle.sets.iter().map(|s| s.name.as_str()).collect();
            bail!("there's no set {set}; the sets are {}", sets.join(", "));
        }
        return Ok(set.to_string());
    }
    let sets: Vec<&str> = bundle
        .sets
        .iter()
        .filter(|s| s.commands.iter().any(|c| c.canonical == command))
        .map(|s| s.name.as_str())
        .collect();
    match sets.as_slice() {
        [only] => Ok((*only).to_string()),
        [] => bail!("no set encodes command {command}"),
        _ => bail!(
            "sets {} encode command {command}; say which with {how}",
            sets.join(", ")
        ),
    }
}

/// Whether a field of `entries`, or of a struct among them, writes the
/// asset's native id.
fn writes_target(entries: &[Entry], types: &BTreeMap<String, StructType>) -> bool {
    entries.iter().any(|entry| match entry {
        Entry::Field(field) => field.target == Some(true),
        Entry::Struct(inner) => types
            .get(&inner.struct_type)
            .is_some_and(|t| writes_target(&t.entries, types)),
        Entry::Array(array) => match array.element.innermost() {
            Element::Struct { name, .. } => types
                .get(name)
                .is_some_and(|t| writes_target(&t.entries, types)),
            _ => false,
        },
        _ => false,
    })
}

/// VALUE as the catalog types the argument: a list as a JSON array, and a
/// list of lists as an array of arrays.
fn argument_value(argument: &Argument, text: &str) -> Result<ArgumentValue, String> {
    let Some(list) = &argument.list else {
        return scalar_value(argument.ty, text);
    };
    let example = match list.depth() {
        1 => "a list is given as [1, 2]",
        _ => "a list of lists is given as [[1, 2], [3]]",
    };
    let values: Json = serde_json::from_str(text)
        .ok()
        .filter(Json::is_array)
        .ok_or_else(|| format!("{text:?} isn't a JSON array; {example}"))?;
    list_value(argument.ty, list, &values)
}

/// An argument's value from either form it's given in.
fn argument_form(argument: &Argument, form: Form<'_>) -> Result<ArgumentValue, String> {
    match (form, &argument.list) {
        (Form::Text(text), _) => argument_value(argument, text),
        (Form::Json(json), Some(_)) if !json.is_array() => Err(format!(
            "{json} isn't a JSON array, which a list is given as"
        )),
        (Form::Json(json), Some(list)) => list_value(argument.ty, list, json),
        (Form::Json(json), None) => element_value(argument.ty, json),
    }
}

/// A JSON array as a list of `list`'s bounds: each element a value of `ty`,
/// or for a list of lists an array in turn.
fn list_value(ty: ParamType, list: &ListBounds, values: &Json) -> Result<ArgumentValue, String> {
    let Json::Array(values) = values else {
        return Err(format!(
            "{values} isn't a JSON array; each value of a list of lists is a list"
        ));
    };
    values
        .iter()
        .map(|value| match &list.each {
            Some(each) => list_value(ty, each, value),
            None => element_value(ty, value),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(ArgumentValue::List)
}

fn scalar_value(ty: ParamType, text: &str) -> Result<ArgumentValue, String> {
    match ty {
        ParamType::F64 => text
            .parse()
            .map(ArgumentValue::Float)
            .map_err(|_| format!("{text:?} isn't a number")),
        ParamType::I64 => text
            .parse()
            .map(ArgumentValue::Int)
            .map_err(|_| format!("{text:?} isn't an integer")),
        ParamType::U64 => text
            .parse()
            .map(ArgumentValue::Uint)
            .map_err(|_| format!("{text:?} isn't an unsigned integer")),
        ParamType::Bool => match text {
            "true" => Ok(ArgumentValue::Bool(true)),
            "false" => Ok(ArgumentValue::Bool(false)),
            _ => Err(format!("{text:?} isn't true or false")),
        },
        ParamType::Str | ParamType::Enum => Ok(ArgumentValue::Text(text.to_string())),
        ParamType::Bytes => parse_hex(text).map(ArgumentValue::Bytes),
        ParamType::Time => text
            .parse::<Timestamp>()
            .map(ArgumentValue::Time)
            .map_err(|err| err.to_string()),
        other => Err(format!(
            "a {} argument can't be given on the command line",
            crate::describe::ir(&other)
        )),
    }
}

/// One element of a list argument, from its JSON form: as decode writes
/// it, so its output can be given back (an integer past ±(2^53 - 1) as
/// decimal text, a non-finite float as `{"non_finite": "NaN"}`).
fn element_value(ty: ParamType, value: &Json) -> Result<ArgumentValue, String> {
    match (ty, value) {
        (ParamType::I64 | ParamType::U64, Json::String(text)) => scalar_value(ty, text),
        (ParamType::F64, Json::Object(fields)) if fields.len() == 1 => {
            match fields.get("non_finite").and_then(Json::as_str) {
                Some("NaN") => Ok(ArgumentValue::Float(QUIET_NAN)),
                Some("inf") => Ok(ArgumentValue::Float(f64::INFINITY)),
                Some("-inf") => Ok(ArgumentValue::Float(f64::NEG_INFINITY)),
                _ => Err(format!("{value} isn't a f64 value")),
            }
        }
        (ParamType::F64, Json::Number(n)) => n
            .as_f64()
            .map(ArgumentValue::Float)
            .ok_or_else(|| format!("{n} isn't a number")),
        (ParamType::I64, Json::Number(n)) => n
            .as_i64()
            .map(ArgumentValue::Int)
            .ok_or_else(|| format!("{n} isn't an integer")),
        (ParamType::U64, Json::Number(n)) => n
            .as_u64()
            .map(ArgumentValue::Uint)
            .ok_or_else(|| format!("{n} isn't an unsigned integer")),
        (ParamType::Bool, Json::Bool(b)) => Ok(ArgumentValue::Bool(*b)),
        (ParamType::Str | ParamType::Enum, Json::String(text)) => {
            Ok(ArgumentValue::Text(text.clone()))
        }
        (ParamType::Bytes, Json::String(text)) => parse_hex(text).map(ArgumentValue::Bytes),
        (ParamType::Time, Json::String(text)) => scalar_value(ty, text),
        (ty, value) => Err(format!(
            "{value} isn't a {} value",
            crate::describe::ir(&ty)
        )),
    }
}

// ---- What an encode reports --------------------------------------------------------

/// What `morphc encode` made, under `encode` in the JSON document.
#[derive(Debug, Serialize)]
pub struct Encode {
    /// The line it came from, with --requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    ok: bool,
    /// The command as the runtime API gives it (`spec/api.md` §3.2).
    #[serde(skip_serializing_if = "Option::is_none")]
    packet: Option<EncodedCommand>,
    /// The telemetry packet as the runtime API gives it (§3.6).
    #[serde(skip_serializing_if = "Option::is_none")]
    telemetry: Option<EncodedTelemetry>,
    /// Why it couldn't be encoded: the library's stable code and message.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Failure>,
    /// For people: the payload is a JSON family's text.
    #[serde(skip)]
    json_family: bool,
    /// For people: the command packet's significance and verifiers, a line
    /// each, as `morphc inspect` shows them.
    #[serde(skip)]
    significance_and_verifiers: Vec<String>,
}

impl Encode {
    fn failed_with(code: &str, message: String) -> Encode {
        Encode {
            line: None,
            ok: false,
            packet: None,
            telemetry: None,
            json_family: false,
            significance_and_verifiers: Vec::new(),
            error: Some(Failure {
                code: code.to_string(),
                message,
            }),
        }
    }

    /// The command it encoded and why not to send it, when it's deprecated.
    fn deprecated(&self) -> Option<(&str, &str)> {
        let packet = self.packet.as_ref()?;
        Some((packet.command.as_str(), packet.deprecated.as_deref()?))
    }

    /// A payload for people: a JSON family's as its text.
    fn shown(&self, payload: &[u8]) -> String {
        match (self.json_family, std::str::from_utf8(payload)) {
            (true, Ok(text)) => text.to_string(),
            _ => hex(payload),
        }
    }
}

/// Metadata for people, `name = value`.
fn metadata_line(metadata: &[(String, Value)]) -> String {
    let metadata: Vec<String> = metadata
        .iter()
        .map(|(name, value)| match value {
            Value::Text(text) => format!("{name} = {text}"),
            Value::Integer(n) => format!("{name} = {n}"),
            other => format!("{name} = {other:?}"),
        })
        .collect();
    format!("  metadata {}\n", metadata.join(", "))
}

impl Outcome for Encode {
    const KEY: &'static str = "encode";

    fn human(&self) -> String {
        if let Some(error) = &self.error {
            return format!("error[{}]: {}\n", error.code, error.message);
        }
        if let Some(t) = &self.telemetry {
            let mut text = format!(
                "set {}  packet {}  from native id {}\n  def_version {}\n  payload {}\n",
                t.set,
                t.packet,
                t.native_id,
                t.def_version,
                self.shown(&t.payload)
            );
            if !t.metadata.is_empty() {
                text.push_str(&metadata_line(&t.metadata));
            }
            match t.event_time {
                EventTime::At(at) => text.push_str(&format!("  event time {at}\n")),
                EventTime::SinceBoot { value, unit } => {
                    text.push_str(&format!("  {value} {} since boot\n", unit.as_str()));
                }
                _ => {}
            }
            // A correlation packet that teaches when its asset booted.
            if let Some(booted) = t.booted {
                text.push_str(&format!("  booted {booted}\n"));
            }
            return text;
        }
        let Some(p) = &self.packet else {
            return String::new();
        };
        // A JSON payload is UTF-8 text, shown as sent.
        let mut text = format!(
            "set {}  command {}  encodes {}\n  def_version {}\n  payload {}\n",
            p.set,
            p.packet,
            p.command,
            p.def_version,
            self.shown(&p.payload)
        );
        if !p.metadata.is_empty() {
            text.push_str(&metadata_line(&p.metadata));
        }
        if !p.defaulted.is_empty() {
            text.push_str(&format!("  defaulted {}\n", p.defaulted.join(", ")));
        }
        if let Some(note) = &p.deprecated {
            text.push_str(&format!("  deprecated: {note}\n"));
        }
        for line in &self.significance_and_verifiers {
            text.push_str(&format!("  {line}\n"));
        }
        text
    }

    fn failed(&self) -> bool {
        !self.ok
    }
}

/// What `morphc encode --requests` made, under `encode` in the JSON
/// document: each request's result, in the file's order.
#[derive(Debug, Serialize)]
pub struct Encodes {
    ok: bool,
    requests: Vec<Encode>,
}

impl Outcome for Encodes {
    const KEY: &'static str = "encode";

    fn human(&self) -> String {
        let mut text = String::new();
        for request in &self.requests {
            if let Some(line) = request.line {
                text.push_str(&format!("line {line}: "));
            }
            text.push_str(&request.human());
            text.push('\n');
        }
        let encoded = self.requests.iter().filter(|r| r.ok).count();
        text.push_str(&format!(
            "encoded {encoded} of {} requests\n",
            self.requests.len()
        ));
        text
    }

    fn failed(&self) -> bool {
        !self.ok
    }
}
