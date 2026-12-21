//! Missions: what the player is asked to find, how answers are graded, and
//! what they've done so far. Nothing in here uses Bevy.
//!
//! Mission text lives in RON files under `crates/hacars_world/missions/`, compiled
//! into the binary so the game runs from anywhere.

pub mod data;
pub mod grade;
pub mod progress;
pub mod score;

#[cfg(test)]
mod act1_tests;
#[cfg(test)]
mod act2_tests;
#[cfg(test)]
mod act3_tests;
#[cfg(test)]
mod act4_tests;
#[cfg(test)]
mod act5_tests;
#[cfg(test)]
mod challenge_tests;
#[cfg(test)]
mod interlude_tests;
