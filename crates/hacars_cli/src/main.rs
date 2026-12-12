//! `hacars-cli`: runs a simulated car without the game and connects its CAN
//! traffic to can-utils formats or to a real SocketCAN interface.
//!
//! ```text
//! hacars-cli                      # 10 s of traffic, like `candump vcan0`
//! hacars-cli -f log -d 60 > a.log # a candump -l log, ready for canplayer/SavvyCAN
//! hacars-cli -r --filter 1A4,25F  # live, only two IDs
//! hacars-cli -f decoded           # with ground-truth decoding (spoilers!)
//! hacars-cli --export-dbc car.dbc # the ground-truth DBC
//! hacars-cli --vcan vcan0         # bridge: candump/cansend/SavvyCAN on vcan0
//! hacars-cli --car merlin         # three buses behind a gateway
//! hacars-cli --car lanner         # two CAN FD buses and a classic one
//! hacars-cli --car gen:7          # a car of a generated make
//! ```

mod watch;

use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, BufWriter, ErrorKind, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use can_bridge::SocketCanBridge;
use can_core::dbc::to_dbc;
use can_core::log::{format_candump_line, format_log_line};
use can_core::{BusId, CanFrame, CanId, NodeId, SignalDb};
use vehicle_sim::lanner::kestrel_lanner;
use vehicle_sim::procgen::Make;
use vehicle_sim::reference::{kestrel_merlin, kestrel_sparrow};
use vehicle_sim::{DemoDriver, DriverInput, EcuKind, Vehicle, VehicleConfig, VehicleLayout};

const HELP: &str = "\
hacars-cli: headless HaCARs car simulator

Simulates a Kestrel Motors car (fictional) and prints its CAN traffic the way
can-utils does. It can also bridge the car's buses to real SocketCAN interfaces.

USAGE:
    hacars-cli [OPTIONS]

OPTIONS:
    -d, --duration <SECS>    Simulated seconds to run (default 10; with --vcan,
                             forever). 0 = forever.
    -f, --format <FORMAT>    candump  like `candump <iface>` (default)
                             log      like `candump -l` (for canplayer, SavvyCAN)
                             decoded  candump plus ground-truth decoding (spoilers!)
                             none     print no frames
        --car <CAR>          sparrow  everything on one bus (default)
                             merlin   powertrain, body and infotainment buses,
                                      joined by a gateway
                             lanner   CAN FD, with end-to-end protected messages
                             gen:N         a small car of the make generated from
                                           seed N, everything on one bus
                             gen:N:large   its large one: two or three buses
                                           and a gateway
    -i, --iface <NAMES>      Interface names to print, one per bus, comma-separated
                             (default vcan0,vcan1,..., or the --vcan names)
    -s, --seed <N>           Random seed for timing jitter (default 1)
    -r, --realtime           Pace the simulation to wall-clock time
        --driver <DRIVER>    demo    scripted 60-second drive loop (default)
                             parked  parked and idling, a quiet car to experiment on
    -e, --events             Report what the car visibly does (on stderr)
        --filter <IDS>       Only print these hex IDs, comma-separated (e.g. 1A4,25F)
        --export-dbc <PATH>  Write the ground-truth DBC (\"-\" = stdout) and exit
    -h, --help               Show this help

REAL-TOOL BRIDGE (Linux):
        --vcan <IFACES>      Connect the car's bus to a SocketCAN interface. Its
                             traffic appears there, and frames sent there by real
                             tools reach the car. Implies --realtime and --events.
                             By default no frames are printed (add -f to print them).
                             For a car with several buses, name one interface per
                             bus: --car merlin --vcan vcan0,vcan1,vcan2

    Create the interface once with:  scripts/setup-vcan.sh
    Then, in other terminals:        candump -ta vcan0
                                     cansend vcan0 25F#0000010000000000
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Candump,
    Log,
    Decoded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Driver {
    Demo,
    Parked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Car {
    Sparrow,
    Merlin,
    Lanner,
    /// From a generated make.
    Generated {
        seed: u64,
        large: bool,
    },
}

impl Car {
    fn layout(self) -> VehicleLayout {
        match self {
            Self::Sparrow => kestrel_sparrow(),
            Self::Merlin => kestrel_merlin(),
            Self::Lanner => kestrel_lanner(),
            Self::Generated { seed, large } => {
                let make = Make::generate(seed);
                if large { make.large } else { make.small }
            }
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "sparrow" => Some(Self::Sparrow),
            "merlin" => Some(Self::Merlin),
            "lanner" => Some(Self::Lanner),
            _ => {
                let seed = text.strip_prefix("gen:")?;
                let (seed, large) = seed.strip_suffix(":large").map_or((seed, false), |s| (s, true));
                Some(Self::Generated { seed: seed.parse().ok()?, large })
            }
        }
    }
}

#[derive(Debug)]
struct Options {
    car: Car,
    duration: Option<Duration>,
    format: Option<Format>,
    /// One name per bus.
    ifaces: Vec<String>,
    seed: u64,
    realtime: bool,
    events: bool,
    driver: Driver,
    filter: Option<Vec<u32>>,
    export_dbc: Option<String>,
    /// Interfaces to bridge, one per bus from the first. Empty: no bridge.
    vcan: Vec<String>,
}

fn name_list(flag: &str, v: &str) -> Result<Vec<String>, String> {
    let names: Vec<String> = v.split(',').map(|s| s.trim().to_string()).collect();
    if names.iter().any(String::is_empty) {
        return Err(format!("{flag}: empty interface name in {v:?}"));
    }
    Ok(names)
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut duration = None;
    let mut format = None;
    let mut ifaces: Option<Vec<String>> = None;
    let mut opts = Options {
        car: Car::Sparrow,
        duration: None,
        format: None,
        ifaces: Vec::new(),
        seed: 1,
        realtime: false,
        events: false,
        driver: Driver::Demo,
        filter: None,
        export_dbc: None,
        vcan: Vec::new(),
    };
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "-d" | "--duration" => {
                let v = value(&arg)?;
                let secs: f64 = v.parse().map_err(|_| format!("invalid duration {v:?}"))?;
                if !secs.is_finite() || secs < 0.0 {
                    return Err(format!("invalid duration {v:?}"));
                }
                duration = Some((secs > 0.0).then(|| Duration::from_secs_f64(secs)));
            }
            "-f" | "--format" => {
                format = Some(match value(&arg)?.as_str() {
                    "candump" => Some(Format::Candump),
                    "log" => Some(Format::Log),
                    "decoded" => Some(Format::Decoded),
                    "none" => None,
                    other => return Err(format!("unknown format {other:?}")),
                })
            }
            "-i" | "--iface" => ifaces = Some(name_list(&arg, &value(&arg)?)?),
            "--car" => {
                let v = value(&arg)?;
                opts.car = Car::parse(&v)
                    .ok_or_else(|| format!("unknown car {v:?} (sparrow, merlin, lanner, gen:N or gen:N:large)"))?;
            }
            "-s" | "--seed" => {
                let v = value(&arg)?;
                opts.seed = v.parse().map_err(|_| format!("invalid seed {v:?}"))?;
            }
            "-r" | "--realtime" => opts.realtime = true,
            "-e" | "--events" => opts.events = true,
            "--driver" => {
                opts.driver = match value(&arg)?.as_str() {
                    "demo" => Driver::Demo,
                    "parked" => Driver::Parked,
                    other => return Err(format!("unknown driver {other:?}")),
                }
            }
            "--filter" => {
                let ids = value(&arg)?
                    .split(',')
                    .map(|s| {
                        let s = s.trim().trim_start_matches("0x");
                        let id = u32::from_str_radix(s, 16).map_err(|_| format!("invalid hex ID {s:?}"))?;
                        if id > CanId::EXTENDED_MAX {
                            return Err(format!("0x{id:X} is not a valid CAN ID"));
                        }
                        Ok(id)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                opts.filter = Some(ids);
            }
            "--export-dbc" => opts.export_dbc = Some(value(&arg)?),
            "--vcan" => opts.vcan = name_list(&arg, &value(&arg)?)?,
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }

    // Defaults depend on whether we're bridging.
    let bridging = !opts.vcan.is_empty();
    opts.duration = duration.unwrap_or(if bridging { None } else { Some(Duration::from_secs(10)) });
    opts.format = format.unwrap_or(if bridging { None } else { Some(Format::Candump) });
    let buses = opts.car.layout().buses.len();
    for (flag, names) in [("--iface", ifaces.as_ref()), ("--vcan", Some(&opts.vcan))] {
        if names.is_some_and(|n| n.len() > buses) {
            return Err(format!("{flag} names more interfaces than the car has buses ({buses})"));
        }
    }
    opts.ifaces = ifaces.unwrap_or_else(|| opts.vcan.clone());
    // Name any buses left over after the ones given, skipping names in use.
    let mut n = 0;
    while opts.ifaces.len() < buses {
        let name = format!("vcan{n}");
        if !opts.ifaces.contains(&name) {
            opts.ifaces.push(name);
        }
        n += 1;
    }
    if bridging {
        opts.realtime = true;
        opts.events = true;
    }
    Ok(Some(opts))
}

/// `VehicleSpeed=42.17 km/h, BrakePedal=0 %`
fn decode_summary(db: &SignalDb, frame: &CanFrame) -> String {
    let mut out = String::new();
    if let Some((_, values)) = db.decode(frame) {
        for (i, v) in values.iter().enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            let _ = write!(out, "{sep}{}={}", v.signal.name, round(v.value));
            if !v.signal.unit.is_empty() {
                let _ = write!(out, " {}", v.signal.unit);
            }
        }
    }
    out
}

/// Trims float noise: 0.30000000000000004 becomes 0.3.
fn round(x: f64) -> f64 {
    (x * 1e6).round() / 1e6
}

fn run(opts: &Options) -> Result<(), Box<dyn Error>> {
    let layout = opts.car.layout();
    let db = layout.signal_db();

    if let Some(path) = &opts.export_dbc {
        let text = to_dbc(&db);
        if path == "-" {
            io::stdout().write_all(text.as_bytes())?;
        } else {
            std::fs::write(path, text)?;
        }
        return Ok(());
    }

    let mut bridges = opts.vcan.iter().map(|i| SocketCanBridge::open(i)).collect::<Result<Vec<_>, _>>()?;
    let config = VehicleConfig { seed: opts.seed, ..Default::default() };
    let mut vehicle = Vehicle::new(layout, config).expect("reference layouts are valid");
    let mut out = BufWriter::new(io::stdout().lock());
    let mut err = io::stderr().lock();
    let mut watcher = watch::Watcher::default();

    if !bridges.is_empty() {
        let VehicleLayout { make, model, buses, .. } = vehicle.layout();
        writeln!(err, "Bridging a simulated {make} {model} (Ctrl-C to stop).")?;
        if buses.len() > 1 {
            for (i, bus) in buses.iter().enumerate() {
                let to = bridges.get(i).map_or("not bridged", |b| b.iface());
                writeln!(err, "  {} bus: {to}", bus.name)?;
            }
        }
        // The column module's bus is where a stalk frame does something.
        let stalk = vehicle.layout().bus_of(EcuKind::SteeringColumn).and_then(|b| opts.vcan.get(b.index()));
        writeln!(err, "Try: candump -ta {}", opts.vcan.join(" "))?;
        if let Car::Lanner | Car::Generated { .. } = opts.car {
            writeln!(err, "Finding the right frames is up to you. --export-dbc has the answers.")?;
        } else if let Some(iface) = stalk {
            writeln!(err, "     cansend {iface} 25F#0000010000000000")?;
        }
    }

    // Bridging runs at 1 ms resolution so frames reach vcan with realistic spacing.
    let chunk = if !bridges.is_empty() { Duration::from_millis(1) } else { Duration::from_millis(10) };
    let mut events = Vec::new();
    let mut received = Vec::new();
    let mut bridged = Vec::new();
    let wall_start = Instant::now();

    while opts.duration.is_none_or(|d| vehicle.now().as_nanos() < d.as_nanos() as u64) {
        for (i, b) in bridges.iter_mut().enumerate() {
            b.receive(&mut received)?;
            for frame in received.drain(..) {
                vehicle.inject_from(BusId(i as u8), frame, NodeId::EXTERNAL);
            }
        }

        let input = match opts.driver {
            Driver::Demo => DemoDriver.input_at(vehicle.now()),
            Driver::Parked => DriverInput::default(),
        };
        vehicle.advance(chunk, &input, &mut events);

        for (i, b) in bridges.iter_mut().enumerate() {
            bridged.clear();
            bridged.extend(events.iter().filter(|e| e.bus.index() == i));
            b.forward(&bridged)?;
        }
        for event in events.drain(..) {
            let id = event.frame.id();
            let iface = &opts.ifaces[event.bus.index()];
            if opts.filter.as_ref().is_some_and(|f| !f.contains(&id.raw())) {
                continue;
            }
            match opts.format {
                None => {}
                Some(Format::Candump) => writeln!(out, "{}", format_candump_line(iface, &event.frame))?,
                Some(Format::Log) => writeln!(out, "{}", format_log_line(event.timestamp, iface, &event.frame))?,
                Some(Format::Decoded) => {
                    let line = format_candump_line(iface, &event.frame);
                    let name = db.message(id).map_or("?", |m| m.name.as_str());
                    writeln!(out, "{line:<52} {name:<15} {}", decode_summary(&db, &event.frame))?;
                }
            }
        }
        if opts.events {
            watcher.report(&vehicle, &mut err)?;
        }

        if opts.realtime {
            out.flush()?;
            let sim = Duration::from_nanos(vehicle.now().as_nanos());
            if let Some(ahead) = sim.checked_sub(wall_start.elapsed()) {
                std::thread::sleep(ahead);
            }
        }
    }
    out.flush()?;

    for b in &bridges {
        let s = b.stats();
        writeln!(
            err,
            "bridge {}: sent {}, received {}, dropped {}, CAN FD refused {}, ignored {}",
            b.iface(),
            s.sent,
            s.received,
            s.dropped,
            s.fd_refused,
            s.ignored
        )?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let opts = match parse_args(std::env::args().skip(1)) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    match run(&opts) {
        Ok(()) => ExitCode::SUCCESS,
        // Piping into `head` and similar is fine.
        Err(e) if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == ErrorKind::BrokenPipe) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Options>, String> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_options() {
        let o = parse(&["-d", "0", "-f", "log", "--filter", "1A4,0x25f", "-s", "9", "-r"]).unwrap().unwrap();
        assert_eq!(o.duration, None);
        assert_eq!(o.format, Some(Format::Log));
        assert_eq!(o.filter, Some(vec![0x1A4, 0x25F]));
        assert_eq!(o.seed, 9);
        assert!(o.realtime);
        assert!(!o.events);
        assert!(parse(&["--help"]).unwrap().is_none());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["-d"]).is_err());
        assert!(parse(&["-d", "-1"]).is_err());
        assert!(parse(&["-f", "xml"]).is_err());
        assert!(parse(&["--filter", "20000000"]).is_err());
    }

    #[test]
    fn defaults_without_bridge() {
        let o = parse(&[]).unwrap().unwrap();
        assert_eq!(o.duration, Some(Duration::from_secs(10)));
        assert_eq!(o.format, Some(Format::Candump));
        assert_eq!(o.ifaces, ["vcan0"]);
        assert_eq!(o.car, Car::Sparrow);
        assert_eq!(o.driver, Driver::Demo);
    }

    #[test]
    fn a_car_with_several_buses() {
        let o = parse(&["--car", "merlin"]).unwrap().unwrap();
        assert_eq!(o.ifaces, ["vcan0", "vcan1", "vcan2"]);
        let o = parse(&["--car", "merlin", "--vcan", "vcan1,can7"]).unwrap().unwrap();
        assert_eq!(o.vcan, ["vcan1", "can7"]);
        assert_eq!(o.ifaces, ["vcan1", "can7", "vcan0"], "the third bus isn't bridged but still has a name");
        assert!(parse(&["--vcan", "vcan0,vcan1"]).is_err(), "a Sparrow has one bus");
        assert!(parse(&["--car", "merlin", "--vcan", "vcan0,"]).is_err());
        assert!(parse(&["--car", "zebra"]).is_err());
        assert!(parse(&["--car", "gen:x"]).is_err());
        let o = parse(&["--car", "gen:7"]).unwrap().unwrap();
        assert_eq!(o.car, Car::Generated { seed: 7, large: false });
        let o = parse(&["--car", "gen:7:large"]).unwrap().unwrap();
        assert!(o.car.layout().buses.len() > 1);
    }

    #[test]
    fn bridge_defaults() {
        let o = parse(&["--vcan", "vcan3", "--driver", "parked"]).unwrap().unwrap();
        assert_eq!(o.vcan, ["vcan3"]);
        assert_eq!(o.ifaces, ["vcan3"]);
        assert_eq!(o.duration, None);
        assert_eq!(o.format, None);
        assert!(o.realtime && o.events);
        assert_eq!(o.driver, Driver::Parked);
        // Explicit choices win.
        let o = parse(&["--vcan", "vcan0", "-d", "5", "-f", "candump"]).unwrap().unwrap();
        assert_eq!(o.duration, Some(Duration::from_secs(5)));
        assert_eq!(o.format, Some(Format::Candump));
    }
}
