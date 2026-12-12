//! UDS against the simulated ECUs, through a real ISO-TP link.

use std::time::Duration;

use can_core::isotp::{IsoTpConfig, IsoTpLink};
use can_core::uds::{Session, read_request, write_request};
use can_core::{BusEvent, BusId, CanFrame, CanId};
use vehicle_sim::reference::{BODY, INFOTAINMENT, POWERTRAIN, kestrel_merlin, kestrel_sparrow};
use vehicle_sim::{DriverInput, EcuKind, GearSelector, Vehicle, VehicleConfig, VehicleLayout};

const ENGINE: u16 = 0;
const ABS: u16 = 1;
const BCM: u16 = 2;
const CLUSTER: u16 = 3;

/// A car with a tester plugged into one of its buses.
struct Bench {
    car: Vehicle,
    bus: BusId,
    input: DriverInput,
    log: Vec<BusEvent>,
}

impl Bench {
    fn new(layout: VehicleLayout, bus: BusId) -> Self {
        let mut car = Vehicle::new(layout, VehicleConfig { seed: 9, ..Default::default() }).unwrap();
        let input = DriverInput::default();
        car.advance(Duration::from_millis(200), &input, &mut Vec::new());
        Self { car, bus, input, log: Vec::new() }
    }

    fn wait(&mut self, secs: f64) {
        self.car.advance(Duration::from_secs_f64(secs), &self.input, &mut self.log);
    }

    /// Sends a request to one ECU and returns its answer, if any within 300 ms.
    fn ask(&mut self, ecu: u16, request: &[u8]) -> Option<Vec<u8>> {
        let (tx, rx) = (CanId::Standard(0x7E0 + ecu), CanId::Standard(0x7E8 + ecu));
        let mut link = IsoTpLink::new(IsoTpConfig::new(tx, rx));
        link.send(request, self.car.now()).unwrap();
        for _ in 0..300 {
            let mut frames = Vec::new();
            link.poll(self.car.now(), &mut frames).unwrap();
            for f in frames {
                self.car.inject(self.bus, f);
            }
            let first = self.log.len();
            self.wait(0.001);
            for e in self.log[first..].iter().filter(|e| e.bus == self.bus) {
                if let Some(answer) = link.on_frame(&e.frame, e.timestamp) {
                    return Some(answer.unwrap());
                }
            }
        }
        None
    }

    fn unlock(&mut self, ecu: u16) -> Vec<u8> {
        self.ask(ecu, &[0x10, 3]).unwrap();
        let seed = self.ask(ecu, &[0x27, 1]).unwrap();
        let [hi, lo] = self.key(ecu, &seed).to_be_bytes();
        self.ask(ecu, &[0x27, 2, hi, lo]).unwrap()
    }

    fn key(&self, ecu: u16, seed: &[u8]) -> u16 {
        assert_eq!(seed[..2], [0x67, 1]);
        self.car.layout().diag[ecu as usize].key.key(u16::from_be_bytes([seed[2], seed[3]]))
    }
}

#[test]
fn the_vin_can_be_read_from_any_bus() {
    let cars = [(kestrel_sparrow(), BusId(0)), (kestrel_merlin(), POWERTRAIN), (kestrel_merlin(), BODY)];
    for (layout, bus) in cars.into_iter().chain([(kestrel_merlin(), INFOTAINMENT)]) {
        let mut b = Bench::new(layout, bus);
        for ecu in [ENGINE, CLUSTER] {
            let answer = b.ask(ecu, &read_request(0xF190)).unwrap();
            assert_eq!(answer[..3], [0x62, 0xF1, 0x90]);
            assert_eq!(std::str::from_utf8(&answer[3..]).unwrap(), b.car.vin());
        }
        assert_eq!(b.car.vin().len(), 17);
        assert_eq!(b.ask(ABS, &read_request(0xF190)).unwrap(), [0x7F, 0x22, 0x31]);
        assert_eq!(b.ask(4, &read_request(0xF190)), None, "nobody there");
    }
}

#[test]
fn reads_live_values_and_several_at_once() {
    let mut b = Bench::new(kestrel_sparrow(), BusId(0));
    b.input = DriverInput { selector: GearSelector::Drive, throttle: 0.4, ..Default::default() };
    b.wait(5.0);
    let speed = b.ask(ABS, &read_request(0x0200)).unwrap();
    let kph = f64::from(u16::from_be_bytes([speed[3], speed[4]])) * 0.01;
    assert!((kph - b.car.state().speed_kph()).abs() < 1.0);
    // Coolant, something unknown, then the session.
    let many = b.ask(ENGINE, &[0x22, 0x01, 0x01, 0x99, 0x99, 0xF1, 0x86]).unwrap();
    assert_eq!((&many[..3], &many[4..]), (&[0x62, 0x01, 0x01][..], &[0xF1, 0x86, 1][..]));
}

#[test]
fn a_request_to_everyone_is_answered_by_those_who_can() {
    let mut b = Bench::new(kestrel_merlin(), INFOTAINMENT);
    let all = |b: &mut Bench, data: &[u8]| -> Vec<u32> {
        b.log.clear();
        b.car.inject(INFOTAINMENT, CanFrame::classic(CanId::Standard(0x7DF), data).unwrap());
        b.wait(0.1);
        let on = b.log.iter().filter(|e| e.bus == INFOTAINMENT && e.frame.id().raw() >= 0x7E8);
        on.map(|e| e.frame.id().raw()).collect()
    };
    let mut present = all(&mut b, &[2, 0x3E, 0]);
    present.sort();
    assert_eq!(present, [0x7E8, 0x7E9, 0x7EA, 0x7EB]);
    assert_eq!(all(&mut b, &[3, 0x22, 0x02, 0x00]), [0x7E9], "the others keep quiet");
    assert!(all(&mut b, &[2, 0x3E, 0x80]).is_empty(), "asked not to answer");
}

#[test]
fn unlocking_lets_you_change_when_the_doors_lock() {
    let mut b = Bench::new(kestrel_merlin(), INFOTAINMENT);
    let write = write_request(0x0300, &[100]);
    assert_eq!(b.ask(BCM, &write).unwrap(), [0x7F, 0x2E, 0x7F], "not in the default session");
    assert_eq!(b.ask(BCM, &[0x10, 3]).unwrap(), [0x50, 3, 0, 0x32, 1, 0xF4]);
    assert_eq!(b.ask(BCM, &write).unwrap(), [0x7F, 0x2E, 0x33], "not unlocked");
    assert_eq!(b.unlock(BCM), [0x67, 2]);
    assert_eq!(b.ask(BCM, &[0x27, 1]).unwrap(), [0x67, 1, 0, 0], "already unlocked");
    assert_eq!(b.ask(BCM, &write_request(0x0300, &[1])).unwrap(), [0x7F, 0x2E, 0x31]);
    assert_eq!(b.ask(BCM, &write_request(0x0301, &[1])).unwrap(), [0x7F, 0x2E, 0x31], "read-only");
    assert_eq!(b.ask(BCM, &write).unwrap(), [0x6E, 3, 0]);
    assert_eq!(b.ask(BCM, &read_request(0x0300)).unwrap(), [0x62, 3, 0, 100]);

    b.input = DriverInput { selector: GearSelector::Drive, throttle: 0.4, ..Default::default() };
    b.wait(8.0);
    let kph = b.car.state().speed_kph();
    assert!((20.0..100.0).contains(&kph), "{kph}");
    assert!(!b.car.outputs().doors_locked, "they'd have locked at 15");
}

#[test]
fn wrong_keys_lock_the_door() {
    let mut b = Bench::new(kestrel_sparrow(), BusId(0));
    assert_eq!(b.ask(ENGINE, &[0x27, 1]).unwrap(), [0x7F, 0x27, 0x7F]);
    b.ask(ENGINE, &[0x10, 3]).unwrap();
    assert_eq!(b.ask(ENGINE, &[0x27, 2, 0, 0]).unwrap(), [0x7F, 0x27, 0x24], "no seed yet");
    for nrc in [0x35, 0x35, 0x36] {
        let seed = b.ask(ENGINE, &[0x27, 1]).unwrap();
        let [hi, lo] = (b.key(ENGINE, &seed) ^ 1).to_be_bytes();
        assert_eq!(b.ask(ENGINE, &[0x27, 2, hi, lo]).unwrap(), [0x7F, 0x27, nrc]);
    }
    assert_eq!(b.ask(ENGINE, &[0x27, 1]).unwrap(), [0x7F, 0x27, 0x37]);
    b.ask(ENGINE, &[0x10, 3]).unwrap();
    assert_eq!(b.ask(ENGINE, &[0x27, 1]).unwrap(), [0x7F, 0x27, 0x37], "a new session is no way round it");
    b.wait(10.0);
    assert_eq!(b.unlock(ENGINE), [0x67, 2]);
}

#[test]
fn sessions_end_unless_kept_alive() {
    let mut b = Bench::new(kestrel_sparrow(), BusId(0));
    b.unlock(BCM);
    let state = |b: &Bench| {
        let (_, s) = b.car.diagnostics().find(|(k, _)| *k == EcuKind::Body).unwrap();
        (s.session(), s.unlocked())
    };
    for _ in 0..4 {
        b.wait(3.0);
        b.car.inject(BusId(0), CanFrame::classic(CanId::Standard(0x7E2), &[2, 0x3E, 0x80]).unwrap());
    }
    assert_eq!(state(&b), (Session::Extended, true));
    b.wait(5.1);
    assert_eq!(state(&b), (Session::Default, false));
}

#[test]
fn malformed_requests_are_refused() {
    let mut b = Bench::new(kestrel_sparrow(), BusId(0));
    for (request, nrc) in [
        (&[0x31, 1][..], 0x11),
        (&[0x10], 0x13),
        (&[0x10, 2], 0x12),
        (&[0x22], 0x13),
        (&[0x22, 0xF1], 0x13),
        (&[0x3E, 5], 0x12),
    ] {
        assert_eq!(b.ask(ENGINE, request).unwrap(), [0x7F, request[0], nrc], "{request:02X?}");
    }
    // A long request arrives whole: 20 DIDs, of which one exists.
    let mut long = vec![0x22];
    for n in 0..20u16 {
        long.extend((0x0101 + n * 0x10).to_be_bytes());
    }
    assert_eq!(b.ask(ENGINE, &long).unwrap()[..3], [0x62, 0x01, 0x01]);
}

/// Diagnostics leave the car's ordinary traffic alone.
#[test]
fn diagnostics_do_not_disturb_the_schedule() {
    let count = |b: &Bench| b.log.iter().filter(|e| e.frame.id().raw() < 0x700).count();
    let (mut quiet, mut busy) = (Bench::new(kestrel_sparrow(), BusId(0)), Bench::new(kestrel_sparrow(), BusId(0)));
    assert!(busy.ask(ENGINE, &read_request(0xF190)).is_some());
    quiet.wait(3.0);
    while busy.car.now() < quiet.car.now() {
        busy.wait(0.001);
    }
    assert!(quiet.log.iter().all(|e| e.frame.id().raw() < 0x700), "silent until asked");
    assert!(count(&quiet).abs_diff(count(&busy)) <= 1);
}
