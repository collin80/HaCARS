//! The hand-made reference cars of one (fictional) make, **Kestrel Motors**.
//!
//! - The **Sparrow** has everything on one bus. It's the car of Acts 0 to 2.
//! - The **Merlin** sends the same messages, but spreads its ECUs over three
//!   buses joined by a gateway.
//!
//! The messages are hand-designed for the first missions. It covers the encodings
//! Act 1 teaches (big and little endian, scale/offset, signed values,
//! unaligned bitfields, slow counters), plus counters and checksums for Act 2,
//! and a few distractor messages. Other makes are generated, see [`crate::procgen`]. The maker's
//! newer CAN FD car is in [`crate::lanner`].

use std::time::Duration;

use can_core::uds::{REQUEST_BASE, RESPONSE_BASE, did};
use can_core::{BusId, CanId, ChecksumAlgorithm, ChecksumSpec, SignalDef};

use crate::diag::{DiagSpec, DidSource, KeyAlgorithm, Setting};
use crate::ids::IdsSpec;
use crate::layout::{BusSpec, EcuKind, MessageSpec, Route, Semantic, SignalRole, VehicleLayout, open_to_diagnostics};

fn id(raw: u16) -> CanId {
    CanId::standard(raw).expect("valid standard ID")
}

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

const fn us(n: u64) -> Duration {
    Duration::from_micros(n)
}

/// The maker's name.
pub const KESTREL: &str = "Kestrel Motors";

/// One 500 kbit/s bus with every ECU on it.
pub fn kestrel_sparrow() -> VehicleLayout {
    VehicleLayout {
        make: KESTREL.into(),
        model: "Sparrow".into(),
        buses: vec![BusSpec::new("CAN", 500_000, &EcuKind::ALL)],
        messages: kestrel_messages(),
        routes: Vec::new(),
        diag: kestrel_diag(),
        ids: None,
        abs: false,
    }
}

/// The Merlin's buses.
pub const POWERTRAIN: BusId = BusId(0);
pub const BODY: BusId = BusId(1);
pub const INFOTAINMENT: BusId = BusId(2);

/// Three buses behind a gateway with intrusion detection. The same platform as the Sparrow, so the
/// messages are the same; what differs is where each one can be seen, and
/// where a spoofed one has any effect.
pub fn kestrel_merlin() -> VehicleLayout {
    let route = |raw, from, to| Route { id: id(raw), from, to };
    let mut layout = VehicleLayout {
        make: KESTREL.into(),
        model: "Merlin".into(),
        buses: vec![
            BusSpec::new("Powertrain", 500_000, &[EcuKind::Engine, EcuKind::Abs]),
            BusSpec::new("Body", 125_000, &[EcuKind::SteeringColumn, EcuKind::Body, EcuKind::Cluster]),
            BusSpec::new("Infotainment", 250_000, &[EcuKind::Infotainment]),
        ],
        messages: kestrel_messages(),
        routes: vec![
            // The cluster and the door locks need speed, revs and gear.
            route(0x0C4, POWERTRAIN, BODY),
            route(0x1A4, POWERTRAIN, BODY),
            // Stability control wants the steering angle.
            route(0x25F, BODY, POWERTRAIN),
            // The radio turns up with speed, dims with the lights, shows the trip.
            route(0x1A4, POWERTRAIN, INFOTAINMENT),
            route(0x3D1, BODY, INFOTAINMENT),
            route(0x4F0, BODY, INFOTAINMENT),
            // The cluster shows that the radio is alive. Nothing else gets out.
            route(0x6B0, INFOTAINMENT, BODY),
        ],
        diag: kestrel_diag(),
        ids: Some(IdsSpec::default()),
        abs: true,
    };
    open_to_diagnostics(&mut layout);
    layout
}

/// Four ECUs answer diagnostics. The maker's own data starts at 0100.
pub(crate) fn kestrel_diag() -> Vec<DiagSpec> {
    use DidSource::{Live, Text, Vin};
    let live = |semantic, bytes, scale, offset| Live { semantic, bytes, scale, offset };
    let spec = |n: u16, ecu, part: &str, software: &str, own: &[(u16, DidSource)], rotate, xor| DiagSpec {
        ecu,
        request: id(REQUEST_BASE + n),
        response: id(RESPONSE_BASE + n),
        dids: [&[(did::PART_NUMBER, Text(part.into())), (did::SOFTWARE_VERSION, Text(software.into()))], own].concat(),
        memory: Vec::new(),
        routines: Vec::new(),
        firmware: None,
        key: KeyAlgorithm { rotate, xor },
    };
    vec![
        spec(
            0,
            EcuKind::Engine,
            "KM-06-9117-C",
            "ENG 4.12",
            &[
                (did::VIN, Vin),
                (0x0100, live(Semantic::EngineRpm, 2, 0.25, 0.0)),
                (0x0101, live(Semantic::CoolantTemp, 1, 1.0, -40.0)),
            ],
            0,
            0x5AC3,
        ),
        spec(
            1,
            EcuKind::Abs,
            "KM-14-2203-A",
            "ABS 2.07",
            &[(0x0200, live(Semantic::VehicleSpeed, 2, 0.01, 0.0))],
            3,
            0x1D0F,
        ),
        spec(
            2,
            EcuKind::Body,
            "KM-21-5540-F",
            "BCM 3.30",
            &[(0x0300, DidSource::Setting(Setting::AutoLockKph)), (0x0301, live(Semantic::DoorsLocked, 1, 1.0, 0.0))],
            0,
            0x4B4D,
        ),
        spec(
            3,
            EcuKind::Cluster,
            "KM-30-1008-B",
            "IC 1.19",
            &[(did::VIN, Vin), (0x0400, live(Semantic::Odometer, 3, 0.1, 0.0))],
            5,
            0x7E21,
        ),
    ]
}

fn kestrel_messages() -> Vec<MessageSpec> {
    use Semantic::*;
    use SignalRole::{Checksum, Constant, Counter, Value};
    let le = SignalDef::little_endian;
    let be = SignalDef::big_endian;

    vec![
        // Engine: fast, with a counter and an XOR checksum.
        MessageSpec::new(id(0x0C4), "ENG_Powertrain", 8, EcuKind::Engine, ms(10))
            .jitter(us(200))
            .signal(le("EngineRpm", 0, 16).scale_offset(0.25, 0.0).range(0.0, 16383.75).unit("rpm"), Value(EngineRpm))
            .signal(
                le("ThrottlePosition", 16, 8).scale_offset(0.4, 0.0).range(0.0, 100.0).unit("%"),
                Value(ThrottlePosition),
            )
            .signal(
                le("CoolantTemp", 24, 8).scale_offset(1.0, -40.0).range(-40.0, 215.0).unit("degC"),
                Value(CoolantTemp),
            )
            .signal(le("GearPosition", 36, 3).range(0.0, 7.0), Value(GearPosition))
            .signal(le("ENG_Counter", 48, 4).range(0.0, 15.0), Counter)
            .signal(le("ENG_Checksum", 56, 8).range(0.0, 255.0), Checksum)
            .checksum(ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 7, data_id: None })
            .receiver_checks(true),
        // A distractor that tracks throttle: players have to tell load from pedal.
        MessageSpec::new(id(0x12E), "ENG_Aux", 8, EcuKind::Engine, ms(50))
            .jitter(us(500))
            .signal(le("EngineLoad", 0, 8).scale_offset(0.4, 0.0).range(0.0, 100.0).unit("%"), Value(EngineLoad))
            .signal(
                le("IntakeAirTemp", 8, 8).scale_offset(1.0, -40.0).range(-40.0, 215.0).unit("degC"),
                Value(IntakeAirTemp),
            )
            .signal(le("ENG_AuxStatus", 16, 16), Constant(0x1F40)),
        // ABS: big-endian speed, a CRC8 with a hidden data ID.
        MessageSpec::new(id(0x1A4), "ABS_Status", 8, EcuKind::Abs, ms(20))
            .jitter(us(300))
            .signal(
                be("VehicleSpeed", 7, 16).scale_offset(0.01, 0.0).range(0.0, 655.35).unit("km/h"),
                Value(VehicleSpeed),
            )
            .signal(le("BrakePedal", 16, 8).scale_offset(0.5, 0.0).range(0.0, 100.0).unit("%"), Value(BrakePedal))
            .signal(le("ABS_Counter", 52, 4).range(0.0, 15.0), Counter)
            .signal(le("ABS_Checksum", 56, 8).range(0.0, 255.0), Checksum)
            .checksum(ChecksumSpec { algorithm: ChecksumAlgorithm::CRC8_SAE_J1850, byte_index: 7, data_id: Some(0xA4) })
            .receiver_checks(true),
        // The brake module's accelerometer, for stability control and crash detection.
        MessageSpec::new(id(0x1B0), "ABS_Accel", 4, EcuKind::Abs, ms(20))
            .jitter(us(300))
            .signal(
                le("LongitudinalAccel", 0, 16).signed().scale_offset(0.01, 0.0).range(-327.68, 327.67).unit("m/s2"),
                Value(LongitudinalAccel),
            )
            .signal(
                le("LateralAccel", 16, 16).signed().scale_offset(0.01, 0.0).range(-327.68, 327.67).unit("m/s2"),
                Value(LateralAccel),
            ),
        // Steering column: signed angle, stalk bitfield, no protection.
        // This is the first injection target ("Blink").
        MessageSpec::new(id(0x25F), "SCM_Switches", 8, EcuKind::SteeringColumn, ms(20))
            .jitter(us(300))
            .signal(
                le("SteeringAngle", 0, 16).signed().scale_offset(0.1, 0.0).range(-780.0, 780.0).unit("deg"),
                Value(SteeringAngle),
            )
            .signal(le("TurnStalk", 16, 2).range(0.0, 2.0), Value(TurnStalk))
            .signal(le("HazardSwitch", 18, 1).range(0.0, 1.0), Value(HazardSwitch))
            .signal(le("HeadlightSwitch", 19, 1).range(0.0, 1.0), Value(HeadlightSwitch))
            .signal(le("HornSwitch", 20, 1).range(0.0, 1.0), Value(HornSwitch)),
        // Body controller: lamp and door status.
        MessageSpec::new(id(0x3D1), "BCM_Lighting", 4, EcuKind::Body, ms(100))
            .jitter(us(1000))
            .signal(le("LeftIndicatorLamp", 0, 1), Value(LeftIndicatorLamp))
            .signal(le("RightIndicatorLamp", 1, 1), Value(RightIndicatorLamp))
            .signal(le("HeadlightsOn", 2, 1), Value(HeadlightsOn))
            .signal(le("DoorsLocked", 8, 1), Value(DoorsLocked))
            .signal(le("DoorOpenFL", 12, 1), Value(DoorOpen(0)))
            .signal(le("DoorOpenFR", 13, 1), Value(DoorOpen(1)))
            .signal(le("DoorOpenRL", 14, 1), Value(DoorOpen(2)))
            .signal(le("DoorOpenRR", 15, 1), Value(DoorOpen(3))),
        // Cluster: slow 24-bit big-endian odometer.
        MessageSpec::new(id(0x4F0), "IC_Odometer", 4, EcuKind::Cluster, ms(1000))
            .jitter(us(2000))
            .signal(be("Odometer", 7, 24).scale_offset(0.1, 0.0).range(0.0, 1_677_721.5).unit("km"), Value(Odometer))
            .signal(le("FuelLevel", 24, 8).scale_offset(0.5, 0.0).range(0.0, 100.0).unit("%"), Value(FuelLevel)),
        // Infotainment heartbeat: a full-byte counter and constants. Pure noise.
        MessageSpec::new(id(0x6B0), "INF_Heartbeat", 8, EcuKind::Infotainment, ms(500))
            .jitter(us(3000))
            .signal(le("INF_Counter", 0, 8), Counter)
            .signal(le("INF_Status", 8, 8), Constant(0x5A))
            .signal(be("INF_Build", 23, 16), Constant(0x2E11)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::LayoutError;

    #[test]
    fn layouts_are_valid() {
        kestrel_sparrow().validate().unwrap();
        kestrel_merlin().validate().unwrap();
    }

    #[test]
    fn bad_wiring_and_routes_are_caught() {
        let mut l = kestrel_merlin();
        l.buses[1].ecus.push(EcuKind::Engine);
        assert_eq!(l.validate(), Err(LayoutError::BadWiring { ecu: EcuKind::Engine }));
        let mut l = kestrel_merlin();
        l.buses[0].ecus.clear();
        assert_eq!(l.validate(), Err(LayoutError::BadWiring { ecu: EcuKind::Engine }));
        for (from, to) in [(BODY, BODY), (BODY, BusId(3)), (POWERTRAIN, BODY)] {
            let mut l = kestrel_merlin();
            let bad = Route { id: id(0x1A4), from, to };
            l.routes.push(bad);
            assert_eq!(l.validate(), Err(LayoutError::BadRoute(bad)));
        }
    }

    #[test]
    fn diagnostic_ids_must_be_free_and_the_ecu_wired() {
        let mut l = kestrel_sparrow();
        l.diag[1].request = l.diag[0].response;
        assert_eq!(l.validate(), Err(LayoutError::BadDiag { ecu: EcuKind::Abs }));
        let mut l = kestrel_sparrow();
        l.diag[0].response = id(0x1A4);
        assert_eq!(l.validate(), Err(LayoutError::BadDiag { ecu: EcuKind::Engine }));
    }

    #[test]
    fn every_semantic_has_a_home() {
        let layout = kestrel_sparrow();
        for sem in [
            Semantic::EngineRpm,
            Semantic::VehicleSpeed,
            Semantic::BrakePedal,
            Semantic::SteeringAngle,
            Semantic::TurnStalk,
            Semantic::GearPosition,
            Semantic::Odometer,
            Semantic::LeftIndicatorLamp,
        ] {
            assert!(layout.find(sem).is_some(), "{sem:?} missing");
        }
    }
}
