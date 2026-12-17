//! XTCE units, which are free text, as UCUM codes.

use mdl::units::Unit;

/// Spellings XTCE documents use for units MDL knows, lowercase, and the
/// UCUM code for each.
const SPELLINGS: &[(&str, &str)] = &[
    ("degc", "Cel"),
    ("deg c", "Cel"),
    ("°c", "Cel"),
    ("celsius", "Cel"),
    ("degrees c", "Cel"),
    ("degf", "[degF]"),
    ("°f", "[degF]"),
    ("fahrenheit", "[degF]"),
    ("kelvin", "K"),
    ("degree", "deg"),
    ("degrees", "deg"),
    ("°", "deg"),
    ("radian", "rad"),
    ("radians", "rad"),
    ("volt", "V"),
    ("volts", "V"),
    ("amp", "A"),
    ("amps", "A"),
    ("ampere", "A"),
    ("amperes", "A"),
    ("watt", "W"),
    ("watts", "W"),
    ("hertz", "Hz"),
    ("second", "s"),
    ("seconds", "s"),
    ("sec", "s"),
    ("secs", "s"),
    ("millisecond", "ms"),
    ("milliseconds", "ms"),
    ("msec", "ms"),
    ("meter", "m"),
    ("meters", "m"),
    ("metre", "m"),
    ("metres", "m"),
    ("percent", "%"),
    ("byte", "By"),
    ("bytes", "By"),
    ("octet", "By"),
    ("octets", "By"),
    ("bits", "bit"),
];

/// What a unit's text is in UCUM.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ucum {
    Code(String),
    /// A UCUM code that documents often use for another unit, or one with
    /// such a code in it: `letter`.
    Ambiguous {
        letter: &'static str,
        reads: &'static str,
        meant: &'static str,
        /// How to write the unit that's meant.
        advice: &'static str,
    },
    Unknown,
}

/// A UCUM code that XTCE documents often use for another unit.
struct Ambiguity {
    letter: &'static str,
    /// The unit UCUM reads, and the one documents mean.
    reads: &'static str,
    meant: &'static str,
    /// How to write that one, alone and in a product: Celsius and
    /// Fahrenheit stand alone, as a product can't carry their offset.
    alone: &'static str,
    product: &'static str,
}

const AMBIGUOUS: &[Ambiguity] = &[
    Ambiguity {
        letter: "C",
        reads: "coulomb",
        meant: "degrees Celsius",
        alone: "write degC for degrees Celsius",
        product: "write K there, which is as large as a degree Celsius",
    },
    Ambiguity {
        letter: "F",
        reads: "farad",
        meant: "degrees Fahrenheit",
        alone: "write degF for degrees Fahrenheit",
        product: "MDL has no unit for a degree Fahrenheit in a product",
    },
    Ambiguity {
        letter: "G",
        reads: "gauss",
        meant: "standard gravity",
        alone: "write [g] for standard gravity",
        product: "write [g] for standard gravity",
    },
];

/// The UCUM code for a unit's text: the text itself when it's a code MDL
/// knows, else a spelling from the table, else for a logarithmic unit an
/// annotation of the text. A code that names one of the [`AMBIGUOUS`]
/// letters without a prefix is neither, alone or in a product: `C/min` is
/// mostly a rate of cooling, and `G2/Hz` a vibration's spectrum.
pub(crate) fn ucum(text: &str) -> Ucum {
    let text = text.trim();
    if Unit::parse(text).is_ok() {
        let code = unannotated(text);
        // Its symbols, prefixes and all, are its runs of letters.
        let names = |letter: &str| {
            code.split(|c: char| !c.is_ascii_alphabetic())
                .any(|symbol| symbol == letter)
        };
        let ambiguous = AMBIGUOUS.iter().find(|ambiguity| names(ambiguity.letter));
        return match ambiguous {
            Some(ambiguity) => Ucum::Ambiguous {
                letter: ambiguity.letter,
                reads: ambiguity.reads,
                meant: ambiguity.meant,
                advice: if code == ambiguity.letter {
                    ambiguity.alone
                } else {
                    ambiguity.product
                },
            },
            None => Ucum::Code(text.to_string()),
        };
    }
    let lower = text.to_lowercase();
    if let Some((_, code)) = SPELLINGS.iter().find(|(spelling, _)| *spelling == lower) {
        return Ucum::Code((*code).to_string());
    }
    let annotation = format!("{{{text}}}");
    if logarithmic(text) && Unit::parse(&annotation).is_ok() {
        return Ucum::Code(annotation);
    }
    Ucum::Unknown
}

/// A UCUM code without its annotations, which say what's measured and not
/// in what: `C{peak}` is a `C`.
fn unannotated(code: &str) -> String {
    let mut annotation = false;
    code.chars()
        .filter(|&c| {
            let kept = !annotation && c != '{';
            annotation = (annotation || c == '{') && c != '}';
            kept
        })
        .collect()
}

/// Whether a unit's text is a level's: UCUM's neper or bel, the bel
/// prefixed with `d` mostly, alone or with what it's relative to after it
/// (`dB[mW]`, `dBm`, `dB/K`). MDL converts none of them.
fn logarithmic(text: &str) -> bool {
    text.starts_with("dB") || text == "Np" || text == "B" || text.starts_with("B[")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_is_a_code_mdl_knows() {
        for (spelling, code) in SPELLINGS {
            assert!(Unit::parse(code).is_ok(), "{spelling} -> {code}");
            assert_eq!(spelling.to_lowercase(), *spelling);
        }
    }

    #[test]
    fn codes_pass_and_spellings_map() {
        let code = |text: &str| Ucum::Code(text.to_string());
        assert_eq!(ucum("V"), code("V"));
        assert_eq!(ucum("m/s"), code("m/s"));
        assert_eq!(ucum(" Cel "), code("Cel"));
        assert_eq!(ucum("degC"), code("Cel"));
        assert_eq!(ucum("Volts"), code("V"));
        assert_eq!(ucum("Octets"), code("By"));
        assert_eq!(ucum("units:Becquerel"), Ucum::Unknown);
        assert!(matches!(
            ucum("C"),
            Ucum::Ambiguous {
                reads: "coulomb",
                ..
            }
        ));
        assert!(matches!(ucum("F"), Ucum::Ambiguous { reads: "farad", .. }));
        assert!(matches!(ucum("G"), Ucum::Ambiguous { reads: "gauss", .. }));
        // So is each in a product, where documents mean the other as often.
        for (letter, codes) in [
            ("C", ["C/min", "W/C", "C{peak}"]),
            ("F", ["F/h", "m.F", "(F.s)/m"]),
            ("G", ["G2/Hz", "m/G", "G{rms}"]),
        ] {
            for text in codes {
                assert!(
                    matches!(ucum(text), Ucum::Ambiguous { letter: found, .. } if found == letter),
                    "{text}"
                );
            }
        }
        // An annotation makes no product of it: a peak is in degrees.
        let advice = |text: &str| match ucum(text) {
            Ucum::Ambiguous { advice, .. } => advice,
            other => panic!("{text}: {other:?}"),
        };
        for text in ["C", "C{peak}"] {
            assert_eq!(advice(text), "write degC for degrees Celsius", "{text}");
        }
        assert_eq!(
            advice("C{peak}/min"),
            "write K there, which is as large as a degree Celsius"
        );
        // A prefixed one, a prefix and an annotation's letters aren't.
        for text in [
            "uC", "uF", "pF/m", "mG", "mG2/Hz", "GHz", "Gy", "GiBy", "V{G}", "[g]", "[degF]", "cd",
            "Cel",
        ] {
            assert_eq!(ucum(text), code(text), "{text}");
        }
    }

    #[test]
    fn logarithmic_units_are_annotations_of_their_text() {
        for text in [
            "dB", "dB[mW]", "dBm", "dBW", "dB/K", "dB-Hz", "dB(Hz)", "B", "B[W]", "Np",
        ] {
            assert_eq!(ucum(text), Ucum::Code(format!("{{{text}}}")), "{text}");
        }
        // A code of the same letters is that code: the baud, the becquerel
        // and the decibecquerel, the byte.
        for code in ["Bd", "Bq", "dBq", "dBd", "By"] {
            assert_eq!(ucum(code), Ucum::Code(code.to_string()));
        }
        // What an annotation can't hold, or no level's unit.
        for text in ["dB{m}", "dBµV", "Bananas", "NpX", "db", "d"] {
            assert_eq!(
                ucum(text),
                match text {
                    "d" => Ucum::Code("d".to_string()),
                    _ => Ucum::Unknown,
                },
                "{text}"
            );
        }
    }
}
