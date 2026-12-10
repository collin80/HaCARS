# HaCARs

An educational 3D game (Rust + Bevy) about reverse engineering and manipulating automotive CAN bus traffic.
See [`docs/PLAN.md`](docs/PLAN.md) for the full design.

## Status: M1 (first playable) done

| Crate | What it is |
|---|---|
| `crates/can_core` | CAN / CAN FD frames, DBC-style signals, checksums & counters, timed bus with arbitration, DBC read/write, candump/cansend formats. No dependencies, no Bevy. |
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

The **tap panel** has an *ID view* (bytes coloured by how recently they changed, like `cansniffer`) and a *Raw log* (like `candump`; freeze, filter, and frames from real tools shown in cyan).
With vcan0 up, `candump vcan0` shows exactly what the game shows, and `cansend vcan0 25F#0000090000000000` (sent repeatedly) makes the car indicate left.

Developer screenshots: `HACARS_SHOTS="8,chase,ids,/tmp/a.png;20,overview,log,/tmp/b.png" cargo run -p hacars`.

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
