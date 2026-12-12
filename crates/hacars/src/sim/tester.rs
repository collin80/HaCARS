//! The player's diagnostic tester: sends UDS requests over ISO-TP on one bus
//! and collects the answers, like `isotpsend` and `isotprecv`.
//!
//! It lives on the simulation thread, because a long answer needs flow control
//! within a second. It only takes part in conversations it started: a
//! real tool on the bridge sends its own flow control.

use std::collections::VecDeque;
use std::time::Duration;

use can_core::isotp::{IsoTpConfig, IsoTpLink, Pdu};
use can_core::uds::{FUNCTIONAL_ID, REQUEST_BASE, RESPONSE_BASE, SUPPRESS_RESPONSE, sid};
use can_core::{CanFrame, CanId, SimTime};

/// The usual eight ECU addresses.
pub const ADDRESSES: u8 = 8;
const LOG_LEN: usize = 200;
/// How long after a request answers to it are picked up.
const LISTEN: Duration = Duration::from_secs(2);
/// No answer after this long is reported.
const PATIENCE: Duration = Duration::from_secs(1);
const KEEPALIVE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Request(Vec<u8>),
    Response(Vec<u8>),
    Problem(String),
}

/// A line of the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Debug)]
pub struct Tester {
    channels: Vec<Channel>,
    log: VecDeque<Exchange>,
    /// The request still unanswered, and when to give up on it.
    waiting: Option<(Target, SimTime)>,
    keepalive: Option<(Target, SimTime)>,
    ready: Vec<CanFrame>,
}

impl Default for Tester {
    fn default() -> Self {
        let channel = |n| {
            let (tx, rx) = (REQUEST_BASE + n, RESPONSE_BASE + n);
            let config = IsoTpConfig { padding: Some(0), ..IsoTpConfig::new(CanId::Standard(tx), CanId::Standard(rx)) };
            Channel { link: IsoTpLink::new(config), listening_until: SimTime::ZERO }
        };
        Self {
            channels: (0..u16::from(ADDRESSES)).map(channel).collect(),
            log: VecDeque::new(),
            waiting: None,
            keepalive: None,
            ready: Vec::new(),
        }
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
        self.keepalive.is_some() || self.channels.iter().any(|c| now < c.listening_until)
    }

    pub fn request(&mut self, target: Target, payload: &[u8], now: SimTime) {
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
        {
            // Not logged: it would bury everything else. If the link is busy, so is the session.
            let _ = self.send(target, &[sid::TESTER_PRESENT, SUPPRESS_RESPONSE], now);
            self.keepalive = Some((target, now + KEEPALIVE));
        }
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
