//! The simulation side of the game. Nothing in here uses Bevy, so it can be
//! unit-tested headlessly and reused by other front ends.

pub mod autopilot;
pub mod car;
pub mod runner;
pub mod scenario;
pub mod track;
pub mod traffic;
pub mod transmit;
