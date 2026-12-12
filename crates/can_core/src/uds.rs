//! UDS (ISO 14229), the diagnostic protocol carried over [`isotp`](crate::isotp).
//!
//! A tester sends a request that starts with a **service ID**. The ECU answers
//! with the service ID + 0x40, or with `7F <service> <code>` to refuse. Only
//! the services the simulated ECUs support are named here.

use std::fmt::Write as _;

/// Service IDs.
pub mod sid {
    pub const SESSION_CONTROL: u8 = 0x10;
    pub const READ_MEMORY: u8 = 0x23;
    pub const READ_DATA: u8 = 0x22;
    pub const SECURITY_ACCESS: u8 = 0x27;
    pub const WRITE_DATA: u8 = 0x2E;
    pub const ROUTINE_CONTROL: u8 = 0x31;
    pub const REQUEST_DOWNLOAD: u8 = 0x34;
    pub const TRANSFER_DATA: u8 = 0x36;
    pub const TRANSFER_EXIT: u8 = 0x37;
    pub const TESTER_PRESENT: u8 = 0x3E;
    pub const NEGATIVE: u8 = 0x7F;
    /// Added to a request's service ID in its positive response.
    pub const RESPONSE: u8 = 0x40;
}

/// Standard data identifiers.
pub mod did {
    pub const ACTIVE_SESSION: u16 = 0xF186;
    pub const PART_NUMBER: u16 = 0xF187;
    pub const SOFTWARE_VERSION: u16 = 0xF189;
    pub const VIN: u16 = 0xF190;
}

/// What to do with a routine: the sub-function of RoutineControl.
pub mod routine {
    pub const START: u8 = 1;
    pub const STOP: u8 = 2;
    pub const RESULTS: u8 = 3;
}

/// In a sub-function byte: "don't answer if it worked".
pub const SUPPRESS_RESPONSE: u8 = 0x80;

/// The ID every ECU listens to, to ask them all at once.
pub const FUNCTIONAL_ID: u16 = 0x7DF;
/// The first of the eight usual request IDs (0x7E0 to 0x7E7).
pub const REQUEST_BASE: u16 = 0x7E0;
/// The matching responses come from 0x7E8 to 0x7EF.
pub const RESPONSE_BASE: u16 = 0x7E8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Session {
    #[default]
    Default = 1,
    Extended = 3,
}

impl Session {
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Default),
            3 => Some(Self::Extended),
            _ => None,
        }
    }
}

/// Why an ECU refused: the negative response code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nrc {
    ServiceNotSupported = 0x11,
    SubFunctionNotSupported = 0x12,
    IncorrectLength = 0x13,
    RequestSequenceError = 0x24,
    RequestOutOfRange = 0x31,
    SecurityAccessDenied = 0x33,
    InvalidKey = 0x35,
    ExceededAttempts = 0x36,
    TimeDelayNotExpired = 0x37,
    TransferDataSuspended = 0x71,
    GeneralProgrammingFailure = 0x72,
    WrongBlockSequenceCounter = 0x73,
    ServiceNotSupportedInSession = 0x7F,
}

impl Nrc {
    const ALL: [Self; 13] = [
        Self::ServiceNotSupported,
        Self::SubFunctionNotSupported,
        Self::IncorrectLength,
        Self::RequestSequenceError,
        Self::RequestOutOfRange,
        Self::SecurityAccessDenied,
        Self::InvalidKey,
        Self::ExceededAttempts,
        Self::TimeDelayNotExpired,
        Self::TransferDataSuspended,
        Self::GeneralProgrammingFailure,
        Self::WrongBlockSequenceCounter,
        Self::ServiceNotSupportedInSession,
    ];

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|&n| n as u8 == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ServiceNotSupported => "service not supported",
            Self::SubFunctionNotSupported => "sub-function not supported",
            Self::IncorrectLength => "incorrect message length",
            Self::RequestSequenceError => "request sequence error",
            Self::RequestOutOfRange => "request out of range",
            Self::SecurityAccessDenied => "security access denied",
            Self::InvalidKey => "invalid key",
            Self::ExceededAttempts => "exceeded number of attempts",
            Self::TimeDelayNotExpired => "required time delay not expired",
            Self::TransferDataSuspended => "transfer suspended",
            Self::GeneralProgrammingFailure => "programming failure",
            Self::WrongBlockSequenceCounter => "wrong block number",
            Self::ServiceNotSupportedInSession => "service not supported in this session",
        }
    }

    /// Whether an ECU keeps quiet about this when the request went to every
    /// ECU: it's no news that most of them can't help.
    pub fn silent_if_functional(self) -> bool {
        matches!(
            self,
            Self::ServiceNotSupported
                | Self::SubFunctionNotSupported
                | Self::RequestOutOfRange
                | Self::ServiceNotSupportedInSession
        )
    }
}

pub fn negative(service: u8, nrc: Nrc) -> Vec<u8> {
    vec![sid::NEGATIVE, service, nrc as u8]
}

pub fn read_request(did: u16) -> Vec<u8> {
    let [hi, lo] = did.to_be_bytes();
    vec![sid::READ_DATA, hi, lo]
}

pub fn write_request(did: u16, value: &[u8]) -> Vec<u8> {
    [&[sid::WRITE_DATA], &did.to_be_bytes()[..], value].concat()
}

/// A RoutineControl request that starts a routine.
pub fn start_routine_request(routine: u16) -> Vec<u8> {
    let [hi, lo] = routine.to_be_bytes();
    vec![sid::ROUTINE_CONTROL, routine::START, hi, lo]
}

/// A RequestDownload request: `size` bytes are to be written at `address`, as they are.
pub fn download_request(address: u32, size: u32) -> Vec<u8> {
    [&[sid::REQUEST_DOWNLOAD, 0x00, 0x44][..], &address.to_be_bytes(), &size.to_be_bytes()].concat()
}

/// One block of a download. Blocks are numbered from 1, and 00 follows FF.
pub fn transfer_request(block: u8, data: &[u8]) -> Vec<u8> {
    [&[sid::TRANSFER_DATA, block], data].concat()
}

/// A ReadMemoryByAddress request for `size` bytes at `address`, with a
/// four-byte address and two-byte size (the format identifier `0x24`).
pub fn read_memory_request(address: u32, size: u16) -> Vec<u8> {
    [&[sid::READ_MEMORY, 0x24][..], &address.to_be_bytes(), &size.to_be_bytes()].concat()
}

/// The address and size fields of a ReadMemoryByAddress request body (after
/// the service ID): the format identifier says how many bytes each takes.
pub fn memory_address_and_size(body: &[u8]) -> Option<(u32, u32)> {
    let (&alfid, rest) = body.split_first()?;
    let (addr_len, size_len) = ((alfid & 0x0F) as usize, (alfid >> 4) as usize);
    if addr_len == 0 || size_len == 0 || addr_len > 4 || size_len > 4 || rest.len() != addr_len + size_len {
        return None;
    }
    let be = |b: &[u8]| b.iter().fold(0u32, |a, &x| a << 8 | u32::from(x));
    Some((be(&rest[..addr_len]), be(&rest[addr_len..])))
}

fn service_name(service: u8) -> Option<&'static str> {
    Some(match service {
        sid::SESSION_CONTROL => "Session control",
        sid::READ_MEMORY => "Read memory",
        sid::READ_DATA => "Read data",
        sid::SECURITY_ACCESS => "Security access",
        sid::WRITE_DATA => "Write data",
        sid::ROUTINE_CONTROL => "Routine control",
        sid::REQUEST_DOWNLOAD => "Request download",
        sid::TRANSFER_DATA => "Transfer data",
        sid::TRANSFER_EXIT => "Transfer exit",
        sid::TESTER_PRESENT => "Tester present",
        _ => return None,
    })
}

fn did_name(did: u16) -> Option<&'static str> {
    Some(match did {
        did::ACTIVE_SESSION => "active session",
        did::PART_NUMBER => "part number",
        did::SOFTWARE_VERSION => "software version",
        did::VIN => "VIN",
        _ => return None,
    })
}

/// A request or response in words: `Read data F190 (VIN): "0KM..."`.
/// Works out what the standard says, never what a maker's own data means.
pub fn describe(payload: &[u8]) -> String {
    let Some((&first, rest)) = payload.split_first() else { return "empty".into() };
    if first == sid::NEGATIVE {
        let &[service, code, ..] = rest else { return "Refused (malformed)".into() };
        let what = service_name(service).map_or_else(|| format!("service {service:02X}"), str::to_lowercase);
        let why = Nrc::from_code(code).map_or("unknown reason", Nrc::label);
        return format!("Refused {what}: {why} ({code:02X})");
    }
    let positive = first & sid::RESPONSE != 0;
    let service = first & !sid::RESPONSE;
    let Some(name) = service_name(service) else { return format!("Service {first:02X}") };
    let mut out = String::from(name);
    match (service, rest) {
        (sid::SESSION_CONTROL, [sub, ..]) => {
            match Session::from_code(sub & !SUPPRESS_RESPONSE) {
                Some(Session::Default) => out += ": default",
                Some(Session::Extended) => out += ": extended",
                None => _ = write!(out, ": {sub:02X}"),
            };
        }
        (sid::SECURITY_ACCESS, [sub, data @ ..]) => {
            match (sub % 2 == 1, positive) {
                (true, false) => out += ": ask for a seed",
                (true, true) if data.iter().all(|&b| b == 0) => out += ": already unlocked",
                (true, true) => _ = write!(out, ": the seed is {}", hex(data)),
                (false, false) => _ = write!(out, ": try key {}", hex(data)),
                (false, true) => out += ": unlocked",
            };
        }
        (sid::ROUTINE_CONTROL, [sub, hi, lo, data @ ..]) => {
            let (ask, done) = match sub & !SUPPRESS_RESPONSE {
                routine::START => ("start", "started"),
                routine::STOP => ("stop", "stopped"),
                routine::RESULTS => ("results of", "results"),
                _ => ("unknown action on", "unknown action"),
            };
            let id = u16::from_be_bytes([*hi, *lo]);
            let _ = if positive { write!(out, ": {id:04X} {done}") } else { write!(out, ": {ask} {id:04X}") };
            if !data.is_empty() {
                let _ = write!(out, ", {}", hex(data));
            }
        }
        (sid::REQUEST_DOWNLOAD, [_format, body @ ..]) if !positive => {
            if let Some((address, size)) = memory_address_and_size(body) {
                let _ = write!(out, ": {size} bytes to {address:08X}");
            }
        }
        (sid::REQUEST_DOWNLOAD, [0x20, hi, lo]) => {
            let _ = write!(out, ": go ahead, at most {} bytes a message", u16::from_be_bytes([*hi, *lo]));
        }
        (sid::TRANSFER_DATA, [block, ..]) => {
            let _ = write!(out, ": block {block}{}", if positive { " received" } else { "" });
        }
        (sid::TRANSFER_EXIT, _) if positive => out += ": done",
        (sid::READ_MEMORY, body) if !positive => {
            if let Some((address, size)) = memory_address_and_size(body) {
                let _ = write!(out, " at {address:08X}, {size} bytes");
            }
        }
        (sid::READ_MEMORY, data) if positive => {
            if !data.is_empty() {
                let _ = write!(out, ": {}", hex(data));
            }
        }
        (sid::READ_DATA | sid::WRITE_DATA, [hi, lo, data @ ..]) => {
            let did = u16::from_be_bytes([*hi, *lo]);
            let _ = write!(out, " {did:04X}");
            if let Some(n) = did_name(did) {
                let _ = write!(out, " ({n})");
            }
            if !data.is_empty() {
                let text = data.len() > 3 && data.iter().all(|b| (0x20..0x7F).contains(b));
                let shown = if text { format!("\"{}\"", String::from_utf8_lossy(data)) } else { hex(data) };
                let _ = write!(out, ": {shown}");
            } else if positive {
                out += ": done";
            }
        }
        _ => {}
    }
    out
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_both_sides() {
        for (bytes, text) in [
            (&[0x10, 0x03][..], "Session control: extended"),
            (&[0x22, 0xF1, 0x90], "Read data F190 (VIN)"),
            (&[0x62, 0xF1, 0x90, b'0', b'K', b'M', b'S'], "Read data F190 (VIN): \"0KMS\""),
            (&[0x62, 0x03, 0x00, 0x0F], "Read data 0300: 0F"),
            (&[0x6E, 0x03, 0x00], "Write data 0300: done"),
            (&[0x23, 0x24, 0x20, 0x00, 0x04, 0x10, 0x00, 0x10], "Read memory at 20000410, 16 bytes"),
            (&[0x63, 0xDE, 0xAD, 0xBE, 0xEF], "Read memory: DE AD BE EF"),
            (&[0x27, 0x01], "Security access: ask for a seed"),
            (&[0x67, 0x01, 0x12, 0x34], "Security access: the seed is 12 34"),
            (&[0x27, 0x02, 0xAB, 0xCD], "Security access: try key AB CD"),
            (&[0x67, 0x02], "Security access: unlocked"),
            (&[0x7F, 0x27, 0x35], "Refused security access: invalid key (35)"),
            (&[0x31, 0x01, 0x04, 0x11], "Routine control: start 0411"),
            (&[0x71, 0x01, 0x04, 0x11], "Routine control: 0411 started"),
            (&[0x71, 0x03, 0x04, 0x11, 0x00], "Routine control: 0411 results, 00"),
            (&[0x7F, 0x31, 0x33], "Refused routine control: security access denied (33)"),
            (&[0x34, 0, 0x44, 8, 1, 0, 0, 0, 0, 4, 0], "Request download: 1024 bytes to 08010000"),
            (&[0x74, 0x20, 0x00, 0x82], "Request download: go ahead, at most 130 bytes a message"),
            (&[0x36, 0x02, 0xAA, 0xBB], "Transfer data: block 2"),
            (&[0x76, 0x02], "Transfer data: block 2 received"),
            (&[0x77], "Transfer exit: done"),
            (&[0x7F, 0x37, 0x72], "Refused transfer exit: programming failure (72)"),
            (&[0x7F, 0x19, 0x99], "Refused service 19: unknown reason (99)"),
            (&[0x7E, 0x00], "Tester present"),
            (&[0x19, 0x01], "Service 19"),
            (&[], "empty"),
        ] {
            assert_eq!(describe(bytes), text);
        }
        assert_eq!(read_request(did::VIN), [0x22, 0xF1, 0x90]);
        assert_eq!(write_request(0x0300, &[30]), [0x2E, 3, 0, 30]);
        assert_eq!(download_request(0x0801_0000, 1024), [0x34, 0, 0x44, 8, 1, 0, 0, 0, 0, 4, 0]);
        assert_eq!(transfer_request(1, &[7, 8]), [0x36, 1, 7, 8]);
        assert_eq!(start_routine_request(0x0411), [0x31, 1, 4, 0x11]);
        assert_eq!(read_memory_request(0x2000_0410, 16), [0x23, 0x24, 0x20, 0, 4, 0x10, 0, 16]);
        assert_eq!(memory_address_and_size(&[0x24, 0x20, 0, 4, 0x10, 0, 16]), Some((0x2000_0410, 16)));
        assert_eq!(memory_address_and_size(&[0x24, 0x20, 0, 4, 0x10, 0]), None);
    }
}
