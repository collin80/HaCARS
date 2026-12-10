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
use can_core::{CanFrame, CanId, NodeId, SignalDb};
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DemoDriver, DriverInput, Vehicle, VehicleConfig};

const HELP: &str = "\
hacars-cli: headless HaCARs car simulator

Simulates a Kestrel Motors Sparrow (fictional car) and prints its CAN traffic
the way can-utils does. It can also bridge the car's bus to a real SocketCAN
interface.

USAGE:
    hacars-cli [OPTIONS]

OPTIONS:
    -d, --duration <SECS>    Simulated seconds to run (default 10; with --vcan,
                             forever). 0 = forever.
    -f, --format <FORMAT>    candump  like `candump <iface>` (default)
                             log      like `candump -l` (for canplayer, SavvyCAN)
                             decoded  candump plus ground-truth decoding (spoilers!)
                             none     print no frames
    -i, --iface <NAME>       Interface name to print (default vcan0, or the --vcan name)
    -s, --seed <N>           Random seed for timing jitter (default 1)
    -r, --realtime           Pace the simulation to wall-clock time
        --driver <DRIVER>    demo    scripted 60-second drive loop (default)
                             parked  parked and idling, a quiet car to experiment on
    -e, --events             Report what the car visibly does (on stderr)
        --filter <IDS>       Only print these hex IDs, comma-separated (e.g. 1A4,25F)
        --export-dbc <PATH>  Write the ground-truth DBC (\"-\" = stdout) and exit
    -h, --help               Show this help

REAL-TOOL BRIDGE (Linux):
        --vcan <IFACE>       Connect the car's bus to a SocketCAN interface. Its
                             traffic appears there, and frames sent there by real
                             tools reach the car. Implies --realtime and --events.
                             By default no frames are printed (add -f to print them).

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

#[derive(Debug)]
struct Options {
    duration: Option<Duration>,
    format: Option<Format>,
    iface: String,
    seed: u64,
    realtime: bool,
    events: bool,
    driver: Driver,
    filter: Option<Vec<u32>>,
    export_dbc: Option<String>,
    vcan: Option<String>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut duration = None;
    let mut format = None;
    let mut iface = None;
    let mut opts = Options {
        duration: None,
        format: None,
        iface: String::new(),
        seed: 1,
        realtime: false,
        events: false,
        driver: Driver::Demo,
        filter: None,
        export_dbc: None,
        vcan: None,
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
            "-i" | "--iface" => iface = Some(value(&arg)?),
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
            "--vcan" => opts.vcan = Some(value(&arg)?),
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }

    // Defaults depend on whether we're bridging.
    let bridging = opts.vcan.is_some();
    opts.duration = duration.unwrap_or(if bridging { None } else { Some(Duration::from_secs(10)) });
    opts.format = format.unwrap_or(if bridging { None } else { Some(Format::Candump) });
    opts.iface = iface.or_else(|| opts.vcan.clone()).unwrap_or_else(|| "vcan0".into());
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
    let layout = kestrel_sparrow();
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

    let mut bridge = opts.vcan.as_deref().map(SocketCanBridge::open).transpose()?;
    let config = VehicleConfig { seed: opts.seed, ..Default::default() };
    let mut vehicle = Vehicle::new(layout, config).expect("reference layout is valid");
    let mut out = BufWriter::new(io::stdout().lock());
    let mut err = io::stderr().lock();
    let mut watcher = watch::Watcher::default();

    if let Some(b) = &bridge {
        writeln!(
            err,
            "Bridging a simulated {make} {model} to {iface} (Ctrl-C to stop).\n\
             Try: candump -ta {iface}    |    cansend {iface} 25F#0000010000000000",
            make = vehicle.layout().make,
            model = vehicle.layout().model,
            iface = b.iface()
        )?;
    }

    // Bridging runs at 1 ms resolution so frames reach vcan with realistic spacing.
    let chunk = if bridge.is_some() { Duration::from_millis(1) } else { Duration::from_millis(10) };
    let mut events = Vec::new();
    let mut received = Vec::new();
    let wall_start = Instant::now();

    while opts.duration.is_none_or(|d| vehicle.now().as_nanos() < d.as_nanos() as u64) {
        if let Some(b) = &mut bridge {
            b.receive(&mut received)?;
            for frame in received.drain(..) {
                vehicle.inject_from(frame, NodeId::EXTERNAL);
            }
        }

        let input = match opts.driver {
            Driver::Demo => DemoDriver.input_at(vehicle.now()),
            Driver::Parked => DriverInput::default(),
        };
        vehicle.advance(chunk, &input, &mut events);

        if let Some(b) = &mut bridge {
            b.forward(&events)?;
        }
        for event in events.drain(..) {
            let id = event.frame.id();
            if opts.filter.as_ref().is_some_and(|f| !f.contains(&id.raw())) {
                continue;
            }
            match opts.format {
                None => {}
                Some(Format::Candump) => writeln!(out, "{}", format_candump_line(&opts.iface, &event.frame))?,
                Some(Format::Log) => writeln!(out, "{}", format_log_line(event.timestamp, &opts.iface, &event.frame))?,
                Some(Format::Decoded) => {
                    let line = format_candump_line(&opts.iface, &event.frame);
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

    if let Some(b) = &bridge {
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
        assert_eq!(o.iface, "vcan0");
        assert_eq!(o.driver, Driver::Demo);
    }

    #[test]
    fn bridge_defaults() {
        let o = parse(&["--vcan", "vcan3", "--driver", "parked"]).unwrap().unwrap();
        assert_eq!(o.vcan.as_deref(), Some("vcan3"));
        assert_eq!(o.iface, "vcan3");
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
