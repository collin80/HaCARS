//! The cars of an update, as they go over the network.
//!
//! Every update has all the cars in the world, 30 times a second. Most of what a car is hardly
//! changes: its look and plate never do, and the street it's on only now and then. So each side
//! of a connection remembers what was said last for each car ([`Known`]), and those go only
//! when they're different. The numbers go as `f32`, which is a fraction of a millimetre across
//! the largest map. Together that's less than half of what a car took.

use std::collections::{HashMap, HashSet};
use std::io;

use serde::{Deserialize, Serialize};

use super::ToClient;
use crate::link::Update;
use crate::sim::world::{CarId, CarLook, CarView, EngineView, HornView, KnockView, Lamps};

/// A [`CarView`], as it's sent.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SentCar {
    id: CarId,
    x: f32,
    y: f32,
    z: f32,
    slope: f32,
    heading: f32,
    road_wheel_angle: f32,
    wheel_spin: f32,
    lamps: Lamps,
    real_lamps: bool,
    engine: EngineView,
    horn: HornView,
    knocks: KnockView,
    tyre_slip: f32,
    tapped: bool,
    speed_kph: f32,
    /// These three only when they're not what was sent last for this car.
    look: Option<CarLook>,
    plate: Option<String>,
    place: Option<String>,
}

/// What one side of a connection said or heard last about each car that's still there.
/// Both sides change it in the same way, so a new connection starts with an empty one.
#[derive(Debug, Default)]
pub(super) struct Known(HashMap<CarId, (CarLook, String, String)>);

impl Known {
    /// `update` as it's sent, with its cars apart.
    pub(super) fn pack(&mut self, mut update: Update) -> ToClient {
        let cars = self.send(&std::mem::take(&mut update.cars));
        ToClient::Update(Box::new(update), cars)
    }

    /// The update that was sent, whole again.
    pub(super) fn unpack(&mut self, mut update: Box<Update>, cars: Vec<SentCar>) -> io::Result<Update> {
        update.cars = self.take(cars)?;
        Ok(*update)
    }

    /// The cars to send, leaving out what the other side knows already.
    pub(super) fn send(&mut self, cars: &[CarView]) -> Vec<SentCar> {
        let sent = cars
            .iter()
            .map(|car| {
                // Every field, so that a new one can't be forgotten here.
                let CarView {
                    id,
                    x,
                    y,
                    z,
                    slope,
                    heading,
                    road_wheel_angle,
                    wheel_spin,
                    lamps,
                    real_lamps,
                    engine,
                    horn,
                    knocks,
                    tyre_slip,
                    look,
                    plate,
                    tapped,
                    speed_kph,
                    place,
                } = car;
                let (look, plate, place) = match self.0.get_mut(id) {
                    Some(known) => {
                        (changed(&mut known.0, look), changed(&mut known.1, plate), changed(&mut known.2, place))
                    }
                    None => {
                        self.0.insert(*id, (look.clone(), plate.clone(), place.clone()));
                        (Some(look.clone()), Some(plate.clone()), Some(place.clone()))
                    }
                };
                SentCar {
                    id: *id,
                    x: *x as f32,
                    y: *y as f32,
                    z: *z as f32,
                    slope: *slope as f32,
                    heading: *heading as f32,
                    road_wheel_angle: *road_wheel_angle as f32,
                    wheel_spin: *wheel_spin as f32,
                    lamps: *lamps,
                    real_lamps: *real_lamps,
                    engine: *engine,
                    horn: *horn,
                    knocks: *knocks,
                    tyre_slip: *tyre_slip,
                    tapped: *tapped,
                    speed_kph: *speed_kph as f32,
                    look,
                    plate,
                    place,
                }
            })
            .collect();
        let there: HashSet<CarId> = cars.iter().map(|c| c.id).collect();
        self.0.retain(|id, _| there.contains(id));
        sent
    }

    /// The cars that were sent, whole again.
    pub(super) fn take(&mut self, sent: Vec<SentCar>) -> io::Result<Vec<CarView>> {
        let mut there = HashSet::with_capacity(sent.len());
        let cars = sent
            .into_iter()
            .map(|car| {
                let SentCar { id, look, plate, place, .. } = car;
                there.insert(id);
                let known = match self.0.get_mut(&id) {
                    Some(known) => known,
                    None => {
                        let first = look.clone().zip(plate.clone()).zip(place.clone());
                        let Some(((look, plate), place)) = first else {
                            return Err(io::Error::other(format!("car {id} came without its look, plate or place")));
                        };
                        self.0.entry(id).or_insert((look, plate, place))
                    }
                };
                if let Some(look) = look {
                    known.0 = look;
                }
                if let Some(plate) = plate {
                    known.1 = plate;
                }
                if let Some(place) = place {
                    known.2 = place;
                }
                Ok(CarView {
                    id,
                    x: f64::from(car.x),
                    y: f64::from(car.y),
                    z: f64::from(car.z),
                    slope: f64::from(car.slope),
                    heading: f64::from(car.heading),
                    road_wheel_angle: f64::from(car.road_wheel_angle),
                    wheel_spin: f64::from(car.wheel_spin),
                    lamps: car.lamps,
                    real_lamps: car.real_lamps,
                    engine: car.engine,
                    horn: car.horn,
                    knocks: car.knocks,
                    tyre_slip: car.tyre_slip,
                    look: known.0.clone(),
                    plate: known.1.clone(),
                    tapped: car.tapped,
                    speed_kph: f64::from(car.speed_kph),
                    place: known.2.clone(),
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        self.0.retain(|id, _| there.contains(id));
        Ok(cars)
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
        let sent: Vec<SentCar> = postcard::from_bytes(&bytes).unwrap();
        (bytes.len(), client.take(sent).unwrap())
    }

    /// The same car, to within what `f32` can hold.
    fn same(a: &CarView, b: &CarView) -> bool {
        let close = |x: f64, y: f64| (x - y).abs() <= 1e-3;
        a.id == b.id
            && [(a.x, b.x), (a.y, b.y), (a.z, b.z), (a.slope, b.slope), (a.heading, b.heading)]
                .iter()
                .chain(&[(a.road_wheel_angle, b.road_wheel_angle), (a.wheel_spin, b.wheel_spin), (a.speed_kph, b.speed_kph)])
                .all(|&(x, y)| close(x, y))
            && (a.lamps, a.real_lamps, a.engine, a.horn, a.knocks, a.tyre_slip, a.tapped)
                == (b.lamps, b.real_lamps, b.engine, b.horn, b.knocks, b.tyre_slip, b.tapped)
            && (&a.look, &a.plate, &a.place) == (&b.look, &b.plate, &b.place)
    }

    #[test]
    fn cars_arrive_whole_and_what_stays_the_same_goes_once() {
        let mut world = World::new(Arc::new(RoadNetwork::city(1)), 3, 40);
        let (mut server, mut client) = (Known::default(), Known::default());
        let mut sizes = Vec::new();
        let mut events = Vec::new();
        for _ in 0..300 {
            world.step(Duration::from_millis(33), &mut events);
            let cars = world.views();
            let (size, arrived) = through(&mut server, &mut client, &cars);
            assert!(cars.len() == arrived.len() && cars.iter().zip(&arrived).all(|(a, b)| same(a, b)));
            sizes.push(size);
        }
        // The first time with everything, then without what stayed the same.
        let full: usize = world.views().iter().map(|c| postcard::to_allocvec(c).unwrap().len()).sum();
        let later = sizes[1..].iter().sum::<usize>() / (sizes.len() - 1);
        assert!(sizes[0] > later * 3 / 2 && later * 2 < full, "first {}, later {later}, whole {full}", sizes[0]);
    }

    #[test]
    fn a_change_is_sent_and_a_car_that_goes_is_forgotten() {
        let world = World::new(Arc::new(RoadNetwork::city(1)), 3, 5);
        let mut cars = world.views();
        let (mut server, mut client) = (Known::default(), Known::default());
        through(&mut server, &mut client, &cars);
        cars[0].plate = "NEW 1".into();
        cars[1].place = "somewhere else".into();
        let gone = cars.pop().unwrap();
        let (_, arrived) = through(&mut server, &mut client, &cars);
        assert_eq!((arrived[0].plate.as_str(), arrived[1].place.as_str()), ("NEW 1", "somewhere else"));
        assert!(!server.0.contains_key(&gone.id) && !client.0.contains_key(&gone.id));
        // When it comes back, it comes whole: the same id can be another car in the next game.
        cars.push(CarView { plate: "OTHER".into(), ..gone });
        let (_, arrived) = through(&mut server, &mut client, &cars);
        assert_eq!(arrived.last().unwrap().plate, "OTHER");
    }

    #[test]
    fn a_client_that_knows_nothing_refuses_a_car_without_its_look() {
        let world = World::new(Arc::new(RoadNetwork::city(1)), 3, 5);
        let cars = world.views();
        let mut server = Known::default();
        server.send(&cars);
        assert!(Known::default().take(server.send(&cars)).is_err());
    }
}
