//! Message integrity: rolling counters and checksums.
//!
//! Real ECUs often guard safety-relevant messages with a rolling counter
//! (catches dropped or replayed frames) and a checksum (catches corruption,
//! and naive injection). Players have to reproduce both to spoof such messages.

use serde::{Deserialize, Serialize};

/// Checksum algorithms seen in the game's (fictional) vehicles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChecksumAlgorithm {
    /// XOR of all covered bytes.
    Xor8,
    /// Sum of all covered bytes, modulo 256.
    Sum8,
    /// MSB-first (non-reflected) CRC-8 with the given parameters.
    Crc8 { poly: u8, init: u8, xor_out: u8 },
    /// MSB-first CRC-16, sent low byte first. The usual guard of long CAN FD messages.
    Crc16 { poly: u16, init: u16, xor_out: u16 },
}

impl ChecksumAlgorithm {
    /// CRC-8/SAE-J1850. Check value for "123456789" is 0x4B.
    pub const CRC8_SAE_J1850: Self = Self::Crc8 { poly: 0x1D, init: 0xFF, xor_out: 0xFF };
    /// CRC-8/SMBUS. Check value for "123456789" is 0xF4.
    pub const CRC8_SMBUS: Self = Self::Crc8 { poly: 0x07, init: 0x00, xor_out: 0x00 };

    /// CRC-16/CCITT-FALSE. Check value for "123456789" is 0x29B1.
    pub const CRC16_CCITT_FALSE: Self = Self::Crc16 { poly: 0x1021, init: 0xFFFF, xor_out: 0x0000 };

    /// How many bytes the checksum takes up in a frame.
    pub fn width(&self) -> usize {
        match self {
            Self::Crc16 { .. } => 2,
            _ => 1,
        }
    }

    pub fn compute<I: IntoIterator<Item = u8>>(&self, bytes: I) -> u16 {
        let bytes = bytes.into_iter();
        match *self {
            Self::Xor8 => bytes.fold(0, |acc, b| acc ^ u16::from(b)),
            Self::Sum8 => u16::from(bytes.fold(0u8, |acc, b| acc.wrapping_add(b))),
            Self::Crc8 { poly, init, xor_out } => {
                let mut crc = init;
                for b in bytes {
                    crc ^= b;
                    for _ in 0..8 {
                        crc = if crc & 0x80 != 0 { (crc << 1) ^ poly } else { crc << 1 };
                    }
                }
                u16::from(crc ^ xor_out)
            }
            Self::Crc16 { poly, init, xor_out } => {
                bytes.fold(init, |crc, b| crc16_shift(crc ^ (u16::from(b) << 8), poly)) ^ xor_out
            }
        }
    }
}

fn crc16_shift(mut crc: u16, poly: u16) -> u16 {
    for _ in 0..8 {
        crc = if crc & 0x8000 != 0 { (crc << 1) ^ poly } else { crc << 1 };
    }
    crc
}

/// Where a message keeps its checksum and what the checksum covers.
///
/// The checksum covers every payload byte except its own. If `data_id` is set,
/// it's fed in too: one byte before the data for an 8-bit checksum, two bytes
/// after it (low byte first) for a CRC-16. This is an "implicit" ID that isn't
/// sent on the wire and that players have to discover.
///
/// With a CRC-16, a counter and a data ID, this is the idea behind the
/// end-to-end (E2E) protection real cars use on CAN FD.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChecksumSpec {
    pub algorithm: ChecksumAlgorithm,
    /// The checksum's first byte.
    pub byte_index: usize,
    /// Only the low byte counts for an 8-bit checksum.
    pub data_id: Option<u16>,
}

impl ChecksumSpec {
    /// The bytes of the payload that the checksum itself takes up.
    pub fn bytes(&self) -> std::ops::Range<usize> {
        self.byte_index..self.byte_index + self.algorithm.width()
    }

    /// The payload without the checksum.
    pub(crate) fn covered<'a>(&self, data: &'a [u8]) -> impl DoubleEndedIterator<Item = u8> + 'a {
        let own = self.bytes();
        data.iter().enumerate().filter(move |(i, _)| !own.contains(i)).map(|(_, &b)| b)
    }

    pub fn compute(&self, data: &[u8]) -> u16 {
        let covered = self.covered(data);
        let id = self.data_id.map(u16::to_le_bytes);
        if self.algorithm.width() == 1 {
            self.algorithm.compute(id.map(|[lo, _]| lo).into_iter().chain(covered))
        } else {
            self.algorithm.compute(covered.chain(id.into_iter().flatten()))
        }
    }

    /// The checksum a frame carries, or `None` if it's too short to have one.
    pub fn read(&self, data: &[u8]) -> Option<u16> {
        let own = data.get(self.bytes())?;
        Some(own.iter().rev().fold(0, |acc, &b| acc << 8 | u16::from(b)))
    }

    /// Writes the checksum into the payload. Returns `false` if the checksum
    /// byte is outside the payload.
    pub fn apply(&self, data: &mut [u8]) -> bool {
        let sum = self.compute(data).to_le_bytes();
        match data.get_mut(self.bytes()) {
            Some(own) => {
                own.copy_from_slice(&sum[..own.len()]);
                true
            }
            None => false,
        }
    }

    pub fn verify(&self, data: &[u8]) -> bool {
        self.read(data) == Some(self.compute(data))
    }
}

/// An n-bit rolling counter that wraps to zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RollingCounter {
    pub bits: u8,
}

impl RollingCounter {
    /// # Panics
    /// If `bits` is not in 1..=32.
    pub fn new(bits: u8) -> Self {
        assert!((1..=32).contains(&bits), "counter width must be 1..=32 bits");
        Self { bits }
    }

    pub fn modulus(&self) -> u64 {
        1u64 << self.bits
    }

    pub fn next(&self, value: u64) -> u64 {
        (value + 1) % self.modulus()
    }

    /// How far `current` is ahead of `previous`, wrapping included.
    pub fn delta(&self, previous: u64, current: u64) -> u64 {
        current.wrapping_sub(previous) & (self.modulus() - 1)
    }

    /// True if `current` moved forward by 1..=`max_delta` steps. A repeated or
    /// backwards value isn't fresh.
    pub fn is_fresh(&self, previous: u64, current: u64, max_delta: u64) -> bool {
        let d = self.delta(previous, current);
        d >= 1 && d <= max_delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECK: &[u8] = b"123456789";

    #[test]
    fn crc_check_values() {
        assert_eq!(ChecksumAlgorithm::CRC8_SAE_J1850.compute(CHECK.iter().copied()), 0x4B);
        assert_eq!(ChecksumAlgorithm::CRC8_SMBUS.compute(CHECK.iter().copied()), 0xF4);
    }

    #[test]
    fn crc16_is_low_byte_first_with_the_data_id_last() {
        let algorithm = ChecksumAlgorithm::CRC16_CCITT_FALSE;
        assert_eq!(algorithm.compute(CHECK.iter().copied()), 0x29B1);
        let spec = ChecksumSpec { algorithm, byte_index: 0, data_id: Some(0x3938) }; // "89"
        let mut data = *b"__1234567";
        assert!(spec.apply(&mut data));
        assert_eq!(data[..2], [0xB1, 0x29]);
        assert!(spec.verify(&data));
        data[5] ^= 1;
        assert!(!spec.verify(&data));
        let off_the_end = ChecksumSpec { byte_index: 8, ..spec };
        assert!(!off_the_end.apply(&mut data) && !off_the_end.verify(&data));
    }

    #[test]
    fn simple_checksums() {
        assert_eq!(ChecksumAlgorithm::Xor8.compute([0x0F, 0xF0, 0x01]), 0xFE);
        assert_eq!(ChecksumAlgorithm::Sum8.compute([0xFF, 0x02]), 0x01);
    }

    #[test]
    fn spec_apply_verify() {
        let spec = ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 3, data_id: None };
        let mut data = [0x11, 0x22, 0x44, 0x00];
        assert!(spec.apply(&mut data));
        assert_eq!(data[3], 0x77);
        assert!(spec.verify(&data));
        data[0] ^= 1;
        assert!(!spec.verify(&data));
        assert!(!spec.apply(&mut [0u8; 2]));
    }

    #[test]
    fn data_id_changes_checksum() {
        let plain = ChecksumSpec { algorithm: ChecksumAlgorithm::CRC8_SAE_J1850, byte_index: 7, data_id: None };
        let with_id = ChecksumSpec { data_id: Some(0xA4), ..plain };
        let data = [1, 2, 3, 4, 5, 6, 7, 0];
        assert_ne!(plain.compute(&data), with_id.compute(&data));
    }

    #[test]
    fn counters() {
        let c = RollingCounter::new(4);
        assert_eq!(c.next(15), 0);
        assert_eq!(c.delta(14, 1), 3);
        assert!(c.is_fresh(15, 0, 1));
        assert!(!c.is_fresh(5, 5, 3));
        assert!(!c.is_fresh(5, 4, 3));
        assert!(!c.is_fresh(5, 9, 3));
    }
}
