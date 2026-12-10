//! `hacars-cli`: runs a simulated car without the game and prints its CAN
//! traffic in can-utils formats.
//!
//! ```text
//! hacars-cli                      # 10 s of traffic, like `candump vcan0`
//! hacars-cli -f log -d 60 > a.log # a candump -l log, ready for canplayer/SavvyCAN
//! hacars-cli -r --filter 1A4,25F  # live, only two IDs
//! hacars-cli -f decoded           # with ground-truth decoding (spoilers!)
//! hacars-cli --export-dbc car.dbc # the ground-truth DBC
//! ```

use std::fmt::Write as _;
use std::io::{self, BufWriter, ErrorKind, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use can_core::dbc::to_dbc;
use can_core::log::{format_candump_line, format_log_line};
use can_core::{CanId, SignalDb};
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DemoDriver, Vehicle, VehicleConfig};

const HELP: &str = "\
hacars-cli: headless HaCARs car simulator

Simulates a Kestrel Motors Sparrow (fictional) driving a scripted 60-second
loop, and prints its CAN traffic like can-utils does.

USAGE:
    hacars-cli [OPTIONS]

OPTIONS:
    -d, --duration <SECS>    Simulated seconds to run (default 10, 0 = forever)
    -f, --format <FORMAT>    candump  like `candump <iface>` (default)
                             log      like `candump -l` (for canplayer, SavvyCAN)
                             decoded  candump plus ground-truth decoding (spoilers!)
    -i, --iface <NAME>       Interface name to print (default vcan0)
    -s, --seed <N>           Random seed for timing jitter (default 1)
    -r, --realtime           Pace output to wall-clock time
        --filter <IDS>       Only show these hex IDs, comma-separated (e.g. 1A4,25F)
        --export-dbc <PATH>  Write the ground-truth DBC (\"-\" = stdout) and exit
    -h, --help               Show this help
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Candump,
    Log,
    Decoded,
}

#[derive(Debug)]
struct Options {
    duration: Option<Duration>,
    format: Format,
    iface: String,
    seed: u64,
    realtime: bool,
    filter: Option<Vec<u32>>,
    export_dbc: Option<String>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut opts = Options {
        duration: Some(Duration::from_secs(10)),
        format: Format::Candump,
        iface: "vcan0".into(),
        seed: 1,
        realtime: false,
        filter: None,
        export_dbc: None,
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
                opts.duration = (secs > 0.0).then(|| Duration::from_secs_f64(secs));
            }
            "-f" | "--format" => {
                opts.format = match value(&arg)?.as_str() {
                    "candump" => Format::Candump,
                    "log" => Format::Log,
                    "decoded" => Format::Decoded,
                    other => return Err(format!("unknown format {other:?}")),
                }
            }
            "-i" | "--iface" => opts.iface = value(&arg)?,
            "-s" | "--seed" => {
                let v = value(&arg)?;
                opts.seed = v.parse().map_err(|_| format!("invalid seed {v:?}"))?;
            }
            "-r" | "--realtime" => opts.realtime = true,
            "--filter" => {
                let ids = value(&arg)?
                    .split(',')
                    .map(|s| {
                        let s = s.trim().trim_start_matches("0x");
                        u32::from_str_radix(s, 16).map_err(|_| format!("invalid hex ID {s:?}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                opts.filter = Some(ids);
            }
            "--export-dbc" => opts.export_dbc = Some(value(&arg)?),
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    Ok(Some(opts))
}

/// `VehicleSpeed=42.17 km/h, BrakePedal=0 %`
fn decode_summary(db: &SignalDb, frame: &can_core::CanFrame) -> String {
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

fn run(opts: &Options) -> io::Result<()> {
    let layout = kestrel_sparrow();
    let db = layout.signal_db();

    if let Some(path) = &opts.export_dbc {
        let text = to_dbc(&db);
        return if path == "-" { io::stdout().write_all(text.as_bytes()) } else { std::fs::write(path, text) };
    }

    let config = VehicleConfig { seed: opts.seed, ..Default::default() };
    let mut vehicle = Vehicle::new(layout, config).expect("reference layout is valid");
    let mut out = BufWriter::new(io::stdout().lock());
    let mut events = Vec::new();
    let chunk = Duration::from_millis(10);
    let wall_start = Instant::now();

    while opts.duration.is_none_or(|d| vehicle.now().as_nanos() < d.as_nanos() as u64) {
        let input = DemoDriver.input_at(vehicle.now());
        vehicle.advance(chunk, &input, &mut events);

        for event in events.drain(..) {
            let id = event.frame.id();
            if let Some(filter) = &opts.filter {
                if !filter.contains(&id.raw()) {
                    continue;
                }
            }
            match opts.format {
                Format::Candump => writeln!(out, "{}", format_candump_line(&opts.iface, &event.frame))?,
                Format::Log => writeln!(out, "{}", format_log_line(event.timestamp, &opts.iface, &event.frame))?,
                Format::Decoded => {
                    let line = format_candump_line(&opts.iface, &event.frame);
                    let name = db.message(id).map_or("?", |m| m.name.as_str());
                    writeln!(out, "{line:<52} {name:<15} {}", decode_summary(&db, &event.frame))?;
                }
            }
        }

        if opts.realtime {
            out.flush()?;
            let sim = Duration::from_nanos(vehicle.now().as_nanos());
            if let Some(ahead) = sim.checked_sub(wall_start.elapsed()) {
                std::thread::sleep(ahead);
            }
        }
    }
    out.flush()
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
    // Make sure filter IDs are possible CAN IDs, to catch typos early.
    if let Some(ids) = &opts.filter {
        if let Some(bad) = ids.iter().find(|&&id| id > CanId::EXTENDED_MAX) {
            eprintln!("error: 0x{bad:X} is not a valid CAN ID");
            return ExitCode::from(2);
        }
    }
    match run(&opts) {
        Ok(()) => ExitCode::SUCCESS,
        // Piping into `head` and similar is fine.
        Err(e) if e.kind() == ErrorKind::BrokenPipe => ExitCode::SUCCESS,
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
        assert_eq!(o.format, Format::Log);
        assert_eq!(o.filter, Some(vec![0x1A4, 0x25F]));
        assert_eq!(o.seed, 9);
        assert!(o.realtime);
        assert!(parse(&["--help"]).unwrap().is_none());
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["-d"]).is_err());
        assert!(parse(&["-d", "-1"]).is_err());
        assert!(parse(&["-f", "xml"]).is_err());
    }
}
