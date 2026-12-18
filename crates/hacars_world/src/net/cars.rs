//! The cars of an update, as they go over the network.
//!
//! Every update has all the cars in the world, 30 times a second, so they're sent as little as
//! can be. Each side of a connection remembers what was said last about each car ([`Known`]):
//!
//! - Its look and plate never change, and the street it's on only now and then. Those go in
//!   [`SentCars::details`], only when they're new.
//! - Its numbers (where it is, which way it faces, how fast it goes...) are counted in small
//!   units, and only the steps between one update and the next are sent. Postcard writes a
//!   number between -64 and 63 in one byte, so a step usually takes one. The first is the
//!   whole number, as it's a step from 0, and a car that jumps takes a few bytes more.
//!   The steps are taken from what the other side has, not from the true number, so rounding
//!   never adds up: the other side is never more than half a unit off.
//! - Its lamps and other switches go as the bits of one byte.

use std::f64::consts::{PI, TAU};
use std::io;

use serde::{Deserialize, Serialize};

use super::frames::{SentFrames, Streams};
use super::{QuickMap, ToClient};
use crate::link::Update;
use crate::sim::world::{CarId, CarLook, CarView, EngineView, HornView, KnockView, Lamps};

/// The cars of an update, as they're sent.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SentCars {
    /// Look, plate and place of the cars where one of them isn't what was sent last. A car
    /// that's new to the connection has all three.
    details: Vec<Details>,
    cars: Vec<SentCar>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Details {
    id: CarId,
    look: Option<CarLook>,
    plate: Option<String>,
    place: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SentCar {
    id: CarId,
    /// One bit for each of [`FLAGS`].
    flags: u8,
    /// How far each of its numbers has moved since the last update, in that number's units:
    /// see [`count`].
    steps: [i64; NUMBERS],
}

/// How many numbers a car has.
const NUMBERS: usize = 14;
/// Their units.
const CM: f64 = 0.01;
const MRAD: f64 = 0.001;
const KPH: f64 = 0.1;
/// Of a share between 0 and 1.
const SHARE: f64 = 0.004;
const RPM: f64 = 4.0;
/// Of the pull of a car without a real engine (m/s²).
const PULL: f64 = 0.05;
/// Angles that go round are counted in parts of a turn.
const HEADING_TURN: i64 = 8192;
const WHEEL_TURN: i64 = 256;
/// After how many units each of the numbers comes round again, or 0.
const PERIODS: [i64; NUMBERS] = [0, 0, 0, HEADING_TURN, 0, 0, WHEEL_TURN, 0, 0, 0, 0, 0, 0, 0];

/// The switches of a car, a bit each.
const FLAGS: [fn(&CarView) -> bool; 8] = [
    |c| c.lamps.head,
    |c| c.lamps.left,
    |c| c.lamps.right,
    |c| c.lamps.brake,
    |c| c.real_lamps,
    |c| c.tapped,
    |c| c.horn.sounding,
    |c| matches!(c.engine, EngineView::Real { .. }),
];

/// A car's numbers, in their units.
fn count(car: &CarView) -> [i64; NUMBERS] {
    // Every field, so that a new one can't be forgotten here.
    let CarView {
        id: _,
        x,
        y,
        z,
        slope,
        heading,
        road_wheel_angle,
        wheel_spin,
        lamps: _,
        real_lamps: _,
        engine,
        horn,
        knocks,
        tyre_slip,
        look: _,
        plate: _,
        tapped: _,
        speed_kph,
        place: _,
    } = car;
    let units = |v: f64, unit: f64| (v / unit).round() as i64;
    let turn = |angle: f64, parts: i64| units(angle, TAU / parts as f64).rem_euclid(parts);
    let (engine_a, engine_b) = match *engine {
        EngineView::Real { rpm, throttle } => (units(rpm, RPM), units(throttle, SHARE)),
        EngineView::Pulling(pull) => (units(pull, PULL), 0),
    };
    [
        units(*x, CM),
        units(*y, CM),
        units(*z, CM),
        turn(*heading, HEADING_TURN),
        units(*slope, MRAD),
        units(*road_wheel_angle, MRAD),
        turn(*wheel_spin, WHEEL_TURN),
        units(*speed_kph, KPH),
        units(f64::from(*tyre_slip), SHARE),
        engine_a,
        engine_b,
        i64::from(horn.honks),
        i64::from(knocks.count),
        units(f64::from(knocks.strength), CM),
    ]
}

/// What a side of a connection has of one car.
#[derive(Debug)]
struct Remembered {
    look: CarLook,
    plate: String,
    place: String,
    numbers: [i64; NUMBERS],
    /// The last update it was in.
    seen: u64,
}

/// What one side of a connection said or heard last about each car that's still there, and
/// about the bus traffic. Both sides change it in the same way, so a new connection starts
/// with an empty one.
#[derive(Debug, Default)]
pub(super) struct Known {
    cars: QuickMap<CarId, Remembered>,
    frames: Streams,
    /// Counts the updates, so that the cars that weren't in the last are forgotten.
    updates: u64,
}

impl Known {
    /// `update` as it's sent, with its cars and its frames apart.
    pub(super) fn pack(&mut self, mut update: Update) -> ToClient {
        let cars = self.send(&std::mem::take(&mut update.cars));
        let frames = self.frames.send(&std::mem::take(&mut update.events));
        ToClient::Update(Box::new(update), cars, frames)
    }

    /// The update that was sent, whole again.
    pub(super) fn unpack(&mut self, mut update: Box<Update>, cars: SentCars, frames: SentFrames) -> io::Result<Update> {
        update.cars = self.take(cars)?;
        update.events = self.frames.take(frames)?;
        Ok(*update)
    }

    /// The cars to send, with only what the other side doesn't know already.
    fn send(&mut self, cars: &[CarView]) -> SentCars {
        self.updates += 1;
        let update = self.updates;
        let mut details = Vec::new();
        let sent = cars
            .iter()
            .map(|car| {
                let known = match self.cars.get_mut(&car.id) {
                    Some(known) => {
                        let look = changed(&mut known.look, &car.look);
                        let plate = changed(&mut known.plate, &car.plate);
                        let place = changed(&mut known.place, &car.place);
                        if look.is_some() || plate.is_some() || place.is_some() {
                            details.push(Details { id: car.id, look, plate, place });
                        }
                        known
                    }
                    None => {
                        let (look, plate, place) = (car.look.clone(), car.plate.clone(), car.place.clone());
                        details.push(Details {
                            id: car.id,
                            look: Some(look.clone()),
                            plate: Some(plate.clone()),
                            place: Some(place.clone()),
                        });
                        self.cars.entry(car.id).or_insert(Remembered {
                            look,
                            plate,
                            place,
                            numbers: [0; NUMBERS],
                            seen: 0,
                        })
                    }
                };
                let now = count(car);
                let steps = std::array::from_fn(|i| match PERIODS[i] {
                    0 => now[i] - known.numbers[i],
                    // The short way round.
                    period => (now[i] - known.numbers[i] + period / 2).rem_euclid(period) - period / 2,
                });
                (known.numbers, known.seen) = (now, update);
                let flags = FLAGS.iter().enumerate().fold(0, |bits, (i, flag)| bits | u8::from(flag(car)) << i);
                SentCar { id: car.id, flags, steps }
            })
            .collect();
        self.cars.retain(|_, known| known.seen == update);
        SentCars { details, cars: sent }
    }

    /// The cars that were sent, whole again.
    fn take(&mut self, sent: SentCars) -> io::Result<Vec<CarView>> {
        self.updates += 1;
        let update = self.updates;
        for Details { id, look, plate, place } in sent.details {
            match self.cars.get_mut(&id) {
                Some(known) => {
                    if let Some(look) = look {
                        known.look = look;
                    }
                    if let Some(plate) = plate {
                        known.plate = plate;
                    }
                    if let Some(place) = place {
                        known.place = place;
                    }
                }
                None => {
                    let Some(((look, plate), place)) = look.zip(plate).zip(place) else {
                        return Err(io::Error::other(format!("car {id} came without its look, plate or place")));
                    };
                    self.cars.insert(id, Remembered { look, plate, place, numbers: [0; NUMBERS], seen: 0 });
                }
            }
        }
        let cars = sent
            .cars
            .into_iter()
            .map(|SentCar { id, flags, steps }| {
                let known =
                    self.cars.get_mut(&id).ok_or_else(|| io::Error::other(format!("car {id} came unannounced")))?;
                for (i, step) in steps.iter().enumerate() {
                    let number = known.numbers[i].saturating_add(*step);
                    known.numbers[i] = if PERIODS[i] == 0 { number } else { number.rem_euclid(PERIODS[i]) };
                }
                known.seen = update;
                Ok(whole(id, flags, known))
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.cars.retain(|_, known| known.seen == update);
        Ok(cars)
    }
}

/// The car that `known` and `flags` describe.
fn whole(id: CarId, flags: u8, known: &Remembered) -> CarView {
    let n = known.numbers;
    let flag = |i: usize| flags & (1 << i) != 0;
    let units = |i: usize, unit: f64| n[i] as f64 * unit;
    let turn = |i: usize, parts: i64| n[i] as f64 * TAU / parts as f64;
    let whole_number = |i: usize| u32::try_from(n[i]).unwrap_or(0);
    CarView {
        id,
        x: units(0, CM),
        y: units(1, CM),
        z: units(2, CM),
        // As the world has it, between -π and π.
        heading: match turn(3, HEADING_TURN) {
            h if h > PI => h - TAU,
            h => h,
        },
        slope: units(4, MRAD),
        road_wheel_angle: units(5, MRAD),
        wheel_spin: turn(6, WHEEL_TURN),
        speed_kph: units(7, KPH),
        tyre_slip: units(8, SHARE) as f32,
        engine: if flag(7) {
            EngineView::Real { rpm: units(9, RPM), throttle: units(10, SHARE) }
        } else {
            EngineView::Pulling(units(9, PULL))
        },
        horn: HornView { sounding: flag(6), honks: whole_number(11) },
        knocks: KnockView { count: whole_number(12), strength: units(13, CM) as f32 },
        lamps: Lamps { head: flag(0), left: flag(1), right: flag(2), brake: flag(3) },
        real_lamps: flag(4),
        tapped: flag(5),
        look: known.look.clone(),
        plate: known.plate.clone(),
        place: known.place.clone(),
    }
}

/// `now`, if it isn't what was sent last (`old`), which it then becomes.
fn changed<T: Clone + PartialEq>(old: &mut T, now: &T) -> Option<T> {
    (old != now).then(|| {
        *old = now.clone();
        now.clone()
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::sim::roads::RoadNetwork;
    use crate::sim::world::World;

    /// Over the network and back, as the two sides of a connection do it.
    fn through(server: &mut Known, client: &mut Known, cars: &[CarView]) -> (usize, Vec<CarView>) {
        let bytes = postcard::to_allocvec(&server.send(cars)).unwrap();
        let sent: SentCars = postcard::from_bytes(&bytes).unwrap();
        (bytes.len(), client.take(sent).unwrap())
    }

    /// The same car, to within half a unit of each number.
    fn same(a: &CarView, b: &CarView) -> bool {
        let close = |x: f64, y: f64, unit: f64| (x - y).abs() <= unit / 2.0 + 1e-9;
        let round = |x: f64, y: f64, parts: i64| ((x - y + PI).rem_euclid(TAU) - PI).abs() <= PI / parts as f64 + 1e-9;
        let engines = match (a.engine, b.engine) {
            (EngineView::Real { rpm: r, throttle: t }, EngineView::Real { rpm, throttle }) => {
                close(r, rpm, RPM) && close(t, throttle, SHARE)
            }
            (EngineView::Pulling(p), EngineView::Pulling(pull)) => close(p, pull, PULL),
            _ => false,
        };
        a.id == b.id
            && close(a.x, b.x, CM)
            && close(a.y, b.y, CM)
            && close(a.z, b.z, CM)
            && round(a.heading, b.heading, HEADING_TURN)
            && close(a.slope, b.slope, MRAD)
            && close(a.road_wheel_angle, b.road_wheel_angle, MRAD)
            && round(a.wheel_spin, b.wheel_spin, WHEEL_TURN)
            && close(a.speed_kph, b.speed_kph, KPH)
            && close(f64::from(a.tyre_slip), f64::from(b.tyre_slip), SHARE)
            && engines
            && a.horn == b.horn
            && a.knocks.count == b.knocks.count
            && close(f64::from(a.knocks.strength), f64::from(b.knocks.strength), CM)
            && (a.lamps, a.real_lamps, a.tapped) == (b.lamps, b.real_lamps, b.tapped)
            && (&a.look, &a.plate, &a.place) == (&b.look, &b.plate, &b.place)
    }

    #[test]
    fn cars_arrive_whole_and_in_a_few_bytes() {
        let mut world = World::new(Arc::new(RoadNetwork::city(1)), 3, 40);
        let (mut server, mut client) = (Known::default(), Known::default());
        let mut sizes = Vec::new();
        let mut events = Vec::new();
        for _ in 0..600 {
            world.step(Duration::from_millis(33), &mut events);
            let cars = world.views();
            let (size, arrived) = through(&mut server, &mut client, &cars);
            assert_eq!(cars.len(), arrived.len());
            for (a, b) in cars.iter().zip(&arrived) {
                assert!(same(a, b), "{a:?}\n{b:?}");
            }
            sizes.push(size);
        }
        let cars = world.views().len();
        let whole: usize = world.views().iter().map(|c| postcard::to_allocvec(c).unwrap().len()).sum();
        let later = sizes[1..].iter().sum::<usize>() as f64 / (sizes.len() - 1) as f64;
        // From 132 bytes a car, with each number in full.
        assert!(
            later / (cars as f64) < 20.0 && sizes[0] > 2 * later as usize,
            "first {}, later {later:.0}, whole {whole}",
            sizes[0]
        );
    }

    #[test]
    fn a_change_is_sent_and_a_car_that_goes_is_forgotten() {
        let world = World::new(Arc::new(RoadNetwork::city(1)), 3, 5);
        let mut cars = world.views();
        let (mut server, mut client) = (Known::default(), Known::default());
        through(&mut server, &mut client, &cars);
        cars[0].plate = "NEW 1".into();
        cars[1].place = "somewhere else".into();
        // A car put back somewhere else entirely, turned round, with another engine.
        cars[2].x += 2000.0;
        cars[2].heading += PI;
        cars[2].engine = EngineView::Real { rpm: 3000.0, throttle: 0.5 };
        let gone = cars.pop().unwrap();
        let (_, arrived) = through(&mut server, &mut client, &cars);
        assert_eq!((arrived[0].plate.as_str(), arrived[1].place.as_str()), ("NEW 1", "somewhere else"));
        assert!(same(&cars[2], &arrived[2]), "{:?}\n{:?}", cars[2], arrived[2]);
        assert!(!server.cars.contains_key(&gone.id) && !client.cars.contains_key(&gone.id));
        // When it comes back, it comes whole: the same id can be another car in the next game.
        cars.push(CarView { plate: "OTHER".into(), ..gone });
        let (_, arrived) = through(&mut server, &mut client, &cars);
        assert!(same(cars.last().unwrap(), arrived.last().unwrap()));
    }

    #[test]
    fn small_steps_dont_add_up() {
        let world = World::new(Arc::new(RoadNetwork::city(1)), 3, 1);
        let mut cars = world.views();
        let (mut server, mut client) = (Known::default(), Known::default());
        for _ in 0..1000 {
            // Less than half a unit each time: never sent alone, but not lost either.
            cars[0].x += 0.003;
            cars[0].heading += 0.0002;
            let (_, arrived) = through(&mut server, &mut client, &cars);
            assert!(same(&cars[0], &arrived[0]), "{:?}\n{:?}", cars[0], arrived[0]);
        }
    }

    #[test]
    fn a_client_that_knows_nothing_refuses_a_car_it_hasnt_been_told_about() {
        let world = World::new(Arc::new(RoadNetwork::city(1)), 3, 5);
        let cars = world.views();
        let mut server = Known::default();
        server.send(&cars);
        assert!(Known::default().take(server.send(&cars)).is_err());
    }
}
