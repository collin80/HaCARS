//! Reverse-engineering helpers: work out a message's rolling counter and
//! checksum from a sample of observed frames.
//!
//! Real researchers do this by hand or with scripts; the game's checksum/counter
//! helper (the tier-4 tool) wraps it. Given several frames of one ID, it looks
//! for a field that counts up by a fixed step ([`find_counters`]) and for a
//! byte that is a checksum of the others ([`find_checksums`], trying XOR, sum
//! and a catalogue of CRC-8 variants, including an implicit "data ID").

use crate::integrity::{ChecksumAlgorithm, ChecksumSpec};
use crate::signal::SignalDef;

/// A candidate rolling counter: a little-endian field that increases by a
/// fixed `step` each frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CounterGuess {
    /// Least-significant bit of the field (DBC little-endian numbering).
    pub start_bit: u16,
    pub length: u8,
    /// How much it goes up each frame (usually 1).
    pub step: u64,
    /// Fraction of frame-to-frame steps that matched, 0.0..=1.0.
    pub confidence: f64,
}

impl CounterGuess {
    /// A signal definition for the field, named `name`.
    pub fn to_def(&self, name: impl Into<String>) -> SignalDef {
        SignalDef::little_endian(name, self.start_bit, self.length)
    }
}

/// A candidate checksum: an algorithm, where the checksum byte sits, and the
/// implicit data ID (if any) that makes it verify.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChecksumGuess {
    /// Human-readable algorithm name, e.g. `"CRC-8/SAE-J1850"`.
    pub name: &'static str,
    pub spec: ChecksumSpec,
}

/// Catalogue of non-reflected CRC-8 variants the solver tries: `(name, poly, init, xor_out)`.
pub const CRC8_VARIANTS: &[(&str, u8, u8, u8)] = &[
    ("CRC-8/SAE-J1850", 0x1D, 0xFF, 0xFF),
    ("CRC-8/SAE-J1850-ZERO", 0x1D, 0x00, 0x00),
    ("CRC-8/SMBUS", 0x07, 0x00, 0x00),
    ("CRC-8/ITU", 0x07, 0x00, 0x55),
    ("CRC-8/AUTOSAR", 0x2F, 0xFF, 0xFF),
    ("CRC-8/OPENSAFETY", 0x2F, 0x00, 0x00),
    ("CRC-8/CDMA2000", 0x9B, 0xFF, 0x00),
    ("CRC-8/LTE", 0x9B, 0x00, 0x00),
    ("CRC-8/DVB-S2", 0xD5, 0x00, 0x00),
    ("CRC-8/GSM-B", 0x49, 0x00, 0xFF),
    ("CRC-8/NRSC-5", 0x31, 0xFF, 0x00),
    ("CRC-8/HITAG", 0x1D, 0xFF, 0x00),
];

/// Reads a little-endian field of `length` bits starting at `start_bit`.
fn read_field(data: &[u8], start_bit: u16, length: u8) -> u64 {
    let mut raw = 0u64;
    for i in 0..length {
        let pos = start_bit as usize + i as usize;
        let byte = data.get(pos / 8).copied().unwrap_or(0);
        raw |= u64::from((byte >> (pos % 8)) & 1) << i;
    }
    raw
}

/// Scores one candidate counter field over a time-ordered sample: the most
/// common non-zero forward step, and the fraction of transitions that match it.
fn score_counter(samples: &[u64], length: u8) -> Option<(u64, f64)> {
    if samples.len() < 3 {
        return None;
    }
    let modulus = 1u64 << length;
    // Tally each forward delta (wrapping), ignoring "no change".
    let mut tally: Vec<(u64, u32)> = Vec::new();
    let mut transitions = 0u32;
    for pair in samples.windows(2) {
        let delta = pair[1].wrapping_sub(pair[0]) & (modulus - 1);
        transitions += 1;
        if delta == 0 {
            continue;
        }
        match tally.iter_mut().find(|(d, _)| *d == delta) {
            Some((_, n)) => *n += 1,
            None => tally.push((delta, 1)),
        }
    }
    let (step, hits) = tally.into_iter().max_by_key(|(_, n)| *n)?;
    // A counter mustn't look constant, and a tiny step dominating a mostly-flat
    // field is just noise.
    let distinct = {
        let mut v: Vec<u64> = samples.to_vec();
        v.sort_unstable();
        v.dedup();
        v.len()
    };
    if distinct < 3 {
        return None;
    }
    Some((step, f64::from(hits) / f64::from(transitions.max(1))))
}

/// Finds candidate rolling counters in time-ordered frames, best first.
///
/// Looks at every byte and nibble as a little-endian field. Fields whose steps
/// are consistent enough (and that actually change) are returned, ranked by
/// confidence, then by preferring a step of 1, then a wider field.
pub fn find_counters(frames: &[&[u8]]) -> Vec<CounterGuess> {
    let Some(len) = frames.iter().map(|f| f.len()).min() else { return Vec::new() };
    if frames.len() < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Nibbles (4-bit, the common case) and whole bytes.
    let fields = (0..len).flat_map(|b| [(b as u16 * 8, 4u8), (b as u16 * 8 + 4, 4u8), (b as u16 * 8, 8u8)]);
    for (start_bit, length) in fields {
        let samples: Vec<u64> = frames.iter().map(|f| read_field(f, start_bit, length)).collect();
        if let Some((step, confidence)) = score_counter(&samples, length) {
            // A clean counter matches almost every step.
            if confidence >= 0.6 {
                out.push(CounterGuess { start_bit, length, step, confidence });
            }
        }
    }
    out.sort_by(|a, b| {
        b.confidence.total_cmp(&a.confidence).then((a.step != 1).cmp(&(b.step != 1))).then(b.length.cmp(&a.length))
    });
    out
}

/// All algorithms the checksum solver tries, as `(name, algorithm)`.
fn algorithms() -> Vec<(&'static str, ChecksumAlgorithm)> {
    let mut v = vec![("XOR-8", ChecksumAlgorithm::Xor8), ("SUM-8", ChecksumAlgorithm::Sum8)];
    for &(name, poly, init, xor_out) in CRC8_VARIANTS {
        v.push((name, ChecksumAlgorithm::Crc8 { poly, init, xor_out }));
    }
    v
}

/// Finds candidate checksums: a byte that is a checksum of the other covered
/// bytes across every sample frame.
///
/// To avoid coincidences, the sample must contain several distinct frames, the
/// covered bytes must actually vary, and the checksum byte itself must vary.
/// CRC candidates are also tried with every possible implicit data ID (a byte
/// fed into the CRC but never sent), which is how the solver recovers a hidden
/// per-message constant.
///
/// XOR can't tell its checksum from its data: if one byte is the XOR of all the
/// others, every byte is. So the usual places come first: the last byte, then
/// the first, then the rest.
pub fn find_checksums(frames: &[&[u8]]) -> Vec<ChecksumGuess> {
    let Some(len) = frames.iter().map(|f| f.len()).min() else { return Vec::new() };
    // Too few or too similar, and almost anything "verifies".
    if frames.len() < 4 || len == 0 || distinct_frames(frames) < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for byte_index in 0..len {
        // Skip a checksum byte that never changes: a real checksum over varying
        // data changes too.
        if frames.iter().all(|f| f[byte_index] == frames[0][byte_index]) {
            continue;
        }
        // The data the checksum would cover has to actually move.
        if !covered_varies(frames, byte_index) {
            continue;
        }
        for (name, algorithm) in algorithms() {
            let crc = matches!(algorithm, ChecksumAlgorithm::Crc8 { .. });
            let data_ids =
                if crc { (0..=255).map(Some).chain(std::iter::once(None)).collect::<Vec<_>>() } else { vec![None] };
            for data_id in data_ids {
                let spec = ChecksumSpec { algorithm, byte_index, data_id };
                if frames.iter().all(|f| spec.verify(f)) {
                    out.push(ChecksumGuess { name, spec });
                    // One data ID is enough per algorithm and byte.
                    break;
                }
            }
        }
    }
    out.sort_by_key(|g| match g.spec.byte_index {
        i if i == len - 1 => 0,
        0 => 1,
        _ => 2,
    });
    out
}

fn distinct_frames(frames: &[&[u8]]) -> usize {
    let mut v: Vec<&[u8]> = frames.to_vec();
    v.sort_unstable();
    v.dedup();
    v.len()
}

/// Whether the bytes a checksum at `byte_index` would cover vary across frames.
fn covered_varies(frames: &[&[u8]], byte_index: usize) -> bool {
    (0..frames[0].len()).filter(|&i| i != byte_index).any(|i| frames.iter().any(|f| f[i] != frames[0][i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a frame with a 4-bit counter (low nibble of byte 6), a varying
    /// payload, and a checksum in byte 7.
    fn make(spec: ChecksumSpec, payload: u8, counter: u8) -> [u8; 8] {
        let mut f = [0u8; 8];
        f[0] = payload;
        f[1] = payload.wrapping_mul(3);
        f[6] = counter & 0x0F;
        spec.apply(&mut f);
        f
    }

    fn refs(frames: &[[u8; 8]]) -> Vec<&[u8]> {
        frames.iter().map(|f| f.as_slice()).collect()
    }

    #[test]
    fn finds_a_nibble_counter() {
        let spec = ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 7, data_id: None };
        // 20 frames: the 4-bit counter wraps (…15, 0, 1…), which a wider field
        // can't fit, so the solver settles on the real 4-bit width.
        let frames: Vec<[u8; 8]> = (0..20u8).map(|i| make(spec, i.wrapping_mul(7), i)).collect();
        let counters = find_counters(&refs(&frames));
        let best = counters.first().expect("a counter");
        assert_eq!((best.start_bit, best.length, best.step), (48, 4, 1));
        assert!(best.confidence > 0.9);
    }

    /// On a driving car most bytes change, and with XOR they all fit.
    #[test]
    fn xor_candidates_start_with_the_usual_places() {
        let spec = ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 7, data_id: None };
        let frames: Vec<[u8; 8]> = (0..40u8)
            .map(|i| {
                let mut f = [i, i.wrapping_mul(3), i / 2, i ^ 0x55, i / 5, i.wrapping_mul(7), i % 16, 0];
                spec.apply(&mut f);
                f
            })
            .collect();
        let bytes: Vec<usize> = find_checksums(&refs(&frames)).iter().map(|g| g.spec.byte_index).collect();
        assert_eq!(bytes, [7, 0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn cracks_xor_checksum() {
        let spec = ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 7, data_id: None };
        let frames: Vec<[u8; 8]> = (0..16).map(|i| make(spec, i * 5 + 1, i)).collect();
        let guesses = find_checksums(&refs(&frames));
        assert!(guesses.iter().any(|g| g.spec == spec), "XOR-8 at byte 7: {guesses:?}");
    }

    #[test]
    fn cracks_crc_with_hidden_data_id() {
        let spec = ChecksumSpec { algorithm: ChecksumAlgorithm::CRC8_SAE_J1850, byte_index: 7, data_id: Some(0xA4) };
        let frames: Vec<[u8; 8]> = (0..16u8).map(|i| make(spec, i.wrapping_mul(11).wrapping_add(3), i)).collect();
        let guesses = find_checksums(&refs(&frames));
        let found = guesses.iter().find(|g| g.spec.algorithm == spec.algorithm && g.spec.byte_index == 7);
        assert_eq!(found.map(|g| g.spec.data_id), Some(Some(0xA4)), "CRC + data ID: {guesses:?}");
        assert!(guesses.iter().any(|g| g.name == "CRC-8/SAE-J1850"));
    }

    #[test]
    fn rejects_constant_sample() {
        // All frames identical: nothing to learn, no false positives.
        let frames = [[1u8, 2, 3, 4, 5, 6, 7, 0x5F]; 6];
        assert!(find_checksums(&refs(&frames)).is_empty());
        assert!(find_counters(&refs(&frames)).is_empty());
    }
}
