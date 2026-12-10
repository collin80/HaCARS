//! Reading and writing a practical subset of the DBC file format.
//!
//! Supported: `BU_` (nodes), `BO_` (messages), `SG_` (plain, unmultiplexed
//! signals), and the `VFrameFormat` attribute that marks CAN FD messages.
//! Other sections are ignored when reading. Multiplexed signals are rejected
//! for now.
//!
//! Exported files open in tools such as SavvyCAN and cantools, so signal
//! databases built in the game work on real tools too.

use std::fmt::{self, Write as _};

use crate::database::{MessageDef, SignalDb};
use crate::frame::{CanId, FrameError};
use crate::signal::{ByteOrder, SignalDef, ValueType};

/// Placeholder node name DBC uses for "no node".
const NO_NODE: &str = "Vector__XXX";
/// Bit 31 of a DBC message ID marks an extended (29-bit) ID.
const DBC_EXTENDED_FLAG: u32 = 0x8000_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbcError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for DbcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DBC line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for DbcError {}

fn dbc_id(id: CanId) -> u32 {
    match id {
        CanId::Standard(id) => u32::from(id),
        CanId::Extended(id) => id | DBC_EXTENDED_FLAG,
    }
}

fn from_dbc_id(raw: u32) -> Result<CanId, String> {
    let id = if raw & DBC_EXTENDED_FLAG != 0 {
        CanId::extended(raw & !DBC_EXTENDED_FLAG)
    } else {
        u16::try_from(raw).map_err(|_| FrameError::InvalidId(raw)).and_then(CanId::standard)
    };
    id.map_err(|e| e.to_string())
}

fn node_or_placeholder(name: &str) -> &str {
    if name.is_empty() { NO_NODE } else { name }
}

/// Writes the database as DBC text.
pub fn to_dbc(db: &SignalDb) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    let _ = write_dbc(db, &mut out);
    out
}

fn write_dbc(db: &SignalDb, out: &mut String) -> fmt::Result {
    writeln!(out, "VERSION \"\"")?;
    writeln!(out)?;
    writeln!(out, "NS_ :")?;
    writeln!(out)?;
    writeln!(out, "BS_:")?;
    writeln!(out)?;
    writeln!(out, "BU_: {}", db.nodes.join(" "))?;

    for m in &db.messages {
        writeln!(out)?;
        writeln!(out, "BO_ {} {}: {} {}", dbc_id(m.id), m.name, m.len, node_or_placeholder(&m.sender))?;
        for s in &m.signals {
            let order = match s.byte_order {
                ByteOrder::LittleEndian => '1',
                ByteOrder::BigEndian => '0',
            };
            let sign = match s.value_type {
                ValueType::Unsigned => '+',
                ValueType::Signed => '-',
            };
            let receivers = if s.receivers.is_empty() { NO_NODE.to_string() } else { s.receivers.join(",") };
            writeln!(
                out,
                " SG_ {} : {}|{}@{}{} ({},{}) [{}|{}] \"{}\" {}",
                s.name, s.start_bit, s.length, order, sign, s.scale, s.offset, s.min, s.max, s.unit, receivers
            )?;
        }
    }

    let fd: Vec<&MessageDef> = db.messages.iter().filter(|m| m.fd).collect();
    if !fd.is_empty() {
        writeln!(out)?;
        writeln!(
            out,
            "BA_DEF_ BO_ \"VFrameFormat\" ENUM \"StandardCAN\",\"ExtendedCAN\",\"reserved\",\"reserved\",\
             \"reserved\",\"reserved\",\"reserved\",\"reserved\",\"reserved\",\"reserved\",\"reserved\",\
             \"reserved\",\"reserved\",\"reserved\",\"StandardCAN_FD\",\"ExtendedCAN_FD\";"
        )?;
        writeln!(out, "BA_DEF_DEF_ \"VFrameFormat\" \"StandardCAN\";")?;
        for m in fd {
            let format = if m.id.is_extended() { 15 } else { 14 };
            writeln!(out, "BA_ \"VFrameFormat\" BO_ {} {};", dbc_id(m.id), format)?;
        }
    }
    Ok(())
}

/// Parses DBC text (the supported subset; see the module docs).
pub fn parse_dbc(text: &str) -> Result<SignalDb, DbcError> {
    let mut db = SignalDb::default();
    let mut fd_ids = Vec::new();

    for (index, line) in text.lines().enumerate() {
        let err = |message: String| DbcError { line: index + 1, message };
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("BU_:") {
            db.nodes = rest.split_whitespace().map(String::from).collect();
        } else if let Some(rest) = line.strip_prefix("BO_ ") {
            db.messages.push(parse_message(rest).map_err(err)?);
        } else if let Some(rest) = line.strip_prefix("SG_ ") {
            let signal = parse_signal(rest).map_err(err)?;
            db.messages.last_mut().ok_or_else(|| err("SG_ before any BO_".into()))?.signals.push(signal);
        } else if let Some(rest) = line.strip_prefix("BA_ \"VFrameFormat\" BO_ ") {
            let mut parts = rest.trim_end_matches(';').split_whitespace();
            let id: u32 = parse_num(parts.next(), "message id").map_err(err)?;
            let format: u32 = parse_num(parts.next(), "frame format").map_err(err)?;
            if format >= 14 {
                fd_ids.push(id);
            }
        }
    }

    for m in &mut db.messages {
        if fd_ids.contains(&dbc_id(m.id)) {
            m.fd = true;
        }
    }
    Ok(db)
}

fn parse_num<T: std::str::FromStr>(s: Option<&str>, what: &str) -> Result<T, String> {
    let s = s.ok_or_else(|| format!("missing {what}"))?;
    s.trim().parse().map_err(|_| format!("invalid {what}: {s:?}"))
}

/// `196 EngineData: 8 ENG`
fn parse_message(rest: &str) -> Result<MessageDef, String> {
    let rest = rest.trim();
    let (id, rest) = rest.split_once(char::is_whitespace).ok_or("missing message name")?;
    let id = from_dbc_id(parse_num(Some(id), "message id")?)?;
    let (name, rest) = rest.split_once(':').ok_or("missing ':' after message name")?;
    let mut parts = rest.split_whitespace();
    let len: usize = parse_num(parts.next(), "message length")?;
    let sender = parts.next().filter(|s| *s != NO_NODE).unwrap_or("");
    Ok(MessageDef::new(id, name.trim(), len, sender))
}

/// Splits `s` at the first `open`…`close` pair: (inside, text after `close`).
fn delimited(s: &str, open: char, close: char) -> Result<(&str, &str), String> {
    let start = s.find(open).ok_or_else(|| format!("missing '{open}'"))?;
    let after_open = &s[start + open.len_utf8()..];
    let end = after_open.find(close).ok_or_else(|| format!("missing '{close}'"))?;
    Ok((&after_open[..end], &after_open[end + close.len_utf8()..]))
}

/// `EngineRpm : 0|16@1+ (0.25,0) [0|16383.75] "rpm" IC,BCM`
fn parse_signal(rest: &str) -> Result<SignalDef, String> {
    let (left, right) = rest.split_once(':').ok_or("missing ':' after signal name")?;
    let mut names = left.split_whitespace();
    let name = names.next().ok_or("missing signal name")?;
    if names.next().is_some() {
        return Err(format!("signal {name}: multiplexed signals are not supported yet"));
    }

    let right = right.trim_start();
    let (layout, right) = right.split_once(char::is_whitespace).ok_or("missing signal layout")?;
    let (start, layout) = layout.split_once('|').ok_or("missing '|' in signal layout")?;
    let (length, format) = layout.split_once('@').ok_or("missing '@' in signal layout")?;
    let start: u16 = parse_num(Some(start), "start bit")?;
    let length: u8 = parse_num(Some(length), "signal length")?;
    if !(1..=64).contains(&length) {
        return Err(format!("signal {name}: length {length} out of range 1..=64"));
    }
    let mut format = format.chars();
    let byte_order = match format.next() {
        Some('1') => ByteOrder::LittleEndian,
        Some('0') => ByteOrder::BigEndian,
        other => return Err(format!("invalid byte order {other:?}")),
    };
    let value_type = match format.next() {
        Some('+') => ValueType::Unsigned,
        Some('-') => ValueType::Signed,
        other => return Err(format!("invalid value type {other:?}")),
    };

    let (factor, right) = delimited(right, '(', ')')?;
    let (scale, offset) = factor.split_once(',').ok_or("missing ',' in (scale,offset)")?;
    let (range, right) = delimited(right, '[', ']')?;
    let (min, max) = range.split_once('|').ok_or("missing '|' in [min|max]")?;
    let (unit, right) = delimited(right, '"', '"')?;
    let receivers: Vec<String> = right
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|r| !r.is_empty() && *r != NO_NODE)
        .map(String::from)
        .collect();

    let mut signal = SignalDef::new(name, start, length, byte_order)
        .scale_offset(parse_num(Some(scale), "scale")?, parse_num(Some(offset), "offset")?)
        .range(parse_num(Some(min), "minimum")?, parse_num(Some(max), "maximum")?)
        .unit(unit)
        .receivers(receivers);
    signal.value_type = value_type;
    Ok(signal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SignalDb {
        SignalDb {
            nodes: vec!["ENG".into(), "IC".into()],
            messages: vec![
                MessageDef::new(CanId::Standard(0x0C4), "ENG_Powertrain", 8, "ENG")
                    .with_signal(
                        SignalDef::little_endian("EngineRpm", 0, 16)
                            .scale_offset(0.25, 0.0)
                            .range(0.0, 16383.75)
                            .unit("rpm")
                            .receivers(["IC"]),
                    )
                    .with_signal(
                        SignalDef::big_endian("Steering", 23, 16).signed().scale_offset(0.1, -5.0).unit("deg"),
                    ),
                MessageDef::new(CanId::Extended(0x18FF_0010), "Ext", 4, ""),
                MessageDef::new(CanId::Standard(0x300), "FdMsg", 32, "ENG")
                    .with_signal(SignalDef::little_endian("Wide", 100, 40)),
            ],
        }
    }

    #[test]
    fn round_trip() {
        let db = sample();
        let text = to_dbc(&db);
        assert!(text.contains("BO_ 196 ENG_Powertrain: 8 ENG"));
        assert!(text.contains(" SG_ EngineRpm : 0|16@1+ (0.25,0) [0|16383.75] \"rpm\" IC"));
        assert!(text.contains(" SG_ Steering : 23|16@0- (0.1,-5) [0|0] \"deg\" Vector__XXX"));
        assert!(text.contains(&format!("BO_ {} Ext: 4 Vector__XXX", 0x18FF_0010u32 | 0x8000_0000)));
        assert!(text.contains("BA_ \"VFrameFormat\" BO_ 768 14;"));
        assert_eq!(parse_dbc(&text).unwrap(), db);
    }

    #[test]
    fn fd_flag_on_short_message_survives() {
        let mut db = sample();
        db.messages[1].fd = true;
        db.messages[1].len = 8;
        let parsed = parse_dbc(&to_dbc(&db)).unwrap();
        assert!(parsed.messages[1].fd);
    }

    #[test]
    fn parse_foreign_file() {
        let text = r#"
VERSION "1.0"
NS_ :
    CM_
BS_:
BU_: A B
BO_ 1234 Msg : 8 A
 SG_ Sig_1 : 0|8@1+ (1,0) [0|255] "" B
 SG_ Temp : 15|12@0- (0.0625,-273.15) [-50|150] "deg C" A, B
CM_ SG_ 1234 Sig_1 "A comment";
BO_TX_BU_ 1234 : A,B;
"#;
        let db = parse_dbc(text).unwrap();
        let m = &db.messages[0];
        assert_eq!(m.id, CanId::Standard(1234));
        assert_eq!(m.name, "Msg");
        assert_eq!(m.signals.len(), 2);
        assert_eq!(m.signals[1].unit, "deg C");
        assert_eq!(m.signals[1].receivers, vec!["A", "B"]);
        assert_eq!(m.signals[1].value_type, ValueType::Signed);
    }

    #[test]
    fn errors() {
        let err = parse_dbc("BO_ 1 M: 8 A\n SG_ S M : 0|8@1+ (1,0) [0|0] \"\" A").unwrap_err();
        assert_eq!(err.line, 2);
        assert!(err.message.contains("multiplexed"));
        assert!(parse_dbc(" SG_ S : 0|8@1+ (1,0) [0|0] \"\" A").is_err());
        assert!(parse_dbc("BO_ 4000 M: 8 A").is_err()); // standard ID > 0x7FF
    }
}
