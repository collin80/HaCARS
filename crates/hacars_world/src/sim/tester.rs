//! The player's diagnostic tester: sends UDS requests over ISO-TP on one bus
//! and collects the answers, like `isotpsend` and `isotprecv`.
//!
//! It lives on the simulation thread, because a long answer needs flow control
//! within a second. It only takes part in conversations it started: a
//! real tool on the bridge sends its own flow control.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::time::Duration;

use can_core::isotp::{IsoTpConfig, IsoTpLink, Pdu};
use can_core::uds::{
    FUNCTIONAL_ID, REQUEST_BASE, RESPONSE_BASE, SUPPRESS_RESPONSE, download_request, read_request, sid,
    transfer_request,
};
use can_core::{CanFrame, CanId, SimTime};

/// The usual eight ECU addresses.
pub const ADDRESSES: u8 = 8;
const LOG_LEN: usize = 200;
/// How long after a request answers to it are picked up.
const LISTEN: Duration = Duration::from_secs(2);
/// No answer after this long is reported.
const PATIENCE: Duration = Duration::from_secs(1);
const KEEPALIVE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    /// One ECU: 0 is 7E0, answering on 7E8.
    Ecu(u8),
    /// All of them, on 7DF.
    Everyone,
}

impl Target {
    pub fn id(self) -> CanId {
        CanId::Standard(match self {
            Self::Ecu(n) => REQUEST_BASE + u16::from(n),
            Self::Everyone => FUNCTIONAL_ID,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Entry {
    Request(Vec<u8>),
    Response(Vec<u8>),
    Problem(String),
    /// What a scan is doing.
    Note(String),
}

/// A line of the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exchange {
    pub at: SimTime,
    pub id: CanId,
    pub entry: Entry,
}

#[derive(Debug)]
struct Channel {
    link: IsoTpLink,
    listening_until: SimTime,
}

/// Reads one data ID after another and logs only those that exist.
#[derive(Debug)]
struct Scan {
    ecu: u8,
    left: RangeInclusive<u16>,
    /// When the one being read was asked for.
    asked: Option<SimTime>,
    found: usize,
}

/// Sends an ECU new software: RequestDownload, the blocks, and TransferExit. The
/// blocks aren't logged, only how it went.
#[derive(Debug)]
struct Flash {
    ecu: u8,
    image: Vec<u8>,
    /// How much of it one block holds. The ECU says so in its first answer.
    block_len: usize,
    /// How many bytes it has confirmed.
    done: usize,
    /// The number of the last block sent.
    block: u8,
    next: Vec<u8>,
    /// When `next` was sent.
    asked: Option<SimTime>,
}

impl Flash {
    /// Takes an answer and prepares the next request. `Ok(true)` when finished.
    fn answered(&mut self, answer: &[u8]) -> Result<bool, ()> {
        match *answer {
            [0x74, 0x20, hi, lo] if self.block_len == 0 => {
                self.block_len =
                    usize::from(u16::from_be_bytes([hi, lo])).checked_sub(2).filter(|&n| n > 0).ok_or(())?;
            }
            [0x76, block] if block == self.block && self.done < self.image.len() => {
                self.done = (self.done + self.block_len).min(self.image.len());
            }
            [0x77, ..] => return Ok(true),
            _ => return Err(()),
        }
        self.next = if self.done < self.image.len() {
            self.block = self.block.wrapping_add(1);
            let end = (self.done + self.block_len).min(self.image.len());
            transfer_request(self.block, &self.image[self.done..end])
        } else {
            vec![sid::TRANSFER_EXIT]
        };
        self.asked = None;
        Ok(false)
    }
}

#[derive(Debug)]
pub struct Tester {
    channels: Vec<Channel>,
    log: VecDeque<Exchange>,
    /// The request still unanswered, and when to give up on it.
    waiting: Option<(Target, SimTime)>,
    keepalive: Option<(Target, SimTime)>,
    scan: Option<Scan>,
    flash: Option<Flash>,
    ready: Vec<CanFrame>,
}

impl Tester {
    /// A tester for one bus. `fd` makes its requests CAN FD, for an FD bus.
    pub fn new(fd: bool) -> Self {
        let channel = |n| {
            let (tx, rx) = (REQUEST_BASE + n, RESPONSE_BASE + n);
            let config =
                IsoTpConfig { padding: Some(0), fd, ..IsoTpConfig::new(CanId::Standard(tx), CanId::Standard(rx)) };
            Channel { link: IsoTpLink::new(config), listening_until: SimTime::ZERO }
        };
        Self {
            channels: (0..u16::from(ADDRESSES)).map(channel).collect(),
            log: VecDeque::new(),
            waiting: None,
            keepalive: None,
            scan: None,
            flash: None,
            ready: Vec::new(),
        }
    }
}

impl Default for Tester {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Tester {
    pub fn log(&self) -> impl Iterator<Item = &Exchange> {
        self.log.iter()
    }

    pub fn clear_log(&mut self) {
        self.log.clear();
    }

    /// Whose session is being kept alive.
    pub fn keeping_alive(&self) -> Option<Target> {
        self.keepalive.map(|(t, _)| t)
    }

    /// Whether it has nothing to say unasked.
    pub fn idle(&self) -> bool {
        self.keepalive.is_none() && self.scan.is_none() && self.flash.is_none()
    }

    pub fn set_keepalive(&mut self, target: Option<Target>, now: SimTime) {
        self.keepalive = target.map(|t| (t, now));
    }

    fn note(&mut self, at: SimTime, id: CanId, entry: Entry) {
        if self.log.len() == LOG_LEN {
            self.log.pop_front();
        }
        self.log.push_back(Exchange { at, id, entry });
    }

    /// Whether the player is in the middle of something.
    pub fn busy(&self, now: SimTime) -> bool {
        !self.idle() || self.channels.iter().any(|c| now < c.listening_until)
    }

    /// Starts reading every data ID in `range` from one ECU.
    pub fn scan(&mut self, ecu: u8, range: RangeInclusive<u16>, now: SimTime) {
        let text = format!("looking for data IDs {:04X} to {:04X}", range.start(), range.end());
        self.stop_flash(now, "update stopped");
        self.note(now, Target::Ecu(ecu).id(), Entry::Note(text));
        self.waiting = None;
        self.scan = Some(Scan { ecu, left: range, asked: None, found: 0 });
    }

    fn stop_scan(&mut self, now: SimTime, why: &str) {
        if let Some(scan) = self.scan.take() {
            let text = format!("{why}, {} found", scan.found);
            self.note(now, Target::Ecu(scan.ecu).id(), Entry::Note(text));
        }
    }

    fn poll_scan(&mut self, now: SimTime) {
        let Some(scan) = &mut self.scan else { return };
        if let Some(asked) = scan.asked {
            if now > asked + PATIENCE {
                self.stop_scan(now, "no answer, scan stopped");
            }
            return;
        }
        let ecu = scan.ecu;
        let Some(next) = scan.left.next() else {
            self.stop_scan(now, "scan finished");
            return;
        };
        scan.asked = Some(now);
        if let Err(why) = self.send(Target::Ecu(ecu), &read_request(next), now) {
            self.stop_scan(now, &format!("scan stopped: {why}"));
        }
    }

    /// Starts sending one ECU the software in `image`, to be written at `address`.
    pub fn flash(&mut self, ecu: u8, address: u32, image: Vec<u8>, now: SimTime) {
        self.stop_scan(now, "scan stopped");
        self.stop_flash(now, "update stopped");
        self.waiting = None;
        let next = download_request(address, image.len() as u32);
        self.note(now, Target::Ecu(ecu).id(), Entry::Request(next.clone()));
        self.flash = Some(Flash { ecu, image, block_len: 0, done: 0, block: 0, next, asked: None });
    }

    fn stop_flash(&mut self, now: SimTime, why: &str) {
        if let Some(flash) = self.flash.take() {
            let text = format!("{why} after {} of {} bytes", flash.done, flash.image.len());
            self.note(now, Target::Ecu(flash.ecu).id(), Entry::Note(text));
        }
    }

    fn poll_flash(&mut self, now: SimTime) {
        let Some(flash) = &mut self.flash else { return };
        if let Some(asked) = flash.asked {
            if now > asked + PATIENCE {
                self.stop_flash(now, "no answer, update stopped");
            }
            return;
        }
        flash.asked = Some(now);
        let (target, request) = (Target::Ecu(flash.ecu), flash.next.clone());
        if let Err(why) = self.send(target, &request, now) {
            self.stop_flash(now, &format!("update stopped: {why}"));
        } else if request[0] == sid::TRANSFER_EXIT {
            self.note(now, target.id(), Entry::Request(request));
        }
    }

    /// Any other request ends a running scan or update.
    pub fn request(&mut self, target: Target, payload: &[u8], now: SimTime) {
        self.stop_scan(now, "scan stopped");
        self.stop_flash(now, "update stopped");
        self.note(now, target.id(), Entry::Request(payload.to_vec()));
        if let Err(why) = self.send(target, payload, now) {
            self.note(now, target.id(), Entry::Problem(why));
            return;
        }
        let quiet =
            matches!(payload, [sid::SESSION_CONTROL | sid::TESTER_PRESENT, sub, ..] if sub & SUPPRESS_RESPONSE != 0);
        self.waiting = (!quiet).then_some((target, now + PATIENCE));
    }

    fn send(&mut self, target: Target, payload: &[u8], now: SimTime) -> Result<(), String> {
        match target {
            Target::Ecu(n) => {
                let channel = self.channels.get_mut(usize::from(n)).ok_or("no such address")?;
                channel.link.send(payload, now).map_err(|e| e.to_string())?;
                channel.listening_until = now + LISTEN;
            }
            Target::Everyone => {
                if !(1..=7).contains(&payload.len()) {
                    return Err("a request to every ECU must fit in one frame (7 bytes)".into());
                }
                let mut data = [0; 8];
                data[0] = payload.len() as u8;
                data[1..=payload.len()].copy_from_slice(payload);
                self.ready.push(CanFrame::classic(target.id(), &data).expect("8 bytes"));
                for c in &mut self.channels {
                    c.listening_until = now + LISTEN;
                }
            }
        }
        Ok(())
    }

    /// Takes a frame seen on the bus.
    pub fn listen(&mut self, frame: &CanFrame, now: SimTime) {
        let Some(n) = frame.id().raw().checked_sub(u32::from(RESPONSE_BASE)).filter(|&n| n < u32::from(ADDRESSES))
        else {
            return;
        };
        let channel = &mut self.channels[n as usize];
        if now > channel.listening_until && !channel.link.active() {
            return;
        }
        let result = channel.link.on_frame(frame, now);
        let begun = matches!(Pdu::parse(frame.data()), Some(Pdu::First { .. }));
        if result.is_none() && !begun {
            return;
        }
        // An answer has begun or ended, so this ECU isn't silent.
        if self.waiting.is_some_and(|(t, _)| t == Target::Everyone || t == Target::Ecu(n as u8)) {
            self.waiting = None;
        }
        if let Some(scan) = self.scan.as_mut().filter(|s| u32::from(s.ecu) == n)
            && result.is_some()
        {
            scan.asked = None;
            if matches!(&result, Some(Ok(p)) if p.first() == Some(&sid::NEGATIVE)) {
                return; // no such ID
            }
            scan.found += 1;
        }
        let flash = self.flash.as_mut().filter(|f| u32::from(f.ecu) == n);
        if let (Some(flash), Some(Ok(answer))) = (flash, &result) {
            let first = flash.block_len == 0;
            let outcome = flash.answered(answer);
            let (size, block_len) = (flash.image.len(), flash.block_len);
            match outcome {
                Ok(false) if !first => return, // one more block, not worth a line
                Ok(false) => {
                    self.note(now, frame.id(), Entry::Response(answer.clone()));
                    let blocks = size.div_ceil(block_len);
                    let text = format!("sending {blocks} blocks of up to {block_len} bytes");
                    self.note(now, Target::Ecu(n as u8).id(), Entry::Note(text));
                }
                Ok(true) => {
                    self.flash = None;
                    self.note(now, frame.id(), Entry::Response(answer.clone()));
                    self.note(now, frame.id(), Entry::Note("update installed, the ECU has restarted".into()));
                }
                Err(()) => {
                    self.note(now, frame.id(), Entry::Response(answer.clone()));
                    self.stop_flash(now, "update refused");
                }
            }
            return;
        }
        match result {
            Some(Ok(payload)) => self.note(now, frame.id(), Entry::Response(payload)),
            Some(Err(e)) => self.note(now, frame.id(), Entry::Problem(e.to_string())),
            None => {}
        }
    }

    /// Appends the frames to send now to `out`.
    pub fn poll(&mut self, now: SimTime, out: &mut Vec<CanFrame>) {
        if let Some((target, due)) = self.keepalive
            && now >= due
            && self.flash.is_none()
        {
            // Not logged: it would bury everything else. If the link is busy, so is the session.
            let _ = self.send(target, &[sid::TESTER_PRESENT, SUPPRESS_RESPONSE], now);
            self.keepalive = Some((target, now + KEEPALIVE));
        }
        self.poll_scan(now);
        self.poll_flash(now);
        for i in 0..self.channels.len() {
            let link = &mut self.channels[i].link;
            let id = link.config().tx_id;
            if let Err(e) = link.poll(now, out) {
                self.waiting = None;
                self.note(now, id, Entry::Problem(e.to_string()));
            }
        }
        out.append(&mut self.ready);
        if let Some((target, deadline)) = self.waiting
            && now > deadline
        {
            self.waiting = None;
            self.note(now, target.id(), Entry::Problem("no answer".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use can_core::{BusId, NodeId};

    use super::*;
    use crate::sim::roads::RoadNetwork;
    use crate::sim::scenario::Scenario;
    use crate::sim::world::World;

    fn world() -> World {
        Scenario::Parked.build(&Arc::new(RoadNetwork::city(1)), 3, None, 5)
    }

    fn run(world: &mut World, ms: u32) {
        for _ in 0..ms {
            world.step(Duration::from_millis(1), &mut Vec::new());
        }
    }

    fn tester(world: &mut World) -> &mut Tester {
        &mut world.active_full_mut().unwrap().viewed_tx_mut().tester
    }

    fn answers(world: &mut World) -> Vec<(u32, Entry)> {
        tester(world).log().skip(1).map(|e| (e.id.raw(), e.entry.clone())).collect()
    }

    #[test]
    fn reads_the_vin_and_asks_everyone() {
        let mut w = world();
        let now = w.now();
        tester(&mut w).request(Target::Ecu(0), &[0x22, 0xF1, 0x90], now);
        run(&mut w, 50);
        let vin = w.active_full().unwrap().vehicle.vin().as_bytes().to_vec();
        assert_eq!(answers(&mut w), [(0x7E8, Entry::Response([&[0x62, 0xF1, 0x90], &vin[..]].concat()))]);

        // Two ECUs know the VIN, and their long answers overlap.
        tester(&mut w).clear_log();
        let now = w.now();
        tester(&mut w).request(Target::Everyone, &[0x22, 0xF1, 0x90], now);
        run(&mut w, 1500);
        let mut ids: Vec<u32> = answers(&mut w).iter().map(|(id, _)| *id).collect();
        ids.sort();
        assert_eq!(ids, [0x7E8, 0x7EB]);
    }

    #[test]
    fn silence_is_reported_unless_asked_for() {
        let mut w = world();
        let now = w.now();
        tester(&mut w).request(Target::Ecu(6), &[0x3E, 0], now);
        run(&mut w, 1100);
        assert_eq!(answers(&mut w), [(0x7E6, Entry::Problem("no answer".into()))]);
        tester(&mut w).clear_log();
        let now = w.now();
        tester(&mut w).request(Target::Ecu(0), &[0x3E, 0x80], now);
        run(&mut w, 1100);
        assert_eq!(answers(&mut w), []);
        tester(&mut w).clear_log();
        tester(&mut w).request(Target::Everyone, &[0; 8], now);
        assert!(matches!(answers(&mut w)[..], [(0x7DF, Entry::Problem(_))]));
    }

    #[test]
    fn keepalive_holds_the_session() {
        let mut w = world();
        let now = w.now();
        tester(&mut w).request(Target::Ecu(2), &[0x10, 3], now);
        tester(&mut w).set_keepalive(Some(Target::Ecu(2)), now);
        run(&mut w, 12_000);
        let session = |w: &World| w.active_full().unwrap().vehicle.diagnostics().nth(2).unwrap().1.session();
        assert_eq!(session(&w), can_core::uds::Session::Extended);
        assert_eq!(answers(&mut w).len(), 1, "keepalives aren't logged");
        tester(&mut w).set_keepalive(None, now);
        run(&mut w, 7_500);
        assert_eq!(session(&w), can_core::uds::Session::Default);
    }

    #[test]
    fn a_scan_stops_for_silence_and_for_other_requests() {
        let mut w = world();
        let now = w.now();
        tester(&mut w).scan(6, 0..=10, now);
        run(&mut w, 1100);
        assert!(tester(&mut w).idle());
        assert_eq!(answers(&mut w), [(0x7E6, Entry::Note("no answer, scan stopped, 0 found".into()))]);

        tester(&mut w).clear_log();
        let now = w.now();
        tester(&mut w).scan(0, 0x0100..=0x01FF, now);
        run(&mut w, 100);
        assert!(!tester(&mut w).idle());
        let found = |w: &mut World| answers(w).iter().filter(|(_, e)| matches!(e, Entry::Response(_))).count();
        assert_eq!(found(&mut w), 2, "{:?}", answers(&mut w));
        let now = w.now();
        tester(&mut w).request(Target::Ecu(1), &[0x22, 0xF1, 0x87], now);
        run(&mut w, 100);
        assert!(tester(&mut w).idle());
        assert_eq!(found(&mut w), 3);
    }

    /// `isotpsend` on the bridge is someone else's conversation.
    #[test]
    fn stays_out_of_other_testers_conversations() {
        let mut w = world();
        let request = CanFrame::classic(CanId::Standard(0x7E0), &[3, 0x22, 0xF1, 0x90]).unwrap();
        w.inject_active(BusId(0), request, NodeId::EXTERNAL);
        let mut out = Vec::new();
        for _ in 0..100 {
            w.step(Duration::from_millis(1), &mut out);
        }
        let on = |id| out.iter().filter(|(_, e)| e.frame.id().raw() == id).count();
        assert_eq!(on(0x7E8), 1, "the first frame, then the ECU waits");
        assert_eq!(on(0x7E0), 1, "no flow control from us");
        assert_eq!(tester(&mut w).log().count(), 0);
    }
}
