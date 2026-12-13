//! CAN identifiers and frames (classic CAN and CAN FD).

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum payload of a classic CAN frame.
pub const CLASSIC_MAX_LEN: usize = 8;
/// Maximum payload of a CAN FD frame.
pub const FD_MAX_LEN: usize = 64;

/// Payload lengths for CAN FD DLC codes 0..=15.
const FD_LENGTHS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// Payload length for a CAN FD DLC code.
pub fn fd_dlc_to_len(dlc: u8) -> Option<usize> {
    FD_LENGTHS.get(dlc as usize).map(|&l| l as usize)
}

/// DLC code for a payload length, if that length is valid for CAN FD
/// (also valid for classic CAN when `len <= 8`).
pub fn len_to_dlc(len: usize) -> Option<u8> {
    FD_LENGTHS.iter().position(|&l| l as usize == len).map(|p| p as u8)
}

/// Whether `len` is one of the payload lengths CAN FD can carry.
pub fn is_valid_fd_len(len: usize) -> bool {
    len_to_dlc(len).is_some()
}

/// The smallest valid CAN FD length that holds `len` bytes.
pub fn fd_len_round_up(len: usize) -> Option<usize> {
    FD_LENGTHS.iter().map(|&l| l as usize).find(|&l| l >= len)
}

/// Errors when building frames or IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The ID doesn't fit in 11 bits (standard) or 29 bits (extended).
    InvalidId(u32),
    /// More data than the frame type can carry.
    DataTooLong { len: usize, max: usize },
    /// CAN FD payloads must be 0–8, 12, 16, 20, 24, 32, 48 or 64 bytes.
    InvalidFdLength(usize),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidId(id) => write!(f, "invalid CAN ID 0x{id:X}"),
            Self::DataTooLong { len, max } => {
                write!(f, "payload of {len} bytes exceeds maximum of {max}")
            }
            Self::InvalidFdLength(len) => write!(f, "{len} is not a valid CAN FD payload length"),
        }
    }
}

impl std::error::Error for FrameError {}

/// An 11-bit standard or 29-bit extended CAN identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "SentId")]
pub enum CanId {
    Standard(u16),
    Extended(u32),
}

/// An ID as it arrives in a message, which may be out of range.
#[derive(Deserialize)]
enum SentId {
    Standard(u16),
    Extended(u32),
}

impl TryFrom<SentId> for CanId {
    type Error = FrameError;

    fn try_from(id: SentId) -> Result<Self, FrameError> {
        match id {
            SentId::Standard(id) => Self::standard(id),
            SentId::Extended(id) => Self::extended(id),
        }
    }
}

impl CanId {
    pub const STANDARD_MAX: u16 = 0x7FF;
    pub const EXTENDED_MAX: u32 = 0x1FFF_FFFF;

    pub fn standard(id: u16) -> Result<Self, FrameError> {
        if id <= Self::STANDARD_MAX { Ok(Self::Standard(id)) } else { Err(FrameError::InvalidId(id as u32)) }
    }

    pub fn extended(id: u32) -> Result<Self, FrameError> {
        if id <= Self::EXTENDED_MAX { Ok(Self::Extended(id)) } else { Err(FrameError::InvalidId(id)) }
    }

    /// The numeric ID without the standard/extended distinction.
    pub const fn raw(self) -> u32 {
        match self {
            Self::Standard(id) => id as u32,
            Self::Extended(id) => id,
        }
    }

    pub const fn is_extended(self) -> bool {
        matches!(self, Self::Extended(_))
    }

    /// A key that orders IDs the way bus arbitration does: lower wins.
    ///
    /// The first 11 bits are compared first. If they're equal, a standard
    /// frame beats an extended one, because its IDE bit is dominant.
    pub const fn arbitration_key(self) -> u32 {
        match self {
            Self::Standard(id) => (id as u32) << 19,
            Self::Extended(id) => ((id >> 18) << 19) | (1 << 18) | (id & 0x3_FFFF),
        }
    }
}

impl fmt::Display for CanId {
    /// Formats like can-utils: 3 hex digits for standard IDs, 8 for extended.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard(id) => write!(f, "{id:03X}"),
            Self::Extended(id) => write!(f, "{id:08X}"),
        }
    }
}

/// Classic CAN, or CAN FD with its flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FrameKind {
    Classic,
    /// `brs`: bit-rate switch (data phase at the faster data bitrate).
    /// `esi`: error state indicator (the sender is error-passive).
    Fd {
        brs: bool,
        esi: bool,
    },
}

/// A CAN or CAN FD data frame.
///
/// Bytes past `len` are always zero, so frames can be compared directly.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CanFrame {
    id: CanId,
    kind: FrameKind,
    len: u8,
    data: [u8; FD_MAX_LEN],
}

impl CanFrame {
    /// A classic CAN frame with up to 8 bytes.
    pub fn classic(id: CanId, data: &[u8]) -> Result<Self, FrameError> {
        if data.len() > CLASSIC_MAX_LEN {
            return Err(FrameError::DataTooLong { len: data.len(), max: CLASSIC_MAX_LEN });
        }
        Ok(Self::from_parts(id, FrameKind::Classic, data))
    }

    /// A CAN FD frame. `data.len()` must be a valid CAN FD length.
    pub fn fd(id: CanId, data: &[u8], brs: bool) -> Result<Self, FrameError> {
        if data.len() > FD_MAX_LEN {
            return Err(FrameError::DataTooLong { len: data.len(), max: FD_MAX_LEN });
        }
        if !is_valid_fd_len(data.len()) {
            return Err(FrameError::InvalidFdLength(data.len()));
        }
        Ok(Self::from_parts(id, FrameKind::Fd { brs, esi: false }, data))
    }

    /// A CAN FD frame, zero-padded up to the next valid length (as the
    /// Linux kernel does).
    pub fn fd_padded(id: CanId, data: &[u8], brs: bool) -> Result<Self, FrameError> {
        let len = fd_len_round_up(data.len()).ok_or(FrameError::DataTooLong { len: data.len(), max: FD_MAX_LEN })?;
        let mut buf = [0u8; FD_MAX_LEN];
        buf[..data.len()].copy_from_slice(data);
        Self::fd(id, &buf[..len], brs)
    }

    /// An all-zero frame of the given kind and length.
    pub fn zeroed(id: CanId, kind: FrameKind, len: usize) -> Result<Self, FrameError> {
        let zeros = [0u8; FD_MAX_LEN];
        let data = zeros.get(..len).ok_or(FrameError::DataTooLong { len, max: FD_MAX_LEN })?;
        match kind {
            FrameKind::Classic => Self::classic(id, data),
            FrameKind::Fd { brs, esi } => Self::fd(id, data, brs).map(|f| f.with_esi(esi)),
        }
    }

    fn from_parts(id: CanId, kind: FrameKind, data: &[u8]) -> Self {
        let mut buf = [0u8; FD_MAX_LEN];
        buf[..data.len()].copy_from_slice(data);
        Self { id, kind, len: data.len() as u8, data: buf }
    }

    /// Sets the ESI flag. Does nothing for classic frames.
    pub fn with_esi(mut self, esi_flag: bool) -> Self {
        if let FrameKind::Fd { esi, .. } = &mut self.kind {
            *esi = esi_flag;
        }
        self
    }

    pub const fn id(&self) -> CanId {
        self.id
    }

    pub const fn kind(&self) -> FrameKind {
        self.kind
    }

    pub const fn is_fd(&self) -> bool {
        matches!(self.kind, FrameKind::Fd { .. })
    }

    /// Payload length in bytes.
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The DLC code sent on the wire. For lengths up to 8 it equals the length.
    pub fn dlc(&self) -> u8 {
        len_to_dlc(self.len()).expect("frame length is always valid")
    }

    pub fn data(&self) -> &[u8] {
        &self.data[..self.len()]
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        let len = self.len();
        &mut self.data[..len]
    }
}

/// Only the bytes in use are stored.
impl Serialize for CanFrame {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        (self.id, self.kind, self.data()).serialize(s)
    }
}

impl<'de> Deserialize<'de> for CanFrame {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (id, kind, data) = <(CanId, FrameKind, Vec<u8>)>::deserialize(d)?;
        let mut frame = Self::zeroed(id, kind, data.len()).map_err(serde::de::Error::custom)?;
        frame.data_mut().copy_from_slice(&data);
        Ok(frame)
    }
}

/// Space-separated hex bytes, e.g. `DE AD BE EF`.
pub(crate) struct HexBytes<'a>(pub &'a [u8]);

impl fmt::Display for HexBytes<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for CanFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanFrame")
            .field("id", &format_args!("{}", self.id))
            .field("kind", &self.kind)
            .field("data", &format_args!("[{}]", HexBytes(self.data())))
            .finish()
    }
}

impl fmt::Display for CanFrame {
    /// The compact `cansend` / `candump -l` notation: `123#DEADBEEF` for
    /// classic frames, `123##1DEADBEEF` for CAN FD (the digit after `##` holds
    /// the flags: BRS = 1, ESI = 2).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#", self.id)?;
        if let FrameKind::Fd { brs, esi } = self.kind {
            let flags = u8::from(brs) | (u8::from(esi) << 1);
            write!(f, "#{flags:X}")?;
        }
        for b in self.data() {
            write!(f, "{b:02X}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(id: u16) -> CanId {
        CanId::standard(id).unwrap()
    }

    #[test]
    fn id_validation() {
        assert!(CanId::standard(0x7FF).is_ok());
        assert_eq!(CanId::standard(0x800), Err(FrameError::InvalidId(0x800)));
        assert!(CanId::extended(0x1FFF_FFFF).is_ok());
        assert!(CanId::extended(0x2000_0000).is_err());
    }

    #[test]
    fn id_display() {
        assert_eq!(sid(0x1A).to_string(), "01A");
        assert_eq!(CanId::Extended(0x18DAF110).to_string(), "18DAF110");
    }

    #[test]
    fn arbitration_order() {
        // A lower ID wins.
        assert!(sid(0x100).arbitration_key() < sid(0x101).arbitration_key());
        // A standard ID beats an extended ID with the same first 11 bits.
        let ext = CanId::Extended(0x100 << 18);
        assert!(sid(0x100).arbitration_key() < ext.arbitration_key());
        // But an extended ID with lower first 11 bits beats a standard ID.
        let ext_low = CanId::Extended((0x0FF << 18) | 0x3_FFFF);
        assert!(ext_low.arbitration_key() < sid(0x100).arbitration_key());
    }

    #[test]
    fn dlc_mapping() {
        for len in 0..=8 {
            assert_eq!(len_to_dlc(len), Some(len as u8));
        }
        assert_eq!(len_to_dlc(12), Some(9));
        assert_eq!(len_to_dlc(64), Some(15));
        assert_eq!(len_to_dlc(9), None);
        assert_eq!(fd_dlc_to_len(13), Some(32));
        assert_eq!(fd_dlc_to_len(16), None);
        assert_eq!(fd_len_round_up(9), Some(12));
        assert_eq!(fd_len_round_up(33), Some(48));
        assert_eq!(fd_len_round_up(65), None);
    }

    #[test]
    fn classic_frames() {
        let f = CanFrame::classic(sid(0x123), &[0xDE, 0xAD]).unwrap();
        assert_eq!(f.data(), &[0xDE, 0xAD]);
        assert_eq!(f.dlc(), 2);
        assert!(!f.is_fd());
        assert_eq!(f.to_string(), "123#DEAD");
        assert!(CanFrame::classic(sid(1), &[0; 9]).is_err());
    }

    #[test]
    fn fd_frames() {
        assert_eq!(CanFrame::fd(sid(1), &[0; 9], true), Err(FrameError::InvalidFdLength(9)));
        let f = CanFrame::fd_padded(sid(0x42), &[1, 2, 3, 4, 5, 6, 7, 8, 9], true).unwrap();
        assert_eq!(f.len(), 12);
        assert_eq!(f.dlc(), 9);
        assert_eq!(&f.data()[9..], &[0, 0, 0]);
        assert_eq!(f.to_string(), "042##1010203040506070809000000");
        assert_eq!(f.with_esi(true).to_string(), "042##3010203040506070809000000");
    }

    #[test]
    fn data_mut_preserves_invariant() {
        let mut a = CanFrame::classic(sid(1), &[0; 2]).unwrap();
        a.data_mut()[1] = 0xFF;
        let b = CanFrame::classic(sid(1), &[0, 0xFF]).unwrap();
        assert_eq!(a, b);
    }
}
