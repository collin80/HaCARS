//! Reports what the car visibly does, so you can see the effect of frames
//! sent from real tools: indicators, lights, locks, a lying cluster, and
//! frames receivers rejected.

use std::io::{self, Write};
use std::time::Duration;

use can_core::uds::Session;
use can_core::{NodeId, SimTime};
use vehicle_sim::ids::AlertKind;
use vehicle_sim::{EcuKind, GATEWAY_NODE, RejectReason, Vehicle};

/// An indicator counts as "blinking" while it has been lit within this window,
/// which spans the off phase.
const BLINK_HOLD: Duration = Duration::from_millis(800);
/// Report rejected frames at most this often, summarised.
const REJECT_REPORT_INTERVAL: Duration = Duration::from_millis(500);
/// How far the cluster may differ from the true speed before we call it out.
const CLUSTER_TOLERANCE_KPH: f64 = 3.0;

#[derive(Default)]
struct Blink {
    last_on: Option<SimTime>,
    blinking: bool,
}

impl Blink {
    /// Returns the new state if it changed.
    fn update(&mut self, lit: bool, now: SimTime) -> Option<bool> {
        if lit {
            self.last_on = Some(now);
        }
        let active = self.last_on.is_some_and(|t| now - t < BLINK_HOLD);
        (active != self.blinking).then(|| {
            self.blinking = active;
            active
        })
    }
}

#[derive(Default)]
pub struct Watcher {
    left: Blink,
    right: Blink,
    headlights: bool,
    locked: bool,
    cluster_lying: bool,
    /// Session and unlocked, per diagnostic ECU.
    diag: Vec<(Session, bool)>,
    alerts_reported: u64,
    rejections_reported: u64,
    last_reject_report: Option<SimTime>,
}

pub fn origin_name(origin: NodeId) -> String {
    match origin {
        NodeId::EXTERNAL => "vcan (real tools)".into(),
        NodeId::ATTACKER => "in-game tap".into(),
        GATEWAY_NODE => "the gateway".into(),
        other => EcuKind::ALL
            .into_iter()
            .find(|k| k.node_id() == other)
            .map_or_else(|| format!("node {}", other.0), |k| format!("the {} ECU", k.code())),
    }
}

fn reason_text(reason: RejectReason) -> &'static str {
    match reason {
        RejectReason::BadChecksum => "bad checksum",
        RejectReason::StaleCounter => "stale rolling counter",
        RejectReason::BadMac => "wrong authentication code",
        RejectReason::WrongLength => "wrong length",
    }
}

impl Watcher {
    pub fn report(&mut self, v: &Vehicle, out: &mut impl Write) -> io::Result<()> {
        let now = v.now();
        let o = v.outputs();
        let stamp = format!("[{:>9.3}]", now.as_secs_f64());
        let on_off = |b: bool| if b { "on" } else { "off" };

        if let Some(b) = self.left.update(o.left_indicator, now) {
            writeln!(out, "{stamp} left indicator {}", if b { "blinking" } else { "off" })?;
        }
        if let Some(b) = self.right.update(o.right_indicator, now) {
            writeln!(out, "{stamp} right indicator {}", if b { "blinking" } else { "off" })?;
        }
        if o.headlights != self.headlights {
            self.headlights = o.headlights;
            writeln!(out, "{stamp} headlights {}", on_off(o.headlights))?;
        }
        if o.doors_locked != self.locked {
            self.locked = o.doors_locked;
            writeln!(out, "{stamp} doors {}", if o.doors_locked { "locked" } else { "unlocked" })?;
        }

        for (i, (ecu, server)) in v.diagnostics().enumerate() {
            let is = (server.session(), server.unlocked());
            if self.diag.len() <= i {
                self.diag.push((Session::Default, false));
            }
            if self.diag[i] != is {
                self.diag[i] = is;
                let state = match is {
                    (Session::Default, _) => "back in the default session",
                    (Session::Extended, false) => "in an extended session",
                    (Session::Extended, true) => "unlocked",
                };
                writeln!(out, "{stamp} diagnostics: {} {state}", ecu.code())?;
            }
        }

        if let Some(ids) = v.ids() {
            let new = (ids.total() - self.alerts_reported) as usize;
            self.alerts_reported = ids.total();
            for a in ids.alerts().skip(ids.alerts().len().saturating_sub(new)) {
                let why = match a.kind {
                    AlertKind::TooFast => "sent too often",
                    AlertKind::Impostor => "only the gateway should send this here",
                    AlertKind::UnknownId => "IDs this bus doesn't use",
                    AlertKind::Diagnostics => "too many diagnostic frames",
                };
                let bus = &v.layout().buses[a.bus.index()].name;
                writeln!(out, "{stamp} INTRUSION ALERT: {} on the {bus} bus: {why} (limit {}/s)", a.id, a.limit)?;
            }
        }

        let actual = v.state().speed_kph();
        let lying = (o.cluster_speed_kph - actual).abs() > CLUSTER_TOLERANCE_KPH;
        if lying != self.cluster_lying {
            self.cluster_lying = lying;
            if lying {
                writeln!(
                    out,
                    "{stamp} instrument cluster shows {:.1} km/h, but the car is doing {actual:.1} km/h",
                    o.cluster_speed_kph
                )?;
            } else {
                writeln!(out, "{stamp} instrument cluster agrees with the real speed again")?;
            }
        }

        let stats = v.stats();
        let due = self.last_reject_report.is_none_or(|t| now - t >= REJECT_REPORT_INTERVAL);
        if stats.frames_rejected > self.rejections_reported && due {
            if let Some(r) = stats.last_rejection {
                let n = stats.frames_rejected - self.rejections_reported;
                let more = if n > 1 { format!(" ({n} frames since last report)") } else { String::new() };
                let bus = match &v.layout().buses[..] {
                    [_] => String::new(),
                    buses => format!(" on the {} bus", buses[r.bus.index()].name),
                };
                writeln!(
                    out,
                    "{stamp} receivers{bus} rejected {} from {}: {}{more}",
                    r.id,
                    origin_name(r.origin),
                    reason_text(r.reason)
                )?;
            }
            self.rejections_reported = stats.frames_rejected;
            self.last_reject_report = Some(now);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blink_detection_spans_off_phase() {
        let mut b = Blink::default();
        let t = SimTime::from_millis;
        assert_eq!(b.update(true, t(0)), Some(true));
        assert_eq!(b.update(false, t(400)), None, "off phase is still blinking");
        assert_eq!(b.update(true, t(700)), None);
        assert_eq!(b.update(false, t(1600)), Some(false));
    }

    #[test]
    fn names() {
        assert_eq!(origin_name(NodeId::EXTERNAL), "vcan (real tools)");
        assert_eq!(origin_name(EcuKind::Abs.node_id()), "the ABS ECU");
    }
}
