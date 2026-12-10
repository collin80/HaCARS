//! Text formats from Linux can-utils, so the game can trade traffic with
//! real tools.
//!
//! - **Frame notation** (`cansend`, `candump -l`): `123#DEADBEEF`,
//!   `12345678#00`, `123##1DEADBEEF` (CAN FD; the digit after `##` holds the
//!   flags: BRS = 1, ESI = 2). `CanFrame`'s `Display` impl writes it, and
//!   [`parse_frame`] reads it.
//! - **Log files** (`candump -l`, `canplayer`): `(1436509052.249713) vcan0 123#DEADBEEF`
//! - **Human-readable** (plain `candump`): `  vcan0  123   [4]  DE AD BE EF`

use std::fmt;

use crate::frame::{CanFrame, CanId, FrameError, HexBytes};
use crate::time::SimTime;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    MissingSeparator,
    InvalidId(String),
    InvalidData(String),
    InvalidFlags,
    InvalidTimestamp(String),
    MissingField(&'static str),
    Unsupported(&'static str),
    Frame(FrameError),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingSeparator => f.write_str("missing '#' between ID and data"),
            Self::InvalidId(s) => write!(f, "invalid CAN ID {s:?} (use 3 hex digits, or 8 for extended)"),
            Self::InvalidData(s) => write!(f, "invalid data {s:?} (use pairs of hex digits)"),
            Self::InvalidFlags => f.write_str("invalid CAN FD flags after '##'"),
            Self::InvalidTimestamp(s) => write!(f, "invalid timestamp {s:?}"),
            Self::MissingField(what) => write!(f, "missing {what}"),
            Self::Unsupported(what) => write!(f, "{what} are not supported"),
            Self::Frame(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for ParseError {}

impl From<FrameError> for ParseError {
    fn from(e: FrameError) -> Self {
        Self::Frame(e)
    }
}

fn parse_id(s: &str) -> Result<CanId, ParseError> {
    let bad = || ParseError::InvalidId(s.to_string());
    if !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad());
    }
    match s.len() {
        3 => CanId::standard(u16::from_str_radix(s, 16).map_err(|_| bad())?).map_err(|_| bad()),
        8 => CanId::extended(u32::from_str_radix(s, 16).map_err(|_| bad())?).map_err(|_| bad()),
        _ => Err(bad()),
    }
}

/// Hex data such as `DEADBEEF` or `DE.AD.BE.EF`.
fn parse_hex_data(s: &str) -> Result<Vec<u8>, ParseError> {
    let digits: Vec<u8> = s.bytes().filter(|&b| b != b'.').collect();
    let bad = || ParseError::InvalidData(s.to_string());
    if digits.len() % 2 != 0 {
        return Err(bad());
    }
    digits
        .chunks(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).map_err(|_| bad())?;
            u8::from_str_radix(text, 16).map_err(|_| bad())
        })
        .collect()
}

/// Parses cansend notation. CAN FD payloads are zero-padded to the next
/// valid length.
pub fn parse_frame(s: &str) -> Result<CanFrame, ParseError> {
    let s = s.trim();
    let (id, rest) = s.split_once('#').ok_or(ParseError::MissingSeparator)?;
    let id = parse_id(id)?;
    if let Some(fd) = rest.strip_prefix('#') {
        let mut chars = fd.chars();
        let flags = chars.next().and_then(|c| c.to_digit(16)).ok_or(ParseError::InvalidFlags)?;
        let data = parse_hex_data(chars.as_str())?;
        Ok(CanFrame::fd_padded(id, &data, flags & 1 != 0)?.with_esi(flags & 2 != 0))
    } else if rest.starts_with(['R', 'r']) {
        Err(ParseError::Unsupported("remote (RTR) frames"))
    } else {
        Ok(CanFrame::classic(id, &parse_hex_data(rest)?)?)
    }
}

/// One line of a `candump -l` log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub timestamp: SimTime,
    pub interface: String,
    pub frame: CanFrame,
}

/// Formats a `candump -l` log line: `(0000000012.345678) vcan0 123#DEADBEEF`.
pub fn format_log_line(timestamp: SimTime, interface: &str, frame: &CanFrame) -> String {
    let micros = timestamp.as_micros();
    format!("({:010}.{:06}) {} {}", micros / 1_000_000, micros % 1_000_000, interface, frame)
}

/// Parses a `candump -l` log line.
pub fn parse_log_line(line: &str) -> Result<LogEntry, ParseError> {
    let mut parts = line.split_whitespace();
    let ts = parts.next().ok_or(ParseError::MissingField("timestamp"))?;
    let interface = parts.next().ok_or(ParseError::MissingField("interface"))?;
    let frame = parts.next().ok_or(ParseError::MissingField("frame"))?;

    let bad_ts = || ParseError::InvalidTimestamp(ts.to_string());
    let inner = ts.strip_prefix('(').and_then(|t| t.strip_suffix(')')).ok_or_else(bad_ts)?;
    let (secs, frac) = inner.split_once('.').ok_or_else(bad_ts)?;
    if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad_ts());
    }
    let secs: u64 = secs.parse().map_err(|_| bad_ts())?;
    let nanos: u64 = format!("{frac:0<9}").parse().map_err(|_| bad_ts())?;
    let total = secs.checked_mul(1_000_000_000).and_then(|n| n.checked_add(nanos)).ok_or_else(bad_ts)?;

    Ok(LogEntry { timestamp: SimTime::from_nanos(total), interface: interface.to_string(), frame: parse_frame(frame)? })
}

/// Formats a line like plain `candump`: `  vcan0  123   [4]  DE AD BE EF`.
/// CAN FD lengths use two digits, as candump prints them: `[12]`.
pub fn format_candump_line(interface: &str, frame: &CanFrame) -> String {
    let len = if frame.is_fd() { format!("[{:02}]", frame.len()) } else { format!(" [{}]", frame.len()) };
    format!("  {interface}  {}  {len}  {}", frame.id(), HexBytes(frame.data()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_classic() {
        let f = parse_frame("123#DEADBEEF").unwrap();
        assert_eq!(f.id(), CanId::Standard(0x123));
        assert_eq!(f.data(), &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(parse_frame("7FF#").unwrap().len(), 0);
        assert_eq!(parse_frame("12345678#11.22").unwrap().id(), CanId::Extended(0x1234_5678));
    }

    #[test]
    fn parse_fd() {
        let f = parse_frame("123##3112233445566778899").unwrap();
        assert!(f.is_fd());
        assert_eq!(f.len(), 12);
        assert_eq!(f.kind(), crate::frame::FrameKind::Fd { brs: true, esi: true });
        assert_eq!(f.to_string(), "123##3112233445566778899000000");
    }

    #[test]
    fn parse_errors() {
        assert_eq!(parse_frame("123DEAD"), Err(ParseError::MissingSeparator));
        assert!(matches!(parse_frame("12#00"), Err(ParseError::InvalidId(_))));
        assert!(matches!(parse_frame("800#00"), Err(ParseError::InvalidId(_))));
        assert!(matches!(parse_frame("123#ABC"), Err(ParseError::InvalidData(_))));
        assert!(matches!(parse_frame("123#GG"), Err(ParseError::InvalidData(_))));
        assert!(matches!(parse_frame("123#R"), Err(ParseError::Unsupported(_))));
        assert!(matches!(parse_frame("123#001122334455667788"), Err(ParseError::Frame(_))));
        assert_eq!(parse_frame("123##X00"), Err(ParseError::InvalidFlags));
    }

    #[test]
    fn display_round_trip() {
        for s in ["123#DEADBEEF", "1FFFFFFF#00", "000#", "456##0AA", "456##1"] {
            assert_eq!(parse_frame(s).unwrap().to_string(), s);
        }
    }

    #[test]
    fn log_lines() {
        let frame = parse_frame("1A4#0BB8000000000000").unwrap();
        let ts = SimTime::from_micros(12_345_678);
        let line = format_log_line(ts, "vcan0", &frame);
        assert_eq!(line, "(0000000012.345678) vcan0 1A4#0BB8000000000000");
        let entry = parse_log_line(&line).unwrap();
        assert_eq!(entry, LogEntry { timestamp: ts, interface: "vcan0".into(), frame });
        // Real candump logs carry epoch timestamps and may have trailing fields.
        let real = parse_log_line("(1436509052.249713) can0 044#2A366C2BBA T").unwrap();
        assert_eq!(real.timestamp.as_micros(), 1_436_509_052_249_713);
        assert!(parse_log_line("(12) vcan0 123#00").is_err());
        assert!(parse_log_line("vcan0 123#00").is_err());
    }

    #[test]
    fn candump_lines() {
        let f = parse_frame("123#DEADBEEF").unwrap();
        assert_eq!(format_candump_line("vcan0", &f), "  vcan0  123   [4]  DE AD BE EF");
        let fd = parse_frame("12345678##1000102030405060708").unwrap();
        assert_eq!(format_candump_line("vcan0", &fd), "  vcan0  12345678  [12]  00 01 02 03 04 05 06 07 08 00 00 00");
    }
}
