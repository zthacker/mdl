//! The `time` conversion (IR 2.6): a count since an epoch, or RFC 3339
//! text, as an instant, and an instant back into its raw value, as
//! `spec/decoding.md` §7.1 and `spec/encoding.md` §3.1 define them. Counts
//! are exact integer arithmetic, as event time's are (§8); a float count
//! decodes in binary64, as event time's does, and encodes to the nearest
//! binary64.

use crate::decode::clock::{epoch_label, unit_nanos};
use crate::ir::{Conversion, TimeScale, TimeUnit};
use crate::time::{Timestamp, leap};

/// The most fraction bits a count may have: a 64-bit field of nothing
/// but fraction.
pub(crate) const MAX_FRACTION_BITS: u8 = 64;

/// What a `time` conversion reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeForm {
    Count(Count),
    /// An RFC 3339 instant.
    Text,
}

/// A count of 2^-`fraction_bits` `unit`s since an epoch on `scale`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Count {
    unit: TimeUnit,
    fraction_bits: u8,
    /// The epoch as a label on `scale` (`spec/decoding.md` §8.1).
    epoch: i128,
    scale: TimeScale,
}

/// Why a raw value gives no instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoInstant {
    /// NaN or an infinity.
    NonFinite,
    /// Outside years 0001 to 9999, or text that isn't an RFC 3339 instant.
    OutOfRange,
}

impl TimeForm {
    /// The form of a `time` conversion. `None` for any other conversion,
    /// and for a time conversion that names only some of a count's keys,
    /// gives text a key, or has an epoch that isn't MDL's spelling of an
    /// instant or more fraction bits than [`MAX_FRACTION_BITS`], which
    /// validation refuses.
    pub(crate) fn of(conversion: &Conversion) -> Option<TimeForm> {
        let Conversion::Time {
            epoch,
            scale,
            unit,
            fraction_bits,
        } = conversion
        else {
            return None;
        };
        match (epoch, scale, unit) {
            (None, None, None) if fraction_bits.is_none() => Some(TimeForm::Text),
            (Some(epoch), Some(scale), Some(unit)) => {
                let fraction_bits = fraction_bits.unwrap_or(0);
                if fraction_bits > MAX_FRACTION_BITS {
                    return None;
                }
                Some(TimeForm::Count(Count {
                    unit: *unit,
                    fraction_bits,
                    epoch: epoch_label(epoch).ok()?,
                    scale: *scale,
                }))
            }
            _ => None,
        }
    }
}

impl Count {
    /// The instant an integer count stands for: `epoch + floor(n × unit /
    /// 2^fraction_bits)` nanoseconds, a label on the scale, then UTC.
    pub(crate) fn instant_of_integer(self, n: i128) -> Result<Timestamp, NoInstant> {
        // |n| is below 2^64 and a unit at most 10^9 ns, so the product fits.
        let nanos = (n * unit_nanos(self.unit)).div_euclid(1_i128 << self.fraction_bits);
        self.instant_of_nanos(nanos)
    }

    /// The instant a float count stands for: the count times the unit in
    /// nanoseconds, in binary64, rounded down to whole nanoseconds, as an
    /// `elapsed` time source reads a float. Validation gives a float count
    /// no fraction bits.
    pub(crate) fn instant_of_float(self, x: f64) -> Result<Timestamp, NoInstant> {
        // A unit is at most 10^9 ns, so it's a binary64 exactly.
        let nanos = (x * unit_nanos(self.unit) as f64).floor();
        if !nanos.is_finite() {
            return Err(NoInstant::NonFinite);
        }
        // Far past years 0001 to 9999 either way; inside it, exact in i128.
        if nanos.abs() >= 1.0e30 {
            return Err(NoInstant::OutOfRange);
        }
        self.instant_of_nanos(nanos as i128)
    }

    fn instant_of_nanos(self, nanos: i128) -> Result<Timestamp, NoInstant> {
        let utc = leap::to_utc(self.scale, self.epoch + nanos);
        Timestamp::from_unix_nanos_wide(utc).ok_or(NoInstant::OutOfRange)
    }

    /// Nanoseconds from the epoch to `instant`, on the count's scale.
    fn since_epoch(self, instant: Timestamp) -> i128 {
        leap::from_utc(self.scale, instant.unix_nanos_wide()) - self.epoch
    }

    /// The integer count nearest `instant`, ties away from zero, as
    /// `spec/encoding.md` §3.1 rounds every integer raw value: `since ×
    /// 2^fraction_bits / unit`. `None` where that doesn't fit an i128,
    /// which no field holds.
    pub(crate) fn integer_of(self, instant: Timestamp) -> Option<i128> {
        let since = self.since_epoch(instant);
        let unit = unit_nanos(self.unit).unsigned_abs();
        let (whole, part) = (since.unsigned_abs() / unit, since.unsigned_abs() % unit);
        // `part` is below 10^9 < 2^30, so shifted by up to 64 bits it fits
        // a u128; `whole` is checked.
        let scaled = part << self.fraction_bits;
        let mut count = whole
            .checked_mul(1_u128 << self.fraction_bits)?
            .checked_add(scaled / unit)?;
        if 2 * (scaled % unit) >= unit {
            count = count.checked_add(1)?;
        }
        let count = i128::try_from(count).ok()?;
        Some(if since < 0 { -count } else { count })
    }

    /// The float count for `instant`: the binary64 nearest the exact
    /// count, `since / unit`, ties to even. A unit is 10^k nanoseconds, so
    /// the count is the decimal `since`e-k, which Rust parses correctly
    /// rounded. `None` only if it didn't parse, which a decimal always
    /// does.
    pub(crate) fn float_of(self, instant: Timestamp) -> Option<f64> {
        let exponent = match self.unit {
            TimeUnit::S => 9,
            TimeUnit::Ms => 6,
            TimeUnit::Us => 3,
            TimeUnit::Ns => 0,
        };
        format!("{}e-{exponent}", self.since_epoch(instant))
            .parse()
            .ok()
    }
}

/// The instant RFC 3339 text is, read as a set's `iso8601` time source
/// reads it (any offset, a leap second as the last nanosecond before it).
pub(crate) fn instant_of_text(text: &str) -> Result<Timestamp, NoInstant> {
    Timestamp::from_rfc3339(text).map_err(|_| NoInstant::OutOfRange)
}

#[cfg(test)]
mod tests;
