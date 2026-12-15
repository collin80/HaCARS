//! Generates car makes from a seed: their IDs, where every signal sits and how
//! it's encoded, counters, checksums, buses, gateway and diagnostics.
//!
//! What a car *does* is the same for every make, because ECUs look signals up
//! by [`Semantic`]. Only how it's said on the bus differs. The variety stays
//! within what the player's tools can work out: standard IDs, counters on
//! nibbles and bytes, and checksums from the solver's catalogue.
//!
//! The same seed always gives the same make, so a player's notes stay true.

use std::time::Duration;

use can_core::solve::CRC8_VARIANTS;
use can_core::uds::{FUNCTIONAL_ID, REQUEST_BASE, RESPONSE_BASE, did};
use can_core::{BusId, ByteOrder, CanId, ChecksumAlgorithm, ChecksumSpec, SignalDef};

use crate::diag::{DiagSpec, DidSource, KeyAlgorithm, Setting};
use crate::ids::IdsSpec;
use crate::lanner::kestrel_lanner;
use crate::layout::{BusSpec, EcuKind, MessageSpec, Route, Semantic, SignalRole, VehicleLayout, open_to_diagnostics};
use crate::reference::{kestrel_merlin, kestrel_sparrow};
use crate::rng::SimRng;

/// Made-up makes. None is a real one.
const NAMES: [&str; 12] = [
    "Halden Works",
    "Tamarin Auto",
    "Corvane",
    "Brisling",
    "Pellmore",
    "Quillon",
    "Ondara",
    "Stavely",
    "Marrowby",
    "Dunmere",
    "Ashgrove Motors",
    "Fenwright",
];

const MODELS: [&str; 14] = [
    "Cobble", "Fennel", "Larkspur", "Basalt", "Juniper", "Quarry", "Saffron", "Thistle", "Umber", "Vesper", "Marl",
    "Sorrel", "Bramble", "Flint",
];

const BUS_NAMES: [[&str; 3]; 3] =
    [["Powertrain", "Body", "Infotainment"], ["Drive", "Comfort", "Media"], ["Chassis", "Cabin", "Telematics"]];

/// A car maker. Its models speak the same language.
#[derive(Clone, Debug, PartialEq)]
pub struct Make {
    pub name: String,
    /// Everything on one bus.
    pub small: VehicleLayout,
    /// Two or three buses joined by a gateway.
    pub large: VehicleLayout,
}

impl Make {
    /// The hand-made one.
    pub fn kestrel() -> Self {
        let (small, large) = (kestrel_sparrow(), kestrel_merlin());
        Self { name: small.make.clone(), small, large }
    }

    /// The same maker's next platform, on CAN FD. There's only one car so far.
    pub fn kestrel_next() -> Self {
        let car = kestrel_lanner();
        Self { name: car.make.clone(), small: car.clone(), large: car }
    }

    /// The vans that the hand-made maker built on its small car's wiring. Its newer ones
    /// are like the sedan.
    pub fn kestrel_van() -> Self {
        let car = VehicleLayout { model: "Sparrow Van".into(), ..kestrel_sparrow() };
        Self { name: car.make.clone(), small: car.clone(), large: car }
    }

    pub fn generate(seed: u64) -> Self {
        let mut rng = SimRng::new(seed ^ 0x004D_414B_4553);
        let name = pick(&mut rng, &NAMES);
        Self::named(name, rng)
    }

    /// `n` makes that all have different names (at most as many as there are names).
    pub fn several(seed: u64, n: usize) -> Vec<Self> {
        let mut rng = SimRng::new(seed ^ 0x0043_4954_5953);
        let mut names = NAMES.to_vec();
        shuffle(&mut rng, &mut names);
        names.into_iter().take(n).map(|name| Self::named(name, SimRng::new(rng.next_u64()))).collect()
    }

    fn named(name: &str, rng: SimRng) -> Self {
        let mut g = Generator { big_endian: false, rng, ids: Vec::new() };
        g.big_endian = g.chance(0.5);
        let mut models = MODELS.to_vec();
        shuffle(&mut g.rng, &mut models);
        let messages = g.messages();
        let diag = g.diag(name);
        let small = VehicleLayout {
            make: name.into(),
            model: models[0].into(),
            buses: vec![BusSpec::new("CAN", 500_000, &EcuKind::ALL)],
            messages,
            routes: Vec::new(),
            diag,
            ids: None,
            abs: false,
        };
        let mut large = VehicleLayout {
            model: models[1].into(),
            buses: g.buses(),
            ids: g.chance(0.6).then(IdsSpec::default),
            ..small.clone()
        };
        large.routes = g.routes(&large);
        open_to_diagnostics(&mut large);
        // Last, so that the dice fall as they did before there were horns. Notes that players
        // have taken about a make must stay true.
        let mut small = small;
        g.add_horn(&mut small.messages);
        large.messages.clone_from(&small.messages);
        // After everything else too, for the same reason.
        small.abs = g.chance(0.3);
        large.abs = g.chance(0.8);
        g.add_accelerometer(&mut small.messages);
        large.messages.clone_from(&small.messages);
        Self { name: name.into(), small, large }
    }
}

fn pick<T: Copy>(rng: &mut SimRng, from: &[T]) -> T {
    from[rng.below(from.len() as u64) as usize]
}

fn shuffle<T>(rng: &mut SimRng, items: &mut [T]) {
    for i in (1..items.len()).rev() {
        items.swap(i, rng.below(i as u64 + 1) as usize);
    }
}

/// One way to encode a value: bits, scale, offset, signed.
type Encoding = (u8, f64, f64, bool);

/// The ways makes encode a value, all with room for anything the car can do.
fn encodings(semantic: Semantic) -> &'static [Encoding] {
    use Semantic::*;
    match semantic {
        EngineRpm => &[(16, 0.25, 0.0, false), (16, 0.125, 0.0, false), (16, 1.0, 0.0, false), (14, 1.0, 0.0, false)],
        VehicleSpeed | WheelSpeed(_) => &[
            (16, 0.01, 0.0, false),
            (16, 0.0625, 0.0, false),
            (16, 0.1, 0.0, false),
            (13, 0.05, 0.0, false),
            (12, 0.1, 0.0, false),
        ],
        ThrottlePosition | EngineLoad | BrakePedal | FuelLevel => {
            &[(8, 0.4, 0.0, false), (8, 0.5, 0.0, false), (7, 1.0, 0.0, false), (10, 0.1, 0.0, false)]
        }
        CoolantTemp | IntakeAirTemp => &[(8, 1.0, -40.0, false), (8, 0.75, -48.0, false), (10, 0.25, -50.0, false)],
        SteeringAngle => {
            &[(16, 0.1, 0.0, true), (16, 0.0625, 0.0, true), (14, 0.1, 0.0, true), (16, 0.1, -1000.0, false)]
        }
        Odometer => &[(24, 0.1, 0.0, false), (20, 1.0, 0.0, false), (32, 0.1, 0.0, false), (32, 0.01, 0.0, false)],
        GearPosition => &[(3, 1.0, 0.0, false), (4, 1.0, 0.0, false)],
        LongitudinalAccel | LateralAccel => {
            &[(16, 0.01, 0.0, true), (16, 0.02, 0.0, true), (12, 0.1, 0.0, true), (16, 0.01, -320.0, false)]
        }
        TurnStalk => &[(2, 1.0, 0.0, false)],
        HazardSwitch | HeadlightSwitch | HornSwitch | LeftIndicatorLamp | RightIndicatorLamp | HeadlightsOn
        | DoorsLocked | DoorOpen(_) => &[(1, 1.0, 0.0, false)],
    }
}

fn label(semantic: Semantic) -> (String, &'static str) {
    use Semantic::*;
    let unit = match semantic {
        EngineRpm => "rpm",
        VehicleSpeed | WheelSpeed(_) => "km/h",
        ThrottlePosition | EngineLoad | BrakePedal | FuelLevel => "%",
        CoolantTemp | IntakeAirTemp => "degC",
        SteeringAngle => "deg",
        Odometer => "km",
        LongitudinalAccel | LateralAccel => "m/s2",
        _ => "",
    };
    let name = match semantic {
        DoorOpen(i) => format!("DoorOpen{}", ["FL", "FR", "RL", "RR"][usize::from(i % 4)]),
        other => format!("{other:?}"),
    };
    (name, unit)
}

/// What to put in a message.
struct Recipe<'a> {
    sender: EcuKind,
    /// The range its ID comes from. Lower wins arbitration, so faster messages get lower ones.
    band: (u16, u16),
    periods_ms: &'a [u64],
    values: Vec<Semantic>,
    /// A counter and a checksum, which receivers check.
    protected: bool,
    /// A counter that nobody checks.
    counter: bool,
    /// Bytes that always hold the same value.
    constants: usize,
}

struct Generator {
    rng: SimRng,
    /// Makes mostly stick to one byte order.
    big_endian: bool,
    ids: Vec<u16>,
}

impl Generator {
    fn chance(&mut self, p: f64) -> bool {
        self.rng.next_f64() < p
    }

    fn id(&mut self, (low, high): (u16, u16)) -> CanId {
        loop {
            let id = low + self.rng.below(u64::from(high - low)) as u16;
            if !self.ids.contains(&id) {
                self.ids.push(id);
                return CanId::Standard(id);
            }
        }
    }

    fn messages(&mut self) -> Vec<MessageSpec> {
        use Semantic::*;
        const FAST: (u16, u16) = (0x080, 0x280);
        const MEDIUM: (u16, u16) = (0x200, 0x480);
        const SLOW: (u16, u16) = (0x400, 0x700);

        let mut engine = vec![EngineRpm, ThrottlePosition, GearPosition];
        let mut engine_aux = vec![EngineLoad, IntakeAirTemp];
        if self.chance(0.5) { &mut engine } else { &mut engine_aux }.push(CoolantTemp);
        let mut steering = vec![SteeringAngle];
        let switches = vec![TurnStalk, HazardSwitch, HeadlightSwitch];
        let mut lamps = vec![LeftIndicatorLamp, RightIndicatorLamp, HeadlightsOn];
        let doors = vec![DoorsLocked, DoorOpen(0), DoorOpen(1), DoorOpen(2), DoorOpen(3)];

        let recipe = |sender, band, periods_ms, values| Recipe {
            sender,
            band,
            periods_ms,
            values,
            protected: false,
            counter: false,
            constants: 0,
        };
        let mut recipes = vec![
            Recipe { protected: true, ..recipe(EcuKind::Engine, FAST, &[10, 20][..], engine) },
            Recipe { constants: self.rng.below(3) as usize, ..recipe(EcuKind::Engine, MEDIUM, &[50, 100], engine_aux) },
            Recipe { protected: true, ..recipe(EcuKind::Abs, FAST, &[10, 20], vec![VehicleSpeed, BrakePedal]) },
        ];
        // The stalk must come slower than the body module forgets it, see `BLINK_CANCEL_DELAY`.
        let protected = self.chance(0.4);
        if self.chance(0.5) {
            recipes.push(recipe(EcuKind::SteeringColumn, FAST, &[10, 20], steering));
            recipes.push(Recipe { protected, ..recipe(EcuKind::SteeringColumn, MEDIUM, &[20, 25, 40, 50], switches) });
        } else {
            steering.extend(switches);
            recipes.push(Recipe { protected, ..recipe(EcuKind::SteeringColumn, MEDIUM, &[20, 25], steering) });
        }
        if self.chance(0.5) {
            recipes.push(recipe(EcuKind::Body, MEDIUM, &[50, 100], lamps));
            recipes.push(recipe(EcuKind::Body, SLOW, &[100, 200], doors));
        } else {
            lamps.extend(doors);
            recipes.push(recipe(EcuKind::Body, MEDIUM, &[50, 100, 200], lamps));
        }
        recipes.push(recipe(EcuKind::Cluster, SLOW, &[500, 1000], vec![Odometer, FuelLevel]));
        recipes.push(Recipe {
            counter: true,
            constants: 2,
            ..recipe(EcuKind::Infotainment, SLOW, &[200, 500, 1000], vec![])
        });
        for _ in 0..self.rng.below(4) {
            let sender = pick(&mut self.rng, &EcuKind::ALL);
            let (counter, constants) = (self.chance(0.5), 1 + self.rng.below(3) as usize);
            recipes.push(Recipe { counter, constants, ..recipe(sender, SLOW, &[100, 200, 500, 1000], vec![]) });
        }

        let mut sent = [0; EcuKind::ALL.len()];
        let mut messages = Vec::new();
        for r in &recipes {
            let n = &mut sent[r.sender.index()];
            *n += 1;
            let name = format!("{}_{n}", r.sender.code());
            let id = self.id(r.band);
            messages.push(self.message(id, &name, r));
        }
        messages
    }

    /// Scatters a recipe's signals over a frame.
    fn message(&mut self, id: CanId, name: &str, r: &Recipe) -> MessageSpec {
        let period = Duration::from_millis(pick(&mut self.rng, r.periods_ms));
        // Signals placed at random don't always leave room for the last one; then start over.
        // Every recipe fits 8 bytes comfortably, so this ends quickly.
        loop {
            let len = if r.protected { 8 } else { pick(&mut self.rng, &[4, 6, 8, 8]) };
            let new = MessageSpec::new(id, name, len, r.sender, period).jitter(period / 50);
            if let Some(done) = self.fill(new, r) {
                return done;
            }
        }
    }

    fn fill(&mut self, mut m: MessageSpec, r: &Recipe) -> Option<MessageSpec> {
        let len = m.def.len;
        let mut free: u64 = if len == 8 { u64::MAX } else { (1 << (len * 8)) - 1 };
        let name = m.def.name.clone();

        if r.protected {
            let byte_index = pick(&mut self.rng, &[0, len - 1, len - 1]);
            let (algorithm, crc) = match self.rng.below(4) {
                0 => (ChecksumAlgorithm::Xor8, false),
                1 => (ChecksumAlgorithm::Sum8, false),
                _ => {
                    let (_, poly, init, xor_out) = pick(&mut self.rng, CRC8_VARIANTS);
                    (ChecksumAlgorithm::Crc8 { poly, init, xor_out }, true)
                }
            };
            let data_id = (crc && self.chance(0.5)).then(|| u16::from(self.rng.next_u64() as u8));
            let signal = SignalDef::little_endian(format!("{name}_Checksum"), byte_index as u16 * 8, 8);
            free &= !bits(&signal);
            m = m
                .signal(signal, SignalRole::Checksum)
                .checksum(ChecksumSpec { algorithm, byte_index, data_id })
                .receiver_checks(true);
        }
        if r.protected || r.counter {
            let length = if self.chance(0.7) { 4 } else { 8 };
            let start = self.place(&mut free, len, length, false, 4)?;
            m = m.signal(SignalDef::little_endian(format!("{name}_Counter"), start, length), SignalRole::Counter);
        }
        let mut values = Vec::new();
        for &semantic in &r.values {
            values.push((semantic, pick(&mut self.rng, encodings(semantic))));
        }
        // Widest first, while there's room.
        values.sort_by_key(|&(_, (length, ..))| std::cmp::Reverse(length));
        for (semantic, (length, scale, offset, signed)) in values {
            let big = length > 8 && self.big_endian != self.chance(0.15);
            let start = self.place(&mut free, len, length, big, 1)?;
            let (label, unit) = label(semantic);
            let order = if big { ByteOrder::BigEndian } else { ByteOrder::LittleEndian };
            let mut s = SignalDef::new(label, start, length, order).scale_offset(scale, offset).unit(unit);
            if signed {
                s = s.signed();
            }
            let (min, max) = (s.raw_min() as f64 * scale + offset, s.raw_max() as f64 * scale + offset);
            m = m.signal(s.range(min, max), SignalRole::Value(semantic));
        }
        for i in 0..r.constants {
            let start = self.place(&mut free, len, 8, false, 1)?;
            let value = 1 + self.rng.below(255);
            m = m.signal(SignalDef::little_endian(format!("{name}_Const{i}"), start, 8), SignalRole::Constant(value));
        }
        Some(m)
    }

    /// A random free spot for a signal. Wide ones start at a byte's edge,
    /// narrow ones stay within a byte, at a multiple of `step`.
    fn place(&mut self, free: &mut u64, len: usize, length: u8, big: bool, step: u16) -> Option<u16> {
        let order = if big { ByteOrder::BigEndian } else { ByteOrder::LittleEndian };
        let spots: Vec<(u16, u64)> = (0..len as u16 * 8)
            .filter(|start| match (length >= 8, big) {
                (true, true) => start % 8 == 7,
                (true, false) => start % 8 == 0,
                (false, _) => start % 8 + u16::from(length) <= 8 && start % step == 0,
            })
            .map(|start| (start, SignalDef::new("", start, length, order)))
            .filter(|(_, s)| s.fits(len))
            .map(|(start, s)| (start, bits(&s)))
            .filter(|(_, b)| b & !*free == 0)
            .collect();
        if spots.is_empty() {
            return None;
        }
        let (start, used) = pick(&mut self.rng, &spots);
        *free &= !used;
        Some(start)
    }

    /// Puts the horn's bit beside the other switches.
    fn add_horn(&mut self, messages: &mut [MessageSpec]) {
        let m = messages.iter_mut().find(|m| m.carries(Semantic::TurnStalk)).expect("every make has a stalk");
        let len = m.def.len;
        let all: u64 = if len == 8 { u64::MAX } else { (1 << (len * 8)) - 1 };
        let mut free = m.def.signals.iter().fold(all, |free, s| free & !bits(s));
        let start = self.place(&mut free, len, 1, false, 1).expect("the switches never fill their message");
        let (label, _) = label(Semantic::HornSwitch);
        let signal = SignalDef::little_endian(label, start, 1).range(0.0, 1.0);
        *m = m.clone().signal(signal, SignalRole::Value(Semantic::HornSwitch));
    }

    /// The brake module's accelerometer, in a message of its own.
    fn add_accelerometer(&mut self, messages: &mut Vec<MessageSpec>) {
        use Semantic::{LateralAccel, LongitudinalAccel};
        let n = 1 + messages.iter().filter(|m| m.sender == EcuKind::Abs).count();
        let r = Recipe {
            sender: EcuKind::Abs,
            band: (0x080, 0x280),
            periods_ms: &[10, 20],
            values: vec![LongitudinalAccel, LateralAccel],
            protected: false,
            counter: self.chance(0.5),
            constants: 0,
        };
        let id = self.id(r.band);
        messages.push(self.message(id, &format!("ABS_{n}"), &r));
    }

    fn buses(&mut self) -> Vec<BusSpec> {
        let [drive, cabin, media] = pick(&mut self.rng, &BUS_NAMES);
        let mut first = vec![EcuKind::Engine, EcuKind::Abs];
        let mut second = vec![EcuKind::Body];
        for (ecu, p) in [(EcuKind::SteeringColumn, 0.4), (EcuKind::Cluster, 0.3)] {
            if self.chance(p) { &mut first } else { &mut second }.push(ecu);
        }
        let slow = [125_000, 250_000];
        if self.chance(0.3) {
            second.push(EcuKind::Infotainment);
            return vec![
                BusSpec::new(drive, 500_000, &first),
                BusSpec::new(cabin, pick(&mut self.rng, &slow), &second),
            ];
        }
        vec![
            BusSpec::new(drive, 500_000, &first),
            BusSpec::new(cabin, pick(&mut self.rng, &slow), &second),
            BusSpec::new(media, pick(&mut self.rng, &[125_000, 250_000, 500_000]), &[EcuKind::Infotainment]),
        ]
    }

    /// What the gateway must forward so that every ECU hears what it acts on,
    /// and a few things the radio likes to know.
    fn routes(&mut self, layout: &VehicleLayout) -> Vec<Route> {
        use Semantic::*;
        let mut wanted = vec![
            (EcuKind::Cluster, VehicleSpeed),
            (EcuKind::Cluster, EngineRpm),
            (EcuKind::Cluster, GearPosition),
            (EcuKind::Body, VehicleSpeed),
            (EcuKind::Body, GearPosition),
            (EcuKind::Body, TurnStalk),
            (EcuKind::Abs, SteeringAngle),
            (EcuKind::Infotainment, VehicleSpeed),
        ];
        for extra in [HeadlightsOn, Odometer] {
            if self.chance(0.7) {
                wanted.push((EcuKind::Infotainment, extra));
            }
        }
        let mut routes: Vec<Route> = Vec::new();
        for (ecu, semantic) in wanted {
            let (message, _) = layout.find(semantic).expect("every make sends it");
            let from = layout.bus_of(message.sender).expect("every ECU is wired");
            let to: BusId = layout.bus_of(ecu).expect("every ECU is wired");
            let route = Route { id: message.def.id, from, to };
            if from != to && !routes.contains(&route) {
                routes.push(route);
            }
        }
        routes
    }

    fn diag(&mut self, make: &str) -> Vec<DiagSpec> {
        use DidSource::{Live, Vin};
        let id = |base: u16, n: u16| CanId::Standard(base + n);
        // The engine always answers on the first address. The rest is up to the maker.
        let mut addresses = [1, 2, 3, 4, 5, 6, 7];
        shuffle(&mut self.rng, &mut addresses);
        let page = (1 + self.rng.below(0x80) as u16) << 8;
        let live = |semantic, bytes, scale, offset| Live { semantic, bytes, scale, offset };
        let own = [
            (
                EcuKind::Engine,
                vec![
                    (did::VIN, Vin),
                    (page, live(Semantic::EngineRpm, 2, 0.25, 0.0)),
                    (page + 1, live(Semantic::CoolantTemp, 1, 1.0, -40.0)),
                ],
            ),
            (EcuKind::Abs, vec![(page + 0x10, live(Semantic::VehicleSpeed, 2, 0.01, 0.0))]),
            (
                EcuKind::Body,
                vec![
                    (page + 0x20, DidSource::Setting(Setting::AutoLockKph)),
                    (page + 0x21, live(Semantic::DoorsLocked, 1, 1.0, 0.0)),
                ],
            ),
            (EcuKind::Cluster, vec![(did::VIN, Vin), (page + 0x30, live(Semantic::Odometer, 3, 0.1, 0.0))]),
        ];
        let initial = &make[..1];
        own.into_iter()
            .enumerate()
            .map(|(i, (ecu, own))| {
                let n = if i == 0 { 0 } else { addresses[i] };
                let part = format!("{initial}{:03}-{:05}", 100 + self.rng.below(900), 10_000 + self.rng.below(90_000));
                let software = format!("{} {}.{:02}", ecu.code(), 1 + self.rng.below(6), self.rng.below(60));
                let mut dids =
                    vec![(did::PART_NUMBER, DidSource::Text(part)), (did::SOFTWARE_VERSION, DidSource::Text(software))];
                dids.extend(own);
                DiagSpec {
                    ecu,
                    request: id(REQUEST_BASE, n),
                    response: id(RESPONSE_BASE, n),
                    dids,
                    memory: Vec::new(),
                    routines: Vec::new(),
                    firmware: None,
                    key: KeyAlgorithm {
                        rotate: pick(&mut self.rng, &[0, 0, 1, 3, 4, 5, 8]),
                        xor: 1 + self.rng.below(0xFFFF) as u16,
                    },
                }
            })
            .collect()
    }
}

/// The bits of an 8-byte frame a signal uses.
fn bits(signal: &SignalDef) -> u64 {
    signal.bit_positions().fold(0, |b, p| b | 1 << p)
}

const _: () = assert!(FUNCTIONAL_ID > 0x700, "generated IDs stay clear of diagnostics");
