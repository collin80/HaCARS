//! Tests against a real vcan interface.
//!
//! These need an interface, so they're ignored by default:
//!
//! ```sh
//! scripts/setup-vcan.sh                                  # once, as root
//! cargo test -p can_bridge -- --ignored                  # uses vcan0
//! HACARS_VCAN=vcan1 cargo test -p can_bridge -- --ignored
//! ```
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use can_bridge::SocketCanBridge;
use can_core::{BusEvent, BusId, CanFrame, CanId, NodeId, SimTime};

fn iface() -> String {
    std::env::var("HACARS_VCAN").unwrap_or_else(|_| "vcan0".into())
}

fn open() -> SocketCanBridge {
    SocketCanBridge::open(&iface()).unwrap_or_else(|e| panic!("{e}"))
}

/// Reads until `n` frames arrive or 200 ms pass.
fn collect(bridge: &mut SocketCanBridge, n: usize) -> Vec<CanFrame> {
    let mut out = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(200);
    while out.len() < n && Instant::now() < deadline {
        bridge.receive(&mut out).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    out
}

fn event(frame: CanFrame, origin: NodeId) -> BusEvent {
    BusEvent { timestamp: SimTime::ZERO, frame, origin, bus: BusId(0) }
}

#[test]
#[ignore = "needs a vcan interface: run scripts/setup-vcan.sh, then `cargo test -p can_bridge -- --ignored`"]
fn frames_cross_the_bridge_without_echo() {
    let mut game = open();
    let mut tool = open();

    let classic = CanFrame::classic(CanId::Standard(0x25F), &[0, 0, 1, 0, 0, 0, 0, 0]).unwrap();
    let extended = CanFrame::classic(CanId::Extended(0x18DA_F110), &[0x02, 0x3E, 0x00]).unwrap();
    let fd = CanFrame::fd(CanId::Standard(0x300), &[0xAB; 12], true).unwrap();
    let external = CanFrame::classic(CanId::Standard(0x7DF), &[0x02, 0x01, 0x0D]).unwrap();

    // Game → tool. The EXTERNAL event must not be written back.
    game.forward(&[
        event(classic, NodeId(1)),
        event(extended, NodeId::ATTACKER),
        event(external, NodeId::EXTERNAL),
        event(fd, NodeId(2)),
    ])
    .unwrap();
    let seen = collect(&mut tool, 3);
    let expected = if game.stats().fd_refused == 1 {
        eprintln!("note: {} has MTU 16, so CAN FD was refused. Run setup-vcan.sh for FD.", iface());
        vec![classic, extended]
    } else {
        vec![classic, extended, fd]
    };
    assert_eq!(seen, expected);

    // The game socket doesn't read its own frames back.
    assert!(collect(&mut game, 1).is_empty(), "echo received");

    // Tool → game.
    tool.send(&external).unwrap();
    assert_eq!(collect(&mut game, 1), vec![external]);
    assert_eq!(game.stats().received, 1);
}

#[test]
fn missing_interface_gives_a_helpful_error() {
    let err = SocketCanBridge::open("hacarsnope0").err().expect("should fail");
    assert!(err.to_string().contains("setup-vcan.sh"), "{err}");
}
