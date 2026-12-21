//! # vehicle_sim
//!
//! Simulated cars whose ECUs talk over one or more simulated CAN buses.
//!
//! The central idea is that **the bus is the source of truth for what
//! receivers believe**. The instrument cluster shows the speed it *receives*
//! from the ABS module, and the body controller flashes the blinkers based on
//! the stalk position it *receives* from the steering column module. So frames
//! the player injects have visible effects, just like on a real car.
//!
//! - [`state`]: the car's physical state and the driver's inputs
//! - [`dynamics`]: a simple longitudinal driving model
//! - [`layout`]: a make's CAN layout: its buses, which messages carry what, and
//!   what the gateway forwards (ground truth)
//! - [`diag`]: the ECUs' diagnostic side (UDS)
//! - [`ecu`]: the ECUs that read the physical state, send frames and react to frames
//! - [`firmware`]: signed software updates
//! - [`ids`]: the gateway's intrusion detection
//! - [`lockout`]: a box somebody fitted that keeps the engine off without the right key
//! - [`vehicle`]: ties it together on its [`can_core::Bus`]es, gateway included
//! - [`driver`]: a scripted demo driver
//! - [`reference`](mod@reference): the hand-made reference cars used for early missions
//! - [`lanner`]: the hand-made CAN FD car
//! - [`procgen`]: every other make, generated from a seed

pub mod assistant;
pub mod diag;
pub(crate) mod diag_router;
pub mod driver;
pub mod dynamics;
pub mod ecu;
pub mod firmware;
pub mod ids;
pub mod lanner;
pub mod layout;
pub mod lockout;
pub mod procgen;
pub mod reference;
pub mod rng;
pub mod state;
pub mod vehicle;

pub use driver::DemoDriver;
pub use ecu::{Ecu, VehicleOutputs};
pub use layout::{
    BusSpec, EcuKind, GATEWAY_NODE, LayoutError, MessageSpec, Route, Semantic, SignalRole, VehicleLayout,
};
pub use lockout::LockoutKind;
pub use procgen::Make;
pub use state::{DriverInput, Gear, GearSelector, TurnStalk, VehicleState};
pub use vehicle::{RejectReason, Rejection, Vehicle, VehicleConfig, VehicleStats};
