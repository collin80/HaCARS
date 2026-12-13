//! An intrusion detection system (IDS) in the gateway.
//!
//! It knows how often each message is normally sent, and raises an alert when
//! one comes too often. It never looks at what a frame says, and it only
//! watches: nothing is blocked.
//!
//! For every ID on every bus it counts frames over the last second:
//! - a message sent on that bus may exceed its normal rate a little
//!   ([`IdsSpec::tolerance`] and [`IdsSpec::slack`]);
//! - a message that only the gateway puts there should never come from anyone
//!   else, so just the slack is allowed;
//! - so too for IDs the car doesn't use, all counted together, or a sweep
//!   through every ID would go unnoticed;
//! - diagnostics have no normal rate, only a limit ([`IdsSpec::diagnostic_limit`]).
//!
//! So a flood is caught within a second, and a few well-chosen frames are not.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use can_core::uds::FUNCTIONAL_ID;
use can_core::{BusEvent, BusId, CanId, SimTime};

use crate::layout::{GATEWAY_NODE, VehicleLayout};

pub const WINDOW: Duration = Duration::from_secs(1);
/// The same trouble isn't reported again until it has stopped for this long.
pub const REARM: Duration = Duration::from_secs(5);
const ALERTS_KEPT: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IdsSpec {
    /// How far over its normal rate a message may go (0.2: 20 % more).
    pub tolerance: f64,
    /// Frames per second allowed on top of that.
    pub slack: usize,
    /// Frames per second allowed on each diagnostic ID.
    pub diagnostic_limit: usize,
}

impl Default for IdsSpec {
    fn default() -> Self {
        Self { tolerance: 0.2, slack: 2, diagnostic_limit: 30 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertKind {
    /// A message came more often than its sender sends it.
    TooFast,
    /// A message only the gateway should send here came from someone else.
    Impostor,
    /// IDs this car doesn't use on this bus.
    UnknownId,
    /// Diagnostics at a pace no workshop needs.
    Diagnostics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub at: SimTime,
    pub bus: BusId,
    /// The frame that went over the limit.
    pub id: CanId,
    pub kind: AlertKind,
    /// Frames per second allowed.
    pub limit: usize,
}

#[derive(Clone, Debug)]
struct Counter {
    kind: AlertKind,
    limit: usize,
    /// When the last `limit` frames came, oldest first.
    recent: VecDeque<SimTime>,
    last_over: Option<SimTime>,
}

#[derive(Clone, Debug)]
pub struct Ids {
    spec: IdsSpec,
    /// Unknown IDs share the `None` counter of their bus.
    counters: BTreeMap<(BusId, Option<CanId>), Counter>,
    alerts: VecDeque<Alert>,
    total: u64,
}

impl Ids {
    pub(crate) fn new(spec: IdsSpec) -> Self {
        Self { spec, counters: BTreeMap::new(), alerts: VecDeque::new(), total: 0 }
    }

    /// The latest alerts, oldest first.
    pub fn alerts(&self) -> impl ExactSizeIterator<Item = &Alert> + DoubleEndedIterator {
        self.alerts.iter()
    }

    /// Alerts raised since the car was built.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// Takes every frame on every bus.
    pub(crate) fn watch(&mut self, event: &BusEvent, layout: &VehicleLayout) {
        if event.origin == GATEWAY_NODE {
            return; // our own copies
        }
        let (bus, id, now) = (event.bus, event.frame.id(), event.timestamp);
        let (kind, limit) = judge(&self.spec, layout, bus, id);
        let key = (bus, (kind != AlertKind::UnknownId).then_some(id));
        let counter = self.counters.entry(key).or_insert_with(|| Counter {
            kind,
            limit,
            recent: VecDeque::with_capacity(limit + 1),
            last_over: None,
        });

        let over = counter.recent.len() >= counter.limit && counter.recent.front().is_none_or(|&t| now - t < WINDOW);
        counter.recent.push_back(now);
        if counter.recent.len() > counter.limit {
            counter.recent.pop_front();
        }
        if !over {
            return;
        }
        let fresh = counter.last_over.is_none_or(|t| now - t > REARM);
        counter.last_over = Some(now);
        if fresh {
            self.total += 1;
            if self.alerts.len() == ALERTS_KEPT {
                self.alerts.pop_front();
            }
            self.alerts.push_back(Alert { at: now, bus, id, kind: counter.kind, limit: counter.limit });
        }
    }
}

/// What kind of trouble too much of `id` on `bus` would be, and how much is too much.
fn judge(spec: &IdsSpec, layout: &VehicleLayout, bus: BusId, id: CanId) -> (AlertKind, usize) {
    let diagnostic = id == CanId::Standard(FUNCTIONAL_ID) && !layout.diag.is_empty()
        || layout.diag.iter().any(|d| d.request == id || d.response == id);
    if diagnostic {
        return (AlertKind::Diagnostics, spec.diagnostic_limit);
    }
    match layout.message_index(id).map(|i| &layout.messages[i]) {
        Some(m) if layout.bus_of(m.sender) == Some(bus) => {
            let normal = WINDOW.as_secs_f64() / m.period.as_secs_f64();
            (AlertKind::TooFast, (normal * (1.0 + spec.tolerance)).ceil() as usize + spec.slack)
        }
        Some(m) if layout.carried_on(m, bus) => (AlertKind::Impostor, spec.slack),
        _ => (AlertKind::UnknownId, spec.slack),
    }
}
