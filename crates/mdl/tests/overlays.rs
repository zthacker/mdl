//! Overlays over any bundle the IR's shape allows (`mdl_testkit::shape`),
//! and over valid layouts (`mdl_testkit::layout`): split into a bundle
//! without some of what an overlay can give and an overlay giving it, and
//! the overlay laid on the split bundle gives back the whole one, which
//! validates when the whole one does. Each key the overlay can give is
//! moved into it, given by both, or left in the bundle alone; a family's
//! link names are split between the two; a field's, or an array's
//! innermost scalar elements', invalid values given by both are listed in
//! reverse by the overlay, the same values in another order, as are a
//! composite's lists of member values; a field's
//! `invalid_when` is placed as any key is; a command
//! field's link value, the asset's id in one, or
//! the field a command packet's length moved to the overlay names, may
//! stand in the split bundle as a fixed placeholder, which the overlay's
//! link, target or length replaces, restating it (a bytes field's in hex, which
//! IR 2.6 has, so the whole bundle, the split one and the overlay state
//! 2.6); and the split bundle states the lowest version it reads at, which
//! the overlay's raises. Laid on the whole bundle, the overlay finds every
//! value there already.
//!
//! A shape's field that holds the asset's id nearly always holds an
//! argument, a link value or a fixed value as well, so the overlay finds
//! the id there; it's the layouts whose id moves to the overlay, with a
//! placeholder left behind or none.
//!
//! The shape allows names given twice, and an overlay names the first of
//! them, as validation allows only one: so only the first family, set,
//! packet, command packet or entry of a name, or composite of a param,
//! gives the overlay anything.

use std::collections::BTreeSet;

use mdl::read::read_bundle_value;
use mdl::source::{Parsed, ParsedOverlay, SourceMap, apply_overlays, read_overlay_value};
use mdl::validate::validate;
use mdl_testkit::layout::command::{commands, json_commands, length_commands, link_commands};
use mdl_testkit::layout::{json_listed_telemetry, length_telemetry, listed_telemetry, telemetry};
use mdl_testkit::shape::bundle;
use proptest::collection::vec;
use proptest::prelude::*;
use serde_json::{Map, Value, json};

proptest! {
    #[test]
    fn an_overlay_gives_back_what_it_was_split_from(
        value in bundle(),
        choices in vec(any::<u8>(), 1..64),
    ) {
        overlaid_back(&value, choices)?;
    }

    #[test]
    fn an_overlay_split_from_a_layout_gives_back_one_that_validates(
        value in prop_oneof![
            telemetry().prop_map(|case| case.bundle),
            length_telemetry().prop_map(|case| case.bundle),
            listed_telemetry().prop_map(|case| case.bundle),
            json_listed_telemetry().prop_map(|case| case.bundle),
            commands().prop_map(|case| case.bundle),
            json_commands().prop_map(|case| case.bundle),
            link_commands().prop_map(|case| case.bundle),
            length_commands().prop_map(|case| case.bundle),
        ],
        choices in vec(any::<u8>(), 1..64),
    ) {
        let overlaid = overlaid_back(&value, choices)?;
        if let Err(diagnostics) = validate(overlaid.bundle) {
            return Err(TestCaseError::fail(format!("{diagnostics:#?}")));
        }
    }
}

/// `value` split, the overlay laid on what it was split from: the whole,
/// overlaid.
fn overlaid_back(value: &Value, choices: Vec<u8>) -> Result<Parsed, TestCaseError> {
    let (whole, rest, overlay) = split(value, choices);
    let whole = parsed(&whole)?;
    let refused =
        |diagnostics| TestCaseError::fail(format!("{diagnostics:#?}\n{overlay:#}\n{rest:#}"));
    let overlaid = apply_overlays(parsed(&rest)?, [laid(&overlay)?]).map_err(refused)?;
    prop_assert_eq!(&overlaid.bundle, &whole.bundle, "{:#}", overlay);
    let again = apply_overlays(whole.clone(), [laid(&overlay)?]).map_err(refused)?;
    prop_assert_eq!(&again.bundle, &whole.bundle, "{:#}", overlay);
    Ok(overlaid)
}

fn parsed(value: &Value) -> Result<Parsed, TestCaseError> {
    let read = read_bundle_value(value)
        .map_err(|error| TestCaseError::fail(format!("bundle: {error}\n{value:#}")))?;
    Ok(Parsed::new(read.value, SourceMap::new()))
}

fn laid(value: &Value) -> Result<ParsedOverlay, TestCaseError> {
    let overlay = read_overlay_value(value)
        .map_err(|error| TestCaseError::fail(format!("overlay: {error}\n{value:#}")))?;
    Ok(ParsedOverlay::new(overlay, SourceMap::new()))
}

/// Where a key the overlay can give goes.
enum Place {
    /// Out of the bundle, into the overlay.
    Moved,
    /// Into the overlay, and left in the bundle too.
    Both,
    /// Left in the bundle alone.
    Kept,
}

/// The whole bundle, stating 2.6 where a bytes placeholder needs it; the
/// bundle without what the overlay gives, stating the lowest version that
/// reads it; and the overlay, which states the whole bundle's.
fn split(bundle: &Value, choices: Vec<u8>) -> (Value, Value, Value) {
    let mut split = Split {
        choices: choices.into_iter().cycle(),
        hex: false,
    };
    let mut rest = bundle.clone();
    let mut overlay = Map::new();
    overlay.insert("mdl_version".into(), bundle["mdl_version"].clone());
    if let Some(catalog) = rest.get_mut("catalog").and_then(Value::as_object_mut) {
        let mut given = Map::new();
        for (kind, keys) in [
            ("params", &["limits", "description", "deprecated"][..]),
            ("commands", &["description"][..]),
        ] {
            let Some(items) = catalog.get_mut(kind).and_then(Value::as_object_mut) else {
                continue;
            };
            let notes = split.notes(items, keys);
            if !notes.is_empty() {
                given.insert(kind.into(), Value::Object(notes));
            }
        }
        overlay.insert("catalog".into(), Value::Object(given));
    }
    if let Some(families) = rest.get_mut("families").and_then(Value::as_array_mut) {
        let families = split.families(families);
        overlay.insert("families".into(), Value::Array(families));
    }
    if let Some(sets) = rest.get_mut("sets").and_then(Value::as_array_mut) {
        let sets = split.sets(sets);
        overlay.insert("sets".into(), Value::Array(sets));
    }
    let mut whole = bundle.clone();
    if split.hex {
        for value in [&mut whole, &mut rest] {
            value["mdl_version"] = json!("2.6");
        }
        overlay.insert("mdl_version".into(), json!("2.6"));
    }
    // What the bundle needs a version for may have gone to the overlay.
    for version in ["2.0", "2.1", "2.2", "2.3", "2.4", "2.5"] {
        let mut lowered = rest.clone();
        lowered["mdl_version"] = json!(version);
        if read_bundle_value(&lowered).is_ok() {
            rest = lowered;
            break;
        }
    }
    (whole, rest, Value::Object(overlay))
}

struct Split {
    choices: std::iter::Cycle<std::vec::IntoIter<u8>>,
    /// Whether a placeholder is a bytes field's hex, which IR 2.6 has.
    hex: bool,
}

impl Split {
    fn next(&mut self) -> u8 {
        self.choices.next().unwrap_or(0)
    }

    fn place(&mut self) -> Place {
        match self.next() % 3 {
            0 => Place::Moved,
            1 => Place::Both,
            _ => Place::Kept,
        }
    }

    /// One of two ways, either.
    fn coin(&mut self) -> bool {
        self.next().is_multiple_of(2)
    }

    /// A placeholder for `field`'s fixed value: 0, or in a bytes field of
    /// a fixed length with no terminator or size tag, that many bytes in
    /// lowercase hex (up to 16, to keep bundles small). `None` for another
    /// bytes field, which holds no constant.
    fn placeholder(&mut self, field: &Map<String, Value>) -> Option<Value> {
        if field.get("type").is_none_or(|ty| ty != "bytes") {
            return Some(json!(0));
        }
        let length = field.get("length")?;
        let plain = length["kind"] == "fixed"
            && length.get("terminator").is_none()
            && length.get("leading_size_bits").is_none();
        let bytes = length["bytes"]
            .as_u64()
            .filter(|bytes| plain && (1..=16).contains(bytes))?;
        self.hex = true;
        let hex: String = (0..bytes).map(|_| format!("{:02x}", self.next())).collect();
        Some(json!(hex))
    }

    /// Whether to name something the overlay gives nothing for, which it
    /// may.
    fn named_bare(&mut self) -> bool {
        self.coin()
    }

    /// `key` of `held`, where it has one, placed: taken out of it or not,
    /// and given in `given` or not.
    fn key(&mut self, held: &mut Map<String, Value>, given: &mut Map<String, Value>, key: &str) {
        let Some(value) = held.get(key).cloned() else {
            return;
        };
        match self.place() {
            Place::Moved => {
                held.remove(key);
                given.insert(key.into(), value);
            }
            Place::Both => {
                given.insert(key.into(), value);
            }
            Place::Kept => {}
        }
    }

    /// A catalog's params or commands: each one's `keys`, by its name.
    fn notes(&mut self, items: &mut Map<String, Value>, keys: &[&str]) -> Map<String, Value> {
        let mut notes = Map::new();
        for (name, item) in items.iter_mut() {
            let Some(item) = item.as_object_mut() else {
                continue;
            };
            let mut given = Map::new();
            for key in keys {
                self.key(item, &mut given, key);
            }
            if !given.is_empty() || self.named_bare() {
                notes.insert(name.clone(), Value::Object(given));
            }
        }
        notes
    }

    /// Each family's link names, split between the family and the
    /// overlay, which gives them in reverse; a family whose names aren't
    /// in order, once each, as an overlay leaves them, keeps them all.
    fn families(&mut self, families: &mut [Value]) -> Vec<Value> {
        let mut given = Vec::new();
        for family in firsts(families) {
            let name = family["name"].clone();
            let names: Vec<String> = family
                .get("link")
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .filter_map(|name| name.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let mut moved = Vec::new();
            if names.windows(2).all(|pair| pair[0] < pair[1]) {
                let mut kept = Vec::new();
                for link in names {
                    match self.place() {
                        Place::Moved => moved.push(link),
                        Place::Both => {
                            moved.push(link.clone());
                            kept.push(link);
                        }
                        Place::Kept => kept.push(link),
                    }
                }
                if kept.is_empty() {
                    family.remove("link");
                } else {
                    family.insert("link".into(), json!(kept));
                }
            }
            if !moved.is_empty() || self.named_bare() {
                moved.reverse();
                given.push(json!({ "name": name, "link": moved }));
            }
        }
        given
    }

    fn sets(&mut self, sets: &mut [Value]) -> Vec<Value> {
        let mut given = Vec::new();
        for set in firsts(sets) {
            let mut overlay = Map::new();
            overlay.insert("name".into(), set["name"].clone());
            self.key(set, &mut overlay, "time");
            if let Some(types) = set.get_mut("types").and_then(Value::as_object_mut) {
                let mut overlays = Map::new();
                for (name, ty) in types.iter_mut() {
                    let Some(entries) = ty.get_mut("entries").and_then(Value::as_array_mut) else {
                        continue;
                    };
                    let entries = self.entries(entries);
                    if !entries.is_empty() || self.named_bare() {
                        overlays.insert(name.clone(), json!({ "entries": entries }));
                    }
                }
                overlay.insert("types".into(), Value::Object(overlays));
            }
            if let Some(packets) = set.get_mut("packets").and_then(Value::as_array_mut) {
                let mut overlays = Vec::new();
                for packet in firsts(packets) {
                    let mut given = Map::new();
                    self.key(packet, &mut given, "length");
                    self.key(packet, &mut given, "time_field");
                    let entries = match packet.get_mut("entries").and_then(Value::as_array_mut) {
                        Some(entries) => self.entries(entries),
                        None => Vec::new(),
                    };
                    let composites =
                        match packet.get_mut("composites").and_then(Value::as_array_mut) {
                            Some(composites) => self.composites(composites),
                            None => Vec::new(),
                        };
                    if !given.is_empty()
                        || !entries.is_empty()
                        || !composites.is_empty()
                        || self.named_bare()
                    {
                        given.insert("name".into(), packet["name"].clone());
                        given.insert("entries".into(), Value::Array(entries));
                        given.insert("composites".into(), Value::Array(composites));
                        overlays.push(Value::Object(given));
                    }
                }
                overlay.insert("packets".into(), Value::Array(overlays));
            }
            if let Some(commands) = set.get_mut("commands").and_then(Value::as_array_mut) {
                let mut overlays = Vec::new();
                for command in firsts(commands) {
                    let mut given = Map::new();
                    let restated = self.length(command, &mut given);
                    let measured = given
                        .get("length")
                        .and_then(|length| length["field"].as_str())
                        .map(str::to_string);
                    let mut entries = match command.get_mut("entries").and_then(Value::as_array_mut)
                    {
                        Some(entries) => {
                            let mut given = self.links(entries);
                            given.extend(self.targets(entries, measured.as_deref()));
                            given
                        }
                        None => Vec::new(),
                    };
                    entries.extend(restated);
                    if !given.is_empty() || !entries.is_empty() || self.named_bare() {
                        given.insert("name".into(), command["name"].clone());
                        given.insert("entries".into(), Value::Array(entries));
                        overlays.push(Value::Object(given));
                    }
                }
                overlay.insert("commands".into(), Value::Array(overlays));
            }
            given.push(Value::Object(overlay));
        }
        given
    }

    /// The catalog params of the fields and arrays among `entries`, their
    /// invalid values, and a field's `invalid_when`.
    fn entries(&mut self, entries: &mut [Value]) -> Vec<Value> {
        let mut given = Vec::new();
        for entry in firsts(entries) {
            if !matches!(entry["kind"].as_str(), Some("field" | "array")) {
                continue;
            }
            let mut overlay = Map::new();
            self.key(entry, &mut overlay, "canonical");
            if let Some(holder) = sentinel_holder(entry) {
                self.sentinels(holder, &mut overlay);
            }
            if entry["kind"] == "field" {
                self.key(entry, &mut overlay, "invalid_when");
            }
            if !overlay.is_empty() || self.named_bare() {
                overlay.insert("name".into(), entry["name"].clone());
                given.push(Value::Object(overlay));
            }
        }
        given
    }

    /// The invalid values of a packet's composites, each named by its
    /// param.
    fn composites(&mut self, composites: &mut [Value]) -> Vec<Value> {
        let mut given = Vec::new();
        for composite in firsts_by(composites, "canonical") {
            let mut overlay = Map::new();
            self.sentinels(composite, &mut overlay);
            if !overlay.is_empty() || self.named_bare() {
                overlay.insert("canonical".into(), composite["canonical"].clone());
                given.push(Value::Object(overlay));
            }
        }
        given
    }

    /// The invalid values `holder` lists, placed; given by both, the
    /// overlay lists them in reverse.
    fn sentinels(&mut self, holder: &mut Map<String, Value>, given: &mut Map<String, Value>) {
        let Some(values) = holder
            .get("invalid")
            .and_then(Value::as_array)
            .filter(|values| !values.is_empty())
            .cloned()
        else {
            return;
        };
        match self.place() {
            Place::Moved => {
                holder.remove("invalid");
                given.insert("invalid".into(), Value::Array(values));
            }
            Place::Both => {
                let reversed = values.into_iter().rev().collect();
                given.insert("invalid".into(), Value::Array(reversed));
            }
            Place::Kept => {}
        }
    }

    /// A command packet's `length`, placed. One moved out whose field (the
    /// first entry of its name) is a field that takes no value from
    /// elsewhere may leave it a placeholder value, which the overlay
    /// restates: returned as the overlay's entry.
    /// One whose field takes a value from elsewhere, which an overlay's
    /// length refuses, stays in the bundle too; and one whose field holds
    /// a link value, which the overlay may give too, stays in the bundle
    /// alone, since an overlay that gives its length field a link is
    /// refused when read.
    fn length(
        &mut self,
        command: &mut Map<String, Value>,
        given: &mut Map<String, Value>,
    ) -> Option<Value> {
        let length = command.get("length").cloned()?;
        let place = self.place();
        let named = length["field"].as_str().map(str::to_string);
        let field_at = named.as_ref().and_then(|name| {
            command
                .get("entries")
                .and_then(Value::as_array)
                .and_then(|entries| {
                    entries
                        .iter()
                        .position(|entry| entry["name"].as_str() == Some(name))
                })
        });
        let field = field_at.map(|at| &command["entries"][at]);
        let is_field = field.is_some_and(|field| field["kind"] == "field");
        let free = !is_field
            || field.is_some_and(|field| {
                ["argument", "link", "value"]
                    .iter()
                    .all(|key| field.get(*key).is_none())
                    && field.get("target") != Some(&Value::Bool(true))
            });
        let linked = field.is_some_and(|field| field.get("link").is_some());
        let moved = match place {
            Place::Kept => return None,
            _ if linked => return None,
            Place::Moved if free => {
                command.remove("length");
                true
            }
            _ => false,
        };
        given.insert("length".into(), length);
        let at = field_at.filter(|_| moved && is_field && self.coin())?;
        let field = command["entries"][at].as_object()?.clone();
        let value = self.placeholder(&field)?;
        command["entries"][at]["value"] = value.clone();
        Some(json!({ "name": named, "value": value }))
    }

    /// The link values of the fields among a command packet's `entries`.
    /// One moved out of its field leaves it a placeholder value, which the
    /// overlay restates, or none, so a field that encodes an argument,
    /// holds the asset's id or has a value as well keeps its own.
    fn links(&mut self, entries: &mut [Value]) -> Vec<Value> {
        let mut given = Vec::new();
        for entry in firsts(entries) {
            if entry["kind"] != "field" {
                continue;
            }
            let Some(link) = entry.get("link").cloned() else {
                continue;
            };
            let free = entry.get("argument").is_none()
                && entry.get("target") != Some(&Value::Bool(true))
                && entry.get("value").is_none();
            let place = self.place();
            if let Place::Kept = place {
                continue;
            }
            let mut overlay = json!({ "name": entry["name"], "link": link });
            match (place, free) {
                (Place::Moved, true) => {
                    entry.remove("link");
                    if self.coin()
                        && let Some(value) = self.placeholder(entry)
                    {
                        entry.insert("value".into(), value.clone());
                        overlay["value"] = value;
                    }
                }
                // The field keeps its link, which the overlay finds there,
                // whatever it restates.
                _ => {
                    if self.coin() {
                        overlay["value"] = json!(0);
                    }
                }
            }
            given.push(overlay);
        }
        given
    }

    /// The fields among a command packet's `entries` that hold the asset's
    /// id. One moved out of its field leaves it a placeholder value, which
    /// the overlay restates, or none; a field that takes a value from
    /// elsewhere as well keeps its `target`, which the overlay finds
    /// there, whatever it restates. The field the overlay's own length
    /// names (`measured`) gives the overlay nothing: one that makes its
    /// length field hold the id is refused when read.
    fn targets(&mut self, entries: &mut [Value], measured: Option<&str>) -> Vec<Value> {
        let mut given = Vec::new();
        for entry in firsts(entries) {
            if entry["kind"] != "field" || entry.get("target") != Some(&Value::Bool(true)) {
                continue;
            }
            if measured.is_some_and(|name| entry["name"] == name) {
                continue;
            }
            let free = ["argument", "link", "value"]
                .iter()
                .all(|key| entry.get(*key).is_none());
            let place = self.place();
            if let Place::Kept = place {
                continue;
            }
            let mut overlay = json!({ "name": entry["name"], "target": true });
            match (place, free) {
                (Place::Moved, true) => {
                    entry.remove("target");
                    if self.coin()
                        && let Some(value) = self.placeholder(entry)
                    {
                        entry.insert("value".into(), value.clone());
                        overlay["value"] = value;
                    }
                }
                _ => {
                    if self.coin() {
                        overlay["value"] = json!(0);
                    }
                }
            }
            given.push(overlay);
        }
        given
    }
}

/// What holds a field's or array's invalid values: the field, or the
/// array's innermost element, where it's a scalar.
fn sentinel_holder(entry: &mut Map<String, Value>) -> Option<&mut Map<String, Value>> {
    if entry.get("kind")? == "field" {
        return Some(entry);
    }
    let mut element = entry.get_mut("element")?.as_object_mut()?;
    while element.get("kind")? == "array" {
        element = element.get_mut("element")?.as_object_mut()?;
    }
    (element.get("kind")? == "scalar").then_some(element)
}

/// The objects among `items` whose name no item before them has, as the
/// first of a name is the one an overlay names. A padding entry has no
/// name and is never named.
fn firsts(items: &mut [Value]) -> Vec<&mut Map<String, Value>> {
    firsts_by(items, "name")
}

/// The objects among `items` whose `key` no item before them has: a
/// composite is named by its param, `canonical`.
fn firsts_by<'v>(items: &'v mut [Value], key: &str) -> Vec<&'v mut Map<String, Value>> {
    let mut seen = BTreeSet::new();
    items
        .iter_mut()
        .filter_map(Value::as_object_mut)
        .filter(|item| match item.get(key).and_then(Value::as_str) {
            Some(name) => seen.insert(name.to_string()),
            None => false,
        })
        .collect()
}
