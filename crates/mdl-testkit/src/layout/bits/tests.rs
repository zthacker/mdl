use std::collections::BTreeMap;

use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;

use super::*;

/// How often each role came up over `cases` draws.
type Seen = BTreeMap<String, usize>;

fn note(found: &mut Seen, role: impl Into<String>) {
    *found.entry(role.into()).or_default() += 1;
}

/// What a container's entries hold.
fn shapes(entries: &[Entry], holder: &str, found: &mut Seen) {
    for entry in entries {
        let varies = if entry.when.is_some() {
            "optional"
        } else {
            "always"
        };
        match &entry.node {
            Node::Align => note(found, format!("align in a {holder}")),
            Node::Number(_, number) => {
                note(
                    found,
                    format!("{varies} {:?}", number.kind)
                        .split('(')
                        .next()
                        .unwrap(),
                );
                if number.named {
                    note(found, "a named order");
                }
            }
            Node::Bytes(..) => note(found, "bytes"),
            Node::Padding(_) => note(found, "padding"),
            Node::Struct(_, ty) => {
                note(found, format!("{varies} struct in a {holder}"));
                shapes(&ty.entries, "struct", found);
            }
            Node::Array(_, count, element) => {
                let count = match count {
                    Count::Fixed(_) => "fixed",
                    Count::Field { .. } => "counted",
                    Count::Rest => "remaining",
                };
                match element {
                    Element::Number(number) if number.kind.bits() % 8 != 0 => {
                        note(found, format!("{count} elements inside bytes"));
                    }
                    Element::Number(_) => note(found, format!("{count} elements of bytes")),
                    Element::Struct(ty) => {
                        note(found, format!("{count} structs"));
                        shapes(&ty.entries, "element", found);
                    }
                }
            }
        }
        if entry.offset.is_some() {
            note(found, "an offset");
        }
    }
}

/// Valid layouts hold every shape in every container, values that start at
/// every bit of a byte and run on into the next in each order that lets
/// them, and aligns that skip every number of bits there is to skip.
#[test]
fn layouts_of_bits_reach_every_place_within_a_byte() {
    let mut runner = TestRunner::deterministic();
    let strategy = (orders(), any::<(u32, u32)>(), drawn(), seeds());
    let mut found = Seen::new();
    for _ in 0..3000 {
        let (order, widths, draws, seeds) = strategy.new_tree(&mut runner).unwrap().current();
        let name = format!(
            "{}{}",
            if order.little { "little" } else { "big" },
            if order.lsb { " lsb" } else { "" }
        );
        let (header, _) = header(order, widths);
        let packets = laid(order, &header, vec![draws], true);
        shapes(&packets[0].1, "packet", &mut found);
        let given = Values::new();
        let mut filler = Filler::new(order, &seeds.0, &given);
        filler.packet("p0", &packets[0].1);
        for &(start, size, _, order) in &filler.bits.values {
            let spans = start / 8 != (start + size - 1) / 8;
            let place = start % 8;
            if spans && order.runs_on() && place != 0 {
                note(&mut found, format!("{name}: runs on from {place}"));
                if (start + size - 1) / 8 - start / 8 == 8 {
                    note(&mut found, "nine bytes");
                }
            }
            if spans && !order.runs_on() {
                note(&mut found, format!("{name}: whole bytes"));
            }
            if !spans && size < 8 && !order.runs_on() && place != 0 {
                note(&mut found, format!("{name}: inside a byte"));
            }
        }
        let mut at = 0;
        for reach in &filler.reaches {
            if reach.padding && reach.needs - at < 8 {
                note(&mut found, format!("skips {}", reach.needs - at));
            }
            at = reach.needs;
        }
    }
    let mut wanted: Vec<String> = Vec::new();
    for holder in ["packet", "struct", "element"] {
        wanted.push(format!("align in a {holder}"));
        wanted.push(format!("optional struct in a {holder}"));
    }
    for kind in ["Uint", "Int", "Float", "Bool"] {
        wanted.push(format!("always {kind}"));
        wanted.push(format!("optional {kind}"));
    }
    wanted.push("remaining structs".to_string());
    for count in ["fixed", "counted"] {
        wanted.push(format!("{count} elements inside bytes"));
        wanted.push(format!("{count} elements of bytes"));
        wanted.push(format!("{count} structs"));
    }
    for role in [
        "a named order",
        "bytes",
        "padding",
        "an offset",
        "nine bytes",
    ] {
        wanted.push(role.to_string());
    }
    wanted.extend((0..8).map(|skip| format!("skips {skip}")));
    for order in ["little", "little lsb", "big", "big lsb"] {
        wanted.extend((1..8).map(|place| format!("{order}: runs on from {place}")));
        wanted.push(format!("{order}: whole bytes"));
    }
    // Only a value whose bits don't run on is held inside one.
    for order in ["little", "big lsb"] {
        wanted.push(format!("{order}: inside a byte"));
    }
    let missing: Vec<&String> = wanted
        .iter()
        .filter(|role| !found.contains_key(*role))
        .collect();
    assert!(missing.is_empty(), "never: {missing:?}\n{found:#?}");
}

/// Layouts left as drawn are refused for each reason alone and together,
/// and often enough for none.
#[test]
fn layouts_left_as_drawn_are_refused_for_every_reason() {
    let mut runner = TestRunner::deterministic();
    let strategy = bits_validation();
    let mut found = Seen::new();
    for _ in 0..1500 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        let codes: BTreeSet<&str> = case.refused.iter().map(|(code, _)| *code).collect();
        note(&mut found, codes.into_iter().collect::<Vec<_>>().join("+"));
    }
    for (codes, least) in [
        ("", 150),
        ("alignment", 150),
        ("byte_order", 15),
        ("overlap", 15),
    ] {
        let seen = found.get(codes).copied().unwrap_or(0);
        assert!(seen >= least, "{codes:?} alone {seen} times: {found:?}");
    }
}

/// Cut messages stop where each thing that can be read short is. A number in
/// an array never is: the bits its array takes are checked first (§5.5).
#[test]
fn cut_messages_of_bits_stop_everywhere() {
    let mut runner = TestRunner::deterministic();
    let strategy = bits_damaged();
    let mut found = BTreeSet::new();
    for _ in 0..400 {
        let case = strategy.new_tree(&mut runner).unwrap().current();
        for damage in case.messages.iter().filter_map(|m| m.damage.as_ref()) {
            found.extend(damage.routes.iter().copied());
        }
    }
    for place in [
        Place::Array,
        Place::ArrayBitEach,
        Place::Field,
        Place::Padding,
        Place::PaddingInStruct,
        Place::PaddingInElement,
    ] {
        assert!(
            found.contains(&Route::Cut(place)),
            "never at {place:?}: {found:?}"
        );
    }
}
