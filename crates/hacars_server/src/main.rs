//! The server: worlds without a screen, for games on other computers.
//!
//! Everything it does is in `hacars_world::net`.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use hacars_world::event::{Event, Phase};
use hacars_world::net::PORT;
use hacars_world::net::load::{Load, measure};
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
        --measure         Don't serve anybody. Find out how many teams this computer can
                          take, with clients of its own. It takes a few minutes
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

struct Args {
    listen: Option<String>,
    port: u16,
    config: Config,
    event: Option<PathBuf>,
    web: Option<u16>,
    measure: bool,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let config = Config { log: true, ..Config::default() };
    let mut args = Args { listen: None, port: PORT, config, event: None, web: None, measure: false };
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
            "--web" => args.web = Some(number("--web", it.next())?),
            "--measure" => args.measure = true,
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    if args.web.is_some() && args.event.is_none() {
        return Err("--web shows the leaderboard of an event, so it needs --event".into());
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

/// Serves more and more teams until it's too much, and prints how each went.
fn report() -> std::io::Result<()> {
    const MOST_TEAMS: usize = 64;
    let cores = std::thread::available_parallelism()?;
    println!("This computer has {cores} processor cores. \"Worlds\" and \"network\" say how many of them the");
    println!("server keeps busy. The clients it's tested with need some as well, so it can do a little more.");
    let usual = Load { teams: 1, clients: 2, taps: 3, speed: 1.0 };
    let heavy = Load { teams: 1, clients: 4, taps: 6, speed: 4.0 };
    for (name, load) in [("Usual", usual), ("As heavy as it gets", heavy)] {
        let Load { clients, taps, speed, .. } = load;
        println!("\n{name}: {clients} players in a team, {taps} tapped cars, speed {speed}x");
        println!("teams   worlds  network   speed  updates/s  longest wait     MB/s");
        let mut best = 0;
        let doubling = std::iter::successors(Some(1), |n| Some(n * 2)).take_while(|&n| n <= MOST_TEAMS);
        for teams in doubling {
            let m = match measure(Load { teams, ..load }, Duration::from_secs(10)) {
                Ok(m) => m,
                Err(e) => {
                    println!("{teams:5}  broke down: {e}");
                    break;
                }
            };
            let (worlds, network) =
                m.cores.map_or(("?".into(), "?".into()), |(w, n)| (format!("{w:.2}"), format!("{n:.2}")));
            println!(
                "{teams:5}  {worlds:>7}  {network:>7}  {:5.0}%  {:9.1}  {:9} ms  {:7.2}",
                m.pace * 100.0,
                m.updates,
                m.longest_wait.as_millis(),
                m.bytes / 1e6,
            );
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
    if args.measure {
        return match report() {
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
    fn arguments() {
        let args = parse("--port 99 --teams 2 --listen 127.0.0.1").unwrap().unwrap();
        assert_eq!((args.port, args.config.max_teams, args.listen.as_deref()), (99, 2, Some("127.0.0.1")));
        assert!(!args.measure && parse("--measure").unwrap().unwrap().measure);
        assert!(parse("--port 99999").is_err() && parse("--nonsense").is_err() && parse("--teams").is_err());
        assert_eq!(parse("--event cup.ron").unwrap().unwrap().event, Some("cup.ron".into()));
        assert_eq!(parse("--web 8080 --event cup.ron").unwrap().unwrap().web, Some(8080));
        assert!(parse("--web 8080").is_err());
        assert!(parse("--help").unwrap().is_none());
    }
}
