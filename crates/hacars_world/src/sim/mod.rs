//! The simulation side of the game. Nothing in here uses Bevy, so it can be
//! unit-tested headlessly and reused by other front ends.

pub mod autopilot;
pub mod bump;
pub mod cities;
pub mod geom;
pub mod land;
pub mod lots;
pub mod roads;
pub mod scenario;
pub mod solids;
pub mod tester;
pub mod traffic;
pub mod transmit;
pub mod workshop;
pub mod world;
