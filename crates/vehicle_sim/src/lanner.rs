//! The hand-made car of Act 5: the **Kestrel Lanner**, on the maker's next platform.
//!
//! What's new compared with the [Sparrow and Merlin](crate::reference):
//! - The Drive and Body buses are **CAN FD**. Messages hold up to 64 bytes, so
//!   each ECU packs nearly everything it knows into one.
//! - Those messages have **end-to-end protection**: a CRC-16 in the first two
//!   bytes, an 8-bit counter in the third, and a data ID per message that goes
//!   into the CRC but never onto the bus.
//! - The two that move or light up the car, `ABS_Motion` and `SCM_Switches`, are also
//!   **authenticated**: the last four bytes are a MAC that takes the car's key,
//!   and the counter is the low end of a 32-bit freshness value. The engine's
//!   message was left without, so it can still be forged.
//! - The weakness is where the key is kept. The cluster needs it to check those
//!   messages, and its diagnostics will [read it out](NETWORK_KEY_DID) to anyone.
//! - A cluster [setting](KEY_READOUT_DID) puts the key behind security access.
//!   Cars leave the factory without it.
//! - The cure for a leaked key is a new one: the cluster has a workshop
//!   [routine](ROTATE_KEY_ROUTINE) that re-keys the whole car.
//! - The cluster takes signed [software updates](cluster_update). The one there is
//!   leaves the key out of its diagnostics for good.
//! - The radio sits on a classic bus, and gets only classic messages.
//!
//! No ID means the same as on the older cars, so to the player's signal
//! database it's a make of its own, "Kestrel Next".

use std::time::Duration;

use can_core::{AuthSpec, BusId, CanId, ChecksumAlgorithm, ChecksumSpec, SignalDef};

use crate::diag::{DidSource, KeyAlgorithm, MemoryRegion, Routine, Setting};
use crate::firmware::{FirmwareRegion, IMAGE_LEN, signed_image};
use crate::ids::IdsSpec;
use crate::layout::{BusSpec, EcuKind, MessageSpec, Route, Semantic, SignalRole, VehicleLayout, open_to_diagnostics};
use crate::reference::kestrel_diag;

/// The Lanner's buses.
pub const DRIVE: BusId = BusId(0);
pub const BODY: BusId = BusId(1);
pub const MEDIA: BusId = BusId(2);

/// Left in the cluster's diagnostics by whoever installed the keys at the factory.
pub const NETWORK_KEY_DID: u16 = 0x0410;
/// Where the same key sits in the cluster's memory (ReadMemoryByAddress).
pub const NETWORK_KEY_ADDRESS: u32 = 0x2000_0410;
/// Whether the key can be read by anyone (1) or only once unlocked (0).
pub const KEY_READOUT_DID: u16 = 0x0412;
/// The cluster's routine that gives the car a new network key.
pub const ROTATE_KEY_ROUTINE: u16 = 0x0411;
/// Where the cluster takes new software.
pub const CLUSTER_FIRMWARE: FirmwareRegion = FirmwareRegion { address: 0x0801_0000, size: IMAGE_LEN as u32 };
/// The version that came with the car is 1.19.
pub const CLUSTER_UPDATE_VERSION: &str = "IC 1.20";

/// The maker's update for the cluster.
pub fn cluster_update() -> Vec<u8> {
    signed_image(CLUSTER_UPDATE_VERSION)
}

/// It's a make of its own: see above.
pub const KESTREL_NEXT: &str = "Kestrel Next";

pub fn kestrel_lanner() -> VehicleLayout {
    let id = CanId::Standard;
    let route = |raw, from, to| Route { id: id(raw), from, to };
    let mut diag = kestrel_diag();
    for d in &mut diag {
        d.key.rotate = (d.key.rotate + 7) % 16;
        d.key.xor ^= 0x6A35;
        if d.ecu == EcuKind::Cluster {
            d.dids.push((NETWORK_KEY_DID, DidSource::NetworkKey));
            d.dids.push((KEY_READOUT_DID, DidSource::Setting(Setting::KeyReadout)));
            // The same key also sits in plain memory, so ReadMemoryByAddress
            // reaches it even if someone ever hid the data identifier.
            d.memory.push(MemoryRegion { start: NETWORK_KEY_ADDRESS, source: DidSource::NetworkKey });
            d.firmware = Some(CLUSTER_FIRMWARE);
            d.routines.push((ROTATE_KEY_ROUTINE, Routine::RotateNetworkKey));
        }
    }
    let mut layout = VehicleLayout {
        make: KESTREL_NEXT.into(),
        model: "Lanner".into(),
        buses: vec![
            BusSpec::new("Drive", 500_000, &[EcuKind::Engine, EcuKind::Abs, EcuKind::SteeringColumn]).fd(),
            BusSpec::new("Body", 500_000, &[EcuKind::Body, EcuKind::Cluster]).fd(),
            BusSpec::new("Media", 500_000, &[EcuKind::Infotainment]),
        ],
        messages: messages(),
        routes: vec![
            route(0x0A1, DRIVE, BODY),
            route(0x0B2, DRIVE, BODY),
            route(0x1C3, DRIVE, BODY),
            route(0x2D4, BODY, MEDIA),
            route(0x3E5, BODY, MEDIA),
            route(0x5F6, MEDIA, BODY),
        ],
        diag,
        ids: Some(IdsSpec::default()),
        abs: true,
    };
    open_to_diagnostics(&mut layout);
    layout
}

/// What an owner can have done to a Lanner that changes its layout. (A new key and the
/// key readout's setting don't: see [`Vehicle::service`](crate::Vehicle::service).)
#[derive(Clone, Copy, Debug)]
pub struct Hardening {
    /// What unlocks every ECU.
    pub service_code: KeyAlgorithm,
    /// The cluster has its [update](cluster_update) already.
    pub patched_cluster: bool,
    /// The engine's message has a MAC too.
    pub signed_engine: bool,
}

pub fn hardened_lanner(with: Hardening) -> VehicleLayout {
    let mut layout = kestrel_lanner();
    for spec in &mut layout.diag {
        spec.key = with.service_code;
        if with.patched_cluster && spec.ecu == EcuKind::Cluster {
            spec.update_software(CLUSTER_UPDATE_VERSION);
        }
    }
    let engine = layout.messages.iter_mut().find(|m| m.def.name == "PCM_State").filter(|_| with.signed_engine);
    if let Some(engine) = engine {
        // The MAC takes the end of what was reserved.
        let kept = engine.def.signals.iter().zip(&engine.roles).filter(|(s, _)| s.name != "PCM_Reserved");
        let (signals, roles) = kept.map(|(s, &r)| (s.clone(), r)).unzip();
        (engine.def.signals, engine.roles) = (signals, roles);
        let at = 60 * 8;
        *engine = engine
            .clone()
            .signal(SignalDef::little_endian("PCM_Reserved", at - 32, 32), SignalRole::Constant(u32::MAX.into()))
            .signal(SignalDef::little_endian("PCM_State_MAC", at, MAC_LEN as u8 * 8), SignalRole::Mac)
            .auth(AuthSpec { first: 2, mac_len: MAC_LEN });
    }
    layout
}

/// A message with end-to-end protection.
fn protected(raw: u16, name: &str, len: usize, sender: EcuKind, period_ms: u64, data_id: u16) -> MessageSpec {
    MessageSpec::new(CanId::Standard(raw), name, len, sender, Duration::from_millis(period_ms))
        .jitter(Duration::from_micros(200))
        .signal(SignalDef::little_endian(format!("{name}_CRC"), 0, 16), SignalRole::Checksum)
        .signal(SignalDef::little_endian(format!("{name}_Counter"), 16, 8), SignalRole::Counter)
        .checksum(ChecksumSpec {
            algorithm: ChecksumAlgorithm::CRC16_CCITT_FALSE,
            byte_index: 0,
            data_id: Some(data_id),
        })
        .receiver_checks(true)
}

/// How many bytes of the MAC are sent.
const MAC_LEN: usize = 4;

/// A protected message that only the holders of the key can send.
fn authenticated(raw: u16, name: &str, len: usize, sender: EcuKind, period_ms: u64, data_id: u16) -> MessageSpec {
    let at = (len - MAC_LEN) as u16 * 8;
    protected(raw, name, len, sender, period_ms, data_id)
        .signal(SignalDef::little_endian(format!("{name}_MAC"), at, MAC_LEN as u8 * 8), SignalRole::Mac)
        .auth(AuthSpec { first: 2, mac_len: MAC_LEN })
}

fn messages() -> Vec<MessageSpec> {
    use Semantic::*;
    use SignalRole::{Constant, Counter, Value};
    let le = |name: &str, byte: u16, length| SignalDef::little_endian(name, byte * 8, length);
    let be = |name: &str, byte: u16, length| SignalDef::big_endian(name, byte * 8 + 7, length);
    let percent = |s: SignalDef| s.scale_offset(0.4, 0.0).range(0.0, 100.0).unit("%");
    let celsius = |s: SignalDef| s.scale_offset(1.0, -40.0).range(-40.0, 215.0).unit("degC");
    let kph = |s: SignalDef| s.scale_offset(0.01, 0.0).range(0.0, 655.35).unit("km/h");
    let accel = |s: SignalDef| s.signed().scale_offset(0.01, 0.0).range(-327.68, 327.67).unit("m/s2");
    let flag = |name: &str, bit| SignalDef::little_endian(name, bit, 1);

    vec![
        // The whole powertrain in one 64-byte frame. Much of it never changes.
        protected(0x0A1, "PCM_State", 64, EcuKind::Engine, 10, 0x3A71)
            .signal(le("PCM_Mode", 3, 8), Constant(0x21))
            .signal(le("EngineRpm", 8, 16).scale_offset(0.25, 0.0).range(0.0, 16383.75).unit("rpm"), Value(EngineRpm))
            .signal(percent(le("ThrottlePosition", 12, 8)), Value(ThrottlePosition))
            .signal(percent(le("EngineLoad", 17, 8)), Value(EngineLoad))
            .signal(le("PCM_Limits", 20, 32), Constant(0x1F40_0BB8))
            .signal(le("GearPosition", 27, 4).range(0.0, 7.0), Value(GearPosition))
            .signal(celsius(le("CoolantTemp", 33, 8)), Value(CoolantTemp))
            .signal(celsius(le("IntakeAirTemp", 34, 8)), Value(IntakeAirTemp))
            .signal(be("PCM_Calibration", 40, 64), Constant(0x0E11_7C05_5A20_9B00))
            .signal(le("PCM_Reserved", 56, 64), Constant(u64::MAX)),
        // Vehicle speed, and each wheel's own: five signals that nearly agree.
        authenticated(0x0B2, "ABS_Motion", 32, EcuKind::Abs, 10, 0x5C1E)
            .signal(kph(be("WheelSpeedFL", 4, 16)), Value(WheelSpeed(0)))
            .signal(kph(be("WheelSpeedFR", 6, 16)), Value(WheelSpeed(1)))
            .signal(kph(be("WheelSpeedRL", 8, 16)), Value(WheelSpeed(2)))
            .signal(kph(be("WheelSpeedRR", 10, 16)), Value(WheelSpeed(3)))
            .signal(kph(be("VehicleSpeed", 14, 16)), Value(VehicleSpeed))
            .signal(le("BrakePedal", 18, 8).scale_offset(0.5, 0.0).range(0.0, 100.0).unit("%"), Value(BrakePedal))
            .signal(accel(le("LongitudinalAccel", 20, 16)), Value(LongitudinalAccel))
            .signal(accel(le("LateralAccel", 22, 16)), Value(LateralAccel))
            .signal(le("ABS_Config", 24, 32), Constant(0x0003_C5A0)),
        // On the older cars the switches had no protection at all.
        authenticated(0x1C3, "SCM_Switches", 16, EcuKind::SteeringColumn, 20, 0x9D04)
            .signal(
                le("SteeringAngle", 4, 16).signed().scale_offset(0.1, 0.0).range(-780.0, 780.0).unit("deg"),
                Value(SteeringAngle),
            )
            .signal(SignalDef::little_endian("TurnStalk", 64, 2).range(0.0, 2.0), Value(TurnStalk))
            .signal(flag("HazardSwitch", 67).range(0.0, 1.0), Value(HazardSwitch))
            .signal(flag("HeadlightSwitch", 70).range(0.0, 1.0), Value(HeadlightSwitch))
            .signal(flag("HornSwitch", 72).range(0.0, 1.0), Value(HornSwitch)),
        // Classic frames, for the radio's sake.
        MessageSpec::new(CanId::Standard(0x2D4), "BCM_Lighting", 8, EcuKind::Body, Duration::from_millis(100))
            .jitter(Duration::from_micros(1000))
            .signal(flag("DoorsLocked", 0), Value(DoorsLocked))
            .signal(flag("DoorOpenFL", 4), Value(DoorOpen(0)))
            .signal(flag("DoorOpenFR", 5), Value(DoorOpen(1)))
            .signal(flag("DoorOpenRL", 6), Value(DoorOpen(2)))
            .signal(flag("DoorOpenRR", 7), Value(DoorOpen(3)))
            .signal(flag("LeftIndicatorLamp", 24), Value(LeftIndicatorLamp))
            .signal(flag("RightIndicatorLamp", 25), Value(RightIndicatorLamp))
            .signal(flag("HeadlightsOn", 28), Value(HeadlightsOn)),
        MessageSpec::new(CanId::Standard(0x3E5), "IC_Trip", 8, EcuKind::Cluster, Duration::from_millis(1000))
            .jitter(Duration::from_micros(2000))
            .signal(le("FuelLevel", 0, 8).scale_offset(0.5, 0.0).range(0.0, 100.0).unit("%"), Value(FuelLevel))
            .signal(
                le("Odometer", 2, 32).scale_offset(0.01, 0.0).range(0.0, 42_949_672.95).unit("km"),
                Value(Odometer),
            ),
        MessageSpec::new(CanId::Standard(0x5F6), "INF_Heartbeat", 8, EcuKind::Infotainment, Duration::from_millis(500))
            .jitter(Duration::from_micros(3000))
            .signal(le("INF_Counter", 0, 8), Counter)
            .signal(le("INF_Build", 4, 32), Constant(0x0107_2E30)),
    ]
}
