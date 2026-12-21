//! A parking assistant: a box somebody fitted later, like a [lockout](crate::lockout), that can
//! turn the wheel and press the pedals by itself.
//!
//! It says on one ID, twenty times a second, what the wheel and the pedals are doing. On the
//! next ID up it takes orders in exactly the same format, from anybody. That's its weakness:
//! whoever has worked out what it says also knows how to tell it what to do.
//!
//! The format is another in every car: where each value is in the 8 bytes, the byte order and
//! the scale of the wheel, and what the unused bytes hold. One byte says whether this is an
//! order. What the box says itself always has a 0 there, and an order needs a 1.
//!
//! It isn't strong. The driver's own foot on the brake beats its throttle, it never brakes so
//! hard that the wheels lock, and it only turns the wheel a little further than the driver has it.

use std::time::Duration;

use can_core::{BusEvent, CanFrame, CanId, NodeId, SimTime};

use crate::layout::VehicleLayout;
use crate::lockout::{free_ids, listens};
use crate::rng::SimRng;
use crate::state::VehicleState;

pub const ASSISTANT_NODE: NodeId = NodeId(0x303);
/// How often it speaks.
const SAYS_EVERY: Duration = Duration::from_millis(50);
/// How long it goes on doing what it was told.
pub const OBEYS_FOR: Duration = Duration::from_millis(200);
/// The most it does.
const MOST_STEERING_DEG: f64 = 90.0;
const MOST_BRAKE: f64 = 0.6;
/// The pedals are sent in half percents.
const PEDAL: f64 = 200.0;
/// How far the driver's foot has to be on the brake to beat its throttle.
const FOOT_ON_BRAKE: f64 = 0.05;

/// What it's told to do, or says that is done.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Order {
    /// Of the steering wheel, to the left. An order is added to what the driver does.
    pub steering_deg: f64,
    /// From 0 to 1.
    pub throttle: f64,
    pub brake: f64,
}

/// Where everything is in its 8 bytes.
#[derive(Clone, Debug, PartialEq)]
struct Format {
    /// The first of its two.
    steering: usize,
    big_endian: bool,
    /// Degrees for each count.
    scale: f64,
    throttle: usize,
    brake: usize,
    order: usize,
    counter: usize,
    filler: [(usize, u8); 2],
}

impl Format {
    fn new(rng: &mut SimRng) -> Self {
        // Seven things in any order. The first of them takes two bytes.
        let mut order: Vec<usize> = (0..7).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let mut at = [0; 7];
        let mut byte = 0;
        for thing in order {
            at[thing] = byte;
            byte += if thing == 0 { 2 } else { 1 };
        }
        Self {
            steering: at[0],
            big_endian: rng.below(2) == 0,
            scale: [0.05, 0.1, 0.25, 0.5][rng.below(4) as usize],
            throttle: at[1],
            brake: at[2],
            order: at[3],
            counter: at[4],
            // Never 0, which would look like the byte for orders.
            filler: [at[5], at[6]].map(|at| (at, 1 + rng.below(255) as u8)),
        }
    }

    fn write(&self, what: &Order, order: bool, count: u8) -> [u8; 8] {
        let mut data = [0; 8];
        let steering = (what.steering_deg / self.scale).round() as i16;
        let steering = if self.big_endian { steering.to_be_bytes() } else { steering.to_le_bytes() };
        data[self.steering..self.steering + 2].copy_from_slice(&steering);
        data[self.throttle] = (what.throttle * PEDAL).round() as u8;
        data[self.brake] = (what.brake * PEDAL).round() as u8;
        data[self.order] = order.into();
        data[self.counter] = count;
        for (at, value) in self.filler {
            data[at] = value;
        }
        data
    }

    /// What it's told to do, if this is an order. It doesn't look at the rest.
    fn read(&self, data: &[u8]) -> Option<Order> {
        if data.len() != 8 || data[self.order] != 1 {
            return None;
        }
        let steering = [data[self.steering], data[self.steering + 1]];
        let steering = if self.big_endian { i16::from_be_bytes(steering) } else { i16::from_le_bytes(steering) };
        Some(Order {
            steering_deg: (f64::from(steering) * self.scale).clamp(-MOST_STEERING_DEG, MOST_STEERING_DEG),
            throttle: (f64::from(data[self.throttle]) / PEDAL).min(1.0),
            brake: (f64::from(data[self.brake]) / PEDAL).min(MOST_BRAKE),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Assistant {
    says: CanId,
    format: Format,
    count: u8,
    next: SimTime,
    told: Option<(Order, SimTime)>,
}

impl Assistant {
    /// One for a car with this layout. Its IDs are free there, and none of `taken`.
    pub fn new(layout: &VehicleLayout, taken: &[CanId], seed: u64, now: SimTime) -> Self {
        let mut rng = SimRng::new(seed ^ 0xA551_57A7);
        let says = loop {
            let (id, _) = free_ids(layout, &mut rng, true);
            if !taken.contains(&id) && !taken.contains(&listens(id)) {
                break id;
            }
        };
        Self { says, format: Format::new(&mut rng), count: 0, next: now + SAYS_EVERY, told: None }
    }

    /// The ID it speaks on.
    pub fn id(&self) -> CanId {
        self.says
    }

    /// The frame that tells it to do something.
    pub fn order(&self, what: &Order) -> CanFrame {
        CanFrame::classic(listens(self.says), &self.format.write(what, true, 0)).expect("8 bytes")
    }

    pub(crate) fn update(&mut self, now: SimTime, state: &VehicleState) -> Option<(CanFrame, NodeId)> {
        if now < self.next {
            return None;
        }
        self.next = now + SAYS_EVERY;
        self.count = self.count.wrapping_add(1);
        let done = Order { steering_deg: state.steering_deg, throttle: state.throttle, brake: state.brake };
        let frame = CanFrame::classic(self.says, &self.format.write(&done, false, self.count));
        Some((frame.expect("8 bytes"), ASSISTANT_NODE))
    }

    pub(crate) fn on_event(&mut self, event: &BusEvent) {
        if event.frame.id() == listens(self.says) {
            if let Some(order) = self.format.read(event.frame.data()) {
                self.told = Some((order, event.timestamp));
            }
        }
    }

    /// What it's doing now, for somebody whose foot is this far on the brake.
    pub(crate) fn doing(&self, now: SimTime, brake: f64) -> Option<Order> {
        let (order, at) = self.told?;
        if now.saturating_duration_since(at) > OBEYS_FOR {
            return None;
        }
        Some(Order { throttle: if brake > FOOT_ON_BRAKE { 0.0 } else { order.throttle }, ..order })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_car_has_another_format_and_all_can_be_read_back() {
        let what = Order { steering_deg: -40.0, throttle: 0.35, brake: 0.5 };
        let mut seen = Vec::new();
        for seed in 0..50 {
            let format = Format::new(&mut SimRng::new(seed));
            assert_eq!(format.read(&format.write(&what, true, 9)), Some(what), "{format:?}");
            assert_eq!(format.read(&format.write(&what, false, 9)), None);
            assert!(!seen.contains(&format));
            seen.push(format);
        }
        let format = &seen[0];
        let wild = Order { steering_deg: 900.0 * format.scale, throttle: 1.0, brake: 1.0 };
        let read = format.read(&format.write(&wild, true, 0)).unwrap();
        assert!(read.steering_deg <= MOST_STEERING_DEG && read.brake <= MOST_BRAKE);
    }
}
