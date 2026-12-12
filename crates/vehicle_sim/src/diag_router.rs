//! The gateway's diagnostic relay between buses of different framing.
//!
//! On the Lanner the diagnostic ECUs sit on CAN FD buses, but the player can
//! tap the classic radio bus. The gateway can't simply copy a frame across:
//! an FD frame is illegal on a classic bus, and a classic multi-frame request
//! would be answered with FD frames that can't go back. So for each crossing
//! the router keeps a pair of ISO-TP links — one that speaks to the tester in
//! its bus's framing, one that speaks to the ECU in the other's — and relays
//! the reassembled UDS messages between them. Flow control stays on the bus it
//! belongs to, so neither side's acknowledgements ever cross.

use can_core::isotp::{IsoTpConfig, IsoTpLink};
use can_core::{BusId, CanFrame, CanId, SimTime};

use crate::layout::VehicleLayout;

/// One crossing conversation: a tester on one bus, an ECU on another, the two
/// buses differing in framing.
struct Relay {
    tester_bus: BusId,
    ecu_bus: BusId,
    /// Talks to the tester in its framing: receives requests, sends responses.
    tester_side: IsoTpLink,
    /// Talks to the ECU in its framing: sends requests, receives responses.
    ecu_side: IsoTpLink,
}

#[derive(Default)]
pub(crate) struct DiagRouter {
    relays: Vec<Relay>,
}

impl DiagRouter {
    pub(crate) fn new(layout: &VehicleLayout) -> Self {
        let mut relays = Vec::new();
        for d in &layout.diag {
            let Some(ecu_bus) = layout.bus_of(d.ecu) else { continue };
            let ecu_fd = layout.buses[ecu_bus.index()].fd;
            for (i, bus) in layout.buses.iter().enumerate() {
                let tester_bus = BusId(i as u8);
                if tester_bus == ecu_bus || bus.fd == ecu_fd {
                    continue; // same bus, or no framing boundary to cross
                }
                let link = |tx, rx, fd| {
                    IsoTpLink::new(IsoTpConfig { padding: Some(0xAA), fd, ..IsoTpConfig::new(tx, rx) })
                };
                relays.push(Relay {
                    tester_bus,
                    ecu_bus,
                    tester_side: link(d.response, d.request, bus.fd),
                    ecu_side: link(d.request, d.response, ecu_fd),
                });
            }
        }
        Self { relays }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.relays.is_empty()
    }

    /// Whether a relay carries this route's frames, so the gateway must not
    /// also copy them raw.
    pub(crate) fn handles(&self, from: BusId, to: BusId, id: CanId) -> bool {
        self.relays.iter().any(|r| {
            let between = (from == r.tester_bus && to == r.ecu_bus) || (from == r.ecu_bus && to == r.tester_bus);
            between && (id == r.tester_side.config().rx_id || id == r.tester_side.config().tx_id)
        })
    }

    /// Takes a frame seen on one bus and feeds it to whichever side of a relay
    /// is listening there. A completed message is handed to the other side.
    pub(crate) fn on_frame(&mut self, bus: BusId, frame: &CanFrame, now: SimTime) {
        let id = frame.id();
        for r in &mut self.relays {
            if bus == r.tester_bus && id == r.tester_side.config().rx_id {
                if let Some(Ok(request)) = r.tester_side.on_frame(frame, now) {
                    let _ = r.ecu_side.send(&request, now);
                }
            } else if bus == r.ecu_bus && id == r.ecu_side.config().rx_id {
                if let Some(Ok(response)) = r.ecu_side.on_frame(frame, now) {
                    let _ = r.tester_side.send(&response, now);
                }
            }
        }
    }

    /// Appends the frames each side owes, tagged with the bus they go on.
    pub(crate) fn poll(&mut self, now: SimTime, out: &mut Vec<(BusId, CanFrame)>) {
        let mut frames = Vec::new();
        for r in &mut self.relays {
            let _ = r.tester_side.poll(now, &mut frames);
            out.extend(frames.drain(..).map(|f| (r.tester_bus, f)));
            let _ = r.ecu_side.poll(now, &mut frames);
            out.extend(frames.drain(..).map(|f| (r.ecu_bus, f)));
        }
    }
}
