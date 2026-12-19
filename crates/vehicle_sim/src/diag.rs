//! The diagnostic side of an ECU: a UDS server.
//!
//! It answers requests and otherwise stays silent, so a car nobody is
//! diagnosing has exactly the traffic it had before. Reading is open to
//! anyone. Writing, and starting a routine, take an **extended session** and an
//! **unlocked** ECU: ask for a seed, answer with the right key. Three wrong keys shut the door for
//! ten seconds, and a session nobody keeps alive ends after five.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use can_core::isotp::{IsoTpConfig, IsoTpLink, Pdu};
use can_core::uds::{self, FUNCTIONAL_ID, Nrc, SUPPRESS_RESPONSE, Session, did, routine, sid};
use can_core::{CanFrame, CanId, SimTime};

use crate::ecu::Ecu;
use crate::firmware::{FirmwareRegion, verified_version};
use crate::layout::{EcuKind, Semantic};
use crate::rng::SimRng;
use crate::state::VehicleState;

/// An extended session ends after this long without a request.
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_KEY_ATTEMPTS: u8 = 3;
/// How long an ECU refuses seeds after too many wrong keys.
pub const LOCKOUT: Duration = Duration::from_secs(10);

/// Something diagnostics can change in an ECU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    /// The speed at which the body module locks the doors (km/h).
    AutoLockKph,
    /// Whether the network key can be read without unlocking (1), as it left
    /// the factory, or only by an unlocked tester (0).
    KeyReadout,
}

impl Setting {
    fn allows(self, value: u8) -> bool {
        match self {
            Self::AutoLockKph => (5..=120).contains(&value),
            Self::KeyReadout => value <= 1,
        }
    }
}

/// Where the value behind a data identifier comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum DidSource {
    Vin,
    Text(String),
    /// A live reading, as `bytes` big-endian bytes of `(value - offset) / scale`.
    Live {
        semantic: Semantic,
        bytes: usize,
        scale: f64,
        offset: f64,
    },
    /// The key the car's ECUs authenticate messages with. Meant for the factory.
    NetworkKey,
    /// Where the network key was before a software update took it out. To a tester
    /// it isn't there.
    RemovedKey,
    /// One byte, writable.
    Setting(Setting),
}

/// A job an ECU does when told to with RoutineControl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routine {
    /// Draw a new network key and give it to every ECU.
    RotateNetworkKey,
}

/// For each way to the network key, whether the last to try it was refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRefusals {
    pub by_data_id: bool,
    pub by_address: bool,
}

/// How a key follows from a seed. Deliberately weak, like many early ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyAlgorithm {
    /// Rotate the seed left this far...
    pub rotate: u32,
    /// ...then XOR it with this.
    pub xor: u16,
}

impl KeyAlgorithm {
    pub fn key(self, seed: u16) -> u16 {
        seed.rotate_left(self.rotate) ^ self.xor
    }
}

/// A stretch of an ECU's memory, readable with ReadMemoryByAddress. The bytes
/// come from a [`DidSource`], so a region can expose the same secret a data
/// identifier does — reached a different way.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryRegion {
    pub start: u32,
    pub source: DidSource,
}

/// The most bytes one ReadMemoryByAddress request returns.
pub const MAX_MEMORY_READ: u32 = 255;

/// One ECU's diagnostic interface in a make's layout.
#[derive(Clone, Debug, PartialEq)]
pub struct DiagSpec {
    pub ecu: EcuKind,
    pub request: CanId,
    pub response: CanId,
    pub dids: Vec<(u16, DidSource)>,
    /// Memory ReadMemoryByAddress can reach. Empty on most ECUs.
    pub memory: Vec<MemoryRegion>,
    /// Routines RoutineControl can start. Empty on most ECUs.
    pub routines: Vec<(u16, Routine)>,
    /// Where it takes new software, if it does.
    pub firmware: Option<FirmwareRegion>,
    pub key: KeyAlgorithm,
}

impl DiagSpec {
    /// New software: it reports that version, and the key and the setting that guarded
    /// it are gone.
    pub(crate) fn update_software(&mut self, version: &str) {
        self.dids.retain(|(_, s)| *s != DidSource::Setting(Setting::KeyReadout));
        for (number, source) in &mut self.dids {
            if *number == did::SOFTWARE_VERSION {
                *source = DidSource::Text(version.into());
            }
        }
        let sources = self.dids.iter_mut().map(|(_, s)| s).chain(self.memory.iter_mut().map(|r| &mut r.source));
        for source in sources.filter(|s| **s == DidSource::NetworkKey) {
            *source = DidSource::RemovedKey;
        }
    }
}

/// What an ECU's handling of a request can see and touch.
pub(crate) struct Context<'a> {
    pub spec: &'a DiagSpec,
    pub ecu: &'a mut dyn Ecu,
    pub state: &'a VehicleState,
    pub vin: &'a str,
    pub key: &'a [u8; 16],
    pub rng: &'a mut SimRng,
    /// Set to the routine that was started, for the car to carry out.
    pub started: Option<Routine>,
    pub key_refusals: &'a mut KeyRefusals,
    /// Set to the version of the software that was installed, for the car to switch to.
    pub installed: Option<String>,
}

/// The longest TransferData request an ECU takes, with its two bytes of header.
const MAX_BLOCK: usize = 130;

/// New software on its way in. The old one runs until it's complete and checked.
#[derive(Clone, Debug)]
struct Download {
    size: usize,
    data: Vec<u8>,
    /// The number of the last block received.
    block: u8,
}

#[derive(Clone, Debug)]
pub struct DiagServer {
    link: IsoTpLink,
    session: Session,
    unlocked: bool,
    seed: Option<u16>,
    failures: u8,
    locked_out_until: Option<SimTime>,
    last_request: SimTime,
    download: Option<Download>,
}

impl DiagServer {
    pub(crate) fn new(spec: &DiagSpec, fd: bool) -> Self {
        let config = IsoTpConfig { padding: Some(0xAA), fd, ..IsoTpConfig::new(spec.response, spec.request) };
        Self {
            link: IsoTpLink::new(config),
            session: Session::Default,
            unlocked: false,
            seed: None,
            failures: 0,
            locked_out_until: None,
            last_request: SimTime::ZERO,
            download: None,
        }
    }

    pub fn session(&self) -> Session {
        self.session
    }

    pub fn unlocked(&self) -> bool {
        self.unlocked
    }

    fn enter(&mut self, session: Session) {
        self.session = session;
        self.unlocked = false;
        self.seed = None;
        self.download = None;
    }

    /// Takes a frame from the ECU's bus.
    pub(crate) fn on_frame(&mut self, frame: &CanFrame, now: SimTime, ctx: &mut Context) {
        let functional = frame.id() == CanId::Standard(FUNCTIONAL_ID);
        let request = if functional {
            // Only a single frame can go to everyone: who'd send the flow control?
            match Pdu::parse(frame.data()) {
                Some(Pdu::Single(data)) => data.to_vec(),
                _ => return,
            }
        } else {
            match self.link.on_frame(frame, now) {
                Some(Ok(request)) => request,
                _ => return,
            }
        };
        self.last_request = now;
        let service = request[0];
        let response = match self.handle(&request, now, ctx) {
            Ok(response) => response,
            Err(nrc) if functional && nrc.silent_if_functional() => None,
            Err(nrc) => Some(uds::negative(service, nrc)),
        };
        if let Some(response) = response {
            // Busy means the tester didn't wait for the last answer: drop this one.
            let _ = self.link.send(&response, now);
        }
    }

    /// Runs timers, and appends the frames that are due to `out`.
    pub(crate) fn poll(&mut self, now: SimTime, out: &mut Vec<CanFrame>) {
        if self.session != Session::Default && now - self.last_request > SESSION_TIMEOUT {
            self.enter(Session::Default);
        }
        let _ = self.link.poll(now, out); // a tester that went away is no concern of ours
    }

    /// `Ok(None)` means "worked, and the tester asked for silence".
    fn handle(&mut self, request: &[u8], now: SimTime, ctx: &mut Context) -> Result<Option<Vec<u8>>, Nrc> {
        let (service, body) = (request[0], &request[1..]);
        match service {
            sid::SESSION_CONTROL => {
                let &[sub] = body else { return Err(Nrc::IncorrectLength) };
                let code = sub & !SUPPRESS_RESPONSE;
                let session = Session::from_code(code).ok_or(Nrc::SubFunctionNotSupported)?;
                self.enter(session);
                // How long to wait for answers: 50 ms, or 5 s if told "pending".
                Ok((sub == code).then(|| vec![0x50, code, 0x00, 0x32, 0x01, 0xF4]))
            }
            sid::TESTER_PRESENT => match body {
                [0] => Ok(Some(vec![0x7E, 0])),
                [SUPPRESS_RESPONSE] => Ok(None),
                [_] => Err(Nrc::SubFunctionNotSupported),
                _ => Err(Nrc::IncorrectLength),
            },
            sid::READ_DATA => self.read(body, ctx).map(Some),
            sid::READ_MEMORY => self.read_memory(body, ctx).map(Some),
            sid::SECURITY_ACCESS => self.security(body, now, ctx).map(Some),
            sid::WRITE_DATA => self.write(body, ctx).map(Some),
            sid::ROUTINE_CONTROL if !ctx.spec.routines.is_empty() => self.routine(body, ctx),
            sid::REQUEST_DOWNLOAD | sid::TRANSFER_DATA | sid::TRANSFER_EXIT if ctx.spec.firmware.is_some() => {
                if self.session != Session::Extended {
                    return Err(Nrc::ServiceNotSupportedInSession);
                }
                match service {
                    sid::REQUEST_DOWNLOAD => self.request_download(body, ctx),
                    sid::TRANSFER_DATA => self.transfer(body),
                    _ => self.transfer_exit(body, ctx),
                }
                .map(Some)
            }
            _ => Err(Nrc::ServiceNotSupported),
        }
    }

    fn request_download(&mut self, body: &[u8], ctx: &Context) -> Result<Vec<u8>, Nrc> {
        let (&format, place) = body.split_first().ok_or(Nrc::IncorrectLength)?;
        let (address, size) = uds::memory_address_and_size(place).ok_or(Nrc::IncorrectLength)?;
        if !self.unlocked {
            return Err(Nrc::SecurityAccessDenied);
        }
        // Neither compressed nor encrypted, and only where the software goes.
        if format != 0 || ctx.spec.firmware != Some(FirmwareRegion { address, size }) {
            return Err(Nrc::RequestOutOfRange);
        }
        self.download = Some(Download { size: size as usize, data: Vec::new(), block: 0 });
        let [hi, lo] = (MAX_BLOCK as u16).to_be_bytes();
        Ok(vec![sid::REQUEST_DOWNLOAD + sid::RESPONSE, 0x20, hi, lo])
    }

    fn transfer(&mut self, body: &[u8]) -> Result<Vec<u8>, Nrc> {
        let download = self.download.as_mut().ok_or(Nrc::RequestSequenceError)?;
        let (&block, data) = body.split_first().ok_or(Nrc::IncorrectLength)?;
        if data.is_empty() || data.len() + 2 > MAX_BLOCK {
            return Err(Nrc::IncorrectLength);
        }
        // The last block once more means our answer got lost: say it again.
        let repeated = block == download.block && !download.data.is_empty();
        if !repeated {
            if block != download.block.wrapping_add(1) {
                return Err(Nrc::WrongBlockSequenceCounter);
            }
            if download.data.len() + data.len() > download.size {
                return Err(Nrc::TransferDataSuspended);
            }
            download.data.extend(data);
            download.block = block;
        }
        Ok(vec![sid::TRANSFER_DATA + sid::RESPONSE, block])
    }

    /// Checks the new software and, if the maker signed it, restarts with it.
    fn transfer_exit(&mut self, body: &[u8], ctx: &mut Context) -> Result<Vec<u8>, Nrc> {
        if !body.is_empty() {
            return Err(Nrc::IncorrectLength);
        }
        let complete = |d: &mut Download| d.data.len() == d.size;
        let download = self.download.take_if(complete).ok_or(Nrc::RequestSequenceError)?;
        let version = verified_version(&download.data).ok_or(Nrc::GeneralProgrammingFailure)?;
        ctx.installed = Some(version);
        self.enter(Session::Default);
        Ok(vec![sid::TRANSFER_EXIT + sid::RESPONSE])
    }

    /// Whether the key stays behind the lock for this tester.
    fn withholds(&self, source: &DidSource, ctx: &Context) -> bool {
        *source == DidSource::NetworkKey && !self.unlocked && ctx.ecu.setting(Setting::KeyReadout) == Some(0)
    }

    fn read(&self, body: &[u8], ctx: &mut Context) -> Result<Vec<u8>, Nrc> {
        if body.is_empty() || body.len() % 2 != 0 {
            return Err(Nrc::IncorrectLength);
        }
        let mut out = vec![sid::READ_DATA + sid::RESPONSE];
        for id in body.chunks_exact(2) {
            let number = u16::from_be_bytes([id[0], id[1]]);
            let value = if number == did::ACTIVE_SESSION {
                vec![self.session as u8]
            } else {
                let Some((_, source)) = ctx.spec.dids.iter().find(|(d, _)| *d == number) else { continue };
                if *source == DidSource::NetworkKey {
                    ctx.key_refusals.by_data_id = self.withholds(source, ctx);
                    if ctx.key_refusals.by_data_id {
                        return Err(Nrc::SecurityAccessDenied);
                    }
                }
                if *source == DidSource::RemovedKey {
                    ctx.key_refusals.by_data_id = true;
                    continue;
                }
                value_of(source, ctx)
            };
            out.extend(id);
            out.extend(value);
        }
        // Asking for several is fine as long as one of them exists.
        if out.len() > 1 { Ok(out) } else { Err(Nrc::RequestOutOfRange) }
    }

    /// ReadMemoryByAddress: like reading a data identifier, but by raw address.
    /// Open, like reading is, which is exactly how a secret in memory leaks.
    fn read_memory(&self, body: &[u8], ctx: &mut Context) -> Result<Vec<u8>, Nrc> {
        let (address, size) = uds::memory_address_and_size(body).ok_or(Nrc::IncorrectLength)?;
        if size == 0 || size > MAX_MEMORY_READ {
            return Err(Nrc::RequestOutOfRange);
        }
        for region in &ctx.spec.memory {
            let bytes = value_of(&region.source, ctx);
            let end = region.start + bytes.len() as u32;
            let last = address.checked_add(size).ok_or(Nrc::RequestOutOfRange)?;
            if address >= region.start && last <= end {
                if region.source == DidSource::NetworkKey {
                    ctx.key_refusals.by_address = self.withholds(&region.source, ctx);
                    if ctx.key_refusals.by_address {
                        return Err(Nrc::SecurityAccessDenied);
                    }
                }
                if region.source == DidSource::RemovedKey {
                    ctx.key_refusals.by_address = true;
                    break;
                }
                let from = (address - region.start) as usize;
                return Ok([&[sid::READ_MEMORY + sid::RESPONSE], &bytes[from..from + size as usize]].concat());
            }
        }
        Err(Nrc::RequestOutOfRange)
    }

    fn security(&mut self, body: &[u8], now: SimTime, ctx: &mut Context) -> Result<Vec<u8>, Nrc> {
        if self.session != Session::Extended {
            return Err(Nrc::ServiceNotSupportedInSession);
        }
        let ok = sid::SECURITY_ACCESS + sid::RESPONSE;
        let (&sub, data) = body.split_first().ok_or(Nrc::IncorrectLength)?;
        if !matches!(sub, 1 | 2) {
            return Err(Nrc::SubFunctionNotSupported);
        }
        if self.locked_out_until.is_some_and(|t| now < t) {
            return Err(Nrc::TimeDelayNotExpired);
        }
        self.locked_out_until = None;
        if sub == 1 {
            if !data.is_empty() {
                return Err(Nrc::IncorrectLength);
            }
            if self.unlocked {
                return Ok(vec![ok, 1, 0, 0]);
            }
            let seed = 1 + ctx.rng.below(0xFFFF) as u16; // zero would mean "already unlocked"
            self.seed = Some(seed);
            let [hi, lo] = seed.to_be_bytes();
            return Ok(vec![ok, 1, hi, lo]);
        }
        let &[hi, lo] = data else { return Err(Nrc::IncorrectLength) };
        // A seed is good for one try.
        let seed = self.seed.take().ok_or(Nrc::RequestSequenceError)?;
        if u16::from_be_bytes([hi, lo]) == ctx.spec.key.key(seed) {
            self.unlocked = true;
            self.failures = 0;
            return Ok(vec![ok, 2]);
        }
        self.failures += 1;
        if self.failures >= MAX_KEY_ATTEMPTS {
            self.failures = 0;
            self.locked_out_until = Some(now + LOCKOUT);
            return Err(Nrc::ExceededAttempts);
        }
        Err(Nrc::InvalidKey)
    }

    fn write(&self, body: &[u8], ctx: &mut Context) -> Result<Vec<u8>, Nrc> {
        if self.session != Session::Extended {
            return Err(Nrc::ServiceNotSupportedInSession);
        }
        let &[hi, lo, ref data @ ..] = body else { return Err(Nrc::IncorrectLength) };
        if data.is_empty() {
            return Err(Nrc::IncorrectLength);
        }
        let number = u16::from_be_bytes([hi, lo]);
        let source = ctx.spec.dids.iter().find(|(d, _)| *d == number).map(|(_, s)| s);
        let Some(&DidSource::Setting(setting)) = source else { return Err(Nrc::RequestOutOfRange) };
        if !self.unlocked {
            return Err(Nrc::SecurityAccessDenied);
        }
        let &[value] = data else { return Err(Nrc::IncorrectLength) };
        if !setting.allows(value) {
            return Err(Nrc::RequestOutOfRange);
        }
        ctx.ecu.set_setting(setting, value);
        Ok(vec![sid::WRITE_DATA + sid::RESPONSE, hi, lo])
    }

    /// RoutineControl. The routines here are over at once, so they can only be started.
    fn routine(&self, body: &[u8], ctx: &mut Context) -> Result<Option<Vec<u8>>, Nrc> {
        if self.session != Session::Extended {
            return Err(Nrc::ServiceNotSupportedInSession);
        }
        let &[sub, hi, lo] = body else { return Err(Nrc::IncorrectLength) };
        let action = sub & !SUPPRESS_RESPONSE;
        if action != routine::START {
            return Err(Nrc::SubFunctionNotSupported);
        }
        let number = u16::from_be_bytes([hi, lo]);
        let found = ctx.spec.routines.iter().find(|(n, _)| *n == number);
        let &(_, routine) = found.ok_or(Nrc::RequestOutOfRange)?;
        if !self.unlocked {
            return Err(Nrc::SecurityAccessDenied);
        }
        ctx.started = Some(routine);
        Ok((sub == action).then(|| vec![sid::ROUTINE_CONTROL + sid::RESPONSE, action, hi, lo]))
    }
}

fn value_of(source: &DidSource, ctx: &Context) -> Vec<u8> {
    match source {
        DidSource::Vin => ctx.vin.as_bytes().to_vec(),
        DidSource::NetworkKey => ctx.key.to_vec(),
        DidSource::RemovedKey => vec![0; ctx.key.len()],
        DidSource::Text(text) => text.as_bytes().to_vec(),
        &DidSource::Live { semantic, bytes, scale, offset } => {
            let max = ((1u64 << (8 * bytes)) - 1) as f64;
            let raw = ((ctx.ecu.signal_value(semantic, ctx.state) - offset) / scale).round().clamp(0.0, max);
            (raw as u64).to_be_bytes()[8 - bytes..].to_vec()
        }
        DidSource::Setting(s) => vec![ctx.ecu.setting(*s).unwrap_or(0)],
    }
}
