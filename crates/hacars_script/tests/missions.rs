//! The interlude and the lockout challenges, played with the programs that their hints lead to,
//! through a session as in the game.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use can_core::SimTime;
use hacars_script::Script;
use hacars_world::link::{Answer, ClientId, Command, Play, Start, TxCommand};
use hacars_world::mission::data::Campaign;
use hacars_world::mission::progress::Progress;
use hacars_world::session::Session;
use hacars_world::sim::roads::RoadNetwork;
use vehicle_sim::{DriverInput, GearSelector};

const PATIENCE: Duration = Duration::from_secs(30);

fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Game {
    session: Session,
    me: ClientId,
    script: Script,
    /// From one picture to the next.
    picture: u32,
    output: String,
}

impl Game {
    fn start(mission: &str, makes_seed: u64, picture: u32, program: &str) -> Self {
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
        let me = session.join("Me");
        let progress = Progress { makes_seed, ..Default::default() };
        let play = Play::Mission(mission.into());
        session.handle(me, Command::Start(Start { city: 1.into(), seed: makes_seed, traffic: 5, progress, play }));
        let mut game =
            Self { session, me, script: Script::start(program, SimTime::ZERO), picture, output: String::new() };
        game.run(100);
        game
    }

    /// As the game does it: news once per picture, and what the program sends gets there with
    /// the next one.
    fn run(&mut self, ms: u32) {
        let (car, bus) = self.session.viewed(self.me).unwrap();
        for _ in 0..ms.div_ceil(self.picture) {
            let sent = self.script.take_sent();
            let mut events = Vec::new();
            for _ in 0..self.picture {
                self.session.step(Duration::from_millis(1), &mut events);
            }
            if !sent.is_empty() {
                let command = TxCommand::Script(sent);
                self.session.handle(self.me, Command::Transmit { car, bus, command });
            }
            self.session.tick(Duration::from_millis(self.picture.into()));
            let now = self.session.update(self.me).unwrap().car.now;
            let ours = events.iter().filter(|(c, e)| *c == car && e.bus == bus).map(|(_, e)| e);
            self.script.feed(now, ours);
            assert!(self.script.settle(PATIENCE));
            self.output += &self.script.take_output();
        }
    }

    fn drive(&mut self, input: DriverInput) {
        self.session.handle(self.me, Command::Drive(input));
    }

    fn done(&mut self) -> Vec<bool> {
        self.session.update(self.me).unwrap().mission.unwrap().done
    }

    /// Keeps the start button pressed, and when the engine runs, drives off.
    fn drive_off(&mut self, what: &str) {
        self.drive(DriverInput { start: true, ..Default::default() });
        self.run(22_000);
        let count = self.done().len();
        assert!(count == 1 || self.done()[0], "{what}: the engine\n{}", self.output);
        self.drive(DriverInput { start: true, selector: GearSelector::Drive, throttle: 1.0, ..Default::default() });
        self.run(12_000);
        assert!(self.done().iter().all(|&d| d), "{what}: {:?}\n{}", self.done(), self.output);
    }
}

fn starter(mission: &str) -> String {
    Campaign::load().unwrap().playable(mission).unwrap().script.clone().unwrap()
}

/// Every save has other secrets. The pictures come quickly, and slowly with the time sped up.
const GAMES: [(u64, u32); 4] = [(1, 16), (2, 7), (3, 33), (4, 100)];

const ANSWER_LOOP: &str = "
while True:
    message = bus.recv()
    if message.arbitration_id == 0x2E0:
        question = message.data[2] << 8 | message.data[3]
        a = ANSWER & 0xFFFF
        bus.send(can.Message(arbitration_id=0x2E1, data=[a >> 8, a & 0xFF], is_extended_id=False))
";

#[test]
fn loops() {
    let _alone = alone();
    let mut game = Game::start("py-first", 1, 16, &starter("py-first"));
    game.run(4000);
    assert_eq!(game.output.lines().collect::<Vec<_>>(), ["0C4", "12E", "1A4", "1B0", "25F", "3D1", "4F0", "6B0"]);
    let count = "import can, time\nbus = can.Bus()\ncount = 0\nend = time.time() + 10\nwhile time.time() < end:\n    \
        message = bus.recv()\n    count += 1\nprint(count / 10)";
    let mut game = Game::start("py-first", 1, 16, count);
    game.run(11_000);
    let text = game.output.trim().to_string();
    game.session.handle(game.me, Command::Answer { objective: 0, answer: Answer::Text(text) });
    assert_eq!(game.done(), [true, false], "{}", game.output);
    let flash = "import can, time\nbus = can.Bus()\nmessage = can.Message(arbitration_id=0x25F, \
        data=[0, 0, 4, 0, 0, 0, 0, 0], is_extended_id=False)\nfor _ in range(500):\n    bus.send(message)\n    \
        time.sleep(0.01)";
    for (seed, picture) in GAMES {
        let mut game = Game::start("py-first", seed, picture, flash);
        game.run(6000);
        assert_eq!(game.done(), [false, true], "{picture} ms");
    }
}

#[test]
fn three_digits() {
    let _alone = alone();
    let program = starter("py-code").replace(
        "send_code(123)\ntime.sleep(0.2)",
        "for code in range(1000):\n    send_code(code)\n    time.sleep(0.005)",
    );
    for (seed, picture) in GAMES {
        Game::start("py-code", seed, picture, &program).drive_off(&format!("seed {seed}, {picture} ms"));
    }
}

#[test]
fn question_and_answer() {
    let _alone = alone();
    let program = format!("import can\nbus = can.Bus(){}", ANSWER_LOOP.replace("ANSWER", "(question * 5 + 4660)"));
    for (seed, picture) in GAMES {
        Game::start("py-question", seed, picture, &program).drive_off(&format!("seed {seed}, {picture} ms"));
    }
}

const SOLVE_RULE: &str = "
for times in range(65536):
    plus = (pairs[0][1] - pairs[0][0] * times) & 0xFFFF
    if all((q * times + plus) & 0xFFFF == a for q, a in pairs):
        break
";

#[test]
fn two_of_a_kind() {
    let _alone = alone();
    let program = starter("py-batch") + SOLVE_RULE + &ANSWER_LOOP.replace("ANSWER", "(question * times + plus)");
    for (seed, picture) in GAMES {
        Game::start("py-batch", seed, picture, &program).drive_off(&format!("seed {seed}, {picture} ms"));
    }
}

const COLLECT: &str = "
pairs = []
question = None
while len(pairs) < 3:
    message = bus.recv()
    if message.arbitration_id == 0x2F0:
        question = number(message.data[2:4])
    elif message.arbitration_id == 0x2F1 and question is not None:
        pairs.append((question, number(message.data)))
        question = None
";

#[test]
fn sixteen_bits() {
    let _alone = alone();
    let find = "\nfound = [s for s in range(65536) if all(answer(q, s) == a for q, a in pairs)]\nprint(found)\n";
    let program = starter("py-serial") + COLLECT + find + &ANSWER_LOOP.replace("ANSWER", "answer(question, found[0])");
    for (seed, picture) in GAMES {
        let mut game = Game::start("py-serial", seed, picture, &program);
        game.drive_off(&format!("seed {seed}, {picture} ms"));
        assert_eq!(game.output.matches(',').count(), 0, "one number only: {}", game.output);
    }
}

#[test]
fn borrowed_key() {
    let _alone = alone();
    let program = "import can\nbus = can.Bus()\nwhile True:\n    message = bus.recv()\n    \
        to = {0x2E0: 0x2F0, 0x2F1: 0x2E1}.get(message.arbitration_id)\n    if to:\n        \
        bus.send(can.Message(arbitration_id=to, data=message.data, is_extended_id=False))";
    for (seed, picture) in GAMES {
        Game::start("py-relay", seed, picture, program).drive_off(&format!("seed {seed}, {picture} ms"));
    }
}

/// The IDs differ, so these begin by finding the boxes, the way the hints say.
const FIND_BOXES: &str = "
import can
import time
bus = can.Bus()
def number(data):
    return data[0] << 8 | data[1]
seen = {}
end = time.time() + 6
while time.time() < end:
    message = bus.recv()
    seen.setdefault(message.arbitration_id, []).append(bytes(message.data))
boxes = [i for i, frames in seen.items() if len(frames[0]) == 8 and len({f[2:4] for f in frames}) == len(frames)
         and all(f[4:] == bytes(4) and f[0] == 0 for f in frames) and 4 <= len(frames) <= 13]
boxes.sort(key=lambda i: -len(seen[i]))
car, bench = boxes
print(f'{car:X} {bench:X}')
pairs = list(zip([number(f[2:]) for f in seen[bench]], [number(f) for f in seen[bench + 1]]))[:4]
";

#[test]
fn the_challenges() {
    let _alone = alone();
    let answers =
        |answer: &str| ANSWER_LOOP.replace("0x2E0", "car").replace("0x2E1", "car + 1").replace("ANSWER", answer);
    let immobile = format!("{FIND_BOXES}{SOLVE_RULE}{}", answers("(question * times + plus)"));
    let keep_talking = format!(
        "{FIND_BOXES}
def answer(question, serial):
    x = question ^ serial
    for _ in range(4):
        x = (x * 0x6D + serial) & 0xFFFF
        x ^= x >> 7
    return x
serial = next(s for s in range(65536) if all(answer(q, s) == a for q, a in pairs))
{}",
        answers("answer(question, serial)")
    );
    for (id, program) in [("c-lockout", immobile), ("c-driveoff", keep_talking)] {
        for makes in 1..9 {
            Game::start(id, makes, 20, &program).drive_off(&format!("{id}, makes {makes}"));
        }
    }
}
