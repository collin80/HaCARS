# HaCARs

An educational 3D game (Rust + Bevy) about reverse engineering and manipulating automotive CAN bus traffic.
See [`docs/PLAN.md`](docs/PLAN.md) for the full design.

## Status: M3 ("Speak": transmit, frame builder, counter/checksum solver, Act 2) done

| Crate | What it is |
|---|---|
| `crates/can_core` | CAN / CAN FD frames, DBC-style signals, checksums & counters, a solver that recovers a message's counter and checksum from observed frames, timed bus with arbitration, DBC read/write, candump/cansend formats. No dependencies, no Bevy. |
| `crates/vehicle_sim` | Simulated cars: driving model, ECUs that send *and react to* frames, the reference make (Kestrel Motors Sparrow), scripted demo driver. |
| `crates/can_bridge` | Connects a simulated bus to a SocketCAN interface (Linux) in both directions, with echo suppression. |
| `crates/hacars_cli` | `hacars-cli`: headless simulator. Prints traffic like `candump`, or bridges it to `vcan`. |
| `crates/hacars` | **The game** (Bevy 0.20 + egui): a car drives a city loop while you watch its bus in the tap panel. |

## Play

```sh
scripts/setup-vcan.sh        # once, optional: lets real tools join in on vcan0
cargo run -p hacars          # or: cargo run -p hacars -- --no-bridge
```

| Key | Action |
|---|---|
| Space | Pause / resume |
| `.` | Step 10 ms |
| `[` / `]` | Slower / faster (0.1× to 4×) |
| C | Camera: chase, orbit (drag and scroll), overview |

In parked missions you're in the driver's seat:

| Key | Action |
|---|---|
| Down / Up (hold) | Brake / throttle |
| Left / Right | Steer |
| P R N D | Gear selector |
| H | Headlights |
| Q / E, Z | Left / right indicator, hazards |

**Missions** (top bar) holds the campaign: Act 0, a five-lesson primer (the CAN bus, hex and binary, frames, byte order, scale/offset/sign); Act 1, "Listen": find the brake, headlights, speed, RPM, steering angle, gear and odometer in live traffic; and Act 2, "Speak": inject frames and watch the car react — flash the indicators and hazards, then beat the rolling counter and checksum that guard the safety messages to make the speedometer and tachometer lie. Every objective has three hints, and every mission ends with a debrief that shows the real signal definition. The **Codex** collects what you've learned, each entry with its real-world command. The HUD shows the instrument cluster next to the radar gun, so a spoofed gauge reads red against the truth.

The **tap panel**'s tools unlock as you go:

| Tool | Like | What it does |
|---|---|---|
| ID view | `cansniffer` | One row per ID; bytes coloured by how recently they changed. Click an ID to select it, or a byte to start a signal there |
| Raw log | `candump` | Every frame; freeze, filter; frames from real tools in cyan |
| Diff | SavvyCAN notch | Record a baseline, do one thing, see only the bits that behaved differently (counters hidden) |
| Bits | SavvyCAN bit view | One ID as a bit grid; flips glow; click and shift-click to place your signal |
| Signals | a DBC editor | Define a signal (bits, byte order, sign, scale, offset); live decoded value; submit it as an answer; your own database, exportable as DBC |
| Plot | SavvyCAN graphing | Your signal over time next to a known quantity (radar speed, your steering, pedals) |
| Transmit | `cansend` / `cangen` / `canplayer` | Send a frame once or repeating; a frame builder that encodes a signal value into the bits; auto counter and auto checksum to get past a receiver's checks; replay a capture |
| Crack | manual RE / scripts | Recover a message's rolling counter and checksum (including a hidden data ID) from captured frames, and drop them straight into Transmit |

Progress and your signals are saved in `~/.local/share/hacars/` (`$HACARS_DATA_DIR` overrides it).
With vcan0 up, `candump vcan0` shows exactly what the game shows, and `cansend vcan0 25F#0000090000000000` (sent repeatedly) makes the car indicate left.

Developer screenshots: `HACARS_SHOTS="8,chase,ids,/tmp/a.png;20,overview,log,/tmp/b.png" cargo run -p hacars` (see `crates/hacars/src/devtools.rs` for starting a mission and pre-filling a signal). Mission text lives in `crates/hacars/missions/*.ron`.

## Headless tools

```sh
cargo run --release -p hacars_cli                         # 10 s of traffic, like `candump vcan0`
cargo run --release -p hacars_cli -- -r --filter 1A4,25F  # live, two IDs only
cargo run --release -p hacars_cli -- -f log -d 60 > sparrow.log   # candump -l log
cargo run --release -p hacars_cli -- -f decoded           # with ground-truth decoding (spoilers!)
cargo run --release -p hacars_cli -- --export-dbc sparrow.dbc     # ground-truth DBC for SavvyCAN/cantools
```

The logs work with real can-utils (`log2asc`, `canplayer`), and the DBC opens in SavvyCAN and cantools.

### Real-tool bridge (Linux)

```sh
scripts/setup-vcan.sh                                          # once: creates vcan0 (asks for sudo)
cargo run --release -p hacars_cli -- --vcan vcan0 --driver parked
candump -ta vcan0                                              # terminal 2: watch the car
cansend vcan0 25F#0000010000000000                             # terminal 3: flick the left stalk
```

The car only reacts briefly to a single `cansend`, because the real steering-column ECU overwrites it 20 ms later.
Making it stick is the first injection puzzle.
Bridge mode reports what the car does (indicators, locks, cluster readout, rejected frames) on stderr.

## Develop

```sh
cargo test --workspace
cargo test -p can_bridge -- --ignored   # live vcan tests (needs scripts/setup-vcan.sh)
cargo clippy --workspace --all-targets
cargo fmt --all
```

## Ground rules

- All vehicle makes, IDs and algorithms are fictional.
- `can_core` and `vehicle_sim` never depend on Bevy. The game crate (M1) builds on them.
