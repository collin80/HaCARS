//! The server: worlds without a screen, for games on other computers.
//!
//! Everything it does is in `hacars_world::net`.

use std::net::TcpListener;
use std::process::ExitCode;

use hacars_world::net::PORT;
use hacars_world::net::server::{Config, Server};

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
    -h, --help            Show this help

Players connect with `hacars --connect <this computer>`, or with \"Join a server\" in
the game's menu. Whoever names the same team plays together.

Nothing is encrypted and there are no passwords. Use it on a network you trust, and
don't make it reachable from the internet.
";

struct Args {
    listen: Option<String>,
    port: u16,
    config: Config,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Option<Args>, String> {
    let mut args = Args { listen: None, port: PORT, config: Config { log: true, ..Config::default() } };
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
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    Ok(Some(args))
}

fn listen(args: &Args) -> std::io::Result<TcpListener> {
    match &args.listen {
        Some(address) => TcpListener::bind((address.trim_matches(['[', ']']), args.port)),
        // On Linux this takes IPv4 as well. Where there's no IPv6 at all, take that alone.
        None => TcpListener::bind(("::", args.port)).or_else(|_| TcpListener::bind(("0.0.0.0", args.port))),
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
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
    match listen(&args).and_then(|listener| Server::start(listener, args.config)) {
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
        assert!(parse("--port 99999").is_err() && parse("--nonsense").is_err() && parse("--teams").is_err());
        assert!(parse("--help").unwrap().is_none());
    }
}
