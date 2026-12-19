//! The server: worlds without a screen, for games on other computers.
//!
//! Everything it does is in `hacars_world::net`.

use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use hacars_world::duel::Rules;
use hacars_world::event::{Event, Phase};
use hacars_world::net::PORT;
use hacars_world::net::load::{Health, Load, Measured, measure, measure_remote, serve_health};
use hacars_world::net::server::{Config, Server};
use hacars_world::net::web::Web;

const HELP: &str = "\
hacars_server: runs HaCARs for players on other computers

USAGE:
    hacars_server [OPTIONS]

OPTIONS:
        --listen <ADDR>   Listen only on this address of the computer (default: on
                          all of them)
        --port <N>        The port to listen on (default 7228)
        --clients <N>     How many can be connected at once (default 32)
        --teams <N>       How many teams there can be, each with a world of its own
                          (default 8)
        --event <FILE>    Hold a competition: challenges for points, with the rules in this
                          file. The standings are kept next to it
        --web <PORT>      Show the event's leaderboard as a web page on this port, for a
                          projector or a phone
        --lockdown <FILE> Other times, prices and points for teams that play Lockdown against
                          each other (see crates/hacars_world/missions/lockdown-rules.ron)
        --measure         Don't serve anybody. Find out how many teams this computer can
                          take, with clients of its own. It takes a few minutes
        --measure <HOST>  The same for the server on another computer, which has to be
                          started with --measured (and the same --port). The clients
                          run here, as they would at an event
        --measured        Serve the clients of a --measure on another computer. It also
                          reports its processor's time and temperature, on the next port
    -h, --help            Show this help

Players connect with `hacars --connect <this computer>`, or with \"Join a server\" in
the game's menu. Whoever names the same team plays together.

An event's file looks like this. Only the name and the code are needed:
    (
        name: \"Spring cup\",
        code: \"kestrel\",                       // to enter as a new team
        challenges: [\"c-brake\", \"c-horn\"],  // all of them if left out
        starts: Some(\"2026-12-20 10:00 +01:00\"),
        ends: Some(\"2026-12-20 16:00 +01:00\"),
        computers: Some(4),                    // for each team at the same time
        hints: Some(\"challenge-hints.ron\"),    // a file next to this one; without it there are none
    )
The server prints the complete code for new teams when it starts. The end of it makes sure that
nobody else can pose as this server, so give people all of it, and not over the event's network.
Every team that enters gets a code of its own, for its members and for coming back.
For the same event with nobody in it, move its .standings.ron file away.

The connections are encrypted. Without an event there are no passwords, and nothing proves that the
server is the right one, so then use it on a network you trust.
";

/// The most teams a measurement tries, and the most players in each.
const MOST_TEAMS: usize = 64;
const MOST_PLAYERS: usize = 4;

#[derive(Debug, PartialEq)]
enum Mode {
    Serve,
    /// Here, or on the server at this address.
    Measure(Option<String>),
    Measured,
}

struct Args {
    listen: Option<String>,
    port: u16,
    config: Config,
    event: Option<PathBuf>,
    web: Option<u16>,
    mode: Mode,
}

fn parse_args(it: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut it = it.peekable();
    let config = Config { log: true, ..Config::default() };
    let mut args = Args { listen: None, port: PORT, config, event: None, web: None, mode: Mode::Serve };
    fn number<T: std::str::FromStr>(flag: &str, v: Option<String>) -> Result<T, String> {
        let v = v.ok_or(format!("{flag} needs a value"))?;
        v.parse().map_err(|_| format!("invalid {flag} value {v:?}"))
    }
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--listen" => args.listen = Some(it.next().ok_or("--listen needs an address")?),
            "--port" => args.port = number("--port", it.next())?,
            "--clients" => args.config.max_clients = number("--clients", it.next())?,
            "--teams" => args.config.max_teams = number("--teams", it.next())?,
            "--event" => args.event = Some(it.next().ok_or("--event needs a file")?.into()),
            "--lockdown" => {
                args.config.lockdown = Rules::open(it.next().ok_or("--lockdown needs a file")?.as_ref())?;
            }
            "--web" => args.web = Some(number("--web", it.next())?),
            "--measure" => args.mode = Mode::Measure(it.next_if(|a| !a.starts_with('-'))),
            "--measured" => args.mode = Mode::Measured,
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    if args.web.is_some() && args.event.is_none() {
        return Err("--web shows the leaderboard of an event, so it needs --event".into());
    }
    if args.mode != Mode::Serve && args.event.is_some() {
        return Err("an event isn't measured: leave out --event".into());
    }
    Ok(Some(args))
}

fn listen(args: &Args, port: u16) -> std::io::Result<TcpListener> {
    match &args.listen {
        Some(address) => TcpListener::bind((address.trim_matches(['[', ']']), port)),
        // On Linux this takes IPv4 as well. Where there's no IPv6 at all, take that alone.
        None => TcpListener::bind(("::", port)).or_else(|_| TcpListener::bind(("0.0.0.0", port))),
    }
}

/// What the organizer should check before anybody comes.
fn describe(event: &Event) -> String {
    let span = |secs: u64| format!("{} h {} min", secs / 3600, secs % 3600 / 60);
    let when = match event.phase() {
        Phase::Before(secs) => format!("opens in {}", span(secs)),
        Phase::Open(Some(secs)) => format!("open for {}", span(secs)),
        Phase::Open(None) => "open".into(),
        Phase::Over => "over".into(),
    };
    let plan = event.plan();
    format!(
        "event \"{}\", {when}. Challenges: {}. Teams so far: {}\ncode for new teams: {}",
        plan.name,
        plan.challenges.len(),
        event.players(),
        event.invitation()
    ) + if plan.hints.is_none() { "\nno hints: the event's file doesn't name a file with them" } else { "" }
}

/// The addresses of `host` with `port`, unless it names a port of its own.
fn resolve(host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    let host = host.trim();
    let bare_v6 = host.matches(':').count() > 1 && !host.starts_with('[');
    let named = match host.rsplit_once(':') {
        _ if bare_v6 => format!("[{host}]:{port}"),
        Some((_, p)) if p.parse::<u16>().is_ok() => host.into(),
        _ => format!("{host}:{port}"),
    };
    let all: Vec<SocketAddr> = named.to_socket_addrs()?.collect();
    if all.is_empty() {
        return Err(std::io::Error::other(format!("can't find {host}")));
    }
    Ok(all)
}

/// The first of `addresses` where a measured server answers, with its health port.
fn measured_at(addresses: &[SocketAddr]) -> std::io::Result<(SocketAddr, Health)> {
    let mut why = Vec::new();
    for &at in addresses {
        let health = SocketAddr::new(at.ip(), at.port().wrapping_add(1));
        match Health::ask(health) {
            Ok(h) => return Ok((at, h)),
            Err(e) => why.push(format!("{health}: {e}")),
        }
    }
    Err(std::io::Error::other(format!(
        "no answer from a measured server ({}). Was it started with --measured, and the same --port?",
        why.join("; ")
    )))
}

/// Serves more and more teams until it's too much, and prints how each went: here, or on
/// the server at `remote` (its game port).
fn report(remote: Option<&[SocketAddr]>) -> std::io::Result<()> {
    let found = remote.map(measured_at).transpose()?;
    let health = found.as_ref().map(|(at, _)| SocketAddr::new(at.ip(), at.port().wrapping_add(1)));
    let run = |load: Load| match found.as_ref().zip(health) {
        Some(((server, _), health)) => measure_remote(load, Duration::from_secs(10), *server, health),
        None => measure(load, Duration::from_secs(10)),
    };
    match (&found, health) {
        (Some((_, Health { cores, .. })), Some(at)) => {
            println!("The server at {} has {cores} processor cores. \"Worlds\" and \"network\" say how many", at.ip());
            println!("of them it keeps busy. The clients run on this computer, and \"MB/s\" crosses the network.");
        }
        _ => {
            let cores = std::thread::available_parallelism()?;
            println!("This computer has {cores} processor cores. \"Worlds\" and \"network\" say how many of them the");
            println!("server keeps busy. The clients it's tested with need some as well, so it can do a little more.");
        }
    }
    println!("\"°C\" is how hot its processor got, and \"MHz\" the slowest its fastest core ran: one that's");
    println!("too hot slows down. A Raspberry Pi also says itself whether it did (\"slowed\").");
    let usual = Load { teams: 1, clients: 2, taps: 3, speed: 1.0 };
    let heavy = Load { teams: 1, clients: MOST_PLAYERS, taps: 6, speed: 4.0 };
    for (name, load) in [("Usual", usual), ("As heavy as it gets", heavy)] {
        let Load { clients, taps, speed, .. } = load;
        println!("\n{name}: {clients} players in a team, {taps} tapped cars, speed {speed}x");
        println!("teams   worlds  network   speed  updates/s  longest wait     MB/s     °C     MHz  slowed");
        let mut best = 0;
        let doubling = std::iter::successors(Some(1), |n| Some(n * 2)).take_while(|&n| n <= MOST_TEAMS);
        for teams in doubling {
            let m = match run(Load { teams, ..load }) {
                Ok(m) => m,
                Err(e) => {
                    println!("{teams:5}  broke down: {e}");
                    break;
                }
            };
            println!("{}", row(teams, &m));
            if !m.keeps_up() {
                break;
            }
            best = teams;
        }
        match best {
            0 => println!("That's too much for this computer."),
            MOST_TEAMS => println!("It kept up with all of them."),
            _ => println!("It kept up with {best}, but not with {}.", best * 2),
        }
    }
    Ok(())
}

/// One line of the table.
fn row(teams: usize, m: &Measured) -> String {
    let (worlds, network) = m.cores.map_or(("?".into(), "?".into()), |(w, n)| (format!("{w:.2}"), format!("{n:.2}")));
    let or_not = |v: Option<f64>| v.map_or("?".into(), |v| format!("{v:.0}"));
    format!(
        "{teams:5}  {worlds:>7}  {network:>7}  {:5.0}%  {:9.1}  {:9} ms  {:7.2}  {:>5}  {:>6}  {:>6}",
        m.pace * 100.0,
        m.updates,
        m.longest_wait.as_millis(),
        m.bytes / 1e6,
        or_not(m.celsius),
        or_not(m.mhz),
        m.slowed.map_or("?", |s| if s { "yes" } else { "no" }),
    )
}

/// Serves the clients of a measurement on another computer, and tells it how this one is doing.
fn be_measured(args: &Args) -> std::io::Result<()> {
    // Room for the most, and a world goes as soon as its team does.
    let config = Config {
        max_clients: MOST_TEAMS * MOST_PLAYERS,
        max_teams: MOST_TEAMS,
        keep_client: Duration::ZERO,
        keep_team: Duration::ZERO,
        log: false,
        event: None,
        ..Config::default()
    };
    let health = args.port.checked_add(1).ok_or_else(|| std::io::Error::other("--port has no port after it"))?;
    serve_health(listen(args, health)?)?;
    let server = Server::start(listen(args, args.port)?, config)?;
    let port = if args.port == PORT { String::new() } else { format!(" --port {}", args.port) };
    println!("Ready to be measured, on ports {} and {health}. On the other computer:", args.port);
    println!("    hacars_server --measure <this computer>{port}");
    println!("Stop this with Ctrl+C when that's done.");
    server.wait();
    Ok(())
}

fn main() -> ExitCode {
    let mut args = match parse_args(std::env::args().skip(1)) {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let special = match &args.mode {
        Mode::Serve => None,
        Mode::Measure(None) => Some(report(None)),
        Mode::Measure(Some(host)) => Some(resolve(host, args.port).and_then(|all| report(Some(&all)))),
        Mode::Measured => Some(be_measured(&args)),
    };
    if let Some(done) = special {
        return match done {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if let Some(file) = &args.event {
        match Event::open(file) {
            Ok(event) => {
                println!("{}", describe(&event));
                args.config.event = Some(Arc::new(event));
            }
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    // Kept until the server ends.
    let mut _web = None;
    if let Some((port, event)) = args.web.zip(args.config.event.clone()) {
        match listen(&args, port).and_then(|listener| Web::start(listener, event)) {
            Ok(web) => {
                println!("leaderboard: http://<this computer>:{}/", web.addr().port());
                _web = Some(web);
            }
            Err(e) => {
                eprintln!("error: can't show the leaderboard on port {port}: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    match listen(&args, args.port).and_then(|listener| Server::start(listener, args.config)) {
        Ok(server) => {
            println!("listening on {}", server.addr());
            server.wait();
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: can't listen on port {}: {e}", args.port);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Option<Args>, String> {
        parse_args(line.split_whitespace().map(String::from))
    }

    #[test]
    fn addresses() {
        assert_eq!(resolve("127.0.0.1", 9).unwrap(), ["127.0.0.1:9".parse().unwrap()]);
        assert_eq!(resolve("127.0.0.1:5", 9).unwrap(), ["127.0.0.1:5".parse().unwrap()]);
        assert_eq!(resolve("::1", 9).unwrap(), ["[::1]:9".parse().unwrap()]);
        assert_eq!(resolve("[::1]:5", 9).unwrap(), ["[::1]:5".parse().unwrap()]);
    }

    #[test]
    fn arguments() {
        let args = parse("--port 99 --teams 2 --listen 127.0.0.1").unwrap().unwrap();
        assert_eq!((args.port, args.config.max_teams, args.listen.as_deref()), (99, 2, Some("127.0.0.1")));
        assert_eq!(args.mode, Mode::Serve);
        assert_eq!(parse("--measure").unwrap().unwrap().mode, Mode::Measure(None));
        assert_eq!(parse("--measure --port 9").unwrap().unwrap().mode, Mode::Measure(None));
        assert_eq!(parse("--measure pi.local").unwrap().unwrap().mode, Mode::Measure(Some("pi.local".into())));
        assert_eq!(parse("--measured --port 9").unwrap().unwrap().mode, Mode::Measured);
        assert!(parse("--measured --event cup.ron").is_err());
        assert!(parse("--port 99999").is_err() && parse("--nonsense").is_err() && parse("--teams").is_err());
        assert_eq!(parse("--event cup.ron").unwrap().unwrap().event, Some("cup.ron".into()));
        assert_eq!(parse("--web 8080 --event cup.ron").unwrap().unwrap().web, Some(8080));
        assert!(parse("--web 8080").is_err());
        assert!(parse("--help").unwrap().is_none());
    }
}
