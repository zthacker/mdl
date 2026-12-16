//! What a raw value means (`spec/decoding.md` §7): units and their
//! conversions (`units.md` §4), numeric conversions (§7.1), no reading
//! (§7.2: sentinels, and a field's `invalid_when`) and the sample a
//! field's raw value gives (§7.3).

use super::{Engineering, Expected, Meaning, Numeric, Placed, Raw, Sample, Sentinel};

// ---- Units ------------------------------------------------------------------

/// Codes of one dimension each, which convert into each other.
pub(super) const UNIT_GROUPS: &[&[&str]] = &[
    &["mV", "V", "kV"],
    &["mA", "A"],
    &["K", "Cel", "[degF]"],
    &["ms", "s", "min", "h"],
    &["m", "km", "[ft_i]"],
    &["rad", "mrad", "deg"],
];

/// A unit's factor (`units.md` §2): its prefix's factor times its atom's,
/// in binary64, for the codes of [`UNIT_GROUPS`].
pub(super) fn factor(code: &str) -> f64 {
    match code {
        "mV" => 1e-3 * 1000.0,
        "V" => 1000.0,
        "kV" => 1e3 * 1000.0,
        "mA" | "ms" | "mrad" => 1e-3 * 1.0,
        "km" => 1e3 * 1.0,
        "min" => 60.0,
        "h" => 3600.0,
        "[ft_i]" => 0.3048,
        "deg" => 0.017453292519943295,
        _ => 1.0,
    }
}

/// `v` from unit `from` into `to` (`units.md` §4).
pub(super) fn convert_unit(v: f64, from: &str, to: &str) -> f64 {
    if from == to {
        return v;
    }
    let temperature = |code: &str| matches!(code, "Cel" | "[degF]");
    if !temperature(from) && !temperature(to) {
        return (v * factor(from)) / factor(to);
    }
    let kelvin = match from {
        "Cel" => v + 273.15,
        "[degF]" => ((v + 459.67) * 5.0) / 9.0,
        other => v * factor(other),
    };
    match to {
        "Cel" => kelvin - 273.15,
        "[degF]" => ((kelvin * 9.0) / 5.0) - 459.67,
        other => kelvin / factor(other),
    }
}

// ---- Conversions --------------------------------------------------------

/// `x` through a numeric conversion (§7.1); `None` outside a table's or
/// spline's points when it doesn't extrapolate, or in no segment of a
/// piecewise one.
pub(super) fn convert(conversion: &Numeric, x: f64) -> Option<f64> {
    match conversion {
        Numeric::Plain => Some(x),
        Numeric::Linear { scale, offset } => Some(x * scale + offset),
        Numeric::Poly(coefficients) => {
            let mut highest_first = coefficients.iter().rev();
            let mut y = highest_first.next().copied().unwrap_or(0.0);
            for c in highest_first {
                y = y * x + c;
            }
            Some(y)
        }
        Numeric::Table {
            points,
            step,
            extrapolate,
        } => table(points, *step, *extrapolate, x),
        Numeric::Spline {
            points,
            extrapolate,
        } => spline(points, *extrapolate, x),
        // NaN goes through as NaN, whether or not a segment holds it.
        Numeric::Piecewise(_) if x.is_nan() => Some(x),
        Numeric::Piecewise(pieces) => {
            let piece = pieces.iter().find(|piece| piece.holds(x))?;
            convert(&piece.formula, x)
        }
    }
}

/// The segment `x` falls in: `Ok(i)` between points `i` and `i + 1`,
/// `Err(true)` below the first point, `Err(false)` above the last.
pub(super) fn segment(points: &[(f64, f64)], x: f64) -> Result<usize, bool> {
    let last = points.len() - 1;
    if x < points[0].0 {
        return Err(true);
    }
    if x > points[last].0 {
        return Err(false);
    }
    Ok((0..last)
        .find(|&i| points[i].0 < x && x < points[i + 1].0)
        .unwrap_or(0))
}

pub(super) fn table(points: &[(f64, f64)], step: bool, extrapolate: bool, x: f64) -> Option<f64> {
    if let Some(&(_, value)) = points.iter().find(|(raw, _)| *raw == x) {
        return Some(value);
    }
    let last = points.len() - 1;
    let i = match segment(points, x) {
        Ok(i) => i,
        Err(_) if !extrapolate => return None,
        // Extrapolated, a step table gives the nearest end point's value.
        Err(below) if step => return Some(if below { points[0].1 } else { points[last].1 }),
        Err(below) => {
            if below {
                0
            } else {
                last - 1
            }
        }
    };
    let ((ri, vi), (rj, vj)) = (points[i], points[i + 1]);
    if step {
        return Some(vi);
    }
    Some(vi + ((x - ri) * (vj - vi)) / (rj - ri))
}

/// The natural cubic spline through the points, by §7.1's sweep.
pub(super) fn spline(points: &[(f64, f64)], extrapolate: bool, x: f64) -> Option<f64> {
    if let Some(&(_, value)) = points.iter().find(|(raw, _)| *raw == x) {
        return Some(value);
    }
    let n = points.len() - 1;
    let r: Vec<f64> = points.iter().map(|point| point.0).collect();
    let v: Vec<f64> = points.iter().map(|point| point.1).collect();
    let h: Vec<f64> = (0..n).map(|i| r[i + 1] - r[i]).collect();
    let s: Vec<f64> = (0..n).map(|i| (v[i + 1] - v[i]) / h[i]).collect();
    let mut c = vec![0.0; n];
    let mut d = vec![0.0; n];
    for i in 1..n {
        let p = 2.0 * (h[i - 1] + h[i]) - h[i - 1] * c[i - 1];
        c[i] = h[i] / p;
        d[i] = (6.0 * (s[i] - s[i - 1]) - h[i - 1] * d[i - 1]) / p;
    }
    let mut m = vec![0.0; n + 1];
    if n >= 2 {
        m[n - 1] = d[n - 1];
        for i in (1..n - 1).rev() {
            m[i] = d[i] - c[i] * m[i + 1];
        }
    }
    let i = match segment(points, x) {
        Ok(i) => i,
        Err(_) if !extrapolate => return None,
        Err(true) => return Some(v[0] + (x - r[0]) * (s[0] - h[0] * m[1] / 6.0)),
        Err(false) => {
            return Some(v[n] + (x - r[n]) * (s[n - 1] + h[n - 1] * m[n - 1] / 6.0));
        }
    };
    let left = r[i + 1] - x;
    let right = x - r[i];
    Some(
        (m[i] * left * left * left + m[i + 1] * right * right * right) / (6.0 * h[i])
            + ((v[i] - m[i] * h[i] * h[i] / 6.0) * left) / h[i]
            + ((v[i + 1] - m[i + 1] * h[i] * h[i] / 6.0) * right) / h[i],
    )
}

// ---- What a value means -----------------------------------------------

/// The raw value as a sample states it when its quality isn't `good`.
pub(super) fn as_raw(raw: &Raw) -> Expected {
    match raw {
        Raw::Uint(n) => Expected::U64(*n),
        Raw::Int(n) => Expected::I64(*n),
        Raw::Float(x) => Expected::F64(*x),
        Raw::Bool(b) => Expected::Bool(*b),
        Raw::Str(text) => Expected::Str(text.clone()),
        Raw::Bytes(bytes) => Expected::Bytes(bytes.clone()),
        // Only scalars give samples; a null element gives none.
        Raw::Array(_) | Raw::Record(_) | Raw::Null => Expected::Str(format!("{raw:?}")),
    }
}

/// Whether the raw value is one of the field's sentinels (§7.2): text
/// exactly, an integer or a float numerically.
pub(super) fn is_sentinel(field: &Placed, raw: &Raw) -> bool {
    field.invalid.iter().any(|sentinel| match (sentinel, raw) {
        (Sentinel::Int(n), Raw::Uint(m)) => i128::from(*m) == *n,
        (Sentinel::Int(n), Raw::Int(m)) => i128::from(*m) == *n,
        // Sentinels for floats are small, so the double holds them.
        (Sentinel::Int(n), Raw::Float(x)) => *x == *n as f64,
        (Sentinel::Text(text), Raw::Str(value)) => text == value,
        _ => false,
    })
}

/// Whether a field's or element's raw value is no reading (§7.2): one of
/// its sentinels, or for a field whose `invalid_when` holds on its
/// container's raw values (IR 2.6), any.
pub(super) fn no_reading(field: &Placed, raw: &Raw, container: &[(String, Raw)]) -> bool {
    is_sentinel(field, raw)
        || field
            .invalid_when
            .as_ref()
            .is_some_and(|when| when.holds(container))
}

/// What a field's or element's raw value at `path`, in a container of
/// these raw values, gives its param (§7.1 to §7.3); `None` if it maps to
/// none.
pub(super) fn sample(
    field: &Placed,
    raw: &Raw,
    container: &[(String, Raw)],
    path: String,
    index: Option<u64>,
    time_offset_ns: Option<i64>,
) -> Option<Sample> {
    let param = field.param.clone()?;
    let (value, quality) = if no_reading(field, raw, container) {
        (as_raw(raw), "invalid")
    } else {
        meaning_of(field, raw)
    };
    Some(Sample {
        param,
        value,
        path,
        index,
        time_offset_ns,
        quality,
    })
}

/// A composite member's raw value, in a container of these raw values, as
/// a number, what it becomes through its conversion and then into
/// `target`, and its quality (§7.4, §7.3).
pub(super) fn member_value(
    member: &Placed,
    raw: &Raw,
    container: &[(String, Raw)],
    target: Option<&str>,
) -> (f64, f64, &'static str) {
    let x = match raw {
        Raw::Uint(n) => *n as f64,
        Raw::Int(n) => *n as f64,
        Raw::Float(x) => *x,
        _ => f64::NAN,
    };
    let (conversion, unit) = match &member.meaning {
        Meaning::Number { conversion, units } => (conversion, units.map(|(unit, _)| unit)),
        _ => (&Numeric::Plain, None),
    };
    if no_reading(member, raw, container) {
        return (x, x, "invalid");
    }
    // NaN goes through a table as NaN, and an infinity read is non_finite
    // before it's outside one.
    if !x.is_finite() {
        return (x, x, "non_finite");
    }
    let Some(converted) = convert(conversion, x) else {
        return (x, x, "out_of_calibration");
    };
    let value = match (unit, target) {
        (Some(from), Some(to)) => convert_unit(converted, from, to),
        _ => converted,
    };
    if value.is_finite() {
        (x, value, "good")
    } else {
        (x, value, "non_finite")
    }
}

/// The engineering value of a field's or element's raw value at `path`,
/// in a container of these raw values (§7.5): its raw value through its
/// conversion, a state's name for `states`, in the field's own unit, with
/// a quality by the rules of §7.3 that need no param (so `out_of_range`
/// only where a `time` conversion gives no instant, never for what a
/// param's type can't hold, and a text field's value is good whatever its
/// param's states); its raw value when it has no conversion. None for a
/// `null` element, which is no reading (§5.3).
pub(super) fn engineering(
    field: &Placed,
    raw: &Raw,
    container: &[(String, Raw)],
    path: String,
) -> Option<Engineering> {
    if matches!(raw, Raw::Null) {
        return None;
    }
    let (value, quality) = if no_reading(field, raw, container) {
        (as_raw(raw), "invalid")
    } else {
        match &field.meaning {
            Meaning::States(states) => {
                let integer = match raw {
                    Raw::Uint(n) => Some(i128::from(*n)),
                    Raw::Int(n) => Some(i128::from(*n)),
                    _ => None,
                };
                match states.iter().find(|(state, _)| Some(*state) == integer) {
                    Some((_, name)) => (Expected::Enum(name.clone()), "good"),
                    None => (as_raw(raw), "unknown_state"),
                }
            }
            Meaning::Number { conversion, .. } if *conversion != Numeric::Plain => {
                let x = match raw {
                    Raw::Uint(n) => *n as f64,
                    Raw::Int(n) => *n as f64,
                    Raw::Float(x) => *x,
                    _ => f64::NAN,
                };
                if !x.is_finite() {
                    (as_raw(raw), "non_finite")
                } else {
                    match convert(conversion, x) {
                        None => (as_raw(raw), "out_of_calibration"),
                        Some(value) if value.is_finite() => (Expected::F64(value), "good"),
                        Some(_) => (as_raw(raw), "non_finite"),
                    }
                }
            }
            Meaning::Time(time) => match time.instant(raw) {
                Ok(at) => (Expected::Time(at), "good"),
                Err(quality) => (as_raw(raw), quality),
            },
            _ => unconverted(raw),
        }
    };
    Some(Engineering {
        path,
        value,
        quality,
    })
}

/// The engineering value of a value with no conversion and no sentinel it
/// holds: the raw value, `non_finite` when it's NaN or an infinity.
pub(super) fn unconverted(raw: &Raw) -> (Expected, &'static str) {
    match raw {
        Raw::Float(x) if !x.is_finite() => (as_raw(raw), "non_finite"),
        _ => (as_raw(raw), "good"),
    }
}

/// Whether a count holds one of the integer sentinels, compared by value,
/// a float numerically (§7.2).
pub(super) fn holds(sentinels: &[i128], raw: &Raw) -> bool {
    sentinels.iter().any(|n| match raw {
        Raw::Uint(m) => i128::from(*m) == *n,
        Raw::Int(m) => i128::from(*m) == *n,
        Raw::Float(x) => *x == *n as f64,
        _ => false,
    })
}

/// A quality's place in §7.3's order, from the most trustworthy.
pub(super) fn rank(quality: &str) -> usize {
    [
        "good",
        "unknown_state",
        "out_of_calibration",
        "out_of_range",
        "non_finite",
        "invalid",
    ]
    .iter()
    .position(|name| *name == quality)
    .unwrap_or(usize::MAX)
}

/// What a field's or element's raw value gives its param when it's a
/// reading (§7.1, §7.3): a sentinel is no reading, but whether an
/// `invalid_when` holds is the caller's to say ([`no_reading`]).
pub(super) fn meaning_of(field: &Placed, raw: &Raw) -> (Expected, &'static str) {
    if is_sentinel(field, raw) {
        return (as_raw(raw), "invalid");
    }
    let integer = match raw {
        Raw::Uint(n) => Some(i128::from(*n)),
        Raw::Int(n) => Some(i128::from(*n)),
        _ => None,
    };
    let good = |value| (value, "good");
    match (&field.meaning, raw) {
        (Meaning::U64, Raw::Uint(n)) => good(Expected::U64(*n)),
        (Meaning::I64, _) => good(Expected::I64(
            integer.and_then(|n| i64::try_from(n).ok()).unwrap_or(0),
        )),
        (Meaning::Bool, Raw::Bool(b)) => good(Expected::Bool(*b)),
        (Meaning::Bool, _) => good(Expected::Bool(integer.unwrap_or(0) != 0)),
        (Meaning::Str, Raw::Str(text)) => good(Expected::Str(text.clone())),
        (Meaning::Bytes, Raw::Bytes(bytes)) => good(Expected::Bytes(bytes.clone())),
        (Meaning::TextState(names), Raw::Str(text)) if names.contains(text) => {
            good(Expected::Enum(text.clone()))
        }
        (Meaning::States(states), _) => {
            match states.iter().find(|(state, _)| Some(*state) == integer) {
                Some((_, name)) => good(Expected::Enum(name.clone())),
                None => (as_raw(raw), "unknown_state"),
            }
        }
        (Meaning::Time(time), _) => match time.instant(raw) {
            Ok(at) => good(Expected::Time(at)),
            Err(quality) => (as_raw(raw), quality),
        },
        (Meaning::Number { conversion, units }, _) => {
            let x = match raw {
                Raw::Uint(n) => *n as f64,
                Raw::Int(n) => *n as f64,
                Raw::Float(x) => *x,
                _ => f64::NAN,
            };
            // NaN or an infinity read is the raw value, whatever converts
            // it; NaN is never outside a table.
            if !x.is_finite() {
                return (as_raw(raw), "non_finite");
            }
            let Some(converted) = convert(conversion, x) else {
                return (as_raw(raw), "out_of_calibration");
            };
            let value = match units {
                Some((from, to)) => convert_unit(converted, from, to),
                None => converted,
            };
            if value.is_finite() {
                good(Expected::F64(value))
            } else {
                (as_raw(raw), "non_finite")
            }
        }
        // A text state the param doesn't list.
        (_, _) => (as_raw(raw), "unknown_state"),
    }
}

/// The value of a field's param that gives back exactly this raw value,
/// where there's surely one: an integer, a bool, text, bytes or a state
/// as they are, and a number through no conversion into no other unit, an
/// integer one only where a binary64 holds it.
pub(super) fn exact_value(field: &Placed, raw: &Raw) -> Option<Expected> {
    const EXACT: u64 = 1 << 53;
    let integer = match raw {
        Raw::Uint(n) => Some(i128::from(*n)),
        Raw::Int(n) => Some(i128::from(*n)),
        _ => None,
    };
    match (&field.meaning, raw) {
        (Meaning::U64, Raw::Uint(n)) => Some(Expected::U64(*n)),
        (Meaning::I64, Raw::Uint(_) | Raw::Int(_)) => integer
            .and_then(|n| i64::try_from(n).ok())
            .map(Expected::I64),
        (Meaning::Bool, Raw::Bool(b)) => Some(Expected::Bool(*b)),
        (Meaning::Str, Raw::Str(text)) => Some(Expected::Str(text.clone())),
        (Meaning::Bytes, Raw::Bytes(bytes)) => Some(Expected::Bytes(bytes.clone())),
        (Meaning::TextState(names), Raw::Str(text)) if names.contains(text) => {
            Some(Expected::Enum(text.clone()))
        }
        (Meaning::States(states), _) => states
            .iter()
            .find(|(state, _)| Some(*state) == integer)
            .map(|(_, name)| Expected::Enum(name.clone())),
        (
            Meaning::Number {
                conversion: Numeric::Plain,
                units: None,
            },
            _,
        ) => match raw {
            Raw::Uint(n) if *n <= EXACT => Some(Expected::F64(*n as f64)),
            Raw::Int(n) if n.unsigned_abs() <= EXACT => Some(Expected::F64(*n as f64)),
            Raw::Float(x) if x.is_finite() => Some(Expected::F64(*x)),
            _ => None,
        },
        _ => None,
    }
}
