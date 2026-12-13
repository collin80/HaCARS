//! Message authentication: a MAC and a freshness value, after the idea of
//! AUTOSAR SecOC.
//!
//! A checksum can be recomputed by anyone who knows the algorithm. A MAC
//! (message authentication code) also takes a secret key, so a valid one shows
//! that the sender had it. Here it's AES-128-CMAC (RFC 4493) over
//!
//! 1. the CAN ID, as 4 bytes, big-endian;
//! 2. the data from [`AuthSpec::first`] up to the MAC;
//! 3. the 32-bit **freshness value**, big-endian.
//!
//! Only the first few bytes of the MAC are sent, at the end of the frame. Only
//! the lowest bits of the freshness value are sent too, as the message's
//! rolling counter. Both sides keep count of the rest, so a recorded frame is
//! no good a moment later, even when its counter comes round again.
//!
//! Plain table-free AES, for a game: correct, but not hardened against
//! side channels. Don't use it to protect anything real.

use crate::frame::CanId;
use crate::signal::SignalDef;
use serde::{Deserialize, Serialize};

const SBOX: [u8; 256] = make_sbox();

/// Walks the field with a generator and its inverse side by side.
const fn make_sbox() -> [u8; 256] {
    let mut sbox = [0x63; 256];
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p ^= double(p); // times 3
        q ^= q << 1; // divided by 3
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        sbox[p as usize] = 0x63 ^ q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        if p == 1 {
            return sbox;
        }
    }
}

/// Times two in AES's field.
const fn double(b: u8) -> u8 {
    (b << 1) ^ (if b & 0x80 != 0 { 0x1B } else { 0 })
}

fn xor_into(a: &mut [u8; 16], b: &[u8]) {
    for (a, b) in a.iter_mut().zip(b) {
        *a ^= b;
    }
}

/// A 16-byte key, ready for use.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "[u8; 16]", into = "[u8; 16]")]
pub struct MacKey {
    round_keys: [[u8; 16]; 11],
    /// CMAC's subkeys, for a last block that is full or not.
    subkeys: [[u8; 16]; 2],
}

impl From<[u8; 16]> for MacKey {
    fn from(key: [u8; 16]) -> Self {
        Self::new(key)
    }
}

impl From<MacKey> for [u8; 16] {
    fn from(key: MacKey) -> Self {
        key.bytes()
    }
}

impl std::fmt::Debug for MacKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MacKey(..)")
    }
}

impl MacKey {
    pub fn new(key: [u8; 16]) -> Self {
        let mut round_keys = [key; 11];
        let mut rcon = 1;
        for r in 1..11 {
            let last = round_keys[r - 1];
            let mut word = [last[13], last[14], last[15], last[12]].map(|b| SBOX[b as usize]);
            word[0] ^= rcon;
            rcon = double(rcon);
            for i in 0..16 {
                word[i % 4] ^= last[i];
                round_keys[r][i] = word[i % 4];
            }
        }
        let mut this = Self { round_keys, subkeys: [[0; 16]; 2] };
        let mut k = this.encrypt([0; 16]);
        for subkey in &mut this.subkeys {
            let n = u128::from_be_bytes(k);
            k = ((n << 1) ^ if n >> 127 == 1 { 0x87 } else { 0 }).to_be_bytes();
            *subkey = k;
        }
        this
    }

    pub fn bytes(&self) -> [u8; 16] {
        self.round_keys[0]
    }

    fn encrypt(&self, mut s: [u8; 16]) -> [u8; 16] {
        xor_into(&mut s, &self.round_keys[0]);
        for (r, round_key) in self.round_keys.iter().enumerate().skip(1) {
            // SubBytes and ShiftRows together.
            let mut t = [0; 16];
            for i in 0..16 {
                t[i] = SBOX[s[(i * 5) % 16] as usize];
            }
            if r < 10 {
                for c in t.chunks_exact_mut(4) {
                    let (all, first) = (c[0] ^ c[1] ^ c[2] ^ c[3], c[0]);
                    for i in 0..4 {
                        let next = if i == 3 { first } else { c[i + 1] };
                        c[i] ^= all ^ double(c[i] ^ next);
                    }
                }
            }
            s = t;
            xor_into(&mut s, round_key);
        }
        s
    }

    /// AES-128-CMAC of `message`.
    pub fn cmac(&self, message: &[u8]) -> [u8; 16] {
        let last_start = message.len().saturating_sub(1) / 16 * 16;
        let (blocks, last) = message.split_at(last_start);
        let mut s = [0; 16];
        for block in blocks.chunks_exact(16) {
            xor_into(&mut s, block);
            s = self.encrypt(s);
        }
        xor_into(&mut s, last);
        if last.len() == 16 {
            xor_into(&mut s, &self.subkeys[0]);
        } else {
            s[last.len()] ^= 0x80;
            xor_into(&mut s, &self.subkeys[1]);
        }
        self.encrypt(s)
    }
}

/// Where a message carries its MAC, and what the MAC covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AuthSpec {
    /// The first byte covered. Whatever is before it (a CRC) is written after the MAC.
    pub first: usize,
    /// How many bytes of the MAC are sent, at the very end of the frame.
    pub mac_len: usize,
}

impl AuthSpec {
    /// Where the MAC starts in a frame of `len` bytes, if it fits.
    pub fn mac_start(&self, len: usize) -> Option<usize> {
        len.checked_sub(self.mac_len).filter(|&at| at >= self.first && (1..=16).contains(&self.mac_len))
    }

    fn compute(&self, key: &MacKey, id: CanId, data: &[u8], freshness: u32) -> Option<[u8; 16]> {
        let covered = &data[self.first..self.mac_start(data.len())?];
        let mut message = [0; 4 + 64 + 4];
        let end = 4 + covered.len();
        message[..4].copy_from_slice(&id.raw().to_be_bytes());
        message.get_mut(4..end)?.copy_from_slice(covered);
        message.get_mut(end..end + 4)?.copy_from_slice(&freshness.to_be_bytes());
        Some(key.cmac(&message[..end + 4]))
    }

    /// Writes the MAC. The counter must be in the frame already. False if it doesn't fit.
    pub fn apply(&self, key: &MacKey, id: CanId, data: &mut [u8], freshness: u32) -> bool {
        let Some(mac) = self.compute(key, id, data, freshness) else { return false };
        let at = data.len() - self.mac_len;
        data[at..].copy_from_slice(&mac[..self.mac_len]);
        true
    }

    pub fn verify(&self, key: &MacKey, id: CanId, data: &[u8], freshness: u32) -> bool {
        self.compute(key, id, data, freshness).is_some_and(|mac| data.ends_with(&mac[..self.mac_len]))
    }

    /// The full freshness value of a captured frame, of which only `counter` was
    /// sent: tries every value it could be. `None` if none fits, which nearly
    /// always means the key is wrong.
    pub fn find_freshness(&self, key: &MacKey, id: CanId, data: &[u8], counter: &SignalDef) -> Option<u32> {
        let sent = counter.extract_raw(data)? as u32;
        let step = 1u32.checked_shl(u32::from(counter.length))?;
        (0..FRESHNESS_TRIES)
            .map_while(|n| step.checked_mul(n))
            .map(|high| high | sent)
            .find(|&f| self.verify(key, id, data, f))
    }
}

/// How many times the counter may have wrapped before [`AuthSpec::find_freshness`]
/// gives up. With 8 bits sent every 10 ms, that's 46 hours of driving.
const FRESHNESS_TRIES: u32 = 1 << 16;

/// The next freshness value whose lowest `bits` bits are `sent`, starting at
/// `expected`. This is how a receiver fills in what the frame leaves out.
pub fn complete_freshness(expected: u32, sent: u64, bits: u8) -> u32 {
    let mask = 1u32.checked_shl(u32::from(bits)).map_or(u32::MAX, |m| m - 1);
    expected.wrapping_add((sent as u32).wrapping_sub(expected) & mask)
}

/// How many bytes at the end of the frames change nearly every time, as a MAC does.
pub fn noisy_tail(frames: &[&[u8]]) -> usize {
    let Some(len) = frames.first().map(|f| f.len()) else { return 0 };
    if frames.len() < 8 || frames.iter().any(|f| f.len() != len) {
        return 0;
    }
    let noisy = |byte: &usize| {
        let same = frames.windows(2).filter(|w| w[0][*byte] == w[1][*byte]).count();
        let rising = frames.windows(2).filter(|w| w[1][*byte].wrapping_sub(w[0][*byte]) == 1).count();
        // One in 256 of each is expected. A counter only rises.
        same * 10 <= frames.len() && rising * 2 < frames.len()
    };
    (0..len).rev().take_while(noisy).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex16(text: &str) -> [u8; 16] {
        u128::from_str_radix(text, 16).unwrap().to_be_bytes()
    }

    const KEY: &str = "2b7e151628aed2a6abf7158809cf4f3c";

    #[test]
    fn aes_matches_fips_197() {
        let key = MacKey::new(hex16("000102030405060708090a0b0c0d0e0f"));
        assert_eq!(key.encrypt(hex16("00112233445566778899aabbccddeeff")), hex16("69c4e0d86a7b0430d8cdb78070b4c55a"));
    }

    #[test]
    fn cmac_matches_rfc_4493() {
        let key = MacKey::new(hex16(KEY));
        let message: Vec<u8> = ["6bc1bee22e409f96e93d7e117393172a", "ae2d8a571e03ac9c9eb76fac45af8e51"]
            .iter()
            .flat_map(|b| hex16(b))
            .chain(hex16("30c81c46a35ce411e5fbc1191a0a52ef"))
            .chain(hex16("f69f2445df4f9b17ad2b417be66c3710"))
            .collect();
        for (len, mac) in [
            (0, "bb1d6929e95937287fa37d129b756746"),
            (16, "070a16b46b4d4144f79bdd9dd04a287c"),
            (40, "dfa66747de9ae63030ca32611497c827"),
            (64, "51f0bebf7e3b9d92fc49741779363cfe"),
        ] {
            assert_eq!(key.cmac(&message[..len]), hex16(mac), "{len} bytes");
        }
    }

    #[test]
    fn a_mac_covers_the_id_the_data_and_the_freshness() {
        let key = MacKey::new(hex16(KEY));
        let spec = AuthSpec { first: 2, mac_len: 4 };
        let id = CanId::Standard(0x0B2);
        let mut data = [0; 16];
        data[2] = 0x34;
        assert!(spec.apply(&key, id, &mut data, 0x1234));
        assert!(spec.verify(&key, id, &data, 0x1234));
        assert!(!spec.verify(&key, id, &data, 0x1334), "a replay");
        assert!(!spec.verify(&key, CanId::Standard(0x0B3), &data, 0x1234));
        assert!(!spec.verify(&MacKey::new([0; 16]), id, &data, 0x1234));
        data[0] ^= 1;
        assert!(spec.verify(&key, id, &data, 0x1234), "the CRC comes later");
        data[7] ^= 1;
        assert!(!spec.verify(&key, id, &data, 0x1234));
        assert!(!spec.apply(&key, id, &mut [0; 5], 0) && !spec.verify(&key, id, &[], 0));
    }

    #[test]
    fn freshness_can_be_completed_and_found() {
        assert_eq!(complete_freshness(0x1FE, 0xFE, 8), 0x1FE);
        assert_eq!(complete_freshness(0x1FE, 0x01, 8), 0x201);
        assert_eq!(complete_freshness(u32::MAX, 0, 8), 0);

        let (key, id) = (MacKey::new(hex16(KEY)), CanId::Standard(0x0B2));
        let spec = AuthSpec { first: 2, mac_len: 4 };
        let counter = SignalDef::little_endian("c", 16, 8);
        let mut data = [7; 16];
        data[2] = 0x56;
        spec.apply(&key, id, &mut data, 0x0012_3456);
        assert_eq!(spec.find_freshness(&key, id, &data, &counter), Some(0x0012_3456));
        assert_eq!(spec.find_freshness(&MacKey::new([1; 16]), id, &data, &counter), None);
    }

    #[test]
    fn the_tail_of_an_authenticated_message_looks_random() {
        let key = MacKey::new(hex16(KEY));
        let spec = AuthSpec { first: 0, mac_len: 4 };
        let frames: Vec<[u8; 16]> = (0..64u8)
            .map(|n| {
                let mut f = [0; 16];
                f[2] = n;
                spec.apply(&key, CanId::Standard(1), &mut f, u32::from(n));
                f
            })
            .collect();
        let refs: Vec<&[u8]> = frames.iter().map(|f| &f[..]).collect();
        assert_eq!(noisy_tail(&refs), 4);
        let counting: Vec<&[u8]> = refs.iter().map(|f| &f[..3]).collect();
        assert_eq!(noisy_tail(&counting), 0);
    }
}
