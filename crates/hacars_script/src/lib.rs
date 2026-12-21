//! Runs a player's Python program against one of a car's buses.
//!
//! The interpreter is RustPython, on a thread of its own. The program sees a `can` module like
//! python-can's and a `time` module (`prelude.py`), and nothing of the computer it runs on: no
//! files, no network, no other programs.
//!
//! **Time.** The program lives on the car's time, but only hears of it in pieces: the game gets
//! news once per picture, with everything that has happened since the last. So the program has a
//! clock of its own, which goes through that piece at the program's pace. `recv` puts it to when
//! the frame came, `sleep` moves it on, and whatever is sent carries the clock's time. When it
//! has reached the end of the piece, the program waits for the next one. That's why a loop with
//! `sleep(0.005)` really sends every 5 ms, however few pictures there are.
//!
//! [`Script::feed`] and [`Script::take_sent`] are all that connects it to a game, so tests can
//! play missions with it ([`Script::settle`] makes that repeatable).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use can_core::{BusEvent, CanFrame, CanId, NodeId, SimTime};
use rustpython_vm as python;

use python::builtins::PyBaseExceptionRef;
use python::compiler::Mode;
use python::function::{ArgSequence, IntoPyNativeFn};
use python::scope::Scope;
use python::signal::{UserSignalSender, user_signal_channel};
use python::{AsObject, Interpreter, PyObjectRef, PyResult, VirtualMachine};

const PRELUDE: &str = include_str!("prelude.py");
/// What tracebacks call the player's program.
const NAME: &str = "program.py";
/// The modules a program can import.
pub const MODULES: &str = "can, time, math, random, struct, collections, itertools, functools";

/// Frames that a program hasn't got round to. After that it loses the oldest.
const MAX_INBOX: usize = 20_000;
/// It waits when so many bytes of text haven't been picked up.
const MAX_OUTPUT: usize = 64 * 1024;
/// The interpreter needs a lot of stack for programs that call themselves.
const STACK: usize = 64 << 20;
/// How often a program is asked to stop, and after how many times it has to.
const ASK_EVERY: Duration = Duration::from_millis(20);
const ASK_TIMES: u32 = 10;
/// How many lines of a traceback are shown at either end.
const TRACE_LINES: usize = 8;

/// How a program ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// It came to its end.
    Finished,
    /// By an error, which is in its output.
    Failed,
    /// Somebody stopped it.
    Stopped,
}

#[derive(Default)]
struct State {
    /// The piece of time that the program is in.
    since: SimTime,
    now: SimTime,
    /// The program's own clock.
    clock: SimTime,
    inbox: VecDeque<BusEvent>,
    /// IDs and masks. With none, everything is let through.
    filters: Vec<(u32, u32)>,
    sent: Vec<(SimTime, CanFrame)>,
    output: String,
    /// It can't go on before there's news.
    waiting: bool,
    warned: bool,
    ending: Option<Ending>,
}

impl State {
    fn wants(&self, frame: &CanFrame) -> bool {
        let id = frame.id().raw();
        self.filters.is_empty() || self.filters.iter().any(|(want, mask)| id & mask == want & mask)
    }

    /// Working things out takes no time on the program's clock, but it can't stay behind forever.
    fn catch_up(&mut self) {
        self.clock = self.clock.max(self.since);
    }
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    stopping: AtomicBool,
    /// How often it was asked to stop.
    asked: AtomicU32,
}

/// Thrown through the interpreter when a program won't stop.
struct Enough;

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fails if the program has been stopped.
    fn go_on(&self, vm: &VirtualMachine) -> PyResult<()> {
        if !self.stopping.load(SeqCst) {
            return Ok(());
        }
        // `except:` without a name catches this too, so it can only be asked so often.
        if self.asked.fetch_add(1, SeqCst) >= ASK_TIMES {
            resume_unwind(Box::new(Enough));
        }
        Err(vm.new_exception_empty(vm.ctx.exceptions.keyboard_interrupt.to_owned()))
    }

    /// Waits until `ready` finds what it looks for.
    fn wait<T>(&self, vm: &VirtualMachine, mut ready: impl FnMut(&mut State) -> Option<T>) -> PyResult<T> {
        let mut state = self.state();
        loop {
            // (Not while the state is locked: this may leave by a panic.)
            if self.stopping.load(SeqCst) {
                drop(state);
                self.go_on(vm)?;
                state = self.state();
            }
            state.catch_up();
            if let Some(found) = ready(&mut state) {
                state.waiting = false;
                return Ok(found);
            }
            state.waiting = true;
            self.changed.notify_all();
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn sleep_until(&self, vm: &VirtualMachine, until: SimTime) -> PyResult<()> {
        self.wait(vm, |s| (s.now >= until).then(|| s.clock = s.clock.max(until)))
    }

    fn recv(&self, vm: &VirtualMachine, timeout: Option<f64>) -> PyResult<Option<BusEvent>> {
        let until = timeout.map(|t| seconds(vm, t.max(0.0))).transpose()?;
        let mut deadline = None;
        self.wait(vm, |s| {
            let deadline = *deadline.get_or_insert_with(|| until.map(|t| s.clock + t));
            while let Some(event) = s.inbox.front().copied() {
                if deadline.is_some_and(|d| event.timestamp > d) {
                    break;
                }
                s.inbox.pop_front();
                if s.wants(&event.frame) {
                    s.clock = s.clock.max(event.timestamp);
                    return Some(Some(event));
                }
            }
            let late = deadline.filter(|&d| s.now >= d)?;
            s.clock = s.clock.max(late);
            Some(None)
        })
    }

    /// Says what's wrong if it can't be sent.
    fn send(&self, vm: &VirtualMachine, frame: Outgoing) -> PyResult<Option<String>> {
        let id = if frame.extended {
            CanId::extended(frame.id)
        } else {
            u16::try_from(frame.id).map_err(|_| can_core::FrameError::InvalidId(frame.id)).and_then(CanId::standard)
        };
        let made = id.and_then(|id| {
            if frame.fd { CanFrame::fd_padded(id, &frame.data, frame.brs) } else { CanFrame::classic(id, &frame.data) }
        });
        let sent = match made {
            Ok(frame) => frame,
            Err(e) => return Ok(Some(e.to_string())),
        };
        // About as long as the frame takes on the bus. Otherwise a loop without a pause in it
        // would send more than any bus can carry.
        let takes = Duration::from_micros(2 * (50 + 9 * sent.data().len() as u64));
        let (until, mistaken) = self.wait(vm, |s| {
            s.sent.push((s.clock, sent));
            let mistaken = frame.extended && frame.id <= u32::from(CanId::STANDARD_MAX) && !s.warned;
            s.warned |= mistaken;
            Some((s.clock + takes, mistaken))
        })?;
        if mistaken {
            let id = frame.id;
            self.write(
                vm,
                &format!(
                    "Note: ID {id:X} was sent with 29 bits, which is another ID than {id:03X}.\n\
                 For 11 bits, add is_extended_id=False to the Message.\n"
                ),
            )?;
        }
        self.sleep_until(vm, until)?;
        Ok(None)
    }

    fn write(&self, vm: &VirtualMachine, text: &str) -> PyResult<()> {
        self.wait(vm, |s| (s.output.len() < MAX_OUTPUT).then(|| s.output.push_str(text)))
    }
}

struct Outgoing {
    id: u32,
    extended: bool,
    fd: bool,
    brs: bool,
    data: Vec<u8>,
}

fn seconds(vm: &VirtualMachine, secs: f64) -> PyResult<Duration> {
    // Longer than any game, but not so long that the clock runs over.
    const LONGEST: f64 = 1e9;
    if secs.is_nan() {
        return Err(vm.new_value_error("that's not a number of seconds"));
    }
    Ok(Duration::from_secs_f64(secs.clamp(0.0, LONGEST)))
}

/// A running program, or one that has ended. It's stopped when this is dropped.
pub struct Script {
    shared: Arc<Shared>,
    stop: UserSignalSender,
}

impl Script {
    /// Runs `source`, from this moment on the car's clock.
    pub fn start(source: &str, now: SimTime) -> Self {
        let shared = Arc::new(Shared::default());
        {
            let mut state = shared.state();
            (state.since, state.now, state.clock) = (now, now, now);
        }
        let (stop, signals) = user_signal_channel();
        let (theirs, source) = (Arc::clone(&shared), source.to_owned());
        let work = move || {
            let shared = Arc::clone(&theirs);
            let ran = catch_unwind(AssertUnwindSafe(move || {
                let interpreter =
                    Interpreter::with_init(Default::default(), move |vm| vm.set_user_signal_channel(signals));
                interpreter.enter(|vm| run(vm, &shared, &source, now))
            }));
            let ending = ran.unwrap_or_else(|why| {
                if !why.is::<Enough>() {
                    theirs.state().output.push_str("The interpreter itself has crashed. That's a bug in it.\n");
                    return Ending::Failed;
                }
                Ending::Stopped
            });
            let mut state = theirs.state();
            (state.ending, state.waiting) = (Some(ending), false);
            theirs.changed.notify_all();
        };
        if let Err(e) = thread::Builder::new().name("python".into()).stack_size(STACK).spawn(work) {
            let mut state = shared.state();
            state.output = format!("Python couldn't be started: {e}\n");
            state.ending = Some(Ending::Failed);
        }
        Self { shared, stop }
    }

    /// Tells it what has been on its bus until `now`. Frames that the player's tools have sent
    /// are left out, its own among them.
    pub fn feed<'a>(&self, now: SimTime, events: impl IntoIterator<Item = &'a BusEvent>) {
        let mut state = self.shared.state();
        state.inbox.extend(events.into_iter().filter(|e| e.origin != NodeId::ATTACKER));
        let too_many = state.inbox.len().saturating_sub(MAX_INBOX);
        state.inbox.drain(..too_many);
        if now > state.now {
            (state.since, state.now) = (state.now, now);
        }
        state.waiting = false;
        self.shared.changed.notify_all();
    }

    /// What it has sent since the last time, with the times of its own clock.
    pub fn take_sent(&self) -> Vec<(SimTime, CanFrame)> {
        std::mem::take(&mut self.shared.state().sent)
    }

    /// What it has printed since the last time. Its error is the last thing.
    pub fn take_output(&self) -> String {
        let mut state = self.shared.state();
        let output = std::mem::take(&mut state.output);
        if output.len() >= MAX_OUTPUT {
            self.shared.changed.notify_all();
        }
        output
    }

    /// Whether everything it sent and said has been taken.
    pub fn idle(&self) -> bool {
        let state = self.shared.state();
        state.sent.is_empty() && state.output.is_empty()
    }

    /// `None` while it runs.
    pub fn ending(&self) -> Option<Ending> {
        self.shared.state().ending
    }

    /// Asks it to stop, and makes it if it won't. That takes a moment: see [`Self::ending`].
    pub fn stop(&self) {
        if self.ending().is_some() || self.shared.stopping.swap(true, SeqCst) {
            return;
        }
        self.shared.changed.notify_all();
        let (shared, stop) = (Arc::clone(&self.shared), self.stop.clone());
        // Interpreters share one flag that says "look for signals", so another one can take it
        // away. That's why this doesn't ask once and leave.
        thread::spawn(move || {
            while shared.state().ending.is_none() {
                let theirs = Arc::clone(&shared);
                if stop.send(Box::new(move |vm| theirs.go_on(vm))).is_err() {
                    return;
                }
                thread::sleep(ASK_EVERY);
                shared.changed.notify_all();
            }
        });
    }

    /// Waits until it has ended, or can't go on without news. For tests. Gives up after
    /// `patience`, and says so.
    pub fn settle(&self, patience: Duration) -> bool {
        let busy = |s: &mut State| s.ending.is_none() && !s.waiting;
        let state = self.shared.state();
        let waited = self.shared.changed.wait_timeout_while(state, patience, busy);
        !waited.unwrap_or_else(PoisonError::into_inner).1.timed_out()
    }
}

impl Drop for Script {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(vm: &VirtualMachine, shared: &Arc<Shared>, source: &str, now: SimTime) -> Ending {
    let prepared = prepare(vm, shared, now);
    let scope = vm.new_scope_with_builtins();
    let main = scope.globals.set_item("__name__", vm.ctx.new_str("__main__").into(), vm);
    let result = prepared.and(main).and_then(|()| execute(vm, scope, source, NAME));
    let Err(error) = result else { return Ending::Finished };
    let is = |class: &python::Py<python::builtins::PyType>| error.fast_isinstance(class);
    if shared.stopping.load(SeqCst) {
        return Ending::Stopped;
    }
    if is(vm.ctx.exceptions.system_exit) {
        return Ending::Finished;
    }
    let mut text = String::new();
    if vm.write_exception(&mut text, &error).is_err() {
        text = "It failed, and so did the attempt to say why.\n".into();
    }
    text = shorten(text.trim_end());
    if is(vm.ctx.exceptions.module_not_found_error) {
        text += &format!("The modules here are {MODULES}.\n");
    }
    // It has ended, so this doesn't wait for anybody.
    shared.state().output.push_str(&text);
    Ending::Failed
}

fn execute(vm: &VirtualMachine, scope: Scope, source: &str, name: &str) -> PyResult<()> {
    let code = vm.compile(source, Mode::Exec, name).map_err(|e| e.into_pyexception(vm, Some(source)))?;
    vm.run_code_obj(code, scope).map(drop)
}

/// A program that calls itself too often has a thousand lines that say so.
fn shorten(trace: &str) -> String {
    let lines: Vec<&str> = trace.lines().collect();
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i < TRACE_LINES || i + TRACE_LINES >= lines.len() {
            text += line.trim_end();
            text.push('\n');
        } else if i == TRACE_LINES {
            text += &format!("  ... {} more lines ...\n", lines.len() - 2 * TRACE_LINES);
        }
    }
    text
}

/// Gives the interpreter its modules.
fn prepare(vm: &VirtualMachine, shared: &Arc<Shared>, now: SimTime) -> Result<(), PyBaseExceptionRef> {
    let scope = vm.new_scope_with_builtins();
    let with = || Arc::clone(shared);

    let s = with();
    define(vm, &scope, "_write", move |text: String, vm: &VirtualMachine| s.write(vm, &text))?;
    let s = with();
    define(vm, &scope, "_sleep", move |secs: f64, vm: &VirtualMachine| -> PyResult<()> {
        let secs = seconds(vm, secs)?;
        let until = s.wait(vm, |state| Some(state.clock + secs))?;
        s.sleep_until(vm, until)
    })?;
    let s = with();
    define(vm, &scope, "_now", move |vm: &VirtualMachine| s.wait(vm, |state| Some(state.clock.as_secs_f64())))?;
    let s = with();
    define(vm, &scope, "_recv", move |timeout: Option<f64>, vm: &VirtualMachine| -> PyResult<PyObjectRef> {
        let Some(event) = s.recv(vm, timeout)? else { return Ok(vm.ctx.none()) };
        let (id, kind) = (event.frame.id(), event.frame.kind());
        let brs = matches!(kind, can_core::FrameKind::Fd { brs: true, .. });
        let fields: Vec<PyObjectRef> = vec![
            vm.ctx.new_float(event.timestamp.as_secs_f64()).into(),
            vm.ctx.new_int(id.raw()).into(),
            vm.ctx.new_bool(id.is_extended()).into(),
            vm.ctx.new_bool(kind != can_core::FrameKind::Classic).into(),
            vm.ctx.new_bool(brs).into(),
            vm.ctx.new_bytes(event.frame.data().to_vec()).into(),
        ];
        Ok(vm.ctx.new_tuple(fields).into())
    })?;
    let s = with();
    define(
        vm,
        &scope,
        "_send",
        move |id: i64, extended: bool, fd: bool, brs: bool, data: python::builtins::PyBytesRef, vm: &VirtualMachine| {
            let Ok(id) = u32::try_from(id) else { return Ok(Some(format!("invalid CAN ID {id:#X}"))) };
            s.send(vm, Outgoing { id, extended, fd, brs, data: data.as_bytes().to_vec() })
        },
    )?;
    let s = with();
    define(vm, &scope, "_filter", move |numbers: ArgSequence<u32>| {
        s.state().filters = numbers.as_slice().as_chunks().0.iter().map(|&[id, mask]| (id, mask)).collect();
    })?;
    define(vm, &scope, "_math", |name: String, x: f64, vm: &VirtualMachine| {
        math(&name, x).ok_or_else(|| vm.new_value_error("math domain error"))
    })?;
    scope.globals.set_item("_seed", vm.ctx.new_int(now.as_nanos()).into(), vm)?;
    execute(vm, scope, PRELUDE, "<prelude>")
}

fn define<F, K>(vm: &VirtualMachine, scope: &Scope, name: &'static str, function: F) -> PyResult<()>
where
    F: IntoPyNativeFn<K>,
{
    scope.globals.set_item(name, vm.new_function(name, function).into(), vm)
}

fn math(name: &str, x: f64) -> Option<f64> {
    let y = match name {
        "pi" => std::f64::consts::PI,
        "e" => std::f64::consts::E,
        "sqrt" => x.sqrt(),
        "exp" => x.exp(),
        "ln" => x.ln(),
        "log2" => x.log2(),
        "log10" => x.log10(),
        "sin" => x.sin(),
        "cos" => x.cos(),
        "tan" => x.tan(),
        "asin" => x.asin(),
        "acos" => x.acos(),
        "atan" => x.atan(),
        _ => return None,
    };
    (y.is_finite() || !x.is_finite()).then_some(y)
}
