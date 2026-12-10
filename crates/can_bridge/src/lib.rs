//! # can_bridge
//!
//! Connects a simulated CAN bus to a Linux SocketCAN interface, usually a
//! virtual `vcan` one, so real tools (`candump`, `cansend`, `canplayer`,
//! SavvyCAN, python-can, …) can watch the game's traffic and inject into it.
//!
//! ```text
//!  game bus ──(ECU + in-game attacker frames)──► vcan0 ──► candump, SavvyCAN
//!  game bus ◄──(injected as NodeId::EXTERNAL)─── vcan0 ◄── cansend, scripts
//! ```
//!
//! **Echo suppression** comes in two layers:
//! 1. The bridge's socket has `CAN_RAW_RECV_OWN_MSGS` off, so it never reads
//!    back frames it wrote itself.
//! 2. [`SocketCanBridge::forward`] skips bus events whose origin is
//!    [`NodeId::EXTERNAL`]. Those frames came *from* vcan, and every listener
//!    there has already seen them.
//!
//! The socket is non-blocking, so a game loop can call [`SocketCanBridge::forward`]
//! and [`SocketCanBridge::receive`] every tick without stalling.
//!
//! On platforms other than Linux the API still exists, but
//! [`SocketCanBridge::open`] returns [`BridgeError::Unsupported`].

use std::fmt;
use std::io;

use can_core::{BusEvent, CanFrame, NodeId};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{from_socketcan, to_socketcan};

#[derive(Debug)]
pub enum BridgeError {
    /// SocketCAN only exists on Linux.
    Unsupported,
    /// The interface couldn't be opened. Most likely it doesn't exist yet.
    Open {
        iface: String,
        source: io::Error,
    },
    Io {
        iface: String,
        source: io::Error,
    },
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("the SocketCAN bridge is only available on Linux"),
            Self::Open { iface, source } => write!(
                f,
                "cannot open CAN interface {iface}: {source}\n\
                 hint: create it with `scripts/setup-vcan.sh {iface}`"
            ),
            Self::Io { iface, source } => write!(f, "CAN interface {iface}: {source}"),
        }
    }
}

impl std::error::Error for BridgeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unsupported => None,
            Self::Open { source, .. } | Self::Io { source, .. } => Some(source),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BridgeStats {
    /// Frames written to the interface.
    pub sent: u64,
    /// Frames read from the interface and handed to the game.
    pub received: u64,
    /// Frames not written because the interface queue was full.
    pub dropped: u64,
    /// CAN FD frames refused because the interface MTU is too small.
    pub fd_refused: u64,
    /// Remote and error frames read, which the game ignores.
    pub ignored: u64,
}

/// One simulated bus bridged to one SocketCAN interface.
pub struct SocketCanBridge {
    iface: String,
    stats: BridgeStats,
    #[cfg(target_os = "linux")]
    socket: socketcan::CanFdSocket,
}

impl SocketCanBridge {
    pub fn iface(&self) -> &str {
        &self.iface
    }

    pub fn stats(&self) -> BridgeStats {
        self.stats
    }

    /// Writes every bus event to the interface, except those that came in
    /// from it (see the crate docs on echo suppression).
    pub fn forward(&mut self, events: &[BusEvent]) -> Result<(), BridgeError> {
        for event in events.iter().filter(|e| e.origin != NodeId::EXTERNAL) {
            self.send(&event.frame)?;
        }
        Ok(())
    }

    /// Reads every frame waiting on the interface into `out`, without blocking.
    pub fn receive(&mut self, out: &mut Vec<CanFrame>) -> Result<(), BridgeError> {
        while let Some(frame) = self.try_recv()? {
            out.push(frame);
        }
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
impl SocketCanBridge {
    pub fn open(_iface: &str) -> Result<Self, BridgeError> {
        Err(BridgeError::Unsupported)
    }

    pub fn send(&mut self, _frame: &CanFrame) -> Result<(), BridgeError> {
        Err(BridgeError::Unsupported)
    }

    pub fn try_recv(&mut self) -> Result<Option<CanFrame>, BridgeError> {
        Err(BridgeError::Unsupported)
    }
}
