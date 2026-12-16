//! Event time: when a message's values were taken, by the asset's clock.

use std::collections::HashMap;

use serde_json::Value as Json;

use super::meaning::is_sentinel;
use super::{Decoded, Quality, Record, Value};
use crate::bits::{Order, read_bits};
use crate::ir::{Correlate, Entry, Packet, Set, Time, TimeScale, TimeUnit};
use crate::route::Readable;
use crate::time::{Timestamp, leap};

const NANOS: i128 = 1_000_000_000;

/// 1980-01-06T00:00:00 on the gps scale, as a label (nanoseconds).
pub(crate) const GPS_EPOCH: i128 = 315_964_800 * NANOS;

pub(crate) const WEEK: i128 = 604_800 * NANOS;

/// When a message's values were taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventTime {
    /// The set has no time source, or the packet carries none: only the
    /// message's ground time is known.
    Ground,
    At(Timestamp),
    /// Time since the asset booted, not yet absolute; a [`Correlator`]
    /// turns it into an instant.
    SinceBoot {
        value: u64,
        unit: TimeUnit,
    },
}

/// A packet's event time, by its set's time source. `Err` explains why it
/// can't be read.
pub(super) fn event_time(
    set: &Set,
    packet: &Packet,
    record: &Record<'_>,
    readable: &Readable<'_>,
    json: Option<&Json>,
    ground_time: Timestamp,
) -> Result<EventTime, String> {
    match &set.time {
        None => Ok(EventTime::Ground),
        Some(Time::Cuc {
            offset_bits,
            coarse_bytes,
            fine_bytes,
            epoch,
            scale,
        }) => {
            let Readable::Binary { bytes, .. } = readable else {
                return Err("a CUC time code needs a binary payload".to_string());
            };
            let since = cuc(bytes, u64::from(*offset_bits), *coarse_bytes, *fine_bytes)?;
            labelled(*scale, epoch_label(epoch)? + since)
        }
        Some(Time::Elapsed { unit, epoch, scale }) => {
            let Some(field) = &packet.time_field else {
                return Ok(EventTime::Ground);
            };
            if no_reading(packet, record, field) {
                return Ok(EventTime::Ground);
            }
            let since = count_nanos(record.get(field), *unit, field)?;
            labelled(*scale, epoch_label(epoch)? + since)
        }
        Some(Time::Gps {
            unit,
            week_field,
            week_bits,
        }) => {
            let Some(field) = &packet.time_field else {
                return Ok(EventTime::Ground);
            };
            if no_reading(packet, record, field) || no_reading(packet, record, week_field) {
                return Ok(EventTime::Ground);
            }
            let Some(Value::Uint(week)) = record.get(week_field) else {
                return Err(format!("week field {week_field} has no unsigned value"));
            };
            let week = match week_bits {
                Some(bits) => full_week(i128::from(*week), *bits, ground_time),
                None => i128::from(*week),
            };
            let of_week = count_nanos(record.get(field), *unit, field)?;
            labelled(TimeScale::Gps, GPS_EPOCH + week * WEEK + of_week)
        }
        Some(Time::Iso8601 { pointer }) => {
            let text = json
                .and_then(|document| document.pointer(pointer))
                .and_then(Json::as_str)
                .ok_or_else(|| format!("no string at {pointer}"))?;
            Timestamp::from_rfc3339(text)
                .map(EventTime::At)
                .map_err(|err| err.to_string())
        }
        Some(Time::Boot { unit, .. }) => match &packet.time_field {
            None => Ok(EventTime::Ground),
            Some(field) if no_reading(packet, record, field) => Ok(EventTime::Ground),
            Some(field) => match record.get(field) {
                Some(Value::Uint(value)) => Ok(EventTime::SinceBoot {
                    value: *value,
                    unit: *unit,
                }),
                _ => Err(format!("time field {field} has no unsigned value")),
            },
        },
    }
}

/// Whether the packet's top-level field `name` holds one of its sentinels
/// (§7.2): no reading, so the packet has ground time only (§8). Only the
/// top-level entries are searched: validation guarantees time fields are
/// there, unconditional.
fn no_reading(packet: &Packet, record: &Record<'_>, name: &str) -> bool {
    let invalid = packet.entries.iter().find_map(|entry| match entry {
        Entry::Field(field) if field.name == name => Some(&field.invalid),
        _ => None,
    });
    match (invalid, record.get(name)) {
        (Some(invalid), Some(value)) => is_sentinel(invalid, value),
        _ => false,
    }
}

/// A label on `scale` as an event time.
fn labelled(scale: TimeScale, label: i128) -> Result<EventTime, String> {
    Timestamp::from_unix_nanos_wide(leap::to_utc(scale, label))
        .map(EventTime::At)
        .ok_or_else(|| "the time is outside the years 0001 to 9999".to_string())
}

/// An epoch as a label on its scale: its date and time counted in 86,400 s
/// days from 1970-01-01T00:00:00.
pub(crate) fn epoch_label(epoch: &str) -> Result<i128, String> {
    epoch
        .parse::<Timestamp>()
        .map(Timestamp::unix_nanos_wide)
        .map_err(|err| format!("the epoch: {err}"))
}

/// A clock field's count of `unit`s as nanoseconds: an integer exactly, a
/// float multiplied by the unit in binary64 and rounded down to whole
/// nanoseconds.
pub(crate) fn count_nanos(
    value: Option<&Value<'_>>,
    unit: TimeUnit,
    field: &str,
) -> Result<i128, String> {
    match value {
        Some(Value::Uint(n)) => Ok(i128::from(*n) * unit_nanos(unit)),
        Some(Value::Int(n)) => Ok(i128::from(*n) * unit_nanos(unit)),
        Some(Value::Float(x)) => {
            // At most 1e9, so the unit converts exactly.
            let nanos = (x * unit_nanos(unit) as f64).floor();
            if nanos.is_finite() && nanos.abs() < 1.7e38 {
                Ok(nanos as i128)
            } else {
                Err(format!("time field {field} holds {x}, which isn't a time"))
            }
        }
        _ => Err(format!("time field {field} has no numeric value")),
    }
}

/// The full GPS week of a `bits`-bit week count: of the weeks congruent to
/// it modulo 2^bits, the one nearest the ground time's GPS week (half a
/// cycle away rounds to the later), and not before week 0.
fn full_week(week: i128, bits: u8, ground_time: Timestamp) -> i128 {
    let cycle = 1_i128 << bits.clamp(1, 32);
    let week = week.rem_euclid(cycle);
    let ground = leap::from_utc(TimeScale::Gps, ground_time.unix_nanos_wide());
    let ground_week = (ground - GPS_EPOCH).div_euclid(WEEK);
    let cycles = (ground_week - week + cycle / 2).div_euclid(cycle);
    week + cycles.max(0) * cycle
}

/// A CCSDS unsegmented time code, in nanoseconds since its epoch: whole
/// seconds in `coarse_bytes`, then a binary fraction of a second in
/// `fine_bytes`, big-endian as CCSDS defines it. The fraction is truncated
/// to whole nanoseconds.
fn cuc(payload: &[u8], offset_bits: u64, coarse_bytes: u8, fine_bytes: u8) -> Result<i128, String> {
    let coarse_bits = u32::from(coarse_bytes) * 8;
    let fine_bits = u32::from(fine_bytes) * 8;
    let too_short = || "the payload is too short for its CUC time code".to_string();
    let coarse =
        read_bits(payload, offset_bits, coarse_bits, Order::BIG_BYTES).map_err(|_| too_short())?;
    let fine = if fine_bits == 0 {
        0
    } else {
        read_bits(
            payload,
            offset_bits + u64::from(coarse_bits),
            fine_bits,
            Order::BIG_BYTES,
        )
        .map_err(|_| too_short())?
    };
    // At most 24 fine bits, so this fits easily.
    let fine_nanos = (i128::from(fine) * NANOS) >> fine_bits;
    Ok(i128::from(coarse) * NANOS + fine_nanos)
}

pub(crate) fn unit_nanos(unit: TimeUnit) -> i128 {
    match unit {
        TimeUnit::S => 1_000_000_000,
        TimeUnit::Ms => 1_000_000,
        TimeUnit::Us => 1_000,
        TimeUnit::Ns => 1,
    }
}

/// Turns boot-relative event times into instants, from the packets that
/// carry both clocks (a boot time source's `correlate` packet).
///
/// MDL's decoder is stateless; this is the one piece of cross-message
/// state it offers, and it's optional. It keeps, per family and asset,
/// the instant the asset last booted, from the latest correlation it
/// observed: absolute time minus time since boot. Feed it every decoded
/// message with [`observe`](Correlator::observe), in arrival order, then
/// ask [`absolute`](Correlator::absolute). Messages decoded before an
/// asset's first correlation have no instant, and those between a reboot
/// and the next correlation get the previous boot's. A consumer that
/// restarts can save boot instants ([`boot_time`](Correlator::boot_time))
/// and restore them ([`set_boot_time`](Correlator::set_boot_time)) instead
/// of waiting for the next correlation.
#[derive(Debug, Clone, Default)]
pub struct Correlator {
    /// When each asset booted, by family, then asset.
    booted: HashMap<String, HashMap<String, Timestamp>>,
}

impl Correlator {
    pub fn new() -> Self {
        Correlator::default()
    }

    /// Learn from a decoded message if it teaches its asset's boot instant
    /// ([`boot_instant`]). Returns whether it learned; when it doesn't, the
    /// asset keeps the boot instant it had.
    pub fn observe(&mut self, decoded: &Decoded<'_>) -> bool {
        let Some(booted) = boot_instant(decoded) else {
            return false;
        };
        self.set_boot_time(
            &decoded.route.set.family,
            &decoded.route.binding.asset,
            booted,
        );
        true
    }

    /// The instant a decoded message's values were taken: its event time
    /// if that's absolute, its boot time after the asset's boot instant,
    /// or `None` for ground time only, an asset not yet correlated, or a
    /// boot time that would end past year 9999.
    pub fn absolute(&self, decoded: &Decoded<'_>) -> Option<Timestamp> {
        let booted = self.boot_time(&decoded.route.set.family, &decoded.route.binding.asset);
        instant(decoded.event_time, booted)
    }

    /// When an asset of a family last booted, as far as this correlator
    /// knows.
    pub fn boot_time(&self, family: &str, asset: &str) -> Option<Timestamp> {
        self.booted.get(family)?.get(asset).copied()
    }

    /// Set when an asset of a family booted, such as one saved before a
    /// restart. The next correlation it observes replaces it.
    pub fn set_boot_time(&mut self, family: &str, asset: &str, booted: Timestamp) {
        self.booted
            .entry(family.to_string())
            .or_default()
            .insert(asset.to_string(), booted);
    }
}

/// The instant an asset booted, which a decoded message teaches when it's
/// its set's correlation packet (`spec/decoding.md` §8.2): the absolute
/// clock's instant less the boot clock, both read at one moment and
/// counted exactly, when both have a good reading (a sentinel on either
/// doesn't count) and the result is within years 0001 to 9999. `None` for
/// any other message, and for a correlation packet that teaches nothing.
///
/// It's stateless: a consumer keeps, per family and asset, the latest boot
/// instant it has seen, as a [`Correlator`] does.
pub fn boot_instant(decoded: &Decoded<'_>) -> Option<Timestamp> {
    let Some(Time::Boot { unit, correlate }) = &decoded.route.set.time else {
        return None;
    };
    if decoded.packet.name != correlate.packet {
        return None;
    }
    let (clock, boot) = clocks(decoded, correlate)?;
    let epoch = epoch_label(&correlate.epoch).ok()?;
    let label = epoch + i128::from(clock) * unit_nanos(correlate.clock_unit);
    let booted = leap::to_utc(correlate.scale, label) - i128::from(boot) * unit_nanos(*unit);
    Timestamp::from_unix_nanos_wide(booted)
}

/// The instant an event time is (`spec/api.md` §2.8): an `At` time's own;
/// a time since boot after `booted`, the asset's boot instant, counted
/// exactly, when that's within years 0001 to 9999; `None` for ground time
/// only, for time since boot without a boot instant, and past that range.
///
/// It's stateless: `booted` is the latest boot instant the caller has seen
/// for the message's family and asset ([`boot_instant`]).
pub fn instant(event_time: EventTime, booted: Option<Timestamp>) -> Option<Timestamp> {
    match event_time {
        EventTime::At(at) => Some(at),
        EventTime::Ground => None,
        EventTime::SinceBoot { value, unit } => Timestamp::from_unix_nanos_wide(
            booted?.unix_nanos_wide() + i128::from(value) * unit_nanos(unit),
        ),
    }
}

/// The two clocks of a correlation packet, if both have a good reading.
fn clocks(decoded: &Decoded<'_>, correlate: &Correlate) -> Option<(u64, u64)> {
    let reading = |name: &str| {
        let good = decoded
            .engineering(name)
            .is_some_and(|engineering| engineering.quality == Quality::Good);
        match decoded.record.get(name) {
            Some(Value::Uint(value)) if good => Some(*value),
            _ => None,
        }
    };
    Some((
        reading(&correlate.clock_field)?,
        reading(&correlate.boot_field)?,
    ))
}
