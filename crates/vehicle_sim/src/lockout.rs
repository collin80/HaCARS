//! An ignition lockout: a box wired into the ignition of a car that keeps the engine off until
//! the right key is there, and cuts it if the key goes away.
//!
//! It isn't the maker's. Somebody fitted it later, so it's in no [layout](crate::layout), and
//! its IDs are ones that the car had left free. All it learns, it learns from the bus: it says
//! what it wants on one ID, and hears answers on the next one up. Whoever answers correctly is
//! the key.
//!
//! Anybody may tell it to lock again, as an alarm would: with [`LOCK`] on the ID it hears answers
//! on. The engine stops, and it takes the key to start it again. For [`UNMOVED`] after it was
//! released it doesn't listen to that.
//!
//! What it says is 8 bytes: whether it's released, a count, and in most kinds a question.
//! The kinds differ in what makes an answer right ([`LockoutKind`]). With some, a second box of
//! the same batch, or only the key, lies on a bench and is wired to the same bus.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use can_core::{BusEvent, CanFrame, CanId, MacKey, NodeId, SimTime};

use crate::layout::VehicleLayout;
use crate::rng::SimRng;

/// The box in the car, as the origin of its frames, and what's on the bench.
pub const BOX_NODE: NodeId = NodeId(0x300);
pub const BENCH_BOX_NODE: NodeId = NodeId(0x301);
pub const BENCH_KEY_NODE: NodeId = NodeId(0x302);

/// From the easiest to defeat to the hardest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LockoutKind {
    /// One code of three digits, always the same. It takes as many tries as anybody likes.
    Code,
    /// It asks a number, and wants another one that follows from it by [`KNOWN_RULE`].
    Question,
    /// The same with a rule of its own. A box from the same batch is on the bench with its key,
    /// so questions can be heard together with their right answers.
    Batch,
    /// As in `Batch`, but the rule is a tangle that can't be solved, only searched: everything
    /// but a 16-bit serial number is known. It goes on asking while the engine runs.
    Serial,
    /// The rule is real cryptography. But the key is on the bench, and answers whoever asks.
    /// This box goes on asking too.
    Relay,
}

impl LockoutKind {
    /// Whether it asks for the key again and again, even while driving.
    pub fn keeps_asking(self) -> bool {
        matches!(self, Self::Serial | Self::Relay)
    }
}

/// How many codes there are.
pub const CODES: u16 = 1000;
/// Codes that come faster than this are ignored.
pub const CODE_GAP: Duration = Duration::from_millis(4);
/// What [`LockoutKind::Question`] wants: the question times the first, plus the second, in 16 bits.
pub const KNOWN_RULE: (u16, u16) = (5, 4660);
/// How long a question stands before there's another. Only the first answer to each counts.
pub const QUESTION_EVERY: Duration = Duration::from_millis(500);
/// A box that keeps asking cuts the engine when it has had no right answer for this long.
pub const PATIENCE: Duration = Duration::from_secs(2);
/// What makes any box lock again.
pub const LOCK: [u8; 8] = [0xFF; 8];
/// For how long after it was released it can't be told to.
pub const UNMOVED: Duration = Duration::from_secs(20);
/// How often a box says how things are when it has no question.
const STATUS_EVERY: Duration = Duration::from_millis(100);
/// On the bench it's quieter.
const BENCH_EVERY: Duration = Duration::from_secs(1);
/// How long the key takes to answer.
const KEY_TAKES: Duration = Duration::from_millis(10);
/// How many bytes the answers to real cryptography have.
const MAC_LEN: usize = 4;

/// What makes an answer right.
#[derive(Clone, Debug)]
enum Rule {
    Code(u16),
    Linear { times: u16, plus: u16 },
    Tangle { serial: u16 },
    Mac(Box<MacKey>),
}

impl Rule {
    fn answer(&self, question: u32) -> Vec<u8> {
        let short = question as u16;
        match self {
            Self::Code(code) => code.to_be_bytes().to_vec(),
            Self::Linear { times, plus } => short.wrapping_mul(*times).wrapping_add(*plus).to_be_bytes().to_vec(),
            Self::Tangle { serial } => tangle(short, *serial).to_be_bytes().to_vec(),
            Self::Mac(key) => key.cmac(&question.to_be_bytes())[..MAC_LEN].to_vec(),
        }
    }
}

/// The rule of [`LockoutKind::Serial`].
pub fn tangle(question: u16, serial: u16) -> u16 {
    let mut x = question ^ serial;
    for _ in 0..4 {
        x = x.wrapping_mul(0x6D).wrapping_add(serial);
        x ^= x >> 7;
    }
    x
}

/// The IDs of a box: the one it speaks on. It listens on the next.
pub(crate) fn listens(says: CanId) -> CanId {
    match says {
        CanId::Standard(id) => CanId::Standard(id + 1),
        CanId::Extended(id) => CanId::Extended(id + 1),
    }
}

/// What the box on the bench and its key are up to.
#[derive(Clone, Debug)]
struct Bench {
    says: CanId,
    next: SimTime,
    asked: u8,
    /// The key's next answer, and when it comes.
    answer: Option<(Vec<u8>, SimTime)>,
}

#[derive(Clone, Debug)]
pub struct Lockout {
    kind: LockoutKind,
    rule: Rule,
    says: CanId,
    bench: Option<Bench>,
    rng: SimRng,
    released: bool,
    engine_on: bool,
    /// The codes it took, or the questions it asked.
    count: u8,
    /// `None` once it has had an answer.
    question: Option<u32>,
    last_code: Option<SimTime>,
    last_right: SimTime,
    /// When it was last released.
    released_at: SimTime,
    next: SimTime,
}

impl Lockout {
    /// A box for a car with this layout. The seed decides its secrets, and in cars of generated
    /// makes its IDs.
    pub fn new(kind: LockoutKind, layout: &VehicleLayout, seed: u64, now: SimTime) -> Self {
        let mut rng = SimRng::new(seed ^ 0x10C_4007);
        let rule = match kind {
            LockoutKind::Code => Rule::Code(rng.below(CODES.into()) as u16),
            LockoutKind::Question => Rule::Linear { times: KNOWN_RULE.0, plus: KNOWN_RULE.1 },
            // An odd factor, or some answers would come up more often than others.
            LockoutKind::Batch => Rule::Linear { times: rng.next_u64() as u16 | 1, plus: rng.next_u64() as u16 },
            LockoutKind::Serial => Rule::Tangle { serial: rng.next_u64() as u16 },
            LockoutKind::Relay => {
                let key = u128::from(rng.next_u64()) << 64 | u128::from(rng.next_u64());
                Rule::Mac(Box::new(MacKey::new(key.to_be_bytes())))
            }
        };
        let (says, bench) = free_ids(layout, &mut rng, false);
        let bench = matches!(kind, LockoutKind::Batch | LockoutKind::Serial | LockoutKind::Relay).then(|| Bench {
            says: bench,
            next: now + BENCH_EVERY / 4,
            asked: 0,
            answer: None,
        });
        Self {
            kind,
            rule,
            says,
            bench,
            rng,
            released: false,
            engine_on: false,
            count: 0,
            question: None,
            last_code: None,
            last_right: now,
            released_at: now,
            next: now + STATUS_EVERY,
        }
    }

    pub fn engine_on(&self) -> bool {
        self.engine_on
    }

    pub fn released(&self) -> bool {
        self.released
    }

    /// The ID it speaks on.
    pub fn id(&self) -> CanId {
        self.says
    }

    /// Every ID that it and what's on the bench use.
    pub fn ids(&self) -> Vec<CanId> {
        let says = std::iter::once(self.says).chain(self.bench.as_ref().map(|b| b.says));
        says.flat_map(|id| [id, listens(id)]).collect()
    }

    /// The right answer to what it's asking now.
    pub fn answer(&self) -> Option<Vec<u8>> {
        let question = if self.kind == LockoutKind::Code { 0 } else { self.question? };
        Some(self.rule.answer(question))
    }

    fn says(&self, id: CanId, count: u8, question: u32) -> CanFrame {
        let mut data = [0; 8];
        (data[0], data[1]) = (u8::from(self.released), count);
        match self.rule {
            Rule::Mac(_) => data[2..6].copy_from_slice(&question.to_be_bytes()),
            _ => data[2..4].copy_from_slice(&(question as u16).to_be_bytes()),
        }
        CanFrame::classic(id, &data).expect("8 bytes")
    }

    /// Runs its timers, and appends what it and those on the bench say to `out`. `start` is
    /// whether somebody presses the start button.
    pub(crate) fn update(&mut self, now: SimTime, start: bool, out: &mut Vec<(CanFrame, NodeId)>) {
        if self.kind.keeps_asking() && self.released && now - self.last_right > PATIENCE {
            (self.released, self.engine_on) = (false, false);
        }
        self.engine_on |= start && self.released;
        if now >= self.next {
            let asks = self.kind != LockoutKind::Code && (!self.released || self.kind.keeps_asking());
            let mut question = 0;
            if asks {
                question = self.rng.next_u64() as u32;
                self.question = Some(question);
                self.count = self.count.wrapping_add(1);
            }
            self.next = now + if asks { QUESTION_EVERY } else { STATUS_EVERY };
            out.push((self.says(self.says, self.count, question), BOX_NODE));
        }
        let Some(bench) = &mut self.bench else { return };
        let said = bench.answer.take_if(|(_, at)| now >= *at);
        let answer = said.and_then(|(data, _)| CanFrame::classic(listens(bench.says), &data).ok());
        out.extend(answer.map(|frame| (frame, BENCH_KEY_NODE)));
        // Next to a key that anybody can ask there's no box.
        if self.kind != LockoutKind::Relay && now >= bench.next {
            bench.next = now + BENCH_EVERY;
            bench.asked = bench.asked.wrapping_add(1);
            // Odd and even in turn: two questions that differ by an even number leave more than
            // one factor possible.
            let question = self.rng.next_u64() as u32 & !1 | u32::from(bench.asked & 1);
            bench.answer = Some((self.rule.answer(question), now + KEY_TAKES));
            let (says, asked) = (bench.says, bench.asked);
            out.push((self.says(says, asked, question), BENCH_BOX_NODE));
        }
    }

    /// Hears a frame on its bus.
    pub(crate) fn on_event(&mut self, event: &BusEvent) {
        let (id, data, now) = (event.frame.id(), event.frame.data(), event.timestamp);
        if id == listens(self.says) {
            self.hear(data, now);
        }
        // The bench's box and its key have a wire of their own, and only repeat on the bus what
        // they tell each other. A key that lies there alone answers everybody.
        if let (LockoutKind::Relay, Some(bench)) = (self.kind, &mut self.bench) {
            if id == bench.says && data.len() >= 6 {
                let question = u32::from_be_bytes([data[2], data[3], data[4], data[5]]);
                bench.answer = Some((self.rule.answer(question), now + KEY_TAKES));
            }
        }
    }

    fn hear(&mut self, data: &[u8], now: SimTime) {
        if data == LOCK {
            if self.released && now.saturating_duration_since(self.released_at) > UNMOVED {
                (self.released, self.engine_on, self.question) = (false, false, None);
            }
            return;
        }
        let question = if self.kind == LockoutKind::Code {
            if self.released || self.last_code.is_some_and(|last| now - last < CODE_GAP) {
                return;
            }
            self.last_code = Some(now);
            self.count = self.count.wrapping_add(1);
            0
        } else {
            let Some(question) = self.question.take() else { return };
            question
        };
        // What follows it may only be filler.
        let right = self.rule.answer(question);
        if data.starts_with(&right) && data[right.len()..].iter().all(|&b| b == 0) {
            if !self.released {
                self.released_at = now;
            }
            (self.released, self.last_right) = (true, now);
        }
    }
}

/// The IDs that the box and the one on the bench speak on. They and the next ones up are free
/// in this car. `anywhere` is for a box that has no usual place.
pub(crate) fn free_ids(layout: &VehicleLayout, rng: &mut SimRng, anywhere: bool) -> (CanId, CanId) {
    let pair = |id: u16| [CanId::Standard(id), CanId::Standard(id + 1)];
    let free = |id: u16| {
        let mut ours = pair(id).into_iter().chain(pair(id + 0x10));
        ours.all(|id| layout.message_index(id).is_none())
    };
    // Where the hand-made cars have room.
    let mut id = 0x2E0;
    let known = !anywhere && [crate::reference::KESTREL, crate::lanner::KESTREL_NEXT].contains(&layout.make.as_str());
    while !free(id) || !known && id == 0x2E0 {
        id = 0x290 + 2 * rng.below(0x80) as u16;
    }
    (CanId::Standard(id), CanId::Standard(id + 0x10))
}
