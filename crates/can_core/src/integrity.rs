//! Message integrity: rolling counters and checksums.
//!
//! Real ECUs often guard safety-relevant messages with a rolling counter
//! (catches dropped or replayed frames) and a checksum (catches corruption,
//! and naive injection). Players have to reproduce both to spoof such messages.

/// Checksum algorithms seen in the game's (fictional) vehicles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChecksumAlgorithm {
    /// XOR of all covered bytes.
    Xor8,
    /// Sum of all covered bytes, modulo 256.
    Sum8,
    /// MSB-first (non-reflected) CRC-8 with the given parameters.
    Crc8 { poly: u8, init: u8, xor_out: u8 },
}

impl ChecksumAlgorithm {
    /// CRC-8/SAE-J1850. Check value for "123456789" is 0x4B.
    pub const CRC8_SAE_J1850: Self = Self::Crc8 { poly: 0x1D, init: 0xFF, xor_out: 0xFF };
    /// CRC-8/SMBUS. Check value for "123456789" is 0xF4.
    pub const CRC8_SMBUS: Self = Self::Crc8 { poly: 0x07, init: 0x00, xor_out: 0x00 };

    pub fn compute<I: IntoIterator<Item = u8>>(&self, bytes: I) -> u8 {
        let bytes = bytes.into_iter();
        match *self {
            Self::Xor8 => bytes.fold(0, |acc, b| acc ^ b),
            Self::Sum8 => bytes.fold(0, |acc, b| acc.wrapping_add(b)),
            Self::Crc8 { poly, init, xor_out } => {
                let mut crc = init;
                for b in bytes {
                    crc ^= b;
                    for _ in 0..8 {
                        crc = if crc & 0x80 != 0 { (crc << 1) ^ poly } else { crc << 1 };
                    }
                }
                crc ^ xor_out
            }
        }
    }
}

/// Where a message keeps its checksum and what the checksum covers.
///
/// The checksum covers every payload byte except its own. If `data_id` is set,
/// that byte is fed in first. This is an "implicit" ID that isn't sent on the
/// wire and that players have to discover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChecksumSpec {
    pub algorithm: ChecksumAlgorithm,
    pub byte_index: usize,
    pub data_id: Option<u8>,
}

impl ChecksumSpec {
    pub fn compute(&self, data: &[u8]) -> u8 {
        let covered = data.iter().enumerate().filter(|&(i, _)| i != self.byte_index).map(|(_, &b)| b);
        self.algorithm.compute(self.data_id.into_iter().chain(covered))
    }

    /// Writes the checksum into the payload. Returns `false` if the checksum
    /// byte is outside the payload.
    pub fn apply(&self, data: &mut [u8]) -> bool {
        let sum = self.compute(data);
        match data.get_mut(self.byte_index) {
            Some(b) => {
                *b = sum;
                true
            }
            None => false,
        }
    }

    pub fn verify(&self, data: &[u8]) -> bool {
        data.get(self.byte_index) == Some(&self.compute(data))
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
