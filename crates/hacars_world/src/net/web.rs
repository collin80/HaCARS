//! The leaderboard as a web page, for a projector or a phone.
//!
//! It's the smallest web server that does: two fixed files and nothing to send to it. The
//! page only has what every player sees in the game.

use std::fmt::Write as _;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::event::{Event, ago, phase_text};

/// How often to look for somebody new.
const ACCEPT_EVERY: Duration = Duration::from_millis(50);
/// How long a browser may take to ask, and how much it may say.
const PATIENCE: Duration = Duration::from_secs(2);
const MAX_REQUEST: usize = 8192;
const MAX_VISITORS: usize = 32;

const STYLE: &str = "\
html{background:#15181c;color:#d8dce0;font-family:system-ui,sans-serif}\
body{margin:0;padding:3vh 4vw;font-size:max(15px,min(3.2vw,calc(76vh / (var(--rows) + 1) / 1.6)))}\
header{display:flex;flex-wrap:wrap;justify-content:space-between;align-items:baseline;font-size:max(18px,4vh)}\
h1{font-size:1.4em;margin:0}#phase{color:#f0b840}\
table{width:100%;border-collapse:collapse;margin-top:2vh}\
th{text-align:left;font-weight:normal;color:#8a929a}\
th,td{padding:.22em .5em;border-bottom:1px solid #2c3138;line-height:1.1}\
td.n,th.n{text-align:right;font-variant-numeric:tabular-nums}\
td.name{overflow-wrap:anywhere}tr.lead{color:#f0b840;font-weight:bold}\
body.lost #phase::after{content:' (no connection)';color:#e06050}";

/// Asks for the page again and again. A reload would end at the browser's error page if the
/// server was away for a moment, and nobody might be near the projector.
const SCRIPT: &str = "\
setInterval(async () => {
  try {
    const page = new DOMParser().parseFromString(await (await fetch('/')).text(), 'text/html');
    if (!page.getElementById('phase')) throw 0;
    document.body.replaceWith(document.adoptNode(page.body));
  } catch { document.body.classList.add('lost'); }
}, 3000);
";

/// The page being served. It ends when this is dropped.
pub struct Web {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Web {
    pub fn start(listener: TcpListener, event: Arc<Event>) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new().name("hacars-web".into()).spawn(move || {
            let visitors = Arc::new(AtomicUsize::new(0));
            while !stopped.load(Ordering::Relaxed) {
                let Ok((stream, _)) = listener.accept() else {
                    std::thread::sleep(ACCEPT_EVERY);
                    continue;
                };
                let visit = Visit::new(&visitors);
                if visitors.load(Ordering::Relaxed) > MAX_VISITORS {
                    continue;
                }
                let event = Arc::clone(&event);
                let _ = std::thread::Builder::new().name("hacars-page".into()).spawn(move || {
                    let _visit = visit;
                    let _ = answer(stream, &event);
                });
            }
        })?;
        Ok(Self { addr, stop, thread: Some(thread) })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Counts somebody for as long as they're being served.
struct Visit(Arc<AtomicUsize>);

impl Visit {
    fn new(visitors: &Arc<AtomicUsize>) -> Self {
        visitors.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(visitors))
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn answer(mut stream: TcpStream, event: &Event) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let began = Instant::now();
    let (mut request, mut piece) = (Vec::new(), [0; 1024]);
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut piece)?;
        if n == 0 || request.len() + n > MAX_REQUEST || began.elapsed() > PATIENCE {
            return Ok(());
        }
        request.extend(&piece[..n]);
    }
    let (status, kind, body) = match request.split(|&b| b == b' ').take(2).collect::<Vec<_>>()[..] {
        [b"GET", b"/"] => ("200 OK", "text/html", page(event)),
        [b"GET", b"/board.js"] => ("200 OK", "text/javascript", SCRIPT.into()),
        _ => ("404 Not Found", "text/plain", "There's only the leaderboard here, at /\n".into()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; script-src 'self'; connect-src 'self'\r\n\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Text as it has to be in a page. Teams choose their own names.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            '\'' => out += "&#39;",
            c => out.push(c),
        }
    }
    out
}

fn page(event: &Event) -> String {
    let (_, ranking) = event.ranking();
    let (now, name) = (event.now(), escape(&event.plan().name));
    let mut rows = String::new();
    for (i, r) in ranking.iter().enumerate() {
        let lead = if i == 0 && r.points > 0 { " class=\"lead\"" } else { "" };
        let place = if r.points > 0 { (i + 1).to_string() } else { "\u{2013}".into() };
        let last = r.reached.map(|t| ago(now, t)).unwrap_or_default();
        let (team, points, solved) = (escape(&r.name), r.points, r.solved);
        // Writing to a string can't fail.
        let _ = write!(
            rows,
            "<tr{lead}><td class=\"n\">{place}</td><td class=\"name\">{team}</td><td class=\"n\">{points}</td>\
             <td class=\"n\">{solved}</td><td class=\"n\">{last}</td></tr>"
        );
    }
    if ranking.is_empty() {
        rows = "<tr><td></td><td>No teams yet</td><td></td><td></td><td></td></tr>".into();
    }
    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{name}</title>\
         <style>{STYLE}</style><script src=\"/board.js\" defer></script></head>\
         <body style=\"--rows:{}\"><header><h1>{name}</h1><span id=\"phase\">{}</span></header><table>\
         <tr><th></th><th>Team</th><th class=\"n\">Points</th><th class=\"n\">Solved</th><th class=\"n\">Last</th></tr>\
         {rows}</table></body></html>\n",
        ranking.len().max(5),
        phase_text(event.phase()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::test_plan;

    fn get(web: &Web, request: &str) -> String {
        let mut s = TcpStream::connect(web.addr()).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn the_page_shows_the_teams_and_no_secrets() {
        let event = Arc::new(Event::unsaved(test_plan()));
        let web = Web::start(TcpListener::bind("127.0.0.1:0").unwrap(), Arc::clone(&event)).unwrap();
        assert!(get(&web, "GET / HTTP/1.1\r\n\r\n").contains("No teams yet"));
        event.enroll("<script>&\"Red'");
        let page = get(&web, "GET / HTTP/1.1\r\nHost: pi\r\n\r\n");
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("Test cup"));
        assert!(page.contains("&lt;script&gt;&amp;&quot;Red&#39;") && !page.contains("<script>&"));
        assert!(!page.contains(&event.team_code("<script>&\"Red'").unwrap()) && !page.contains(&event.plan().code));
        assert!(get(&web, "GET /board.js HTTP/1.1\r\n\r\n").contains("setInterval"));
        for other in ["GET /cup.standings.ron HTTP/1.1\r\n\r\n", "POST / HTTP/1.1\r\n\r\n", "\r\n\r\n"] {
            assert!(get(&web, other).starts_with("HTTP/1.1 404"), "{other:?}");
        }
    }
}
