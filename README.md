# HaCARs

An educational 3D game (Rust + Bevy) about reverse engineering and manipulating automotive CAN bus traffic.
See [`docs/PLAN.md`](docs/PLAN.md) for the full design.

## Status: M0 (foundations) done

| Crate | What it is |
|---|---|
| `crates/can_core` | CAN / CAN FD frames, DBC-style signals, checksums & counters, timed bus with arbitration, DBC read/write, candump/cansend formats. No dependencies, no Bevy. |
| `crates/vehicle_sim` | Simulated cars: driving model, ECUs that send *and react to* frames, the reference make (Kestrel Motors Sparrow), scripted demo driver. |
| `crates/hacars_cli` | `hacars-cli`: headless simulator that prints traffic like `candump`. |

## Try it

```sh
cargo run --release -p hacars_cli                         # 10 s of traffic, like `candump vcan0`
cargo run --release -p hacars_cli -- -r --filter 1A4,25F  # live, two IDs only
cargo run --release -p hacars_cli -- -f log -d 60 > sparrow.log   # candump -l log
cargo run --release -p hacars_cli -- -f decoded           # with ground-truth decoding (spoilers!)
cargo run --release -p hacars_cli -- --export-dbc sparrow.dbc     # ground-truth DBC for SavvyCAN/cantools
```

The logs work with real can-utils (`log2asc`, `canplayer`), and the DBC opens in SavvyCAN and cantools.

## Develop

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all
```

## Ground rules

- All vehicle makes, IDs and algorithms are fictional.
- `can_core` and `vehicle_sim` never depend on Bevy. The game crate (M1) builds on them.
