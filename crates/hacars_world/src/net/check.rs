//! Looks at what came over the network before the session does it.
//!
//! The session trusts its own game's windows, which only let sensible numbers
//! through. Anybody can send anything to a server.

use std::time::Duration;

use vehicle_sim::DriverInput;

use crate::duel::{Defence, DuelCommand};
use crate::link::{Answer, Command, DiagCommand, Start, TapNote, TimeCommand, TxCommand};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::mission::score::Sheet;
use crate::session::{MAX_SIGNALS, SPEEDS};
use crate::sim::scenario::MAX_TRAFFIC;
use crate::sim::tester::{ADDRESSES, Target};
use crate::sim::transmit::TxJob;

/// The longest names and the longest notes, in bytes.
const MAX_NAME: usize = 200;
const MAX_TEXT: usize = 5000;
/// The most missions, hints or decisions in a save.
const MAX_ENTRIES: usize = 1000;
/// The longest ISO-TP message.
const MAX_REQUEST: usize = 4095;
const MAX_REPLAY: Duration = Duration::from_secs(24 * 3600);
/// CAN FD's 64 bytes.
const FRAME_BITS: u16 = 512;
const MIN_PERIOD: Duration = Duration::from_millis(1);
const MAX_PERIOD: Duration = Duration::from_secs(3600);

type Verdict = Result<(), &'static str>;

fn need(ok: bool, why: &'static str) -> Verdict {
    if ok { Ok(()) } else { Err(why) }
}

/// Corrects what can be corrected. The rest is refused, with the reason.
pub fn check(command: &mut Command) -> Verdict {
    match command {
        Command::Start(start) => check_start(start),
        Command::Time(TimeCommand::SetSpeed(s)) => need(SPEEDS.contains(s), "no such speed"),
        Command::Drive(input) => {
            calm(input);
            Ok(())
        }
        Command::Transmit { command, .. } => check_transmit(command),
        Command::Answer { answer: Answer::Text(text), .. } => need(text.len() <= MAX_TEXT, "answer too long"),
        Command::Answer { answer: Answer::Signal(s), .. } | Command::KeepSignal(s) => check_signal(s),
        Command::NoteTap(_, TapNote { name, note }) => {
            need(name.len() <= MAX_NAME && note.len() <= MAX_TEXT, "note too long")
        }
        Command::Duel(DuelCommand::Protect(d)) => need(d.len() <= Defence::ALL.len(), "no such defences"),
        Command::Time(_)
        | Command::LeaveSeat
        | Command::TakeWheel(_)
        | Command::Tap(_)
        | Command::Untap(_)
        | Command::View(_)
        | Command::ViewBus(_)
        | Command::Inject { .. }
        | Command::Answer { .. }
        | Command::Hint(_)
        | Command::Duel(_)
        | Command::ForgetSignal(_)
        | Command::Decide { .. } => Ok(()),
    }
}

fn check_start(start: &mut Start) -> Verdict {
    start.traffic = start.traffic.min(MAX_TRAFFIC);
    let Progress { completed, hints_used, signals, choices, name, mission, sheet, .. } = &start.progress;
    let entries = completed.len().max(hints_used.len()).max(choices.len()).max(sheet.len());
    need(entries <= MAX_ENTRIES && signals.len() <= MAX_SIGNALS, "save too big")?;
    let choices = choices.iter().flat_map(|(a, b)| [a, b]);
    let mut texts =
        completed.iter().chain(hints_used.keys()).chain(choices).chain(mission).chain(sheet.keys()).chain([name]);
    need(texts.all(|t| t.len() <= MAX_NAME), "save too big")?;
    let modest = |s: &Sheet| s.hints.len() <= MAX_ENTRIES && s.hints.iter().all(|&n| n <= MAX_ENTRIES);
    need(sheet.values().all(modest), "no such score")?;
    signals.iter().try_for_each(check_signal)
}

fn check_signal(s: &PlayerSignal) -> Verdict {
    need([&s.make, &s.id, &s.name, &s.unit].iter().all(|t| t.len() <= MAX_NAME), "signal name too long")?;
    need((1..=64).contains(&s.length) && s.start_bit < FRAME_BITS, "no such signal")
}

/// Nobody can press a pedal further than to the floor.
fn calm(input: &mut DriverInput) {
    let within = |v: f64, min: f64, max: f64| if v.is_finite() { v.clamp(min, max) } else { 0.0 };
    input.throttle = within(input.throttle, 0.0, 1.0);
    input.brake = within(input.brake, 0.0, 1.0);
    input.steering_deg = within(input.steering_deg, -720.0, 720.0);
}

fn check_transmit(command: &mut TxCommand) -> Verdict {
    match command {
        TxCommand::SendOnce(job) | TxCommand::Start(job) => check_job(job),
        TxCommand::Stop(_) | TxCommand::StopAll => Ok(()),
        TxCommand::Replay(frames) => need(frames.iter().all(|(at, _)| *at <= MAX_REPLAY), "replay too long"),
        TxCommand::Diag(diag) => check_diag(diag),
        // Any times will do: only the gaps between them are used, and those are limited there.
        TxCommand::Script(_) => Ok(()),
    }
}

fn check_job(job: &mut TxJob) -> Verdict {
    job.sent = 0;
    if !job.period.is_zero() {
        job.period = job.period.clamp(MIN_PERIOD, MAX_PERIOD);
    }
    if let Some(counter) = &job.counter {
        let def = &counter.def;
        need((1..=64).contains(&def.length) && def.start_bit < FRAME_BITS, "no such counter")?;
    }
    need(job.checksum.is_none_or(|c| c.byte_index < 64), "no such checksum")?;
    need(job.auth.is_none_or(|a| a.spec.first <= 64 && a.spec.mac_len <= 16), "no such MAC")
}

fn check_diag(command: &DiagCommand) -> Verdict {
    let known = |target: &Target| match target {
        Target::Ecu(n) => *n < ADDRESSES,
        Target::Everyone => true,
    };
    match command {
        DiagCommand::Request(target, payload) => need(known(target) && payload.len() <= MAX_REQUEST, "no such request"),
        DiagCommand::Scan(ecu, _) | DiagCommand::UpdateCluster(ecu) => need(*ecu < ADDRESSES, "no such ECU"),
        DiagCommand::KeepAlive(target) => need(target.as_ref().is_none_or(known), "no such ECU"),
        DiagCommand::ClearLog => Ok(()),
    }
}
