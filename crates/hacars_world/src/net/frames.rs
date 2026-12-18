//! The bus traffic of an update, as it goes over the network.
//!
//! A tapped car sends hundreds of frames a second, and each one has to arrive exactly: the
//! tools show its time to the nanosecond. So nothing is rounded, but little is repeated. Each
//! side of a connection remembers ([`Streams`]):
//!
//! - Every stream of frames: the same car, bus, ID, kind, length and sender. A new one is
//!   described once, in [`SentFrames::streams`], and after that a frame names it by its number.
//! - The last data of each stream. A frame says which of its bytes changed, a bit each, and
//!   only those follow. Most periodic messages change a counter and a checksum.
//! - The time of the last frame. A frame's time is the step from there, which can go back,
//!   as the frames of different cars are interleaved.

use std::io;

use can_core::{BusEvent, BusId, CanFrame, CanId, FrameKind, NodeId, SimTime};
use serde::{Deserialize, Serialize};

use super::QuickMap;
use crate::sim::world::CarId;

/// The frames of an update, as they're sent.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SentFrames {
    /// Both sides forget all streams before these, which keeps them from piling up.
    fresh: bool,
    /// Streams that are new, numbered on from the last.
    streams: Vec<NewStream>,
    frames: Vec<SentFrame>,
    /// For each frame in turn: a bit for each byte of its data, set where it's not what the
    /// last frame of the stream had (one byte for every eight), then those bytes.
    changes: Vec<u8>,
}

/// What all frames of a stream have in common.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct NewStream {
    car: CarId,
    bus: BusId,
    id: CanId,
    kind: FrameKind,
    origin: NodeId,
    len: u8,
}

#[derive(Debug, Serialize, Deserialize)]
struct SentFrame {
    stream: u32,
    /// Nanoseconds since the frame before.
    step: i64,
}

/// How many streams there may be before both sides start afresh.
const MOST_STREAMS: usize = 4096;

#[derive(Debug)]
struct Stream {
    what: NewStream,
    data: Vec<u8>,
}

/// What one side of a connection has said or heard about the bus traffic.
#[derive(Debug, Default)]
pub(super) struct Streams {
    streams: Vec<Stream>,
    /// The number of each stream, on the side that sends.
    numbers: QuickMap<NewStream, u32>,
    /// Of the last frame, in nanoseconds.
    time: u64,
}

impl Streams {
    pub(super) fn send(&mut self, events: &[(CarId, BusEvent)]) -> SentFrames {
        let fresh = self.streams.len() > MOST_STREAMS;
        if fresh {
            (self.streams, self.numbers) = Default::default();
        }
        let mut streams = Vec::new();
        let mut changes = Vec::new();
        let frames = events
            .iter()
            .map(|(car, event)| {
                let BusEvent { timestamp, frame, origin, bus } = event;
                let what = NewStream {
                    car: *car,
                    bus: *bus,
                    id: frame.id(),
                    kind: frame.kind(),
                    origin: *origin,
                    len: frame.len() as u8,
                };
                let number = *self.numbers.entry(what).or_insert_with(|| {
                    streams.push(what);
                    self.streams.push(Stream { what, data: vec![0; frame.len()] });
                    (self.streams.len() - 1) as u32
                });
                let stream = &mut self.streams[number as usize];
                let data = frame.data();
                let bits = changes.len();
                changes.resize(bits + data.len().div_ceil(8), 0);
                for (i, (now, before)) in data.iter().zip(&stream.data).enumerate() {
                    if now != before {
                        changes[bits + i / 8] |= 1 << (i % 8);
                        changes.push(*now);
                    }
                }
                stream.data.copy_from_slice(data);
                let time = timestamp.as_nanos();
                let step = time.wrapping_sub(self.time) as i64;
                self.time = time;
                SentFrame { stream: number, step }
            })
            .collect();
        SentFrames { fresh, streams, frames, changes }
    }

    pub(super) fn take(&mut self, sent: SentFrames) -> io::Result<Vec<(CarId, BusEvent)>> {
        let bad = |why: &str| io::Error::other(format!("a frame that makes no sense: {why}"));
        if sent.fresh {
            self.streams.clear();
        }
        for what in sent.streams {
            self.streams.push(Stream { what, data: vec![0; usize::from(what.len)] });
        }
        let mut bytes = &sent.changes[..];
        let events = sent
            .frames
            .into_iter()
            .map(|SentFrame { stream, step }| {
                let stream = self.streams.get_mut(stream as usize).ok_or_else(|| bad("its stream is unknown"))?;
                let len = stream.data.len();
                let (bits, rest) = bytes.split_at_checked(len.div_ceil(8)).ok_or_else(|| bad("too short"))?;
                bytes = rest;
                for i in 0..len {
                    if bits[i / 8] & 1 << (i % 8) != 0 {
                        let (first, rest) = bytes.split_first().ok_or_else(|| bad("too short"))?;
                        stream.data[i] = *first;
                        bytes = rest;
                    }
                }
                self.time = self.time.wrapping_add(step as u64);
                let NewStream { car, bus, id, kind, origin, .. } = stream.what;
                let mut frame = CanFrame::zeroed(id, kind, len).map_err(|e| bad(&e.to_string()))?;
                frame.data_mut().copy_from_slice(&stream.data);
                Ok((car, BusEvent { timestamp: SimTime::from_nanos(self.time), frame, origin, bus }))
            })
            .collect::<io::Result<Vec<_>>>()?;
        if !bytes.is_empty() {
            return Err(bad("too long"));
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn through(server: &mut Streams, client: &mut Streams, events: &[(CarId, BusEvent)]) -> usize {
        let bytes = postcard::to_allocvec(&server.send(events)).unwrap();
        let arrived = client.take(postcard::from_bytes(&bytes).unwrap()).unwrap();
        assert_eq!(arrived, events);
        bytes.len()
    }

    fn event(car: CarId, ns: u64, frame: CanFrame) -> (CarId, BusEvent) {
        (car, BusEvent { timestamp: SimTime::from_nanos(ns), frame, origin: NodeId(3), bus: BusId(1) })
    }

    #[test]
    fn frames_arrive_exactly_and_send_only_what_changed() {
        let (mut server, mut client) = (Streams::default(), Streams::default());
        let id = CanId::standard(0x1A4).unwrap();
        let mut sizes = Vec::new();
        for i in 0..100u64 {
            let counter = (i % 16) as u8;
            let speed = CanFrame::classic(id, &[0x12, 0x34, 0, 0, 0, 0, counter, counter ^ 0x5A]).unwrap();
            // An FD frame, a frame of another car out of time order, and one of a new length.
            let mut long = [7; 64];
            long[0] = i as u8;
            let fd = CanFrame::fd(CanId::extended(0x18DA_F110).unwrap(), &long, true).unwrap();
            let short = CanFrame::classic(id, &[counter]).unwrap();
            let events = [
                event(1, 1_000_000 * i + 377, speed),
                event(2, 1_000_000 * i + 12, fd),
                event(1, 1_000_000 * i + 999_999, short),
            ];
            sizes.push(through(&mut server, &mut client, &events));
        }
        // After the first, each frame is its stream, its time, which bytes changed and those.
        assert!(sizes[50] < sizes[0] / 3, "{sizes:?}");
    }

    #[test]
    fn they_start_afresh_before_there_are_too_many_streams() {
        let (mut server, mut client) = (Streams::default(), Streams::default());
        for id in 0..(MOST_STREAMS as u16 + 10) {
            let frame = CanFrame::classic(CanId::standard(id % 0x800).unwrap(), &[1, 2]).unwrap();
            through(&mut server, &mut client, &[event(u32::from(id / 0x800), u64::from(id), frame)]);
        }
        assert!(server.streams.len() < 20 && client.streams.len() == server.streams.len());
    }

    #[test]
    fn nonsense_is_refused() {
        let mut client = Streams::default();
        let unknown = SentFrame { stream: 5, step: 1 };
        let frames = SentFrames { fresh: false, streams: vec![], frames: vec![unknown], changes: vec![0] };
        assert!(client.take(frames).is_err());
        let what = NewStream {
            car: 1,
            bus: BusId(0),
            id: CanId::standard(1).unwrap(),
            kind: FrameKind::Classic,
            origin: NodeId(0),
            len: 8,
        };
        for changes in [vec![], vec![0b11, 7], vec![0, 7]] {
            let frame = SentFrame { stream: 0, step: 1 };
            let mut client = Streams::default();
            assert!(
                client.take(SentFrames { fresh: false, streams: vec![what], frames: vec![frame], changes }).is_err()
            );
        }
    }
}
