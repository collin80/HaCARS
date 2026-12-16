//! A workshop's diagnostic tester, connected to a mission's car through its radio.
//!
//! Every so often it unlocks the body module and reads a setting, the way a
//! mechanic's laptop would. Anyone listening can watch the seed and the key go
//! by. It waits while the player is using diagnostics themselves.
//!
//! Some of the visits aren't the workshop's. Somebody else makes the same ones
//! with another tool, and only the filler bytes tell (see `docs/STORY.md`).

use std::time::Duration;

use can_core::isotp::{IsoTpConfig, IsoTpLink};
use can_core::uds::{Session, sid};
use can_core::{BusEvent, BusId, NodeId, SimTime};
use vehicle_sim::diag::{DidSource, KeyAlgorithm, Setting};
use vehicle_sim::{EcuKind, Vehicle};

const WORKSHOP: NodeId = NodeId(0x200);
const FIRST_VISIT: Duration = Duration::from_secs(4);
const INTERVAL: Duration = Duration::from_secs(15);
/// A human-ish pause between one answer and the next request.
const PAUSE: Duration = Duration::from_millis(40);
const PATIENCE: Duration = Duration::from_millis(500);
/// What each tool fills its frames up with.
const WORKSHOP_FILLER: u8 = 0x00;
const STRANGER_FILLER: u8 = 0x5A;

/// Who makes this visit, counted from 0: the second, and every third after it,
/// is the stranger's.
fn filler(visit: u32) -> u8 {
    if visit % 3 == 1 { STRANGER_FILLER } else { WORKSHOP_FILLER }
}

pub struct Workshop {
    /// The radio's bus. The gateway passes requests only to the bus of the ECU
    /// they're for, so this is the one other place to overhear them.
    bus: BusId,
    link: IsoTpLink,
    key: KeyAlgorithm,
    /// The setting it checks: where the doors lock.
    setting: u16,
    /// The next request, and when to send it.
    next: Option<(Vec<u8>, SimTime)>,
    /// When to give up on an answer.
    deadline: Option<SimTime>,
    next_visit: SimTime,
    visits: u32,
}

impl Workshop {
    /// `None` if the car has no radio, or its body module doesn't do diagnostics.
    pub fn new(vehicle: &Vehicle) -> Option<Self> {
        let spec = vehicle.layout().diag.iter().find(|d| d.ecu == EcuKind::Body)?;
        let locks = |source: &DidSource| matches!(source, DidSource::Setting(Setting::AutoLockKph));
        let setting = spec.dids.iter().find(|(_, source)| locks(source))?.0;
        let bus = vehicle.layout().bus_of(EcuKind::Infotainment)?;
        let config = IsoTpConfig { padding: Some(filler(0)), ..IsoTpConfig::new(spec.request, spec.response) };
        Some(Self {
            bus,
            link: IsoTpLink::new(config),
            key: spec.key,
            setting,
            next: None,
            deadline: None,
            next_visit: vehicle.now() + FIRST_VISIT,
            visits: 0,
        })
    }

    /// Sends what's due. Won't start a visit while the player is `busy` with diagnostics.
    pub fn poll(&mut self, vehicle: &mut Vehicle, busy: bool) {
        let now = vehicle.now();
        if now >= self.next_visit {
            let in_use = vehicle.diagnostics().any(|(_, s)| s.session() != Session::Default);
            if !busy && !in_use {
                let padding = Some(filler(self.visits));
                self.link = IsoTpLink::new(IsoTpConfig { padding, ..self.link.config() });
                self.visits += 1;
                self.next = Some((vec![sid::SESSION_CONTROL, Session::Extended as u8], now));
                self.next_visit = now + INTERVAL;
            }
        }
        if self.deadline.is_some_and(|d| now > d) {
            self.deadline = None; // no answer: leave it until the next visit
        }
        if let Some((request, _)) = self.next.take_if(|(_, at)| now >= *at) {
            let _ = self.link.send(&request, now);
            self.deadline = Some(now + PATIENCE);
        }
        let mut frames = Vec::new();
        let _ = self.link.poll(now, &mut frames);
        for f in frames {
            vehicle.inject_from(self.bus, f, WORKSHOP);
        }
    }

    pub fn listen(&mut self, event: &BusEvent) {
        if event.bus != self.bus || self.deadline.is_none() {
            return;
        }
        let Some(Ok(answer)) = self.link.on_frame(&event.frame, event.timestamp) else { return };
        self.deadline = None;
        let request = match answer[..] {
            [0x50, 3, ..] => vec![sid::SECURITY_ACCESS, 1],
            [0x67, 1, hi, lo] => {
                let [hi, lo] = self.key.key(u16::from_be_bytes([hi, lo])).to_be_bytes();
                vec![sid::SECURITY_ACCESS, 2, hi, lo]
            }
            [0x67, 2] => {
                let [hi, lo] = self.setting.to_be_bytes();
                vec![sid::READ_DATA, hi, lo]
            }
            [0x62, ..] => vec![sid::SESSION_CONTROL, Session::Default as u8],
            _ => return, // done, or refused
        };
        self.next = Some((request, event.timestamp + PAUSE));
    }
}
