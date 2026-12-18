//! A session on another computer.
//!
//! The [`server`] keeps one session for each team. A [`client`] is a
//! [`Link`](crate::link::Link) to one of them, so the game can't tell the difference.
//!
//! Both begin by sending [`MAGIC`] and the [`VERSION`]. After that everything is encrypted
//! (see [`secure`]). In there go messages: four bytes of length, then the message in
//! postcard's format.
//!
//! Outside of events, whoever knows a team's name can join it, and nothing proves that a
//! server is the right one.

pub mod bridge;
mod cars;
pub mod check;
pub mod client;
mod frames;
pub mod load;
pub mod secure;
pub mod server;
mod smooth;
pub mod web;

use std::io::{self, Read, Write};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::link::{Command, Update};

/// A quick hash (FxHash's), for the memories of a connection. Their keys are cars and streams
/// of frames, which nobody outside can choose, so it needn't stand up to attacks as the
/// standard one does: that one took much of the time spent on each update.
#[derive(Clone, Copy, Default)]
struct QuickHash(u64);

impl QuickHash {
    fn add(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl std::hash::Hasher for QuickHash {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.add(u64::from(*b));
        }
    }
    fn write_u8(&mut self, n: u8) {
        self.add(n.into());
    }
    fn write_u16(&mut self, n: u16) {
        self.add(n.into());
    }
    fn write_u32(&mut self, n: u32) {
        self.add(n.into());
    }
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }
}

type QuickMap<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<QuickHash>>;

/// Where a server listens unless it's told otherwise.
pub const PORT: u16 = 7228;

const MAGIC: [u8; 6] = *b"HaCARs";
/// Goes up whenever a message changes, or anything a message is made of.
pub const VERSION: u16 = 18;

/// The longest messages taken. The save and a replay go up, the traffic comes down.
const MAX_TO_SERVER: u32 = 8 << 20;
const MAX_TO_CLIENT: u32 = 64 << 20;
/// Before a client is let in, it has little to say.
const MAX_HELLO: u32 = 4096;

/// How often a client is told how things are.
const UPDATE_EVERY: Duration = Duration::from_millis(33);
/// A client says something at least this often...
const PING_EVERY: Duration = Duration::from_secs(1);
/// ...and whoever hears nothing for this long takes the connection for lost.
const SILENCE: Duration = Duration::from_secs(5);

/// The longest name of a person or a team, in characters.
pub const MAX_NAME: usize = 24;

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    /// See [`Campaign::fingerprint`](crate::mission::data::Campaign::fingerprint).
    missions: u64,
    name: String,
    team: String,
    /// What lets one into an event: its code for a new team, or the team's own. (Without the
    /// fingerprint, which the client has checked by now.)
    code: String,
    /// From the last [`ToClient::Welcome`], to get back in as the same client, and how far
    /// it got in the traffic ([`Update::seen`]).
    ticket: Option<u64>,
    seen: u64,
}

/// Lets one back into an event, even if the server has been restarted. The code has the
/// server's fingerprint in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pass {
    team: String,
    code: String,
}

#[derive(Debug, Serialize, Deserialize)]
enum ToServer {
    /// Sent regularly, with the last [`Update::seen`].
    Ping(u64),
    Command(Box<Command>),
    /// This client won't be back.
    Bye,
}

#[derive(Debug, Serialize, Deserialize)]
enum ToClient {
    /// In an event, with the team that the code belongs to and the team's own code.
    Welcome {
        ticket: u64,
        pass: Option<Pass>,
    },
    Refused(String),
    /// An update without its cars and frames, which come apart: see [`cars`] and [`frames`].
    Update(Box<Update>, cars::SentCars, frames::SentFrames),
}

/// A name fit to be shown: one line, not too long. `None` if nothing is left of it.
pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_string())
}

fn greet(stream: &mut impl Write) -> io::Result<()> {
    let mut greeting = [0; 8];
    greeting[..6].copy_from_slice(&MAGIC);
    greeting[6..].copy_from_slice(&VERSION.to_le_bytes());
    stream.write_all(&greeting)
}

/// The other side's version. `None` if it's something else altogether.
fn greeted(stream: &mut impl Read) -> io::Result<Option<u16>> {
    let mut greeting = [0; 8];
    stream.read_exact(&mut greeting)?;
    Ok((greeting[..6] == MAGIC).then(|| u16::from_le_bytes([greeting[6], greeting[7]])))
}

fn write_message(stream: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut bytes = postcard::to_extend(message, vec![0; 4]).map_err(io::Error::other)?;
    let len = u32::try_from(bytes.len() - 4).map_err(io::Error::other)?;
    bytes[..4].copy_from_slice(&len.to_le_bytes());
    stream.write_all(&bytes)
}

fn read_message<T: DeserializeOwned>(stream: &mut impl Read, limit: u32) -> io::Result<T> {
    parse(&read_bytes(stream, limit)?)
}

fn bad(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// A message as it came, without its length.
fn read_bytes(stream: &mut impl Read, limit: u32) -> io::Result<Vec<u8>> {
    let mut len = [0; 4];
    stream.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len);
    if len > limit {
        return Err(bad(format!("a message of {len} bytes, with {limit} allowed")));
    }
    // It grows as the bytes come, so that a number alone can't claim the memory.
    let mut bytes = Vec::new();
    stream.take(u64::from(len)).read_to_end(&mut bytes)?;
    if bytes.len() < len as usize {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> io::Result<T> {
    postcard::from_bytes(bytes).map_err(|e| bad(e.to_string()))
}

#[cfg(test)]
mod tests;
