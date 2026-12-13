//! The world of HaCARs without its graphics: the city's traffic, the taps on
//! its cars, the missions and how answers are graded.
//!
//! A [`session`] is one game: its world and the mission being played in it. The
//! [`runner`] gives it a thread. Whoever plays it has a [`link`] to it, sends
//! commands and gets updates, and never learns an answer that way.
//!
//! The session can also be on another computer: see [`net`].
//!
//! Nothing in here uses Bevy, so it can be tested headlessly, and run on a
//! computer without a screen.

pub mod link;
pub mod mission;
pub mod net;
pub mod runner;
pub mod session;
pub mod sim;
