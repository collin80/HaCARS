//! # vehicle_sim
//!
//! Simulated cars whose ECUs talk over a simulated CAN bus.
//!
//! The central idea is that **the bus is the source of truth for what
//! receivers believe**. The instrument cluster shows the speed it *receives*
//! from the ABS module, and the body controller flashes the blinkers based on
//! the stalk position it *receives* from the steering column module. So frames
//! the player injects have visible effects, just like on a real car.
//!
//! - [`state`]: the car's physical state and the driver's inputs
//! - [`dynamics`]: a simple longitudinal driving model
//! - [`layout`]: a make's CAN layout, which messages carry what (ground truth)
//! - [`ecu`]: the ECUs that read the physical state, send frames and react to frames
//! - [`vehicle`]: ties it together on a [`can_core::Bus`]
//! - [`driver`]: a scripted demo driver
//! - [`reference`](mod@reference): the hand-made reference make used for early missions

pub mod driver;
pub mod dynamics;
pub mod ecu;
pub mod layout;
pub mod reference;
pub mod rng;
pub mod state;
pub mod vehicle;

pub use driver::DemoDriver;
pub use ecu::{Ecu, VehicleOutputs};
pub use layout::{EcuKind, LayoutError, MessageSpec, Semantic, SignalRole, VehicleLayout};
pub use state::{DriverInput, Gear, GearSelector, TurnStalk, VehicleState};
pub use vehicle::{RejectReason, Rejection, Vehicle, VehicleConfig, VehicleStats};
