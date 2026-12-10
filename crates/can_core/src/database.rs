//! Message and signal databases: what a DBC file describes.

use std::fmt;

use crate::frame::{CanFrame, CanId, FrameError, FrameKind, is_valid_fd_len};
use crate::signal::SignalDef;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbError {
    InvalidLength { message: String, len: usize },
    SignalOutOfFrame { message: String, signal: String },
    OverlappingSignals { message: String, a: String, b: String },
    DuplicateId(CanId),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { message, len } => {
                write!(f, "message {message} has invalid length {len}")
            }
            Self::SignalOutOfFrame { message, signal } => {
                write!(f, "signal {signal} does not fit in message {message}")
            }
            Self::OverlappingSignals { message, a, b } => {
                write!(f, "signals {a} and {b} overlap in message {message}")
            }
            Self::DuplicateId(id) => write!(f, "duplicate message ID {id}"),
        }
    }
}

impl std::error::Error for DbError {}

/// One message (one CAN ID) and the signals packed into it.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageDef {
    pub id: CanId,
    pub name: String,
    /// Payload length in bytes.
    pub len: usize,
    /// Sent as CAN FD (BRS on).
    pub fd: bool,
    /// Name of the transmitting node. Empty if unknown.
    pub sender: String,
    pub signals: Vec<SignalDef>,
}

impl MessageDef {
    /// A message with no signals. Messages longer than 8 bytes are CAN FD.
    pub fn new(id: CanId, name: impl Into<String>, len: usize, sender: impl Into<String>) -> Self {
        Self { id, name: name.into(), len, fd: len > 8, sender: sender.into(), signals: Vec::new() }
    }

    pub fn with_signal(mut self, signal: SignalDef) -> Self {
        self.signals.push(signal);
        self
    }

    pub fn signal(&self, name: &str) -> Option<&SignalDef> {
        self.signals.iter().find(|s| s.name == name)
    }

    pub fn frame_kind(&self) -> FrameKind {
        if self.fd { FrameKind::Fd { brs: true, esi: false } } else { FrameKind::Classic }
    }

    /// An all-zero frame of the right ID, kind and length.
    pub fn empty_frame(&self) -> Result<CanFrame, FrameError> {
        CanFrame::zeroed(self.id, self.frame_kind(), self.len)
    }

    /// Checks the length, that each signal fits, and that no two signals share a bit.
    pub fn validate(&self) -> Result<(), DbError> {
        let len_ok = if self.fd { is_valid_fd_len(self.len) } else { self.len <= 8 };
        if !len_ok {
            return Err(DbError::InvalidLength { message: self.name.clone(), len: self.len });
        }
        let mut owner: Vec<Option<usize>> = vec![None; self.len * 8];
        for (i, sig) in self.signals.iter().enumerate() {
            if !sig.fits(self.len) {
                return Err(DbError::SignalOutOfFrame { message: self.name.clone(), signal: sig.name.clone() });
            }
            for pos in sig.bit_positions() {
                let slot = &mut owner[pos as usize];
                if let Some(other) = *slot {
                    return Err(DbError::OverlappingSignals {
                        message: self.name.clone(),
                        a: self.signals[other].name.clone(),
                        b: sig.name.clone(),
                    });
                }
                *slot = Some(i);
            }
        }
        Ok(())
    }

    /// Decodes every signal that fits in the frame's payload.
    pub fn decode<'a>(&'a self, frame: &'a CanFrame) -> impl Iterator<Item = DecodedSignal<'a>> + 'a {
        self.signals.iter().filter_map(move |signal| {
            let raw = signal.extract_raw(frame.data())?;
            Some(DecodedSignal { signal, raw, value: signal.raw_to_physical(raw) })
        })
    }
}

/// A signal value taken from a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecodedSignal<'a> {
    pub signal: &'a SignalDef,
    pub raw: u64,
    pub value: f64,
}

/// A set of messages: everything one DBC file describes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SignalDb {
    /// Node (ECU) names.
    pub nodes: Vec<String>,
    pub messages: Vec<MessageDef>,
}

impl SignalDb {
    pub fn message(&self, id: CanId) -> Option<&MessageDef> {
        self.messages.iter().find(|m| m.id == id)
    }

    pub fn message_by_name(&self, name: &str) -> Option<&MessageDef> {
        self.messages.iter().find(|m| m.name == name)
    }

    /// Validates every message and checks that IDs are unique.
    pub fn validate(&self) -> Result<(), DbError> {
        for (i, m) in self.messages.iter().enumerate() {
            m.validate()?;
            if self.messages[..i].iter().any(|o| o.id == m.id) {
                return Err(DbError::DuplicateId(m.id));
            }
        }
        Ok(())
    }

    /// Finds the frame's message and decodes its signals.
    pub fn decode<'a>(&'a self, frame: &'a CanFrame) -> Option<(&'a MessageDef, Vec<DecodedSignal<'a>>)> {
        let msg = self.message(frame.id())?;
        Some((msg, msg.decode(frame).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg() -> MessageDef {
        MessageDef::new(CanId::Standard(0x100), "Test", 8, "ECU")
            .with_signal(SignalDef::big_endian("Speed", 7, 16).scale_offset(0.01, 0.0))
            .with_signal(SignalDef::little_endian("Flag", 16, 1))
    }

    #[test]
    fn validate_ok_and_overlap() {
        assert!(msg().validate().is_ok());
        let bad = msg().with_signal(SignalDef::little_endian("Clash", 0, 4));
        assert!(matches!(bad.validate(), Err(DbError::OverlappingSignals { .. })));
        let bad = msg().with_signal(SignalDef::little_endian("Far", 63, 2));
        assert!(matches!(bad.validate(), Err(DbError::SignalOutOfFrame { .. })));
        let mut bad = msg();
        bad.fd = true;
        bad.len = 10;
        assert!(matches!(bad.validate(), Err(DbError::InvalidLength { .. })));
    }

    #[test]
    fn decode_frame() {
        let m = msg();
        let mut frame = m.empty_frame().unwrap();
        m.signal("Speed").unwrap().encode(frame.data_mut(), 123.45).unwrap();
        m.signal("Flag").unwrap().insert_raw(frame.data_mut(), 1).unwrap();
        let db = SignalDb { nodes: vec!["ECU".into()], messages: vec![m] };
        let (found, values) = db.decode(&frame).unwrap();
        assert_eq!(found.name, "Test");
        assert!((values[0].value - 123.45).abs() < 1e-9);
        assert_eq!(values[1].raw, 1);
    }

    #[test]
    fn duplicate_ids() {
        let db = SignalDb { nodes: vec![], messages: vec![msg(), msg()] };
        assert_eq!(db.validate(), Err(DbError::DuplicateId(CanId::Standard(0x100))));
    }
}
