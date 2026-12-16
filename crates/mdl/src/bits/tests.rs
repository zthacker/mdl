use proptest::prelude::*;

use super::*;

const BIG: Order = order(ByteOrder::Big, BitOrder::MsbFirst);
const LITTLE: Order = order(ByteOrder::Little, BitOrder::MsbFirst);
/// The same byte orders, with bits numbered from the least significant.
const BIG_LSB: Order = order(ByteOrder::Big, BitOrder::LsbFirst);
const LITTLE_LSB: Order = order(ByteOrder::Little, BitOrder::LsbFirst);
const ORDERS: [Order; 4] = [BIG, LITTLE, BIG_LSB, LITTLE_LSB];

const fn order(bytes: ByteOrder, bits: BitOrder) -> Order {
    Order { bytes, bits }
}

/// Bit `bit` of a payload, as a family numbers them.
fn bit(payload: &[u8], bit: u64, bits: BitOrder) -> u64 {
    let byte = payload[(bit / 8) as usize];
    let place = match bits {
        BitOrder::MsbFirst => 7 - bit % 8,
        BitOrder::LsbFirst => bit % 8,
    };
    u64::from((byte >> place) & 1)
}

/// The obvious definition, one bit at a time (`decoding.md` §2.1). Where
/// bits are numbered from the most significant, a value's most significant
/// comes first; where from the least, its least. Whole bytes in the other
/// byte order are those bytes the other way around.
fn reference(payload: &[u8], offset: u64, size: u32, order: Order) -> u64 {
    let spans = offset / 8 != (offset + u64::from(size) - 1) / 8;
    if spans && !order.runs_on() {
        let first = (offset / 8) as usize;
        let mut bytes = payload[first..first + size as usize / 8].to_vec();
        if order.bytes == ByteOrder::Little {
            bytes.reverse();
        }
        return bytes
            .iter()
            .fold(0, |value, byte| value * 256 + u64::from(*byte));
    }
    (0..u64::from(size))
        .map(|n| {
            let weight = match order.bits {
                BitOrder::MsbFirst => u64::from(size) - 1 - n,
                BitOrder::LsbFirst => n,
            };
            bit(payload, offset + n, order.bits) << weight
        })
        .sum()
}

#[test]
fn bit_numbering_starts_at_the_top_of_byte_zero() {
    let payload = [0b1010_0000, 0x12, 0x34];
    assert_eq!(read_bits(&payload, 0, 1, BIG), Ok(1));
    assert_eq!(read_bits(&payload, 1, 1, BIG), Ok(0));
    assert_eq!(read_bits(&payload, 0, 3, BIG), Ok(0b101));
    assert_eq!(read_bits(&payload, 8, 16, BIG), Ok(0x1234));
    assert_eq!(read_bits(&payload, 8, 16, LITTLE), Ok(0x3412));
    // Inside one byte there's no byte order to apply.
    assert_eq!(read_bits(&payload, 0, 3, LITTLE), Ok(0b101));
    assert_eq!(read_bits(&payload, 12, 8, BIG), Ok(0x23));
}

/// Bit 0 is 0x01 of byte 0 and bit 8 is 0x01 of byte 1, and a value's least
/// significant bit comes first (IR 2.6).
#[test]
fn bit_numbering_can_start_at_the_bottom_of_byte_zero() {
    let payload = [0b0000_0110, 0x12, 0x34];
    for order in [BIG_LSB, LITTLE_LSB] {
        assert_eq!(read_bits(&payload, 0, 1, order), Ok(0));
        assert_eq!(read_bits(&payload, 1, 1, order), Ok(1));
        assert_eq!(read_bits(&payload, 9, 1, order), Ok(1));
        // Inside one byte there's no byte order to apply.
        assert_eq!(read_bits(&payload, 1, 4, order), Ok(0b0011));
    }
    // Whole bytes are where they were, in either byte order.
    assert_eq!(read_bits(&payload, 8, 16, BIG_LSB), Ok(0x1234));
    assert_eq!(read_bits(&payload, 8, 16, LITTLE_LSB), Ok(0x3412));
    // A little-endian value runs on into the next byte: the high four bits
    // of 0x12, then the low four of 0x34 above them.
    assert_eq!(read_bits(&payload, 12, 8, LITTLE_LSB), Ok(0x41));
    assert_eq!(
        read_bits(&payload, 12, 8, BIG_LSB),
        Err(BitsError::Misaligned)
    );
}

#[test]
fn an_align_skips_to_the_next_byte() {
    let left: Vec<u64> = (0..=16).map(left_of_byte).collect();
    assert_eq!(left, [0, 7, 6, 5, 4, 3, 2, 1, 0, 7, 6, 5, 4, 3, 2, 1, 0]);
    assert_eq!(left_of_byte(u64::MAX), 1);
}

#[test]
fn reads_stay_inside_the_payload() {
    let payload = [0xFF; 9];
    for order in [BIG, LITTLE_LSB] {
        assert_eq!(read_bits(&payload, 8, 64, order), Ok(u64::MAX));
        assert_eq!(read_bits(&payload, 7, 64, order), Ok(u64::MAX));
    }
    for order in ORDERS {
        assert_eq!(
            read_bits(&payload, 9, 64, order),
            Err(BitsError::PastEnd {
                end_bits: 73,
                payload_bits: 72
            })
        );
        assert!(matches!(
            read_bits(&payload, u64::MAX, 8, order),
            Err(BitsError::PastEnd { .. })
        ));
        assert!(matches!(
            read_bits(&[], 0, 1, order),
            Err(BitsError::PastEnd { .. })
        ));
        assert_eq!(read_bits(&payload, 0, 0, order), Err(BitsError::BadSize));
        assert_eq!(read_bits(&payload, 0, 65, order), Err(BitsError::BadSize));
    }
    for order in [LITTLE, BIG_LSB] {
        // Neither whole bytes on byte boundaries nor inside one byte.
        for (offset, size) in [(4, 8), (0, 12), (4, 16), (7, 2)] {
            assert_eq!(
                read_bits(&payload, offset, size, order),
                Err(BitsError::Misaligned)
            );
        }
    }
}

fn orders() -> impl Strategy<Value = Order> {
    proptest::sample::select(&ORDERS[..])
}

/// A place `order` gives a value: the one drawn, or where that would span
/// bytes without being whole ones and the order doesn't allow it, the whole
/// bytes it touches the start of (rather than rejected, which runs out of
/// rejects).
fn placed(offset: u64, size: u32, order: Order) -> (u64, u32) {
    let inside_one_byte = offset / 8 == (offset + u64::from(size) - 1) / 8;
    if order.runs_on() || inside_one_byte {
        (offset, size)
    } else {
        (offset / 8 * 8, size.div_ceil(8) * 8)
    }
}

proptest! {
    #[test]
    fn every_order_matches_the_reference(
        payload in proptest::collection::vec(any::<u8>(), 1..12),
        offset in 0_u64..96,
        size in 1_u32..=64,
        order in orders(),
    ) {
        let (offset, size) = placed(offset, size, order);
        let fits = offset + u64::from(size) <= payload.len() as u64 * 8;
        let read = read_bits(&payload, offset, size, order);
        if fits {
            prop_assert_eq!(read, Ok(reference(&payload, offset, size, order)));
        } else {
            let is_past_end = matches!(read, Err(BitsError::PastEnd { .. }));
            prop_assert!(is_past_end);
        }
    }

    /// Reversing the bits of every byte turns one numbering into the other,
    /// so a big-endian value with bits numbered from the most significant
    /// is the bit reversal of the little-endian one numbered from the least.
    #[test]
    fn the_two_bit_orders_mirror_each_other(
        payload in proptest::collection::vec(any::<u8>(), 9..12),
        offset in 0_u64..8,
        size in 1_u32..=64,
    ) {
        let mirrored: Vec<u8> = payload.iter().map(|byte| byte.reverse_bits()).collect();
        let big = read_bits(&payload, offset, size, BIG).unwrap();
        let little = read_bits(&mirrored, offset, size, LITTLE_LSB).unwrap();
        prop_assert_eq!(big, little.reverse_bits() >> (64 - size));
    }

    #[test]
    fn little_endian_whole_bytes_match_from_le_bytes(
        payload in proptest::collection::vec(any::<u8>(), 8..12),
        first in 0_usize..4,
        bytes in 1_usize..=8,
    ) {
        prop_assume!(first + bytes <= payload.len());
        let mut padded = [0_u8; 8];
        padded[..bytes].copy_from_slice(&payload[first..first + bytes]);
        for order in [LITTLE, LITTLE_LSB] {
            let read = read_bits(&payload, first as u64 * 8, bytes as u32 * 8, order);
            prop_assert_eq!(read, Ok(u64::from_le_bytes(padded)));
        }
    }
}

fn fit(value: u64, size: u32) -> u64 {
    if size == 64 {
        value
    } else {
        value & ((1 << size) - 1)
    }
}

proptest! {
    #[test]
    fn a_write_reads_back_and_leaves_every_other_bit_alone(
        payload in proptest::collection::vec(any::<u8>(), 1..12),
        offset in 0_u64..96,
        size in 1_u32..=64,
        value in any::<u64>(),
        order in orders(),
    ) {
        let (offset, size) = placed(offset, size, order);
        let value = fit(value, size);
        let mut written = payload.clone();
        let result = write_bits(&mut written, offset, size, value, order);
        let payload_bits = payload.len() as u64 * 8;
        if offset + u64::from(size) > payload_bits {
            let is_past_end = matches!(result, Err(BitsError::PastEnd { .. }));
            prop_assert!(is_past_end);
            prop_assert_eq!(written, payload);
            return Ok(());
        }
        prop_assert_eq!(result, Ok(()));
        prop_assert_eq!(reference(&written, offset, size, order), value);
        prop_assert_eq!(read_bits(&written, offset, size, order), Ok(value));
        for other in (0..payload_bits).filter(|n| !(offset..offset + u64::from(size)).contains(n)) {
            prop_assert_eq!(
                bit(&written, other, order.bits),
                bit(&payload, other, order.bits),
                "bit {}", other
            );
        }
    }

    #[test]
    fn little_endian_whole_bytes_write_as_to_le_bytes(
        payload in proptest::collection::vec(any::<u8>(), 8..12),
        first in 0_usize..4,
        bytes in 1_usize..=8,
        value in any::<u64>(),
    ) {
        prop_assume!(first + bytes <= payload.len());
        let value = fit(value, bytes as u32 * 8);
        for order in [LITTLE, LITTLE_LSB] {
            let mut written = payload.clone();
            write_bits(&mut written, first as u64 * 8, bytes as u32 * 8, value, order).unwrap();
            prop_assert_eq!(&written[first..first + bytes], &value.to_le_bytes()[..bytes]);
        }
    }
}

#[test]
fn writes_refuse_what_reads_refuse_and_values_too_wide() {
    let mut payload = [0xAA_u8; 3];
    assert_eq!(
        write_bits(&mut payload, 0, 3, 0b1000, BIG),
        Err(BitsError::TooWide)
    );
    assert_eq!(
        write_bits(&mut payload, 0, 0, 0, BIG),
        Err(BitsError::BadSize)
    );
    assert_eq!(
        write_bits(&mut payload, 4, 8, 0, LITTLE),
        Err(BitsError::Misaligned)
    );
    assert_eq!(
        write_bits(&mut payload, 20, 8, 0, BIG),
        Err(BitsError::PastEnd {
            end_bits: 28,
            payload_bits: 24
        })
    );
    // Nothing is written when a write fails.
    assert_eq!(payload, [0xAA; 3]);
    // A 64-bit value starting mid-byte spans 9 bytes.
    let mut wide = [0_u8; 9];
    write_bits(&mut wide, 4, 64, u64::MAX, BIG).unwrap();
    assert_eq!(wide, [0x0F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xF0]);
    let mut wide = [0_u8; 9];
    write_bits(&mut wide, 4, 64, u64::MAX, LITTLE_LSB).unwrap();
    assert_eq!(wide, [0xF0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
    // Inside one byte, byte order doesn't apply.
    let mut byte = [0_u8; 1];
    write_bits(&mut byte, 1, 3, 0b101, LITTLE).unwrap();
    assert_eq!(byte, [0b0101_0000]);
    let mut byte = [0_u8; 1];
    write_bits(&mut byte, 1, 3, 0b101, BIG_LSB).unwrap();
    assert_eq!(byte, [0b0000_1010]);
}

#[test]
fn integer_forms_read_and_write_their_bit_patterns() {
    use IntForm::*;
    // 16-bit -5 in each signed form, and 5, which they share.
    for (form, bits) in [
        (TwosComplement, 0xFFFB),
        (SignMagnitude, 0x8005),
        (OnesComplement, 0xFFFA),
    ] {
        assert_eq!(form.write(-5, 16), Some(bits), "{form:?}");
        assert_eq!(form.read(bits, 16), -5, "{form:?}");
        assert_eq!(form.write(5, 16), Some(0x0005), "{form:?}");
        assert_eq!(form.write(0, 16), Some(0), "{form:?}");
    }
    // A negative zero reads as 0.
    assert_eq!(SignMagnitude.read(0x8000, 16), 0);
    assert_eq!(OnesComplement.read(0xFFFF, 16), 0);
    // Two bits: -1, 0 and 1, and the second zero.
    assert_eq!(SignMagnitude.range(2), (-1, 1));
    assert_eq!(
        [0b00, 0b01, 0b10, 0b11].map(|raw| SignMagnitude.read(raw, 2)),
        [0, 1, 0, -1]
    );
    assert_eq!(
        [0b00, 0b01, 0b10, 0b11].map(|raw| OnesComplement.read(raw, 2)),
        [0, 1, -1, 0]
    );
    // The ends at 64 bits.
    let most = i128::from(i64::MAX);
    assert_eq!(TwosComplement.range(64), (-most - 1, most));
    assert_eq!(SignMagnitude.range(64), (-most, most));
    assert_eq!(SignMagnitude.write(-most, 64), Some(u64::MAX));
    assert_eq!(OnesComplement.write(-most, 64), Some(1 << 63));
    assert_eq!(TwosComplement.write(-most - 1, 64), Some(1 << 63));
    assert_eq!(SignMagnitude.write(-most - 1, 64), None);
    assert_eq!(Unsigned.range(64), (0, i128::from(u64::MAX)));
    assert_eq!(Unsigned.read(u64::MAX, 64), i128::from(u64::MAX));
    // Outside the range, nothing is written.
    assert_eq!(Unsigned.write(-1, 8), None);
    assert_eq!(Unsigned.write(256, 8), None);
    assert_eq!(TwosComplement.write(128, 8), None);
    assert_eq!(OnesComplement.write(-128, 8), None);
    // Only the low bits are read.
    assert_eq!(SignMagnitude.read(0xFF05, 8), 5);
}

fn int_forms() -> impl Strategy<Value = IntForm> {
    prop_oneof![
        Just(IntForm::Unsigned),
        Just(IntForm::TwosComplement),
        Just(IntForm::SignMagnitude),
        Just(IntForm::OnesComplement),
    ]
}

proptest! {
    /// Every value a form holds is written and read back.
    #[test]
    fn every_value_in_range_round_trips(form in int_forms(), size in 2_u32..=64, pick in any::<u128>()) {
        let (low, high) = form.range(size);
        let span = u128::try_from(high - low).unwrap() + 1;
        let value = low + i128::try_from(pick % span).unwrap();
        let bits = form.write(value, size).unwrap();
        prop_assert!(size == 64 || bits >> size == 0);
        prop_assert_eq!(form.read(bits, size), value);
    }

    /// Every bit pattern reads as a value written back the same, but a
    /// negative zero, which is written as +0.
    #[test]
    fn every_pattern_reads_back(form in int_forms(), size in 2_u32..=64, raw in any::<u64>()) {
        let mask = u64::MAX >> (64 - size);
        let raw = raw & mask;
        let negative_zero = match form {
            IntForm::SignMagnitude => raw == 1 << (size - 1),
            IntForm::OnesComplement => raw == mask,
            _ => false,
        };
        let back = form.write(form.read(raw, size), size).unwrap();
        prop_assert_eq!(back, if negative_zero { 0 } else { raw });
    }
}

// ---- Binary32 floats ----

#[test]
fn a_binary32_nan_keeps_its_sign_payload_and_signal_bit_as_a_binary64() {
    // (binary32 bits, binary64 bits): the 23 fraction bits move up 29.
    for (single, double) in [
        // Signaling, payload 1.
        (0x7F80_0001_u32, 0x7FF0_0000_2000_0000_u64),
        // Quiet, no payload: the NaN a value without bits stands for.
        (0x7FC0_0000, 0x7FF8_0000_0000_0000),
        // Negative, quiet, payload 1.
        (0xFFC0_0001, 0xFFF8_0000_2000_0000),
        // Every fraction bit set.
        (0x7FFF_FFFF, 0x7FFF_FFFF_E000_0000),
    ] {
        let widened = single_to_double(single);
        assert_eq!(widened.to_bits(), double, "{single:#010x}");
        assert_eq!(double_to_single(widened), single, "{single:#010x}");
    }
}

#[test]
fn a_binary64_nan_keeps_the_top_of_its_fraction_as_a_binary32() {
    for (double, single) in [
        // Signaling, payload 2^50 + 1: the top 23 bits keep 2^21.
        (0x7FF4_0000_0000_0001_u64, 0x7FA0_0000_u32),
        // Payload below the top 23 bits only: quiet, so it stays a NaN.
        (0x7FF0_0000_0000_0001, 0x7FC0_0000),
        (0xFFF0_0000_1FFF_FFFF, 0xFFC0_0000),
        (0x7FF8_0000_0000_0000, 0x7FC0_0000),
    ] {
        assert_eq!(
            double_to_single(f64::from_bits(double)),
            single,
            "{double:#018x}"
        );
    }
    // Other values round to the nearest binary32, ties to even.
    assert_eq!(double_to_single(1.5), 0x3FC0_0000);
    assert_eq!(double_to_single(1.0 + 2_f64.powi(-24)), 0x3F80_0000);
    assert_eq!(double_to_single(-0.0), 0x8000_0000);
    assert_eq!(double_to_single(f64::INFINITY), 0x7F80_0000);
    assert_eq!(double_to_single(1e300), 0x7F80_0000);
}

proptest! {
    /// Every binary32 comes back bit for bit, a NaN included, and any
    /// other is the binary64 of its value.
    #[test]
    fn every_binary32_comes_back_bit_for_bit(bits in any::<u32>()) {
        let widened = single_to_double(bits);
        prop_assert_eq!(double_to_single(widened), bits);
        let single = f32::from_bits(bits);
        if !single.is_nan() {
            prop_assert_eq!(widened.to_bits(), f64::from(single).to_bits());
        }
    }

    /// A binary64 NaN stays a NaN of its sign as a binary32.
    #[test]
    fn a_binary64_nan_stays_a_nan(sign in any::<bool>(), fraction in 1_u64..(1 << 52)) {
        let bits = (u64::from(sign) << 63) | 0x7FF0_0000_0000_0000 | fraction;
        let single = double_to_single(f64::from_bits(bits));
        prop_assert!(f32::from_bits(single).is_nan());
        prop_assert_eq!(single >> 31 == 1, sign);
    }
}
