//! The SocketCAN implementation (Linux only).

use std::io;

use can_core::{CanFrame, CanId, FrameKind};
use socketcan::id::FdFlags;
use socketcan::{
    CanAnyFrame, CanDataFrame, CanFdFrame, CanFdSocket, EmbeddedFrame, ExtendedId, Id, Socket, SocketOptions,
    StandardId,
};

use crate::{BridgeError, BridgeStats, SocketCanBridge};

fn to_socketcan_id(id: CanId) -> Id {
    // can_core IDs are always in range, so these conversions can't fail.
    match id {
        CanId::Standard(id) => StandardId::new(id).expect("11-bit ID").into(),
        CanId::Extended(id) => ExtendedId::new(id).expect("29-bit ID").into(),
    }
}

fn from_socketcan_id(id: Id) -> CanId {
    match id {
        Id::Standard(id) => CanId::Standard(id.as_raw()),
        Id::Extended(id) => CanId::Extended(id.as_raw()),
    }
}

/// Converts a game frame to a SocketCAN frame.
pub fn to_socketcan(frame: &CanFrame) -> CanAnyFrame {
    let id = to_socketcan_id(frame.id());
    match frame.kind() {
        FrameKind::Classic => {
            CanAnyFrame::Normal(CanDataFrame::new(id, frame.data()).expect("classic payload is at most 8 bytes"))
        }
        FrameKind::Fd { brs, esi } => {
            let mut flags = FdFlags::empty();
            flags.set(FdFlags::BRS, brs);
            flags.set(FdFlags::ESI, esi);
            CanAnyFrame::Fd(CanFdFrame::with_flags(id, frame.data(), flags).expect("valid CAN FD payload"))
        }
    }
}

/// Converts a SocketCAN frame to a game frame. Remote and error frames give `None`.
pub fn from_socketcan(frame: &CanAnyFrame) -> Option<CanFrame> {
    match frame {
        CanAnyFrame::Normal(f) => CanFrame::classic(from_socketcan_id(f.id()), f.data()).ok(),
        CanAnyFrame::Fd(f) => {
            CanFrame::fd_padded(from_socketcan_id(f.id()), f.data(), f.is_brs()).ok().map(|x| x.with_esi(f.is_esi()))
        }
        CanAnyFrame::Remote(_) | CanAnyFrame::Error(_) => None,
    }
}

impl SocketCanBridge {
    /// Opens `iface` (e.g. `"vcan0"`) for CAN and CAN FD, in non-blocking mode.
    pub fn open(iface: &str) -> Result<Self, BridgeError> {
        let open_err = |source| BridgeError::Open { iface: iface.to_string(), source };
        let socket = CanFdSocket::open(iface).map_err(open_err)?;
        socket.set_nonblocking(true).map_err(open_err)?;
        // Layer 1 of echo suppression: never read back our own writes. Other
        // sockets on this machine (candump, …) still see them, since kernel
        // loopback stays on.
        socket.set_recv_own_msgs(false).map_err(open_err)?;
        socket.set_loopback(true).map_err(open_err)?;
        socket.set_error_filter_drop_all().map_err(open_err)?;
        Ok(Self { iface: iface.to_string(), stats: BridgeStats::default(), socket })
    }

    fn io_err(&self, source: io::Error) -> BridgeError {
        BridgeError::Io { iface: self.iface.clone(), source }
    }

    /// Writes one frame. If the interface queue is full, the frame is dropped
    /// and counted, as a real bus under load would lose it. If CAN FD
    /// frames are refused (MTU 16), they're counted in `fd_refused`.
    pub fn send(&mut self, frame: &CanFrame) -> Result<(), BridgeError> {
        match self.socket.write_frame(&to_socketcan(frame)) {
            Ok(()) => {
                self.stats.sent += 1;
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.raw_os_error() == Some(libc::ENOBUFS) => {
                self.stats.dropped += 1;
                Ok(())
            }
            Err(e) if frame.is_fd() && e.raw_os_error() == Some(libc::EINVAL) => {
                self.stats.fd_refused += 1;
                Ok(())
            }
            Err(e) => Err(self.io_err(e)),
        }
    }

    /// Reads one waiting frame, or `None` if nothing is waiting.
    pub fn try_recv(&mut self) -> Result<Option<CanFrame>, BridgeError> {
        loop {
            match self.socket.read_frame() {
                Ok(frame) => match from_socketcan(&frame) {
                    Some(frame) => {
                        self.stats.received += 1;
                        return Ok(Some(frame));
                    }
                    None => self.stats.ignored += 1,
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(self.io_err(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(frame: CanFrame) {
        let sc = to_socketcan(&frame);
        assert_eq!(from_socketcan(&sc), Some(frame), "{frame:?}");
    }

    #[test]
    fn classic_round_trip() {
        round_trip(CanFrame::classic(CanId::Standard(0x1A4), &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap());
        round_trip(CanFrame::classic(CanId::Standard(0x000), &[]).unwrap());
        round_trip(CanFrame::classic(CanId::Extended(0x18DA_F110), &[0x02, 0x10, 0x03]).unwrap());
        // An extended ID below 0x800 stays extended.
        round_trip(CanFrame::classic(CanId::Extended(0x123), &[0xFF]).unwrap());
    }

    #[test]
    fn fd_round_trip() {
        let data: Vec<u8> = (0..64).collect();
        round_trip(CanFrame::fd(CanId::Standard(0x300), &data, true).unwrap());
        round_trip(CanFrame::fd(CanId::Extended(0x1234_5678), &data[..12], false).unwrap().with_esi(true));
        round_trip(CanFrame::fd(CanId::Standard(0x7FF), &[], true).unwrap());
    }

    #[test]
    fn fd_flags_are_mapped() {
        let f = CanFrame::fd(CanId::Standard(1), &[0; 8], true).unwrap().with_esi(true);
        match to_socketcan(&f) {
            CanAnyFrame::Fd(fd) => {
                assert!(fd.is_brs());
                assert!(fd.is_esi());
            }
            other => panic!("expected FD frame, got {other:?}"),
        }
    }
}
