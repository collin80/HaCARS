//! ISO-TP (ISO 15765-2): messages longer than one CAN frame.
//!
//! A short message (up to 7 bytes) goes in a **single frame**. A longer one
//! starts with a **first frame** that announces its length. The receiver
//! answers with **flow control** ("go ahead, this many frames, this far
//! apart"), and the rest follows in numbered **consecutive frames**.
//!
//! [`IsoTpLink`] is one end of a conversation between a pair of CAN IDs. It
//! does no I/O and keeps no clock: feed it frames and the current time, and
//! send what [`poll`](IsoTpLink::poll) gives you.
//!
//! A link runs over classic CAN or, with [`IsoTpConfig::fd`] set, over CAN FD.
//! On CAN FD a single frame holds up to 62 bytes (with an escape length byte),
//! and first and consecutive frames pack a full 64-byte frame, so far fewer go
//! on the wire. Receiving is framing-agnostic: a link reassembles whatever the
//! other end sends, classic or FD, which is what lets a gateway re-segment a
//! conversation between the two. Normal addressing only, so at most 4095 bytes.

use std::fmt;
use std::time::Duration;

use crate::frame::{CLASSIC_MAX_LEN, CanFrame, CanId, FD_MAX_LEN, fd_len_round_up};
use crate::time::SimTime;

/// The longest message a 12-bit length can announce.
pub const MAX_PAYLOAD: usize = 4095;
/// How long either side waits for the other's next frame.
pub const TIMEOUT: Duration = Duration::from_millis(1000);

/// The most a classic single frame carries (one PCI byte in an 8-byte frame).
const SINGLE_MAX: usize = 7;
const FIRST_LEN: usize = 6;
const CONSECUTIVE_LEN: usize = 7;
/// On CAN FD a single frame uses a two-byte escape header, a first frame two
/// PCI bytes, and a consecutive frame one, all in a 64-byte frame.
const FD_SINGLE_MAX: usize = FD_MAX_LEN - 2;
const FD_FIRST_LEN: usize = FD_MAX_LEN - 2;
const FD_CONSECUTIVE_LEN: usize = FD_MAX_LEN - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowStatus {
    Continue,
    Wait,
    Overflow,
}

/// One ISO-TP frame, taken apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pdu<'a> {
    Single(&'a [u8]),
    /// The length of the whole message, and its first six bytes.
    First {
        len: usize,
        data: &'a [u8],
    },
    /// Numbered 1 to 15, then 0, 1, 2...
    Consecutive {
        seq: u8,
        data: &'a [u8],
    },
    FlowControl {
        status: FlowStatus,
        /// Frames to send before waiting for the next flow control (0: all).
        block_size: u8,
        /// The shortest gap allowed between consecutive frames.
        st_min: Duration,
    },
}

impl<'a> Pdu<'a> {
    /// Reads a frame's payload as ISO-TP, or `None` if it isn't valid.
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        let (&pci, rest) = data.split_first()?;
        let low = pci & 0x0F;
        match pci >> 4 {
            0 if low == 0 => {
                // CAN FD escape: a length byte follows, for 8 or more bytes.
                let (&l, rest) = rest.split_first()?;
                let len = usize::from(l);
                (len > SINGLE_MAX).then(|| rest.get(..len)).flatten().map(Self::Single)
            }
            0 => {
                let len = usize::from(low);
                rest.get(..len).map(Self::Single)
            }
            1 => {
                let (&l, data) = rest.split_first()?;
                let len = usize::from(low) << 8 | usize::from(l);
                // A first frame carries at least as much as a classic one; a CAN
                // FD first frame carries more. The whole payload is kept.
                (len > SINGLE_MAX && data.len() >= FIRST_LEN).then_some(Self::First { len, data })
            }
            2 => (!rest.is_empty()).then_some(Self::Consecutive { seq: low, data: rest }),
            3 => {
                let status = match low {
                    0 => FlowStatus::Continue,
                    1 => FlowStatus::Wait,
                    2 => FlowStatus::Overflow,
                    _ => return None,
                };
                let &[block_size, st, ..] = rest else { return None };
                Some(Self::FlowControl { status, block_size, st_min: decode_st_min(st) })
            }
            _ => None,
        }
    }
}

fn decode_st_min(raw: u8) -> Duration {
    match raw {
        0..=0x7F => Duration::from_millis(u64::from(raw)),
        0xF1..=0xF9 => Duration::from_micros(u64::from(raw - 0xF0) * 100),
        _ => Duration::from_millis(0x7F), // reserved values mean the slowest
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsoTpError {
    /// Nothing to send, or more than [`MAX_PAYLOAD`].
    BadLength,
    /// Still sending the previous message.
    Busy,
    /// The receiver never sent flow control.
    NoFlowControl,
    /// The receiver says the message is too long for it.
    Overflow,
    /// The sender stopped part-way.
    Incomplete,
    /// A consecutive frame was missing or out of order.
    WrongSequence,
}

impl fmt::Display for IsoTpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadLength => "a message must be 1 to 4095 bytes",
            Self::Busy => "still sending the previous message",
            Self::NoFlowControl => "no flow control from the receiver",
            Self::Overflow => "the receiver can't take a message that long",
            Self::Incomplete => "the message stopped part-way",
            Self::WrongSequence => "a consecutive frame was lost or out of order",
        })
    }
}

impl std::error::Error for IsoTpError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsoTpConfig {
    pub tx_id: CanId,
    pub rx_id: CanId,
    /// Fill short frames up to a valid length with this.
    pub padding: Option<u8>,
    /// What this end asks for when it receives: frames per block (0: no limit).
    pub block_size: u8,
    /// And the gap between them, in milliseconds (0 to 127).
    pub st_min_ms: u8,
    /// Send CAN FD frames (up to 64 bytes). Receiving takes either kind.
    pub fd: bool,
}

impl IsoTpConfig {
    pub fn new(tx_id: CanId, rx_id: CanId) -> Self {
        Self { tx_id, rx_id, padding: None, block_size: 0, st_min_ms: 0, fd: false }
    }
}

#[derive(Clone, Debug)]
enum TxState {
    WaitFlow { deadline: SimTime },
    Sending { next: SimTime, st_min: Duration, left_in_block: Option<u8> },
}

#[derive(Clone, Debug)]
struct Tx {
    payload: Vec<u8>,
    sent: usize,
    seq: u8,
    state: TxState,
}

#[derive(Clone, Debug)]
struct Rx {
    len: usize,
    data: Vec<u8>,
    seq: u8,
    in_block: u8,
    deadline: SimTime,
}

/// One end of an ISO-TP conversation.
#[derive(Clone, Debug)]
pub struct IsoTpLink {
    config: IsoTpConfig,
    tx: Option<Tx>,
    rx: Option<Rx>,
    ready: Vec<CanFrame>,
}

impl IsoTpLink {
    pub fn new(config: IsoTpConfig) -> Self {
        Self { config, tx: None, rx: None, ready: Vec::new() }
    }

    pub fn config(&self) -> IsoTpConfig {
        self.config
    }

    /// Whether a message is part-way through, in either direction.
    pub fn active(&self) -> bool {
        self.tx.is_some() || self.rx.is_some() || !self.ready.is_empty()
    }

    /// The most a single frame carries, with its escape header on CAN FD.
    fn single_max(&self) -> usize {
        if self.config.fd { FD_SINGLE_MAX } else { SINGLE_MAX }
    }

    /// How much payload a first frame carries after its two PCI bytes.
    fn first_len(&self) -> usize {
        if self.config.fd { FD_FIRST_LEN } else { FIRST_LEN }
    }

    /// How much payload a full consecutive frame carries.
    fn consecutive_len(&self) -> usize {
        if self.config.fd { FD_CONSECUTIVE_LEN } else { CONSECUTIVE_LEN }
    }

    fn queue(&mut self, bytes: &[u8]) {
        let pad = self.config.padding.unwrap_or(0);
        let frame = if self.config.fd {
            let len = fd_len_round_up(bytes.len()).expect("ISO-TP frames are at most 64 bytes");
            let mut buf = [pad; FD_MAX_LEN];
            buf[..bytes.len()].copy_from_slice(bytes);
            CanFrame::fd(self.config.tx_id, &buf[..len], true).expect("rounded to a valid CAN FD length")
        } else {
            let mut buf = [pad; CLASSIC_MAX_LEN];
            buf[..bytes.len()].copy_from_slice(bytes);
            let len = if self.config.padding.is_some() { CLASSIC_MAX_LEN } else { bytes.len() };
            CanFrame::classic(self.config.tx_id, &buf[..len]).expect("at most 8 bytes")
        };
        self.ready.push(frame);
    }

    fn queue_flow_control(&mut self) {
        self.queue(&[0x30, self.config.block_size, self.config.st_min_ms.min(0x7F)]);
    }

    /// Starts sending a message.
    pub fn send(&mut self, payload: &[u8], now: SimTime) -> Result<(), IsoTpError> {
        if payload.is_empty() || payload.len() > MAX_PAYLOAD {
            return Err(IsoTpError::BadLength);
        }
        if self.tx.is_some() {
            return Err(IsoTpError::Busy);
        }
        let len = payload.len();
        if len <= self.single_max() {
            if len > SINGLE_MAX {
                // CAN FD escape: zero in the length nibble, a length byte next.
                self.queue(&[&[0x00, len as u8], payload].concat());
            } else {
                self.queue(&[&[len as u8], payload].concat());
            }
        } else {
            let first = self.first_len();
            self.queue(&[&[0x10 | (len >> 8) as u8, len as u8], &payload[..first]].concat());
            let state = TxState::WaitFlow { deadline: now + TIMEOUT };
            self.tx = Some(Tx { payload: payload.to_vec(), sent: first, seq: 1, state });
        }
        Ok(())
    }

    /// Takes a frame from the bus; ignores any that isn't from the other end.
    /// Returns a message once it's complete, or why one was given up.
    pub fn on_frame(&mut self, frame: &CanFrame, now: SimTime) -> Option<Result<Vec<u8>, IsoTpError>> {
        if frame.id() != self.config.rx_id {
            return None;
        }
        match Pdu::parse(frame.data())? {
            Pdu::Single(data) => {
                self.rx = None;
                Some(Ok(data.to_vec()))
            }
            Pdu::First { len, data } => {
                self.rx = Some(Rx { len, data: data.to_vec(), seq: 1, in_block: 0, deadline: now + TIMEOUT });
                self.queue_flow_control();
                None
            }
            Pdu::Consecutive { seq, data } => self.on_consecutive(seq, data, now),
            Pdu::FlowControl { status, block_size, st_min } => {
                let tx = self.tx.as_mut()?;
                if !matches!(tx.state, TxState::WaitFlow { .. }) {
                    return None;
                }
                match status {
                    FlowStatus::Continue => {
                        let left_in_block = (block_size > 0).then_some(block_size);
                        tx.state = TxState::Sending { next: now, st_min, left_in_block };
                    }
                    FlowStatus::Wait => tx.state = TxState::WaitFlow { deadline: now + TIMEOUT },
                    FlowStatus::Overflow => {
                        self.tx = None;
                        return Some(Err(IsoTpError::Overflow));
                    }
                }
                None
            }
        }
    }

    fn on_consecutive(&mut self, seq: u8, data: &[u8], now: SimTime) -> Option<Result<Vec<u8>, IsoTpError>> {
        let rx = self.rx.as_mut()?;
        // Take only what's still missing, so a padded final frame of either
        // framing works and the sender's frame size need not be known.
        let take = (rx.len - rx.data.len()).min(data.len());
        if seq != rx.seq {
            self.rx = None;
            return Some(Err(IsoTpError::WrongSequence));
        }
        rx.data.extend_from_slice(&data[..take]);
        if rx.data.len() == rx.len {
            return self.rx.take().map(|rx| Ok(rx.data));
        }
        rx.seq = (rx.seq + 1) % 16;
        rx.deadline = now + TIMEOUT;
        rx.in_block += 1;
        if rx.in_block == self.config.block_size {
            rx.in_block = 0;
            self.queue_flow_control();
        } else if self.config.block_size == 0 {
            rx.in_block = 0;
        }
        None
    }

    /// Appends the frames due by `now` to `out`. Fails if the other end has
    /// gone quiet; whatever was in progress is dropped.
    pub fn poll(&mut self, now: SimTime, out: &mut Vec<CanFrame>) -> Result<(), IsoTpError> {
        let mut result = Ok(());
        if self.rx.as_ref().is_some_and(|rx| now > rx.deadline) {
            self.rx = None;
            result = Err(IsoTpError::Incomplete);
        }
        let consecutive_len = self.consecutive_len();
        if let Some(mut tx) = self.tx.take() {
            let mut keep = true;
            while keep {
                match &mut tx.state {
                    TxState::WaitFlow { deadline } => {
                        if now > *deadline {
                            keep = false;
                            result = Err(IsoTpError::NoFlowControl);
                        }
                        break;
                    }
                    TxState::Sending { next, .. } if *next > now => break,
                    TxState::Sending { next, st_min, left_in_block } => {
                        let end = (tx.sent + consecutive_len).min(tx.payload.len());
                        self.queue(&[&[0x20 | tx.seq], &tx.payload[tx.sent..end]].concat());
                        tx.sent = end;
                        tx.seq = (tx.seq + 1) % 16;
                        *next = now + *st_min;
                        if let Some(left) = left_in_block {
                            *left -= 1;
                            if *left == 0 {
                                tx.state = TxState::WaitFlow { deadline: now + TIMEOUT };
                            }
                        }
                        keep = tx.sent < tx.payload.len();
                    }
                }
            }
            if keep {
                self.tx = Some(tx);
            }
        }
        out.append(&mut self.ready);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: u16) -> CanId {
        CanId::Standard(raw)
    }

    fn pair(block_size: u8, st_min_ms: u8) -> (IsoTpLink, IsoTpLink) {
        let a = IsoTpConfig::new(id(0x7E0), id(0x7E8));
        let b = IsoTpConfig { padding: Some(0xAA), block_size, st_min_ms, ..IsoTpConfig::new(id(0x7E8), id(0x7E0)) };
        (IsoTpLink::new(a), IsoTpLink::new(b))
    }

    /// Carries `payload` from one end to the other in 1 ms ticks. Returns it
    /// as received, the number of frames each way, and the time taken.
    fn carry(block_size: u8, st_min_ms: u8, payload: &[u8]) -> (Vec<u8>, usize, usize, u64) {
        let (mut a, mut b) = pair(block_size, st_min_ms);
        a.send(payload, SimTime::ZERO).unwrap();
        let (mut there, mut back) = (0, 0);
        for ms in 0..20_000 {
            let now = SimTime::from_millis(ms);
            let mut frames = Vec::new();
            a.poll(now, &mut frames).unwrap();
            there += frames.len();
            for f in frames.drain(..) {
                if let Some(done) = b.on_frame(&f, now) {
                    assert!(!a.active() && !b.active());
                    return (done.unwrap(), there, back, ms);
                }
            }
            b.poll(now, &mut frames).unwrap();
            back += frames.len();
            for f in &frames {
                assert_eq!(f.len(), 8, "padded");
                assert!(a.on_frame(f, now).is_none());
            }
        }
        panic!("never arrived");
    }

    #[test]
    fn carries_every_length() {
        for len in [1usize, 7, 8, 13, 14, 20, 118, 119, 4095] {
            let payload: Vec<u8> = (0..len).map(|i| (i * 7) as u8).collect();
            for (bs, st) in [(0, 0), (1, 0), (4, 2), (255, 0)] {
                let (got, there, back, _) = carry(bs, st, &payload);
                assert_eq!(got, payload, "{len} bytes, bs {bs}, st {st}");
                let cfs = if len <= 7 { 0 } else { (len - 6).div_ceil(7) };
                assert_eq!(there, 1 + cfs);
                let blocks = if bs == 0 { cfs.min(1) } else { cfs.div_ceil(bs as usize) };
                assert_eq!(back, blocks, "flow control frames for {len} bytes, bs {bs}");
            }
        }
    }

    /// Runs one message from `a` to `b` in 1 ms ticks, whatever their framing.
    fn deliver(mut a: IsoTpLink, mut b: IsoTpLink, payload: &[u8]) -> (Vec<u8>, usize) {
        a.send(payload, SimTime::ZERO).unwrap();
        let mut there = 0;
        for ms in 0..20_000 {
            let now = SimTime::from_millis(ms);
            let mut frames = Vec::new();
            a.poll(now, &mut frames).unwrap();
            there += frames.len();
            for f in frames.drain(..) {
                if let Some(done) = b.on_frame(&f, now) {
                    assert!(!a.active() && !b.active());
                    return (done.unwrap(), there);
                }
            }
            b.poll(now, &mut frames).unwrap();
            for f in &frames {
                assert!(a.on_frame(f, now).is_none());
            }
        }
        panic!("never arrived");
    }

    fn fd_config(tx: u16, rx: u16, bs: u8, st: u8) -> IsoTpConfig {
        IsoTpConfig { padding: Some(0xAA), block_size: bs, st_min_ms: st, fd: true, ..IsoTpConfig::new(id(tx), id(rx)) }
    }

    /// Both ends on CAN FD: far fewer, far bigger frames carry the same bytes.
    #[test]
    fn carries_every_length_over_fd() {
        for len in [1usize, 7, 8, 62, 63, 64, 125, 126, 300, 4095] {
            let payload: Vec<u8> = (0..len).map(|i| (i * 7) as u8).collect();
            for (bs, st) in [(0, 0), (3, 1)] {
                let a = IsoTpLink::new(fd_config(0x7E0, 0x7E8, 0, 0));
                let b = IsoTpLink::new(fd_config(0x7E8, 0x7E0, bs, st));
                let (got, there) = deliver(a, b, &payload);
                assert_eq!(got, payload, "{len} bytes over FD, bs {bs}, st {st}");
                let want =
                    if len <= FD_SINGLE_MAX { 1 } else { 1 + (len - FD_FIRST_LEN).div_ceil(FD_CONSECUTIVE_LEN) };
                assert_eq!(there, want, "frame count for {len} bytes over FD");
            }
        }
    }

    /// A gateway bridges segments by letting a receiver reassemble whatever
    /// framing the sender used, in either direction.
    #[test]
    fn either_end_can_be_fd() {
        let payload: Vec<u8> = (0..200).map(|i| i as u8).collect();
        for (tx_fd, rx_fd) in [(true, false), (false, true)] {
            let a = IsoTpConfig { fd: tx_fd, ..IsoTpConfig::new(id(0x7E0), id(0x7E8)) };
            let b = IsoTpConfig { padding: Some(0), fd: rx_fd, ..IsoTpConfig::new(id(0x7E8), id(0x7E0)) };
            let (got, _) = deliver(IsoTpLink::new(a), IsoTpLink::new(b), &payload);
            assert_eq!(got, payload, "tx_fd {tx_fd}, rx_fd {rx_fd}");
        }
    }

    #[test]
    fn fd_frames_look_right_on_the_wire() {
        let mut a = IsoTpLink::new(fd_config(0x7E8, 0x7E0, 0, 0));
        let mut out = Vec::new();
        // Sixteen bytes (a network key) in one escape single frame.
        a.send(&(0..16).collect::<Vec<u8>>(), SimTime::ZERO).unwrap();
        a.poll(SimTime::ZERO, &mut out).unwrap();
        assert!(out[0].is_fd() && out[0].len() == 20); // 2 header + 16, rounded up
        assert_eq!(&out[0].data()[..2], [0x00, 16]);
        out.clear();
        // A hundred bytes: a first frame packed full, then one consecutive frame.
        a.send(&[9; 100], SimTime::ZERO).unwrap();
        a.poll(SimTime::ZERO, &mut out).unwrap();
        assert_eq!(out[0].len(), 64);
        assert_eq!(&out[0].data()[..2], [0x10, 100]);
    }

    #[test]
    fn the_receiver_sets_the_pace() {
        let payload = [0x55; 6 + 7 * 10];
        assert!(carry(0, 0, &payload).3 <= 2);
        assert!(carry(0, 10, &payload).3 >= 90, "nine gaps of 10 ms");
    }

    #[test]
    fn frames_look_right_on_the_wire() {
        let (mut a, _) = pair(0, 0);
        let mut out = Vec::new();
        a.send(&[0x22, 0xF1, 0x90], SimTime::ZERO).unwrap();
        a.poll(SimTime::ZERO, &mut out).unwrap();
        assert_eq!(out[0].data(), [0x03, 0x22, 0xF1, 0x90]);
        out.clear();
        a.send(&[9; 300], SimTime::ZERO).unwrap();
        assert_eq!(a.send(&[1], SimTime::ZERO), Err(IsoTpError::Busy));
        a.poll(SimTime::ZERO, &mut out).unwrap();
        assert_eq!(out[0].data(), [0x11, 0x2C, 9, 9, 9, 9, 9, 9]);
    }

    #[test]
    fn gives_up_when_the_other_end_goes_quiet() {
        let late = SimTime::from_millis(1001);
        let (mut a, mut b) = pair(0, 0);
        let mut out = Vec::new();
        a.send(&[0; 20], SimTime::ZERO).unwrap();
        assert_eq!(a.poll(SimTime::from_millis(1000), &mut out), Ok(()));
        b.on_frame(&out[0], SimTime::ZERO);
        assert_eq!(a.poll(late, &mut out), Err(IsoTpError::NoFlowControl));
        assert_eq!(b.poll(late, &mut out), Err(IsoTpError::Incomplete));
        assert!(!a.active());
        b.poll(late, &mut out).unwrap();
        assert!(!b.active());
    }

    #[test]
    fn lost_frames_and_overflow_are_reported() {
        let (mut a, mut b) = pair(0, 0);
        let rx = |data: &[u8]| CanFrame::classic(id(0x7E0), data).unwrap();
        let t = SimTime::ZERO;
        b.on_frame(&rx(&[0x10, 20, 1, 2, 3, 4, 5, 6]), t);
        assert_eq!(b.on_frame(&rx(&[0x22, 0, 0, 0, 0, 0, 0, 0]), t), Some(Err(IsoTpError::WrongSequence)));
        assert_eq!(b.on_frame(&rx(&[0x21, 0, 0, 0, 0, 0, 0, 0]), t), None, "already given up");
        a.send(&[0; 20], t).unwrap();
        let fc = CanFrame::classic(id(0x7E8), &[0x32, 0, 0]).unwrap();
        assert_eq!(a.on_frame(&fc, t), Some(Err(IsoTpError::Overflow)));
    }

    #[test]
    fn nonsense_is_not_parsed() {
        for bad in [
            &[][..],
            &[0x00],
            &[0x08, 1, 2, 3, 4, 5, 6, 7],
            &[0x03, 1],
            &[0x10, 5, 0, 0, 0, 0, 0, 0],
            &[0x10, 20, 1],
            &[0x20],
            &[0x33, 0, 0],
            &[0x30, 0],
            &[0x40, 0],
        ] {
            assert_eq!(Pdu::parse(bad), None, "{bad:02X?}");
        }
        assert_eq!(decode_st_min(0xF3), Duration::from_micros(300));
        assert_eq!(decode_st_min(0x80), Duration::from_millis(127));
    }
}
