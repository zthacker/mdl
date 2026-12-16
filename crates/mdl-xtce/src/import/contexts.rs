//! Context calibrators: a calibration chosen by a condition on the
//! parameter's own raw value, as a piecewise conversion (IR 2.6).
//!
//! XTCE lists contexts in order, and the first whose condition holds
//! calibrates the value; the default calibrator takes the rest. Each
//! condition is a set of raw values, so each context's segments are its
//! set less those before it, and the default's are what's left.

use mdl::source::Span;

use super::conditions::{CRITERIA, Parts, Written};
use super::values::Domain;
use super::verifiers::integer_text;
use super::{Import, ParamKey};
use crate::Code;
use crate::out::{List, Object};
use crate::space::Kind;
use crate::types::{Calibration, Calibrator, Contexts, Scalar, Shape, calibrator};
use crate::xml::{El, Expect};

/// The whole numbers of at most this size are each their own double, so
/// one compares with a converted integer as the integer does.
const WHOLE: f64 = 9_007_199_254_740_991.0;

/// A place between raw values: just before `at`, or just after it.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
struct Cut {
    at: f64,
    after: bool,
}

impl Cut {
    const LOW: Cut = Cut::before(f64::NEG_INFINITY);
    const HIGH: Cut = Cut::after(f64::INFINITY);

    const fn before(at: f64) -> Cut {
        Cut { at, after: false }
    }

    const fn after(at: f64) -> Cut {
        Cut { at, after: true }
    }

    /// The place among whole numbers alone, always just before one.
    fn whole(self) -> Cut {
        if self.at.is_infinite() {
            return self;
        }
        Cut::before(if self.after {
            self.at.floor() + 1.0
        } else {
            self.at.ceil()
        })
    }
}

/// A set of raw values: ranges from one place to a later one, in order,
/// apart.
#[derive(Debug, Clone, PartialEq)]
struct RawValues(Vec<(Cut, Cut)>);

impl RawValues {
    fn all() -> RawValues {
        RawValues(vec![(Cut::LOW, Cut::HIGH)])
    }

    fn between(low: Cut, high: Cut) -> RawValues {
        RawValues(if low < high {
            vec![(low, high)]
        } else {
            Vec::new()
        })
    }

    /// The values `x` for which `x op value` holds.
    fn compared(op: &str, value: f64) -> RawValues {
        let (before, after) = (Cut::before(value), Cut::after(value));
        match op {
            "lt" => RawValues::between(Cut::LOW, before),
            "le" => RawValues::between(Cut::LOW, after),
            "gt" => RawValues::between(after, Cut::HIGH),
            "ge" => RawValues::between(before, Cut::HIGH),
            "ne" => RawValues::between(before, after).rest(),
            _ => RawValues::between(before, after),
        }
    }

    /// The whole numbers among them.
    fn whole(&self) -> RawValues {
        // Ranges apart may come to touch, or to hold none.
        self.0
            .iter()
            .fold(RawValues(Vec::new()), |held, (low, high)| {
                held.or(&RawValues::between(low.whole(), high.whole()))
            })
    }

    /// Every value not among them.
    fn rest(&self) -> RawValues {
        let mut rest = Vec::new();
        let mut from = Cut::LOW;
        for (low, high) in &self.0 {
            if from < *low {
                rest.push((from, *low));
            }
            from = *high;
        }
        if from < Cut::HIGH {
            rest.push((from, Cut::HIGH));
        }
        RawValues(rest)
    }

    /// The values in both.
    fn and(&self, other: &RawValues) -> RawValues {
        let mut both = Vec::new();
        for (low, high) in &self.0 {
            for (other_low, other_high) in &other.0 {
                let from = if low < other_low { other_low } else { low };
                let to = if high < other_high { high } else { other_high };
                if from < to {
                    both.push((*from, *to));
                }
            }
        }
        RawValues(both)
    }

    /// The values in either.
    fn or(&self, other: &RawValues) -> RawValues {
        self.rest().and(&other.rest()).rest()
    }
}

/// The raw values a field holds.
#[derive(Debug, Clone, Copy)]
enum Holds {
    Integers(Domain),
    /// A 32-bit float's, or a 64-bit one's.
    Singles,
    Doubles,
}

impl Holds {
    fn of(scalar: &Scalar<'_>) -> Holds {
        let size = scalar.size_bits.map_or(0, |(bits, _)| bits);
        match Domain::of(scalar.ty.0, size, scalar.signed.map(|(form, _)| form)) {
            Some(domain) => Holds::Integers(domain),
            None if size == 32 => Holds::Singles,
            None => Holds::Doubles,
        }
    }

    /// Whether a finite one is between two places.
    fn between(self, low: Cut, high: Cut) -> bool {
        let (first, last) = match self {
            Holds::Integers(domain) => {
                let (low, high) = (low.whole(), high.whole());
                return low < high
                    && low < Cut::after(domain.high as f64)
                    && Cut::before(domain.low as f64) < high;
            }
            Holds::Singles => (
                if low.after {
                    f64::from((low.at as f32).next_up())
                } else {
                    low.at
                },
                if high.after {
                    high.at
                } else {
                    f64::from((high.at as f32).next_down())
                },
            ),
            Holds::Doubles => (
                if low.after { low.at.next_up() } else { low.at },
                if high.after {
                    high.at
                } else {
                    high.at.next_down()
                },
            ),
        };
        first <= last && first < f64::INFINITY && last > f64::NEG_INFINITY
    }

    /// Whether it holds any of `values`.
    fn any(self, values: &RawValues) -> bool {
        values.0.iter().any(|(low, high)| self.between(*low, *high))
    }

    /// A compared value as the double a raw value is compared with. `Err`
    /// finishes a sentence saying why `op` can't compare with it.
    ///
    /// XTCE converts it to the parameter's type, and cuts an integer to its
    /// size: a value the field can't hold would be another, so `==` and
    /// `!=` take none, nor does any comparison of a signed field take a bit
    /// pattern past its largest value (`0xFF` in eight bits, which is -1).
    /// An ordering with a number past the field says what it says.
    fn value(self, op: &str, text: &str) -> Result<f64, String> {
        let not_finite = || {
            let kind = match self {
                Holds::Singles => "32-bit float",
                Holds::Integers(_) | Holds::Doubles => "number",
            };
            format!("{text:?} isn't a finite {kind}")
        };
        let integer = integer_text(text);
        let value = match (self, integer) {
            (Holds::Singles, Some(n)) => f64::from(n as f32),
            (Holds::Singles, None) => f64::from(text.parse::<f32>().map_err(|_| not_finite())?),
            (_, Some(n)) => n as f64,
            (_, None) => text.parse::<f64>().map_err(|_| not_finite())?,
        };
        if !value.is_finite() {
            return Err(not_finite());
        }
        if let Holds::Integers(Domain { low, high }) = self {
            // A number with no fraction (`7.0`) is an integer too.
            let whole = integer.or((value.fract() == 0.0).then_some(value as i128));
            let held = whole.is_some_and(|n| (low..=high).contains(&n));
            let pattern = text.trim_start_matches(['-', '+']);
            let pattern = ["0x", "0X", "0o", "0O", "0b", "0B"]
                .iter()
                .any(|prefix| pattern.starts_with(prefix));
            if !held && (matches!(op, "eq" | "ne") || (pattern && low < 0)) {
                return Err(format!("it holds {low} to {high}, so it's never {text}"));
            }
            if value.abs() > WHOLE {
                return Err(format!(
                    "{text} is past ±(2^53 - 1), where a conversion reads an integer as the \
                     nearest double"
                ));
            }
        }
        // Not -0.0, which compares as 0 does.
        Ok(value + 0.0)
    }
}

/// The parameter whose contexts are read.
struct Own<'a, 'd> {
    key: &'a ParamKey<'d>,
    /// The SpaceSystem of its type, which the contexts are written in.
    space: usize,
    /// What its field holds.
    holds: Holds,
}

/// One part of the piecewise conversion.
struct Piece {
    low: Cut,
    high: Cut,
    formula: Object,
    span: Span,
}

impl<'d> Import<'d, '_> {
    /// `shape`, its type's context calibrators read for the parameter
    /// `key` that has it: which parameter a context compares decides
    /// whether MDL can say it, and the type doesn't know its parameter.
    pub(super) fn with_contexts(
        &mut self,
        key: &ParamKey<'d>,
        shape: Shape<'d>,
    ) -> Option<Shape<'d>> {
        match shape {
            Shape::Scalar(mut scalar) => {
                if let Some(contexts) = scalar.contexts.take() {
                    scalar.conversion = Some(self.piecewise(key, &scalar, &contexts)?);
                }
                Some(Shape::Scalar(scalar))
            }
            shape => match contexts_inside(&shape) {
                Some(span) => {
                    self.report.error(
                        Code::Unsupported,
                        span,
                        "context calibrators of an aggregate's member or an array's element \
                         aren't supported: MDL reads them for a parameter that is one value",
                    );
                    None
                }
                None => Some(shape),
            },
        }
    }

    /// The conversion of a parameter with context calibrators.
    fn piecewise(
        &mut self,
        key: &ParamKey<'d>,
        scalar: &Scalar<'d>,
        contexts: &Contexts<'d>,
    ) -> Option<Object> {
        let list = contexts.list;
        list.check(
            &Expect {
                attrs: &[],
                children: &["ContextCalibrator"],
                ignored: &[],
                text: false,
            },
            self.report,
        );
        if list.child("ContextCalibrator").is_none() {
            self.report.error(
                Code::Invalid,
                list.span(),
                "a ContextCalibratorList holds ContextCalibrators",
            );
            return None;
        }
        let own = Own {
            key,
            space: contexts.space,
            holds: Holds::of(scalar),
        };
        let mut pieces = Vec::new();
        let mut left = RawValues::all();
        let mut complete = true;
        for context in list.all("ContextCalibrator") {
            let Some((values, formula)) = self.context(&own, context) else {
                complete = false;
                continue;
            };
            let taken = values.and(&left);
            if !own.holds.any(&taken) {
                self.report.warning(
                    Code::Ignored,
                    context.span(),
                    "this context never applies: those before it match every value it does",
                );
            }
            add(&mut pieces, &taken, own.holds, &formula, context.span());
            left = left.and(&values.rest());
        }
        if !complete {
            return None;
        }
        if let Some(default) = &contexts.default
            && own.holds.any(&left)
        {
            let formula = self.formula(default)?;
            add(&mut pieces, &left, own.holds, &formula, default.span);
        }
        pieces.sort_by(|a, b| {
            a.low
                .partial_cmp(&b.low)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        match pieces.as_slice() {
            // Every raw value goes through one calibrator.
            [piece] if piece.low == Cut::LOW && piece.high == Cut::HIGH => {
                Some(piece.formula.clone())
            }
            _ => {
                let whole = matches!(own.holds, Holds::Integers(_));
                Some(conversion(&pieces, whole, list.span()))
            }
        }
    }

    /// A ContextCalibrator: the raw values it's for, and its formula.
    fn context(&mut self, own: &Own<'_, 'd>, el: El<'d>) -> Option<(RawValues, Object)> {
        el.check(
            &Expect {
                attrs: &[],
                children: &["ContextMatch", "Calibrator"],
                ignored: &[],
                text: false,
            },
            self.report,
        );
        let (Some(matched), Some(calibration)) = (el.child("ContextMatch"), el.child("Calibrator"))
        else {
            self.report.error(
                Code::Invalid,
                el.span(),
                "a ContextCalibrator has a ContextMatch and a Calibrator",
            );
            return None;
        };
        // Both are read, so each says what's wrong with it.
        let values = self.context_values(own, matched);
        let formula =
            calibrator(calibration, self.report).and_then(|calibrator| self.formula(&calibrator));
        let values = match own.holds {
            Holds::Integers(_) => values?.whole(),
            Holds::Singles | Holds::Doubles => values?,
        };
        if !own.holds.any(&values) {
            let holds = match own.holds {
                Holds::Integers(Domain { low, high }) => format!("holds {low} to {high}"),
                Holds::Singles => "is a 32-bit float".to_string(),
                Holds::Doubles => "is a 64-bit float".to_string(),
            };
            let this = self.describe(own.key);
            self.report.error(
                Code::Invalid,
                matched.span(),
                format!("{this} {holds}, so this context never matches"),
            );
            return None;
        }
        Some((values, formula?))
    }

    /// A segment's conversion: a polynomial's.
    fn formula(&mut self, calibrator: &Calibrator) -> Option<Object> {
        match &calibrator.calibration {
            Calibration::Polynomial { .. } => Some(calibrator.conversion()),
            Calibration::Spline { span, .. } => {
                self.report.error(
                    Code::Unsupported,
                    *span,
                    "a spline calibrator with context calibrators isn't supported: each part of \
                     an MDL piecewise conversion is a polynomial",
                );
                None
            }
        }
    }

    /// The raw values a ContextMatch holds for.
    fn context_values(&mut self, own: &Own<'_, 'd>, el: El<'d>) -> Option<RawValues> {
        el.check(
            &Expect {
                attrs: &[],
                children: CRITERIA,
                ignored: &[],
                text: false,
            },
            self.report,
        );
        let criterion = self.criterion(el, "a calibrator chosen")?;
        match criterion.name() {
            "Comparison" => self.own_comparison(own, Written::Attributes(criterion)),
            "ComparisonList" => {
                let mut values = RawValues::all();
                for comparison in self.comparison_list(criterion)? {
                    values =
                        values.and(&self.own_comparison(own, Written::Attributes(comparison))?);
                }
                Some(values)
            }
            _ => self.own_expression(own, criterion, 1),
        }
    }

    /// The raw values a BooleanExpression, ANDedConditions, ORedConditions
    /// or Condition holds for, at `depth`.
    fn own_expression(&mut self, own: &Own<'_, 'd>, el: El<'d>, depth: usize) -> Option<RawValues> {
        if el.name() == "Condition" {
            return self.own_comparison(own, Written::Elements(el));
        }
        let any = el.name() == "ORedConditions";
        let mut values = RawValues::all();
        for (index, member) in self.members(el, depth)?.into_iter().enumerate() {
            let held = self.own_expression(own, member, depth + 1)?;
            values = match (index, any) {
                (0, _) => held,
                (_, true) => values.or(&held),
                (_, false) => values.and(&held),
            };
        }
        Some(values)
    }

    /// The raw values a comparison of the parameter's own raw value holds
    /// for.
    fn own_comparison(&mut self, own: &Own<'_, 'd>, written: Written<'d>) -> Option<RawValues> {
        let span = written.el().span();
        let parts = self.parts(written)?;
        let op = self.operator(&parts)?;
        let Parts {
            reference: (reference, reference_span),
            value: (value, value_span),
            calibrated,
            ..
        } = parts;
        let found = match self.tree.resolve(own.space, reference, Kind::Parameter) {
            Ok(found) => found,
            Err(unresolved) => {
                self.report
                    .error(unresolved.code, reference_span, unresolved.message);
                return None;
            }
        };
        let compared = (
            found.space,
            found.el.item_name().unwrap_or_default(),
            found.members,
        );
        if compared != *own.key {
            let this = self.describe(own.key);
            self.report.error(
                Code::Unsupported,
                reference_span,
                format!(
                    "a calibrator of {this} chosen by {reference} isn't supported: MDL chooses \
                     one by the parameter's own raw value"
                ),
            );
            return None;
        }
        if calibrated {
            self.report.error(
                Code::Unsupported,
                span,
                format!(
                    "this compares {reference}'s calibrated value, which the calibrator it \
                     chooses works out: MDL compares its raw value \
                     (useCalibratedValue=\"false\")"
                ),
            );
            return None;
        }
        match own.holds.value(op, value.trim()) {
            Ok(value) => Some(RawValues::compared(op, value)),
            Err(reason) => {
                self.report.error(
                    Code::Unsupported,
                    value_span,
                    format!("this comparison of {reference} can't be imported: {reason}"),
                );
                None
            }
        }
    }
}

/// Where context calibrators are inside an aggregate or array.
fn contexts_inside(shape: &Shape<'_>) -> Option<Span> {
    match shape {
        Shape::Scalar(scalar) => scalar.contexts.as_ref().map(|c| c.list.span()),
        Shape::Array(array) => contexts_inside(&array.element),
        Shape::Aggregate(members, _) => members.iter().find_map(|m| contexts_inside(&m.shape)),
    }
}

/// Adds a piece for each range of `values` with one the field holds.
fn add(pieces: &mut Vec<Piece>, values: &RawValues, holds: Holds, formula: &Object, span: Span) {
    for (low, high) in &values.0 {
        if holds.between(*low, *high) {
            pieces.push(Piece {
                low: *low,
                high: *high,
                formula: formula.clone(),
                span,
            });
        }
    }
}

/// Pieces in order as a piecewise conversion, each end as the IR writes
/// it: whole numbers by the first and the last the piece holds.
fn conversion(pieces: &[Piece], whole: bool, span: Span) -> Object {
    let mut segments = List::default();
    for piece in pieces {
        let mut segment = Object::at(piece.span);
        if piece.low != Cut::LOW {
            let key = if piece.low.after { "above" } else { "min" };
            segment.put(key, piece.low.at, None);
        }
        if piece.high != Cut::HIGH {
            match (piece.high.after, whole) {
                (true, _) => segment.put("max", piece.high.at, None),
                (false, true) => segment.put("max", piece.high.at - 1.0, None),
                (false, false) => segment.put("below", piece.high.at, None),
            }
        }
        segment.put_object("conversion", piece.formula.clone());
        segments.push_object(segment);
    }
    let mut conversion = Object::at(span);
    conversion.put("kind", "piecewise", None);
    conversion.put_list("segments", segments);
    conversion
}
