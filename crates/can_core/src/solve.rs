//! Reverse-engineering helpers: work out a message's rolling counter and
//! checksum from a sample of observed frames.
//!
//! Real researchers do this by hand or with scripts; the game's checksum/counter
//! helper (the tier-4 tool) wraps it. Given several frames of one ID, it looks
//! for a field that counts up by a fixed step ([`find_counters`]) and for a
//! byte that is a checksum of the others ([`find_checksums`], trying XOR, sum
//! and a catalogue of CRC-8 and CRC-16 variants, including an implicit "data ID").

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

/// The same for CRC-16, one per polynomial. Between messages of one length, a
/// different start or end value can't be told from a different data ID.
pub const CRC16_VARIANTS: &[(&str, u16, u16, u16)] = &[
    ("CRC-16/CCITT-FALSE", 0x1021, 0xFFFF, 0x0000),
    ("CRC-16/UMTS", 0x8005, 0x0000, 0x0000),
    ("CRC-16/T10-DIF", 0x8BB7, 0x0000, 0x0000),
    ("CRC-16/CDMA2000", 0xC867, 0xFFFF, 0x0000),
    ("CRC-16/PROFIBUS", 0x1DCF, 0xFFFF, 0xFFFF),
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
    for &(name, poly, init, xor_out) in CRC16_VARIANTS {
        v.push((name, ChecksumAlgorithm::Crc16 { poly, init, xor_out }));
    }
    v
}

/// Takes back `bits` shifts of an MSB-first CRC register `width` bits wide.
/// Works because every polynomial in the catalogue is odd, so the lowest bit
/// tells whether the polynomial was added.
fn unshift(mut crc: u16, poly: u16, width: u32, bits: u32) -> u16 {
    for _ in 0..bits {
        crc = if crc & 1 != 0 { (crc ^ poly) >> 1 | 1 << (width - 1) } else { crc >> 1 };
    }
    crc
}

/// The only data ID that could explain this frame's checksum, for a CRC.
/// Running the CRC backwards finds it without trying them all.
fn implied_data_id(algorithm: ChecksumAlgorithm, byte_index: usize, frame: &[u8]) -> Option<u16> {
    let spec = ChecksumSpec { algorithm, byte_index, data_id: None };
    let sent = spec.read(frame)?;
    match algorithm {
        ChecksumAlgorithm::Crc8 { poly, init, xor_out } => {
            // The ID went in first, so unwind all of the data.
            let undo = |crc| unshift(crc, u16::from(poly), 8, 8);
            let before = spec.covered(frame).rev().fold(sent ^ u16::from(xor_out), |crc, b| undo(crc) ^ u16::from(b));
            Some(undo(before) ^ u16::from(init))
        }
        ChecksumAlgorithm::Crc16 { poly, xor_out, .. } => {
            // The ID went in last: compare with the CRC of the data alone.
            let data_only = spec.compute(frame) ^ xor_out;
            Some((unshift(sent ^ xor_out, poly, 16, 16) ^ data_only).swap_bytes())
        }
        _ => None,
    }
}

/// Finds candidate checksums: a byte that is a checksum of the other covered
/// bytes across every sample frame.
///
/// To avoid coincidences, the sample must contain several distinct frames, the
/// covered bytes must actually vary, and the checksum byte itself must vary.
/// CRC candidates may have an implicit data ID (fed into the CRC but never
/// sent): the first frame says which one it would have to be, and the others
/// confirm it. That's how the solver recovers a hidden per-message constant.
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
        for (name, algorithm) in algorithms() {
            let spec = ChecksumSpec { algorithm, byte_index, data_id: None };
            // Skip a checksum byte that never changes (a real checksum over
            // varying data changes too), and one over data that never moves.
            let own = spec.bytes();
            if own.end > len || own.clone().any(|i| !byte_varies(frames, i)) {
                continue;
            }
            if !(0..len).any(|i| !own.contains(&i) && byte_varies(frames, i)) {
                continue;
            }
            // One data ID is enough per algorithm and byte.
            let data_ids = implied_data_id(algorithm, byte_index, frames[0]).map(Some).into_iter().chain([None]);
            let fits = |spec: &ChecksumSpec| frames.iter().all(|f| spec.verify(f));
            if let Some(spec) = data_ids.map(|data_id| ChecksumSpec { data_id, ..spec }).find(fits) {
                out.push(ChecksumGuess { name, spec });
            }
        }
    }
    out.sort_by_key(|g| match g.spec.bytes() {
        own if own.end == len => 0,
        own if own.start == 0 => 1,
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

fn byte_varies(frames: &[&[u8]], i: usize) -> bool {
    frames.iter().any(|f| f[i] != frames[0][i])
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

    /// Every algorithm in the catalogue, at both ends and in the middle of a
    /// short and a long frame.
    #[test]
    fn data_ids_come_out_of_every_crc() {
        for (name, algorithm) in algorithms().into_iter().skip(2) {
            let data_id = if algorithm.width() == 2 { 0xBEA7 } else { 0xA7 };
            for len in [8, 64] {
                for byte_index in [0, 3, len - algorithm.width()] {
                    let spec = ChecksumSpec { algorithm, byte_index, data_id: Some(data_id) };
                    let frames: Vec<Vec<u8>> = (0..12u8)
                        .map(|i| {
                            let mut f: Vec<u8> =
                                (0..len as u8).map(|b| b.wrapping_mul(29) ^ i.wrapping_mul(b | 1)).collect();
                            assert!(spec.apply(&mut f));
                            f
                        })
                        .collect();
                    let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
                    let found = find_checksums(&refs);
                    assert!(
                        found.contains(&ChecksumGuess { name, spec }),
                        "{name} at {byte_index} of {len}: {found:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn crc16_check_values() {
        for ((name, poly, init, xor_out), check) in
            CRC16_VARIANTS.iter().zip([0x29B1u16, 0xFEE8, 0xD0DB, 0x4C06, 0xA819])
        {
            let algorithm = ChecksumAlgorithm::Crc16 { poly: *poly, init: *init, xor_out: *xor_out };
            assert_eq!(algorithm.compute(*b"123456789"), check, "{name}");
        }
    }

    #[test]
    fn rejects_constant_sample() {
        // All frames identical: nothing to learn, no false positives.
        let frames = [[1u8, 2, 3, 4, 5, 6, 7, 0x5F]; 6];
        assert!(find_checksums(&refs(&frames)).is_empty());
        assert!(find_counters(&refs(&frames)).is_empty());
    }
}
