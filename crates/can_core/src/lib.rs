//! # can_core
//!
//! The foundation for HaCARs: everything about CAN that doesn't depend on the
//! game engine.
//!
//! - [`frame`]: classic CAN and CAN FD frames, IDs and DLC handling
//! - [`signal`]: DBC-style signal definitions (bit layout, byte order, scale/offset)
//! - [`database`]: message and signal databases (the "ground truth" a car uses)
//! - [`dbc`]: reading and writing a practical subset of the DBC file format
//! - [`integrity`]: rolling counters and checksums (XOR, SUM, CRC8 variants)
//! - [`auth`]: message authentication (a truncated AES-CMAC with a freshness value)
//! - [`solve`]: recovering a message's counter and checksum from observed frames
//! - [`bus`]: a timed bus model with ID-priority arbitration and bit timing
//! - [`log`]: candump / cansend text formats, for real-tool interop
//! - [`time`]: simulation timestamps

pub mod auth;
pub mod bus;
pub mod database;
pub mod dbc;
pub mod frame;
pub mod integrity;
pub mod isotp;
pub mod log;
pub mod signal;
pub mod solve;
pub mod time;
pub mod uds;

pub use auth::{AuthSpec, MacKey};
pub use bus::{Bus, BusConfig, BusEvent, BusId, BusStats, NodeId};
pub use database::{DbError, DecodedSignal, MessageDef, SignalDb};
pub use frame::{CanFrame, CanId, FrameError, FrameKind};
pub use integrity::{ChecksumAlgorithm, ChecksumSpec, RollingCounter};
pub use signal::{ByteOrder, SignalDef, SignalError, ValueType};
pub use solve::{ChecksumGuess, CounterGuess, find_checksums, find_counters};
pub use time::SimTime;
