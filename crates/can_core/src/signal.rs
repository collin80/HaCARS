//! Signal definitions: where a value sits inside a frame's payload and how
//! its raw bits map to a physical value.
//!
//! Bit numbering follows the DBC convention. Bit `p` is bit `p % 8` (0 = least
//! significant) of byte `p / 8`, whatever the byte order.
//!
//! - **Little endian (Intel, `@1`)**: `start_bit` is the signal's least
//!   significant bit, and the signal continues upward through `start_bit + 1`, ….
//! - **Big endian (Motorola, `@0`)**: `start_bit` is the signal's most
//!   significant bit. Going toward the LSB, the position moves down inside a
//!   byte and then jumps to bit 7 of the next byte (the DBC "sawtooth").

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ByteOrder {
    /// Intel byte order (`@1` in DBC). `start_bit` is the LSB.
    LittleEndian,
    /// Motorola byte order (`@0` in DBC). `start_bit` is the MSB.
    BigEndian,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ValueType {
    Unsigned,
    /// Two's complement.
    Signed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignalError {
    /// The signal doesn't fit in a frame of this length.
    OutOfFrame { signal: String, frame_len: usize },
}

impl fmt::Display for SignalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfFrame { signal, frame_len } => {
                write!(f, "signal {signal} does not fit in a {frame_len}-byte frame")
            }
        }
    }
}

impl std::error::Error for SignalError {}

/// One signal inside a message, as a DBC `SG_` line describes it.
///
/// `physical = raw * scale + offset`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SignalDef {
    pub name: String,
    pub start_bit: u16,
    /// Width in bits, 1..=64.
    pub length: u8,
    pub byte_order: ByteOrder,
    pub value_type: ValueType,
    pub scale: f64,
    pub offset: f64,
    /// Physical minimum and maximum. Both zero means "not specified" (DBC convention).
    pub min: f64,
    pub max: f64,
    pub unit: String,
    pub receivers: Vec<String>,
}

impl SignalDef {
    /// A new unsigned signal with scale 1 and offset 0.
    ///
    /// # Panics
    /// If `length` is not in 1..=64.
    pub fn new(name: impl Into<String>, start_bit: u16, length: u8, byte_order: ByteOrder) -> Self {
        assert!((1..=64).contains(&length), "signal length must be 1..=64, got {length}");
        Self {
            name: name.into(),
            start_bit,
            length,
            byte_order,
            value_type: ValueType::Unsigned,
            scale: 1.0,
            offset: 0.0,
            min: 0.0,
            max: 0.0,
            unit: String::new(),
            receivers: Vec::new(),
        }
    }

    pub fn little_endian(name: impl Into<String>, start_bit: u16, length: u8) -> Self {
        Self::new(name, start_bit, length, ByteOrder::LittleEndian)
    }

    pub fn big_endian(name: impl Into<String>, start_bit: u16, length: u8) -> Self {
        Self::new(name, start_bit, length, ByteOrder::BigEndian)
    }

    pub fn signed(mut self) -> Self {
        self.value_type = ValueType::Signed;
        self
    }

    pub fn scale_offset(mut self, scale: f64, offset: f64) -> Self {
        self.scale = scale;
        self.offset = offset;
        self
    }

    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    pub fn unit(mut self, unit: impl Into<String>) -> Self {
        self.unit = unit.into();
        self
    }

    pub fn receivers<I, S>(mut self, receivers: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.receivers = receivers.into_iter().map(Into::into).collect();
        self
    }

    /// Mask covering `length` bits.
    pub fn raw_mask(&self) -> u64 {
        if self.length >= 64 { u64::MAX } else { (1u64 << self.length) - 1 }
    }

    /// Smallest raw value as an integer (negative for signed signals).
    pub fn raw_min(&self) -> i128 {
        match self.value_type {
            ValueType::Unsigned => 0,
            ValueType::Signed => -(1i128 << (self.length - 1)),
        }
    }

    /// Largest raw value as an integer.
    pub fn raw_max(&self) -> i128 {
        match self.value_type {
            ValueType::Unsigned => (1i128 << self.length) - 1,
            ValueType::Signed => (1i128 << (self.length - 1)) - 1,
        }
    }

    /// Frame bit positions the signal uses, from its least significant bit to
    /// its most significant bit.
    pub fn bit_positions(&self) -> BitPositions {
        let lsb = match self.byte_order {
            ByteOrder::LittleEndian => self.start_bit,
            ByteOrder::BigEndian => {
                // Walk from the MSB toward the LSB.
                let mut pos = self.start_bit;
                for _ in 1..self.length {
                    pos = if pos % 8 == 0 { pos + 15 } else { pos - 1 };
                }
                pos
            }
        };
        BitPositions { next: lsb, remaining: self.length, order: self.byte_order }
    }

    /// Whether every bit of the signal lies inside a frame of `frame_len` bytes.
    pub fn fits(&self, frame_len: usize) -> bool {
        self.bit_positions().all(|p| (p as usize) < frame_len * 8)
    }

    /// The bytes the signal touches, as a bitmask over byte indices 0..64.
    pub fn byte_mask(&self) -> u64 {
        self.bit_positions().fold(0, |m, p| m | 1u64.checked_shl(u32::from(p / 8)).unwrap_or(0))
    }

    /// Reads the raw (unscaled) bits. `None` if the signal runs past the data.
    pub fn extract_raw(&self, data: &[u8]) -> Option<u64> {
        let mut raw = 0u64;
        for (i, pos) in self.bit_positions().enumerate() {
            let byte = *data.get(pos as usize / 8)?;
            raw |= u64::from((byte >> (pos % 8)) & 1) << i;
        }
        Some(raw)
    }

    /// Writes raw bits (masked to `length`) and leaves the other bits alone.
    pub fn insert_raw(&self, data: &mut [u8], raw: u64) -> Result<(), SignalError> {
        if !self.fits(data.len()) {
            return Err(SignalError::OutOfFrame { signal: self.name.clone(), frame_len: data.len() });
        }
        let raw = raw & self.raw_mask();
        for (i, pos) in self.bit_positions().enumerate() {
            let byte = &mut data[pos as usize / 8];
            let bit = 1u8 << (pos % 8);
            if (raw >> i) & 1 == 1 {
                *byte |= bit;
            } else {
                *byte &= !bit;
            }
        }
        Ok(())
    }

    /// The raw bits as an integer, sign-extended for signed signals.
    pub fn raw_to_int(&self, raw: u64) -> i128 {
        let raw = raw & self.raw_mask();
        match self.value_type {
            ValueType::Unsigned => i128::from(raw),
            ValueType::Signed => {
                let sign = 1u64 << (self.length - 1);
                if raw & sign != 0 { i128::from(raw) - (1i128 << self.length) } else { i128::from(raw) }
            }
        }
    }

    pub fn raw_to_physical(&self, raw: u64) -> f64 {
        self.raw_to_int(raw) as f64 * self.scale + self.offset
    }

    /// Converts a physical value to raw bits, rounding to the nearest step
    /// and clamping to the range the bits can hold.
    pub fn physical_to_raw(&self, value: f64) -> u64 {
        let steps = ((value - self.offset) / self.scale).round();
        let int = if steps.is_nan() { 0 } else { steps as i128 }; // `as` saturates
        let clamped = int.clamp(self.raw_min(), self.raw_max());
        (clamped as u64) & self.raw_mask()
    }

    /// Decodes the physical value from a payload.
    pub fn decode(&self, data: &[u8]) -> Option<f64> {
        self.extract_raw(data).map(|raw| self.raw_to_physical(raw))
    }

    /// Encodes a physical value into a payload.
    pub fn encode(&self, data: &mut [u8], value: f64) -> Result<(), SignalError> {
        self.insert_raw(data, self.physical_to_raw(value))
    }
}

/// Iterator over a signal's frame bit positions, LSB first.
#[derive(Clone, Debug)]
pub struct BitPositions {
    next: u16,
    remaining: u8,
    order: ByteOrder,
}

impl Iterator for BitPositions {
    type Item = u16;

    fn next(&mut self) -> Option<u16> {
        if self.remaining == 0 {
            return None;
        }
        let pos = self.next;
        self.remaining -= 1;
        self.next = match self.order {
            ByteOrder::LittleEndian => pos + 1,
            // Toward the MSB: move up inside the byte, then jump back to bit 0
            // of the previous byte. Wrapping only happens past the final bit.
            ByteOrder::BigEndian if pos % 8 == 7 => pos.wrapping_sub(15),
            ByteOrder::BigEndian => pos + 1,
        };
        Some(pos)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining as usize, Some(self.remaining as usize))
    }
}

impl ExactSizeIterator for BitPositions {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_16_bit() {
        let s = SignalDef::little_endian("rpm", 0, 16);
        assert_eq!(s.extract_raw(&[0x34, 0x12]), Some(0x1234));
    }

    #[test]
    fn motorola_16_bit() {
        let s = SignalDef::big_endian("speed", 7, 16);
        assert_eq!(s.extract_raw(&[0x12, 0x34]), Some(0x1234));
        assert_eq!(s.bit_positions().collect::<Vec<_>>().first(), Some(&8));
    }

    #[test]
    fn motorola_unaligned() {
        // MSB at bit 3 of byte 0, 8 bits long: the low nibble of byte 0,
        // then the high nibble of byte 1.
        let s = SignalDef::big_endian("x", 3, 8);
        assert_eq!(s.extract_raw(&[0xAB, 0xCD]), Some(0xBC));
        assert!(s.fits(2));
        assert!(!s.fits(1));
    }

    #[test]
    fn intel_unaligned_cross_byte() {
        // Bits 4..=11: the high nibble of byte 0 is the low nibble of the value.
        let s = SignalDef::little_endian("x", 4, 8);
        assert_eq!(s.extract_raw(&[0xAB, 0xCD]), Some(0xDA));
    }

    #[test]
    fn small_flags() {
        let s = SignalDef::little_endian("flag", 10, 1);
        let mut data = [0u8; 2];
        s.insert_raw(&mut data, 1).unwrap();
        assert_eq!(data, [0x00, 0x04]);
        s.insert_raw(&mut data, 0).unwrap();
        assert_eq!(data, [0, 0]);
    }

    #[test]
    fn insert_preserves_neighbours() {
        let s = SignalDef::big_endian("x", 3, 8);
        let mut data = [0xFF, 0xFF];
        s.insert_raw(&mut data, 0).unwrap();
        assert_eq!(data, [0xF0, 0x0F]);
    }

    #[test]
    fn signed_scaled() {
        let s = SignalDef::little_endian("steer", 0, 16).signed().scale_offset(0.1, 0.0);
        let mut data = [0u8; 2];
        s.encode(&mut data, -12.5).unwrap();
        assert_eq!(data, (-125i16).to_le_bytes());
        assert!((s.decode(&data).unwrap() + 12.5).abs() < 1e-9);
    }

    #[test]
    fn offset_and_clamping() {
        let s = SignalDef::little_endian("temp", 0, 8).scale_offset(1.0, -40.0);
        assert_eq!(s.physical_to_raw(-40.0), 0);
        assert_eq!(s.physical_to_raw(90.0), 130);
        assert_eq!(s.physical_to_raw(1000.0), 255);
        assert_eq!(s.physical_to_raw(-1000.0), 0);
        assert_eq!(s.physical_to_raw(f64::NAN), 0);
    }

    #[test]
    fn full_64_bit() {
        for order in [ByteOrder::LittleEndian, ByteOrder::BigEndian] {
            let start = if order == ByteOrder::LittleEndian { 0 } else { 7 };
            let s = SignalDef::new("big", start, 64, order);
            let mut data = [0u8; 8];
            s.insert_raw(&mut data, 0x0123_4567_89AB_CDEF).unwrap();
            assert_eq!(s.extract_raw(&data), Some(0x0123_4567_89AB_CDEF));
        }
    }

    #[test]
    fn out_of_frame() {
        let s = SignalDef::little_endian("x", 60, 8);
        assert_eq!(s.extract_raw(&[0; 8]), None);
        assert!(s.insert_raw(&mut [0; 8], 1).is_err());
        assert!(s.fits(9));
    }

    #[test]
    fn byte_mask() {
        assert_eq!(SignalDef::big_endian("x", 3, 8).byte_mask(), 0b11);
        assert_eq!(SignalDef::little_endian("x", 16, 1).byte_mask(), 0b100);
    }

    /// Small deterministic PRNG so the tests need no dependencies.
    struct XorShift(u64);
    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn randomized_round_trip() {
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        let mut tested = 0;
        while tested < 20_000 {
            let frame_len = [8usize, 12, 64][(rng.next() % 3) as usize];
            let length = (rng.next() % 64 + 1) as u8;
            let start = (rng.next() % (frame_len as u64 * 8)) as u16;
            let order = if rng.next() % 2 == 0 { ByteOrder::LittleEndian } else { ByteOrder::BigEndian };
            let mut s = SignalDef::new("r", start, length, order);
            if rng.next() % 2 == 0 {
                s = s.signed();
            }
            if !s.fits(frame_len) {
                continue;
            }
            tested += 1;

            // Raw round trip, with a check that the other bits are untouched.
            let mut data = [0u8; 64];
            for b in data.iter_mut().take(frame_len) {
                *b = rng.next() as u8;
            }
            let before = data;
            let raw = rng.next() & s.raw_mask();
            s.insert_raw(&mut data[..frame_len], raw).unwrap();
            assert_eq!(s.extract_raw(&data[..frame_len]), Some(raw), "{s:?}");
            let mut restored = data;
            s.insert_raw(&mut restored[..frame_len], s.extract_raw(&before).unwrap()).unwrap();
            assert_eq!(restored, before, "neighbouring bits changed: {s:?}");

            // Physical round trip for signals small enough to be exact in f64.
            if length <= 52 {
                let s = s.scale_offset(0.5, -10.0);
                let phys = s.raw_to_physical(raw);
                assert_eq!(s.physical_to_raw(phys), raw, "{s:?}");
            }
        }
    }
}
