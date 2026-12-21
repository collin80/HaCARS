//! What a program can do, and what it can't.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use can_core::{BusEvent, BusId, CanFrame, CanId, NodeId, SimTime};
use hacars_script::{Ending, Script};

const PATIENCE: Duration = Duration::from_secs(20);

/// Interpreters share the flag that stops them, and in the game there's only ever one.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn ms(ms: u64) -> SimTime {
    SimTime::from_millis(ms)
}

fn event(at: SimTime, id: u16, data: &[u8], origin: NodeId) -> BusEvent {
    let frame = CanFrame::classic(CanId::Standard(id), data).unwrap();
    BusEvent { timestamp: at, frame, origin, bus: BusId(0) }
}

/// Runs it to its end without any traffic, for at most ten simulated seconds.
fn run(source: &str) -> (String, Ending) {
    let _alone = alone();
    let script = Script::start(source, ms(1000));
    let mut output = String::new();
    for n in 1..=600 {
        assert!(script.settle(PATIENCE), "it hangs: {source}\n{output}");
        output += &script.take_output();
        if let Some(ending) = script.ending() {
            return (output, ending);
        }
        script.feed(ms(1000 + n * 16), []);
    }
    panic!("it didn't end: {source}\n{output}");
}

fn prints(source: &str) -> String {
    let (output, ending) = run(source);
    assert_eq!(ending, Ending::Finished, "{source}\n{output}");
    output.trim_end().into()
}

fn fails(source: &str) -> String {
    let (output, ending) = run(source);
    assert_eq!(ending, Ending::Failed, "{source}\n{output}");
    output
}

#[test]
fn it_is_python() {
    assert_eq!(prints("print('hi', 3, f'{255:03X}', bytes([1, 2]).hex(' '))"), "hi 3 0FF 01 02");
    assert_eq!(prints("if __name__ == '__main__':\n    print(sorted({3, 1, 2}))"), "[1, 2, 3]");
    assert_eq!(prints("print(pow(3, -1, 65536) * 3 % 65536, int.from_bytes(b'\\x01\\x02', 'big'))"), "1 258");
    assert_eq!(prints("import sys\nprint('a')\nsys.exit()\nprint('b')"), "a");
}

#[test]
fn the_modules_that_are_there() {
    assert_eq!(
        prints("import math\nprint(math.sqrt(9), math.floor(-1.5), math.ceil(1.2), math.gcd(12, 18))"),
        "3.0 -2 2 6"
    );
    assert_eq!(
        prints("from math import pi, log, log2\nprint(round(pi, 4), round(log(8, 2), 6), log2(8))"),
        "3.1416 3.0 3.0"
    );
    let struct_ = "import struct\nprint(struct.pack('>HhB', 0x1234, -2, 7).hex(), struct.unpack('<Hxb', b'\\x01\\x02\\x00\\xff'))";
    assert_eq!(prints(struct_), "1234fffe07 (513, -1)");
    let random = "import random\nn = [random.randint(1, 6) for _ in range(600)]\nprint(sorted(set(n)))\nx = list(range(9))\nrandom.shuffle(x)\nprint(sorted(x) == list(range(9)), 0 <= random.random() < 1)";
    assert_eq!(prints(random), "[1, 2, 3, 4, 5, 6]\nTrue True");
    let collections = "from collections import Counter, defaultdict, deque\nc = Counter('hello')\nd = defaultdict(list)\nd[1].append(2)\nq = deque([1, 2, 3], maxlen=2)\nprint(c.most_common(1), c['x'], dict(d), list(q))";
    assert_eq!(prints(collections), "[('l', 2)] 0 {1: [2]} [2, 3]");
    let rest = "from functools import reduce, cache\nfrom itertools import product\nprint(reduce(lambda a, b: a ^ b, [1, 2, 4]), len(list(product('ab', repeat=3))))";
    assert_eq!(prints(rest), "7 8");
}

#[test]
fn errors_say_where() {
    let error = fails("x = 1\n\ndef f():\n    return x / 0\n\nf()\n");
    assert!(error.contains("\"program.py\", line 4, in f") && error.contains("ZeroDivisionError"), "{error}");
    let error = fails("print('before')\nif True:\nprint(1)");
    assert!(error.contains("line 3") && error.contains("IndentationError") && !error.contains("before"), "{error}");
    let error = fails("def f(n): return f(n + 1)\nf(0)");
    assert!(error.contains("RecursionError") && error.lines().count() < 20, "{error}");
    assert!(fails("import requests").contains("The modules here are can, time"));
    assert!(fails("input('code? ')").contains("write the value into the program"));
    assert!(fails("import math\nmath.sqrt(-1)").contains("math domain error"));
}

/// A program that somebody was sent mustn't be able to do anything to their computer.
#[test]
fn there_is_no_way_out() {
    for source in [
        "open('/etc/hostname')",
        "import os",
        "import posix",
        "import nt",
        "import subprocess",
        "import socket",
        "import ctypes",
        "import _ctypes",
        "import _thread",
        "import _interpreters",
        "import _io\n_io.FileIO('/etc/hostname')",
        "import _io\n_io.open('/etc/hostname')",
        "import _io\n_io.open(0)",
        "import _imp\n_imp.create_dynamic(None)",
        "import marshal, sys\nsys.modules['os'].system('true')",
        "__import__('importlib').import_module('os')",
    ] {
        fails(source);
    }
}

#[test]
fn sleeping_sends_on_time() {
    let _alone = alone();
    let source = "import can, time\nbus = can.Bus('vcan0', 'socketcan')\n\
        m = can.Message(arbitration_id=0x123, data=[1, 2], is_extended_id=False)\n\
        for i in range(100):\n    m.data[0] = i\n    bus.send(m)\n    time.sleep(0.005)\nprint(round(time.time(), 3))";
    let script = Script::start(source, ms(0));
    let mut sent = Vec::new();
    for n in 1.. {
        assert!(script.settle(PATIENCE));
        sent.extend(script.take_sent());
        if script.ending().is_some() {
            break;
        }
        // Slow pictures, and one very slow.
        script.feed(ms(n * 33 + if n > 5 { 100 } else { 0 }), []);
    }
    assert_eq!(sent.len(), 100);
    for (i, w) in sent.windows(2).enumerate() {
        let gap = w[1].0.saturating_duration_since(w[0].0).as_micros();
        assert!((5000..5300).contains(&gap), "{i}: {gap} µs");
    }
    assert_eq!((sent[7].1.id(), sent[7].1.data()), (CanId::Standard(0x123), &[7, 2][..]));
    let output = script.take_output();
    assert!((0.5..0.53).contains(&output.trim().parse::<f64>().unwrap()), "{output}");
}

#[test]
fn listening() {
    let _alone = alone();
    let source = "import can, time\nbus = can.Bus()\nbus.set_filters([{'can_id': 0x100, 'can_mask': 0x7F0}])\n\
        m = bus.recv()\nprint(m.timestamp, hex(m.arbitration_id), list(m.data), m.dlc, m.is_extended_id)\n\
        print(bus.recv(timeout=0.02), round(time.time(), 3))\nprint(bus.recv(1).arbitration_id)\nprint(m)\n\
        for m in bus:\n    print(m.data[0])\n    break";
    let script = Script::start(source, ms(0));
    assert!(script.settle(PATIENCE));
    script.feed(
        ms(50),
        &[
            event(ms(5), 0x300, &[9], NodeId(1)),
            event(ms(8), 0x101, &[8], NodeId::ATTACKER),
            event(ms(10), 0x101, &[1, 2], NodeId(1)),
            event(ms(31), 0x102, &[3], NodeId::EXTERNAL),
            event(ms(40), 0x103, &[4], NodeId(1)),
        ],
    );
    assert!(script.settle(PATIENCE));
    let output = script.take_output();
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines[..3], ["0.01 0x101 [1, 2] 2 False", "None 0.03", "258"], "{output}");
    assert_eq!(lines[3], "Timestamp:     0.010000    ID:      101    DL:  2    01 02");
    assert_eq!((lines[4], script.ending()), ("4", Some(Ending::Finished)));
}

#[test]
fn what_cant_be_sent() {
    let send = |message: &str| format!("import can\ncan.Bus().send(can.Message({message}))\nprint('sent')");
    assert!(fails(&send("arbitration_id=0x800, is_extended_id=False")).contains("invalid CAN ID 0x800"));
    assert!(fails(&send("arbitration_id=1, data=range(9)")).contains("exceeds maximum of 8"));
    assert!(fails(&send("arbitration_id=1, data=[256]")).contains("ValueError"));
    assert!(fails(&send("arbitration_id=-1")).contains("invalid CAN ID"));
    // The mistake that everybody makes with python-can once.
    let output = prints(&send("arbitration_id=0x25F"));
    assert!(output.contains("is_extended_id=False") && output.contains("sent"), "{output}");
    assert_eq!(prints(&send("arbitration_id=0x1234567")), "sent");
}

#[test]
fn a_loop_without_a_pause_sends_no_more_than_a_bus_can_carry() {
    let _alone = alone();
    let script = Script::start(
        "import can\nbus = can.Bus()\nwhile True: bus.send(can.Message(arbitration_id=1, data=bytes(8), is_extended_id=False))",
        ms(0),
    );
    let mut sent = 0;
    for n in 1..=50 {
        assert!(script.settle(PATIENCE));
        sent += script.take_sent().len();
        script.feed(ms(n * 20), []);
    }
    assert!((3000..5000).contains(&sent), "{sent} in a second");
}

/// However it's written, and whatever it's doing.
#[test]
fn every_program_can_be_stopped() {
    let _alone = alone();
    for source in [
        "while True: pass",
        "import can\ncan.Bus().recv()",
        "import time\ntime.sleep(1e30)",
        "while True: print('x' * 1000)",
        "while True:\n    try:\n        while True: pass\n    except: pass",
        "import can\nbus = can.Bus()\nwhile True:\n    try: bus.recv()\n    except: pass",
        "import can\nbus = can.Bus()\nwhile True:\n    try: bus.send(can.Message())\n    except BaseException: pass",
    ] {
        let script = Script::start(source, ms(0));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(script.ending(), None, "{source}");
        let asked = Instant::now();
        script.stop();
        while script.ending().is_none() {
            assert!(asked.elapsed() < PATIENCE, "{source}");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(script.ending(), Some(Ending::Stopped), "{source}");
        assert!(script.take_output().len() < 200_000);
    }
}
