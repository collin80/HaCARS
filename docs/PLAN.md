# HaCARs — Design & Implementation Plan

An educational 3D game, written in Rust with Bevy, about reverse engineering and manipulating automotive CAN bus traffic.

> Working title is taken from the project folder. Every vehicle make, model, CAN ID and encoding in the game is made up.

---

## 1. Vision

You're a hacker with a tap into one or more cars' CAN networks. Cars drive around a 3D world of city streets and expressways. In a hacker console next to the world you see raw CAN traffic. You have to:

1. **Observe**: work out which frames and bits carry which signals by connecting what you see the car doing in the world with what changes on the bus.
2. **Decode**: write signal definitions (ID, start bit, length, byte order, scale, offset), the way real-world DBC files do it.
3. **Manipulate**: send frames that make the car do something you can see (blinkers, hazards, gauge readouts, door locks, and so on).
4. **Hunt**: when there are many cars, find the right one from its bus data and do the mission objective on it.

The teaching goal is real, transferable skill. The workflow mirrors real tools and techniques (candump, cansniffer, SavvyCAN, DBC files, UDS diagnostics) inside a safe, fictional sandbox.

### The "aha" moment we design around
> The red hatchback brakes at a light → in the sniffer, ID `0x1A4` byte 2 jumps from `00` to `C8` → you graph it, see it follow the brake pedal, define the signal, and the game confirms: **"Signal identified: BrakePedalPosition."**

---

## 2. Core Gameplay Loop

```
 Mission briefing ─► Observe world + bus ─► Hypothesize ─► Test (capture/diff/plot)
        ▲                                                         │
        │                                                         ▼
   Next mission ◄── Validate (game checks vs ground truth) ◄── Define signal / inject frame
```

- **Time control** matters for learning: pause, 0.25×/0.5×/1×/2× speed, and "step 10 ms". All CAN timestamps run on simulation time.
- **Camera**: chase cam on the tapped car, a free "drone" camera, and click-to-select cars.
- **Validation**: the game has the real signal database (the ground truth) for every car. The player's definition gets checked by decoding recent traffic with both and comparing the results, so slightly different but equivalent answers still pass.

---

## 3. Hacker Toolset (unlocked as you progress)

| Tier | Tool | Real-world analogue | Teaches |
|---|---|---|---|
| 0 | **Raw log**: scrolling frames with timestamp, ID, DLC, data | `candump` | Frame anatomy |
| 0 | **ID view**: one row per ID, rate (Hz), bytes highlighted as they change | `cansniffer` | Periodic messages, finding "busy" bytes |
| 1 | **Filters**: include or exclude IDs, mask/filter | SocketCAN filters | Cutting down noise |
| 1 | **Bit view**: per-bit flip heatmap for one ID | SavvyCAN bit view | Bitfields and flags |
| 1 | **Plotter**: graph any byte, word, or bit range over time, next to a world-state readout | SavvyCAN graphing | Correlation, scaling |
| 2 | **Capture & diff**: record a baseline, do an action, show only what changed | SavvyCAN sniffer/notch | Isolating a signal from one action |
| 2 | **Signal editor**: create DBC-like definitions; decoded values appear live | DBC editors | Endianness, scale and offset, signedness |
| 3 | **Transmit**: send one frame, send periodically, replay a capture | `cansend`, `canplayer` | Injection and bus arbitration |
| 3 | **Frame builder**: fill in a signal value and the tool encodes the bits | cantools | Encoding |
| 4 | **Checksum/counter helper**: try candidate algorithms against observed frames | Manual RE / scripts | Rolling counters, XOR/CRC8 checksums |
| 5 | **ISO-TP / UDS console**: send diagnostic requests and see reassembled responses | `isotpsend`, UDS tools | Diagnostics, sessions, security access |
| 5 | **Fuzzer**: sweep IDs or bytes within limits | caringcaribou | Discovery and its risks (IDS, bus-off) |
| Fleet | **Tap manager**: several taps, rename and annotate each, compare buses | — | Correlating across cars |

**Priority feature (Linux):** a two-way **SocketCAN bridge** that mirrors the game bus onto `vcan` interfaces and injects frames sent by real tools, so players can use `can-utils`, SavvyCAN or python-can against the game. It also imports and exports `candump -l` logs. See §12.

---

## 4. Curriculum / Mission Progression

The difficulty comes from **encoding complexity**, **bus noise**, **defenses**, and **number of cars**.

### Act 1: "Listen"
1. **First tap**: a parked car with ~8 IDs on the bus. Press the brake (scripted driver). Which ID changed?
2. **Lights on**: find the headlight flag (a single bit).
3. **Speedometer**: the car drives. Find vehicle speed (16-bit big-endian, scale 0.01 km/h).
4. **Revs**: engine RPM (16-bit **little-endian**, scale 0.25). Teaches byte order.
5. **Which way?**: steering angle (**signed** 16-bit, offset). Teaches two's complement.
6. **Gear selector**: an enumerated value in a 3-bit field that isn't byte-aligned.
7. **Odometer**: a slow-changing 24-bit counter in a 1 Hz message. Teaches low-rate signals and patience. Answer: type in the reading.

### Act 2: "Speak"
8. **Blink**: turn on the left turn signal by sending a body-control frame. The blinkers light up in the 3D world.
9. **Honk** (§16): a van's horn is one bit in a message you already know, but nobody tells you which. Press the horn, find the bit, then honk without touching the wheel.
10. **Gauge lies**: make the instrument cluster show the wrong speed. You have to send faster than the real ECU, which teaches message collision and priority.
11. **Counted**: the target message has a 4-bit rolling counter. Frames with stale counters are ignored.
12. **Signed & sealed**: the message has a checksum (XOR, then sum, then a CRC8 variant with an unknown polynomial). Work it out from observed frames.
13. **Hazard lights at speed**: combine everything you've learned.

### Act 3: "Through the Gateway"
14. **Segmented**: your tap is on the infotainment bus, and a gateway forwards only some IDs. Map what gets through.
15. **Diagnostics**: use UDS over ISO-TP (`0x7DF`/`0x7E0`) to read the VIN with ReadDataByIdentifier `0x22`.
16. **Security access**: get a seed, work out a simple seed→key algorithm from captured exchanges, and unlock an extended session.
17. **Quiet please**: an intrusion detection system flags abnormal message rates. Get your result without setting it off.

### Act 4: "The Fleet"
18. **Who's who**: you have taps on 5 cars and can see 20 in the world. Which tap is the blue sedan? (Correlate speed and braking with what you see.)
19. **Odometer hunt**: find the car with more than 150,000 km and report its location.
20. **The getaway**: one specific car (described by behavior, e.g. "the one that just ran the red light on 5th") has to have its hazards turned on before it reaches the expressway.
21. **Mixed fleet**: different makes with different CAN layouts. Your saved signal databases work for one make but not another.

### Sandbox / Replayability
- **Procedural vehicle generation**: every make is generated from a seed with randomized IDs, bit positions, byte order, scale, counters, and checksums. Missions can't be memorized, and there's endless practice material.
- Challenge modes: speedrun decoding, a "no plotter" hard mode, and daily seeds.

---

## 5. Technical Architecture

### 5.1 Cargo workspace

```
hacars/
├── Cargo.toml                 # workspace
├── crates/
│   ├── can_core/              # Pure Rust, no Bevy. Heavily unit-tested.
│   │   ├── frame.rs           # CanFrame { id: Id(Std11|Ext29), kind: Classic|Fd{brs}, len, data: [u8; 64], ts }
│   │   ├── bus.rs             # Bus: arbitration by ID priority, timing, bus load, error counters
│   │   ├── signal.rs          # SignalDef { start_bit, len, endian, signed, scale, offset, … }
│   │   ├── database.rs        # MessageDef/SignalDb; DBC-subset import/export
│   │   ├── integrity.rs       # rolling counters, checksum algorithms (XOR, sum, CRC8 variants)
│   │   ├── isotp.rs           # ISO-TP segmentation/reassembly
│   │   ├── uds.rs             # UDS service subset (0x10, 0x22, 0x27, 0x2E, 0x3E)
│   │   └── log.rs             # candump log format read/write
│   ├── vehicle_sim/           # Pure Rust, no Bevy.
│   │   ├── state.rs           # VehicleState: speed, rpm, gear, steering, pedals, odometer, lights, doors…
│   │   ├── ecu.rs             # Ecu trait: tick(dt, &state) -> frames; on_frame(&frame) -> actuations
│   │   ├── ecus/              # Engine, ABS, BCM (body), Cluster, Gateway, Telematics…
│   │   ├── network.rs         # Multiple buses per car + gateway routing rules
│   │   ├── ids.rs             # Intrusion-detection model (rate/timing anomaly scoring)
│   │   └── procgen.rs         # Seeded generation of "makes": IDs, layouts, algorithms → ground-truth SignalDb
│   ├── hacars/                # The Bevy game (binary)
│   │   ├── world/             # road graph, city/highway generation, traffic lights
│   │   ├── traffic/           # lane-following AI, car spawning, kinematic driving model
│   │   ├── vehicle/           # Bevy components bridging to vehicle_sim; visual lights/blinkers
│   │   ├── hack/              # taps, tool state, transmit queue → vehicle_sim
│   │   ├── ui/                # egui hacker console: sniffer, plotter, signal editor, UDS console
│   │   ├── mission/           # data-driven missions (RON), objectives, hints, validation
│   │   └── camera/            # chase / drone / selection
│   ├── can_bridge/            # SocketCAN bridge (feature `socketcan`, Linux-only); shared by game + CLI
│   └── hacars_cli/            # headless sim → candump output and/or vcan bridge
└── assets/
    ├── models/                # low-poly glTF cars and city pieces
    └── missions/              # *.mission.ron
```

**Main design rule:** `can_core` and `vehicle_sim` have **no dependency on Bevy**. That means:
- All CAN/encoding logic can be tested fast in headless unit tests (encoding is where the subtle bugs will be).
- Bevy's frequent API changes only affect the game crate.
- A headless CLI and a SocketCAN bridge come almost for free.

### 5.2 Simulation & timing
- The driving model runs in Bevy `FixedUpdate` (e.g. 60 Hz) and uses a **kinematic bicycle model**, not full rigid-body physics. That's simpler and deterministic, which is all an AI-driven traffic game needs.
- The CAN sim runs on **its own clock in 1 ms sub-steps** inside each fixed tick. ECUs emit frames when they're due (10/20/50/100/1000 ms periods, with a little jitter for realism). Frames carry simulation timestamps.
- **Bus arbitration**: frames that are due at the same moment get serialized by ID priority at the simulated bitrate (500 kbit/s), so flooding and priority behave like a real bus.
- **CAN level of detail**: only cars with a tap get the full frame-by-frame sim. Other cars just update `VehicleState`, and their frames are generated on demand when the player taps them. With 50+ cars, the sim would otherwise produce more than 250k frames/s.
- **Determinism**: seeded RNG everywhere, so missions can be reproduced and bug reports replayed.

### 5.3 Injection model (what makes "Speak" missions interesting)
- Receiving ECUs act on the *latest valid* frame they see for each ID.
- The real ECU keeps sending its own frames, so a single injected frame only flickers the effect. The player has to send faster or time frames right after the real ones, which is a real-world technique.
- Optional realism switches per make: counter checks, checksum checks, a "plausibility" timeout, and the IDS.
- Visible feedback: blinker meshes and emissive materials, a cluster gauge overlay when you zoom into the car, door animations, and the horn sound (§16).

### 5.4 Rendering & world
- **Art style**: stylized low-poly. Start with CC0 kits (e.g. Kenney's car and city kits in glTF) and swap later if wanted.
- **World generation**: a procedural grid city (blocks, intersections, traffic lights) connected to a highway loop with on/off ramps. Roads are built from a **lane graph** (nodes plus spline edges), and the same graph drives AI pathing.
- **Traffic AI**: lane following, car-following gaps (a simplified IDM model), obeying lights, random routes, and occasional "personality" behaviors such as speeders or red-light runners, which Fleet missions need.
- **Day/night** later on: night makes the headlight and blinker missions look great.

### 5.5 UI
- **bevy_egui** for the hacker console (dockable panels via `egui_dock`, graphs via `egui_plot`). egui suits dense, tool-like UIs and saves a lot of custom UI work.
- Layout: 3D world on the left (~60%), console on the right, a mission panel across the top, and a toggle for a fullscreen console.
- Terminal aesthetic: monospace text, hex values color-coded by how recently they changed.

### 5.6 Data formats
- Missions: **RON** files (Bevy-native) describing the world seed, cars, taps, unlocked tools, objectives, hints, and validation rules.
- Player signal databases: saved per make, exportable as a **DBC subset**, so the knowledge carries over to real tools.
- Save games: RON/serde.

### 5.7 Key crates (check versions at scaffold time)
| Purpose | Crate |
|---|---|
| Engine | `bevy` (pin one version; Bevy has breaking changes every release) |
| Console UI | `bevy_egui`, `egui_plot`, `egui_dock` |
| Serialization | `serde`, `ron` |
| RNG | `rand`, `rand_chacha` (seeded, deterministic) |
| CRC | `crc` (for checksum variants) |
| SocketCAN bridge (optional, Linux) | `socketcan` |
| Testing | `proptest` (round-trip encode/decode properties) |

> ⚠ **Version check**: pick the newest Bevy version that `bevy_egui` already supports, not just the newest Bevy.

---

## 6. Milestones

| # | Milestone | Deliverable | "Done" means |
|---|---|---|---|
| **M0** | Foundations | Workspace; `can_core` (classic + FD frames, signals, encode/decode, counters/checksums, candump log format) + tests; `vehicle_sim` with 3–4 ECUs; `hacars_cli` printing candump-style output | `cargo test` is green; the CLI output looks like a real car log |
| **M0.5** | Bridge | `can_bridge` (both directions, echo suppression); `hacars_cli --vcan vcan0`; `scripts/setup-vcan.sh` | `candump vcan0` shows the simulated car; `cansend` from a terminal changes the sim's state |
| **M1** | First playable | Bevy window, one car driving a looped road, chase cam, raw log + ID view panels fed by the live sim, time controls, bridge running inside the game | You watch speed bytes change in the game **and** in `candump` at the same time |
| **M2** | Listen | Act 0 primer, Codex, hints and debriefs; bit view, plotter, capture/diff, signal editor with validation; mission system; Act 1 missions | A beginner can get from nothing to finishing Act 1 |
| **M3** | Speak | Transmit/replay/frame builder, BCM reacting visually, counters/checksums, Act 2 | Blinkers light up in 3D from an injected frame |
| **M4** | The World | Procedural city + highway, lane graph, traffic AI, traffic lights, multiple cars, selection, tap manager, CAN LOD | 30+ cars drive believably; you can tap and switch between cars |
| **M5** | Fleet & Gateway | Act 3 (gateway, ISO-TP/UDS, security access, IDS) + Act 4 fleet missions; procedural makes; story writing begins | Acts 0–4 playable as training missions |
| **M6** | Modern Architecture | Act 5: CAN FD gameplay, E2E profiles, authenticated messages, deeper UDS; FD over the bridge | The professional-level content is playable |
| **M7** | Story & Polish | Campaign story layered onto missions, audio, day/night, save/load, settings, DBC export | Ready to show other people |
| **M8** | Cross-platform | Windows/macOS builds (no bridge; maybe other adapters later), packaging, with all assets in one pack file (§14). *Linux packages built 2026-12-13, Windows 2026-12-17, macOS 2026-12-18* | Release builds on all three platforms |
| **M9** | Title screen | Title screen, several saves, credits, sandbox (§15.1). *Built 2026-12-12* | Everything in the game can be reached without command-line options or a restart |
| **M10** | Client and server | The simulation runs without the GUI, on the same computer or another (§15.2). *Built; the campaign is still to be played on a Pi* | The campaign can be finished on a laptop with the simulation on a Raspberry Pi |
| **M11** | Capture the flag | Points, several players on one server, a leaderboard (§15.3). *Built 2026-12-15: challenges and points, events on the server, the leaderboard. A trial with people is still to come* | A room of people can compete for an afternoon with nobody looking after the server |
| **M12** | Horn | Every car has a horn, switched by one bit on its bus (§16). *Built 2026-12-13* | A frame sent by the player honks a car, a van plays *La Cucaracha*, and the Act 2 mission *Honk* can be finished |
| **M13** | Player vs player | Two teams steal parked cars from under each other's noses (§15.4). *Heist built 2026-12-20, to be tried by people. It replaced Lockdown (2026-12-18)* | Two teams can play a match to its end |

**M0 → M0.5 → M1 is the critical path**: get real CAN data flowing from a simulated car into both real Linux tools and a Bevy UI early, then build out the tools and missions around it.

---

### Progress log
- **2026-12-09: M0 done.** `can_core` (frames incl. FD, signals, DBC I/O, checksums/counters, bus timing/arbitration, candump formats), `vehicle_sim` (dynamics, ECUs, reference make *Kestrel Motors Sparrow*, injection and receiver checks), and `hacars-cli`. 65 tests, clippy clean. Logs checked with the real `log2asc`.
  - Design choice made during M0: ECUs act on the frames they **receive**, so the instrument cluster integrates the odometer from the speed it's told. Spoofing speed therefore also corrupts the odometer, as on real cars.
  - Next: **M0.5**, the SocketCAN bridge.
- **2026-12-09: M0.5 built.** `can_bridge` crate (non-blocking CAN FD socket, two-layer echo suppression), `hacars-cli --vcan`, `--driver parked`, and the `--events` watcher, which reports lamps, locks, lying-cluster and rejected-frame events on stderr. Also `scripts/setup-vcan.sh` (MTU 72 for CAN FD).
  - Bridge mode runs the sim in 1 ms real-time steps, so frames reach vcan with realistic spacing instead of in 10 ms bursts.
- **2026-12-10: M1 done.** `crates/hacars`: Bevy 0.20.1 + bevy_egui 0.43.1 (the newest pair that works together).
  - The world: a 1.36 km road loop (expressway along a harbour, three city streets, four corners), a traffic light, a procedural low-poly city, and a car whose wheels roll and steer and whose lamps follow the ECUs' outputs.
  - An autopilot drives through ordinary driver inputs: speed planning with braking feedforward, stopping at the light, indicators before corners and lane changes.
  - The simulation runs on its own thread in 1 ms steps, paced to real time and scaled by the time controls. The bridge lives there too, so vcan timing doesn't depend on the frame rate.
  - Tap panel: an ID view with byte-change colouring, and a raw log with freeze and filter that colours frames from real tools and from the in-game tap.
  - Controls: pause, step 10 ms, speeds from 0.1× to 4×, lock to real time, and cameras for chase, orbit and overview (with a map pin).
  - Checked on the target low-end hardware (Ryzen 2400GE, integrated Vega 11): 60 fps. A real `cansend` stalk flood lit the car's indicator in the game, and `candump` saw the game's traffic at the correct rates.
  - Dev tool: `HACARS_SHOTS` takes scripted screenshots for visual checks.
- **2026-12-10: M2 done.** The campaign starts: Act 0 (five primer lessons with interactive widgets) and Act 1 (all seven "Listen" missions).
  - Missions are RON files compiled into the binary (`crates/hacars/missions/`), checked at load for unknown signals and Codex entries.
  - Objectives can be: find an ID; define a signal; read a value; answer a number; flip bits. Each has three hints.
  - The signal grader compares bit positions, byte order, sign, scale and offset. It explains what's wrong without giving the answer ("right bits, wrong order", "your values come out 100× the real ones"). Either of two equivalent answers can be accepted, like the headlight switch or the lamp status.
  - Parked missions put the player in the driver's seat (pedals, steering, gear, lights, indicators), so their own actions are the probe. Driving missions use the autopilot. Starting a mission restarts the car; the SocketCAN bridge stays up.
  - New tools: Diff (capture and compare), Bits, Signals (editor, live decode, the player's own database, DBC export), Plot (against radar speed or the player's controls).
  - The Codex has 17 entries, each unlocked by a mission and with its real-world command.
  - Each mission ends with a debrief that shows the true definition. Progress and signals are saved to `~/.local/share/hacars/progress.ron`.
  - Found while testing: a slow 8-bit counter (6B0 at 2 Hz) leaks into Diff, because its upper bits don't move during a short baseline. Diff now hides bits above an already-toggling bit in the same byte. There's a checkbox to show them, and its tooltip explains why.
  - Headless tests prove the parked missions are solvable as their hints describe. A real `cansend` flood on vcan0 showed up live in the bit view.
  - Not done yet: Codex examples drawn from the player's own captures (planned for M3, next to the frame builder).
- **2026-12-11: M3 done.** "Speak": the player can inject frames and the car reacts visibly.
  - New tools: **Transmit** (send once, send repeating at a chosen period, replay a capture; a frame builder that encodes a saved signal's value into the bits; optional auto rolling-counter and auto-checksum) and **Crack**, a checksum/counter solver.
  - `can_core::solve` recovers a message's rolling counter (step and width) and checksum from a sample of observed frames, trying XOR-8, SUM-8 and a catalogue of non-reflected CRC-8 variants, each with every possible implicit **data ID**. It cracks the reference make's CRC-8/SAE-J1850 + data ID 0xA4 and its XOR-8, pure and unit-tested.
  - The transmitter lives on the sim thread, so periodic sends happen on simulation time with realistic spacing. That is what lets a job out-pace a real ECU (send faster than its period) and keep the effect. Auto-counter can seed from the value last seen on the bus, so the first frame already looks fresh; the receiver's existing counter/checksum checks are unchanged (the make was left as-is, per the design call to teach counter and checksum together).
  - Visible feedback: the body module already drove the 3-D indicator/headlight/brake meshes; M3 adds an **instrument-cluster + door-lock readout** to the HUD, next to the radar gun, so a spoofed speed or rpm reads red ("LIE") against the truth, and the auto-lock shows.
  - **Act 2** (five missions): Blink (out-pace the steering-column module to hold an indicator), All at once (hazards, via the frame builder), Gauge lies (crack 1A4's counter + CRC and pin the speedo while parked), Signed & sealed (0C4's different XOR-8 checksum, faking the tach), and Hazards at speed (two injections at once on a moving car). Six Codex entries added (transmit, injection, replay, frame builder, counters, checksums).
  - Objectives can now be "make the car do X, and hold it": the goal is watched live against the car's outputs, and the hold timer decays rather than resetting, so the player has to *dominate* the bus, not hold a perfect signal.
  - A headless test proves the whole "Gauge lies" loop: capture 1A4, solve its counter and checksum, spoof 80 km/h, and the parked car's cluster reads ≥60 km/h more than 80% of the time while the radar gun stays at 0. 115 tests pass, clippy clean. Checked on the Vega 11 target at ~60 fps; screenshots of the Transmit and Crack tabs and the cluster HUD look right.
- **2026-12-11: M4 done.** "The World": a generated city full of traffic, and taps on any car.
  - **Road network** (`sim/roads.rs`, `sim/geom.rs`): a seeded 6 × 4 grid (block sizes vary, two interior links are dropped for variety), streets one lane each way with parking strips, and the Harbor Expressway along the water, two lanes each way, reached by ramps from the two southern corners. Everything is a lane graph of straights and arcs: street lanes, connector lanes across each junction box (straight, left, right, with turn speeds from their radius), the expressway's right lane splitting off after the on-ramp and merging back (giving way) before the off-ramp. Tests check every lane joins its successors exactly, the graph is strongly connected for 20 seeds, and lights never show two approaches green.
  - **Traffic lights**: fixed-time, one green phase per approach in turn (split phasing: green, 3 s amber, 2 s all-red), offset per junction. The light is a pure function of sim time, so the renderer needs no extra state.
  - **Traffic AI** (`sim/world.rs`): IDM car following along a random route (straight on half the time); stop lines are approached on a comfortable braking profile rather than by IDM (which brakes about three times harder than needed for a fixed point: that cut harsh-braking events by 95%); an amber decision made once (go if it can't stop at ≤ 3.5 m/s²); wait for the box to be clear of crossing traffic and for room on the far side; slot in behind whoever is alongside at a merge. Personalities vary speed, headway and acceleration; one driver in ten runs fresh reds. Kinematic cars re-plan every 10 ms.
  - **CAN level of detail**: untapped cars are a speed and a place on a lane. Tapping one builds a full `Vehicle` on the world's clock (`VehicleConfig::start`) and warm-starts it in gear at its current speed (`Vehicle::warm_start`); an autopilot turns traffic's requested acceleration into pedals, steering from the lane's curvature, and the indicator stalk from the route. Untapping keeps the odometer. Up to six taps.
  - **Missions** now run in the city: the red hatchback is parked at the kerb on Market Ave (traffic drives past) or drives off from 2nd St (Park → Drive, then city traffic and lights). All Act 0–2 tests pass unchanged in substance; the mission's tap is locked, and tapping other cars is for free play until the fleet missions.
  - **Rendering**: the city is merged into one mesh per material (roads, pavements, markings, buildings by colour, trees, poles), about twenty draw calls; only traffic-light lamps and cars are separate entities. Four car bodies (hatchback, sedan, wagon, van) in eleven paints. Cyan pins mark taps, a ring the selected car, beacons both in the overview.
  - **UI**: click a car to select and follow it; its card offers "Tap its bus"; a row of taps above the tools switches the console (each tap keeps its own capture, so switching back loses nothing); a tap manager renames, annotates, follows and removes taps; the overview fits the viewport and pans and zooms. The bridge carries the viewed tap.
  - 61 cars with 6 taps run at ~60 fps in a debug build on the Vega 11 target. A ten-minute traffic run: mean speed 20 km/h, stopped 35% of the time, no collisions (checked pairwise), no law-abiding car enters on red. 128 tests pass across the workspace (50 in the game), clippy clean.
  - Not checked this time: the live vcan0 bridge (the interface wasn't up). Still deferred: Codex examples drawn from the player's own captures.
- **2026-12-11: M5 started: several buses per car, joined by a gateway.**
  - `can_core`: every `BusEvent` carries a `BusId`, like the interface name in a candump log. `vehicle_sim`: a `VehicleLayout` lists its buses (bitrate and the ECUs on each) and one-way gateway routes. ECUs hear only their own bus. The gateway copies routed IDs after 250 µs without checking them, and the copies carry its own origin. The buses run together in slices of that delay, so forwarded frames arbitrate at the right moment.
  - New reference car, the **Kestrel Merlin**: the Sparrow's messages over three buses (Powertrain 500k, Body 125k, Infotainment 250k). The **Sparrow** stays on one bus and its traffic is byte-identical to before, so Acts 0–2 are unchanged. In the city, hatchbacks and wagons are Sparrows; sedans and vans are Merlins.
  - Game: a tap covers all of a car's buses. A "Bus" row under the taps picks the one the tools show; each bus has its own capture and its own transmitter. One Codex entry added ("Buses & gateways").
  - Bridge: `--vcan vcan0` still carries the bus in the console; `--vcan vcan0,vcan1,vcan2` maps one interface to each bus. `hacars-cli --car merlin` does the same.
  - Checked live on vcan: a `cangen` flood of 25F lights the indicator from the Body bus and does nothing from Infotainment. This also covers the vcan0 check skipped in M4.
- **2026-12-11: M5: ISO-TP and UDS.**
  - `can_core::isotp`: one end of an ISO-TP conversation as a state machine with no I/O or clock (segmentation, flow control, block size, minimum gap, timeouts). Classic CAN only; FD waits for M6. `can_core::uds`: service, data and refusal codes, and `describe`, which puts a request or response in words.
  - `vehicle_sim::diag`: the engine, ABS, body and cluster ECUs answer on 7E0–7E3 (responses 7E8–7EB) and on 7DF. Services: 10, 22, 27, 2E, 3E. Reading is open. Writing needs an extended session (5 s timeout) and a seed/key unlock (16-bit, rotate and XOR, different per ECU; three wrong keys mean a 10 s lockout). The one writable value so far is the body module's auto-lock speed (0300), which visibly changes when the doors lock. Every car has its own made-up VIN.
  - ECUs stay silent until asked, so ordinary traffic is still byte-identical.
  - The Merlin's gateway passes diagnostics between all buses, so the engine can be questioned from Infotainment. That is the way in for Act 3.
  - Game: a **UDS** tab (ECU picker, sessions, seed and key, read and write by data ID, raw requests, keep-alive, the conversation explained). It's open in free play; no mission unlocks it yet. Three Codex entries.
  - Checked live: the kernel's own ISO-TP (`isotpsend`/`isotprecv`) reads the VIN from the simulated car.
- **2026-12-11: M5: intrusion detection.**
  - `vehicle_sim::ids`, in the Merlin's gateway (the Sparrow has none). It counts frames per ID and bus over a sliding second and never looks at the contents. Limits: 20 % over the normal rate plus 2 frames/s; just 2/s for a forwarded ID coming from anyone but the gateway, and for all unknown IDs together (so a sweep is caught); 30/s per diagnostic ID. The same trouble is reported again only after 5 s of calm.
  - It only watches. Nothing is blocked; a mission can fail on an alert, or a later make could cut off the offending bus.
  - Quiet ways through, for "Quiet please": a single valid 0C4 saying "Park" unlocks the doors of a car that has stopped (on the move, the next speed message locks them again), and UDS at a normal pace is never flagged.
  - The HUD shows its state, `hacars-cli` reports alerts, and there's a Codex entry.
- **2026-12-11: M5: Act 3, "Through the Gateway".** Four missions in a blue Merlin:
  - *Segmented*: the tap reaches only Infotainment. Which IDs does the gateway let through?
  - *Ask nicely*: find the ECUs, read the VIN and a software version over UDS. Unlocks the UDS tool.
  - *Shared secret*: a workshop unlocks the body module remotely, through the radio. Overhear a seed and key, work out the constant, change the auto-lock speed.
  - *Quiet please*: unlock the doors at a light with a single well-timed frame. One intrusion alert fails the mission.
  - Mission files can now choose the car, limit the tap to one bus (also for real tools on the bridge), connect the workshop, and demand quiet. New checks: a set of IDs, text, the car's VIN. The UDS tab has an XOR calculator.
  - The workshop has to sit on the radio's bus: the gateway passes a request only to the bus of the ECU it's for, so from anywhere else the player would hear seeds but no keys.
  - Headless tests play all four missions the way their hints say, and check that flooding fails the last one.
- **2026-12-11: M5: procedural makes** (`vehicle_sim::procgen`).
  - A make is generated from a seed: IDs, signal positions, byte order, scales, periods, checksums, distractors, gateway routes, bus count, diagnostics and keys. ECUs act on what a signal *means*, so every make drives alike.
  - Each has a small car (one bus) and a large one (two or three buses, some with intrusion detection) that speak the same language.
  - Tests take generated makes for a drive, crack every checksum and counter with the player's own solver, out-pace the stalk, and read the VIN from every bus.
  - In the city, 40 % of the traffic is Kestrel and the rest is split over three generated makes. The seed is chosen once per player and saved. Mission cars are always Kestrels. Saved signals and DBC exports are per make.
  - Fixed in the Crack tab: an XOR checksum fits at every byte, and on a moving car the right one could fall off the end of the list. The usual places (last byte, then first) now come first, with an explanation.
  - Checked live on vcan with `cangen` and the kernel's ISO-TP tools: a generated two-bus car answers with its VIN on both buses and blinks when its stalk message is flooded, and Act 3's one-bus tap holds for real tools too.
  - Not varied yet: 29-bit IDs, CAN FD, signals split over messages, counters that don't step by one.
- **2026-12-11: M5: Act 4, "The Fleet".** Four missions about more than one car:
  - *Who's who*: five taps on five Merlin sedans, and only one is the blue one the camera and radar gun follow. The game hides everything that would tell (pins, names, dashboards), and the player matches speeds.
  - *Odometer hunt*: eight listed Kestrels, six taps, one car over 150,000 km and one just under. The answer is the car itself, selected and tapped, instead of a typed location, which would change while typing.
  - *The getaway*: four black sedans, one of them speeding. It stays on the streets for four minutes and then makes for the expressway; reaching it fails the mission. The hazards only count on the right car.
  - *Mixed fleet*: the player sits in a small car of one of their own generated makes, next to a tapped Kestrel: define its speed signal, then forge it.
  - A mission can name a `fleet` scene, which sets up the traffic and the target car. New checks: report a tap, report a car. Grading follows the target car.
  - The getaway car first drove too much like everyone else. Measured over 40 cities, it now passes 60 km/h in town in all of them and the innocent cars never do.
  - Also changed: flipping the driver's own hazard or indicator switch no longer counts as causing it (that also solved two Act 2 missions), and tap names start from "Tap 1" in every mission.
  - Headless tests cover all four, with several cities, and "Mixed fleet" with 24 makes.
  - Next: story writing, which finishes M5.
- **2026-12-12: M5: the story bible.** `docs/STORY.md` sets out the campaign. The antagonist is the player's predecessor at the lab, whose report of the remote-service flaw was closed without a fix.
  - Existing objectives, hints and answers stay as they are.
  - Missions can have story lines: an `intro` above the briefing and an `outro` below the debrief, both optional. Tests hold them to the bible's length limits.
  - Acts 0 to 4 have their story text, and a few briefings were reworded to fit. Nothing needed to solve a mission is in the story lines.
  - In "Shared secret", some of the workshop's visits are now somebody else's. Only the filler bytes of the frames differ (`5A` instead of `00`).
  - A Codex entry on responsible disclosure unlocks when Act 4 is done (`codex_after`), and the debrief links to it.
  - That finishes M5. Next: M6, Act 5.
- **2026-12-12: M6 started: a CAN FD car with end-to-end protection.** Planned steps: this car; authenticated messages; deeper diagnostics (and ISO-TP over FD); the Act 5 missions and their story.
  - New reference car, the **Kestrel Lanner** (`vehicle_sim::lanner`): two CAN FD buses (500k, data at 2M) and a classic one for the radio. The engine's message is 64 bytes, and the ABS module sends four wheel speeds next to the vehicle speed. The stalk is protected now too.
  - It counts as its own make, "Kestrel Next": none of its IDs mean what they do on the older cars, and saved signals are kept per make.
  - End-to-end protection, after the idea of AUTOSAR E2E: CRC-16, an 8-bit counter, and a 16-bit data ID per message that is never sent. It stops accidents, not forgers: a flood with the right CRC still fools the cluster. That is the lead-in to authenticated messages.
  - Crack finds it. A CRC can be run backwards, so one frame gives the only data ID that could fit and the other frames confirm it. CRC-8 uses the same method now instead of trying all 256.
  - CAN FD frames sent on a classic bus are lost, and Transmit says so. On a real bus the classic controllers destroy them. A layout that routes an FD message to a classic bus is refused.
  - Tools: long frames wrap in the ID view and scroll sideways in the raw log, Transmit can copy the latest frame of the selected ID, and the DBC export gives long messages a CAN FD length.
  - `--car lanner` in the game (free play) and in `hacars-cli`. None are in the city's traffic, so existing cities don't change.
  - Not checked: FD over a live vcan (the interface wasn't up), and the exported DBC in cantools.
- **2026-12-12: M6: authenticated messages.** After the idea of AUTOSAR SecOC. Next: deeper diagnostics.
  - `can_core::auth`: AES-128-CMAC, written here because `can_core` has no dependencies, and checked against the FIPS 197 and RFC 4493 vectors. The MAC covers the CAN ID, the data after the CRC, and a 32-bit freshness value. Four bytes of it are sent at the end of the frame.
  - The freshness value's lowest 8 bits are the existing counter. Both sides keep track of the rest, so a replay fails even when its counter comes round again (that still works against the CRC-only messages).
  - On the Lanner, `ABS_Motion` and `SCM_Switches` are authenticated. `PCM_State` isn't, so the rev counter can still be forged with the CRC alone, and the two kinds of protection can be compared in one car.
  - The key is per car (from its seed) and shared by all its ECUs. **The weakness:** the cluster's diagnostics give it out on data ID 0410, with no session or unlocking. An ECU that only displays things can hold the secret that protects the brakes.
  - After a forger with the key stops, the receivers are ahead of the real sender and refuse it until it catches up. Transmit remembers how far it got, so a second attempt continues from there.
  - Tools: Crack points out a tail that looks like a MAC and checks a key against the capture, which also finds the freshness value. Transmit has Auto MAC. UDS can scan 256 data IDs, which the car's intrusion detection notices.
  - Left for the missions: hints towards the cluster, a Codex entry, and what the player can do about the leak (the fix belongs to the last missions).
- **2026-12-12: M6: deeper diagnostics over CAN FD.** ISO-TP now runs over CAN FD, and the gateway bridges diagnostics between FD and classic buses. Next: the Act 5 missions and their story.
  - `can_core::isotp`: a link can be set to CAN FD (`IsoTpConfig::fd`). A single frame then carries up to 62 bytes with an escape length byte, and first and consecutive frames fill a 64-byte frame, so the Lanner's 16-byte network key comes back in one frame instead of three. Receiving is framing-agnostic: a link reassembles whatever the other end sends, classic or FD. Round-trip tests cover every length and both framings.
  - `vehicle_sim::diag_router`: the gateway's diagnostic relay. The Lanner's diagnostic ECUs sit on CAN FD buses, but the player can tap the classic radio bus, and an FD frame is illegal on a classic bus. For each such crossing the gateway keeps a pair of ISO-TP links — one speaking to the tester in its framing, one to the ECU in the other's — and relays the reassembled UDS messages between them. Flow control stays on the bus it belongs to, so neither side's acknowledgements cross. The key and VIN are still reachable from any bus, re-segmented on the way.
  - The diagnostic ECUs answer in their bus's framing (FD on the Lanner's Drive and Body buses), and the player's per-bus tester sends CAN FD when its bus is one. Older cars are unchanged: their traffic is still byte-identical.
  - New UDS service: **ReadMemoryByAddress** (`0x23`). Reading memory is as open as reading a data identifier, which is how a secret in memory leaks: the Lanner's cluster holds the network key in plain memory (`0x20000410`) as well as behind its data ID, so `23` reaches it too. `can_core::uds` describes the service and builds the request; the UDS tab has a "Read memory" control (address and length).
  - Checked: the key read from the classic radio bus arrives as classic frames while the cluster answered in FD on its own bus; the whole "scan the cluster, read the key, forge the speed" loop still works with the FD tester. Not checked: FD diagnostics over a live vcan (the interface wasn't up).
  - Still for the Act 5 missions: RoutineControl and flashing (the fix for the key leak), hints toward the cluster, and the Codex entries.
- **2026-12-12: Steady brake lights.** The AI driver of a tapped car pressed and released the brake up to 100 times a second, because it aimed for an exact deceleration and one cut-off decided between braking and coasting. Its brake signal on the bus did the same. Drivers now have a `Foot` (`sim/autopilot.rs`) that stays on the brake, or off it, for at least half a second except in an emergency. Untapped cars use it for their lights. A test watches 40 cars for flicker. Six tapped cars over ten minutes kept the same mean speed, smallest gap and number of red lights run as before, with 0.4 s of harsh braking in all (there was none).
- **2026-12-12: M6: Act 5 attack missions.** The CAN FD Lanner finally has a campaign. Four parked missions in `act5.ron`: read the engine speed out of a 64-byte FD frame (a new make, "Kestrel Next", so nothing saved carries over); forge the revs on the CRC-only engine message; spot the four-byte MAC on the speed frame and read the key the cluster gives away; then forge the authenticated speed with that key. The arc teaches that the weakness is never the maths, only where the key is kept.
  - New mission mechanic: `Check::ReadKey` grades the car's 16-byte network key, typed as hex, against the per-seed secret (like `Vin`); `grade::grade_key` tolerates spaces, colons and a leading `0x`. `Game` now carries the mission car's `network_key`. New `Speaker::Hilda`, who makes contact in Act 5 as the story planned.
  - Codex gained `can-fd`, `e2e` (CRC + counter + data ID), `secoc` (MAC + freshness) and `memory-read` (UDS 0x23).
  - `act5_tests.rs` plays all four headlessly over several seeds, the way the hints say: it defines the rpm signal, cracks and floods the CRC-only engine frame, reads the key off data ID 0410 through the in-game UDS tester, and forges the signed speed frame with the key and the recovered freshness. The sim mechanics underneath were already proven in `vehicle_sim/tests/lanner.rs`.
  - Still for M6: the defence/fix finale (RoutineControl, flashing, and a way for the player to harden the car), which the story's "switch of sides" needs. Not built yet.
- **2026-12-12: Builds on macOS (Apple Silicon).** The whole workspace compiles and the game runs on an M1 Mac. `can_bridge` already gates SocketCAN behind `cfg(target_os = "linux")` and stubs the rest (`BridgeError::Unsupported`), so the only Linux-only part is the real-tool vcan bridge; the game and `hacars-cli` work everywhere. README now states the supported platforms.
- **2026-12-12: M6: the defender finale, first slice.** The player changes sides: the new mission "New locks" has them forge the Lanner's speed, give the car a new key, and watch the same forgery fail. Next: closing the key leak and flashing.
  - New UDS service **RoutineControl** (`0x31`), start only, in an extended session on an unlocked ECU. ECUs without routines (`DiagSpec::routines`) still answer "service not supported". The Lanner's cluster has one, `0411`, which draws a new network key. New keys have dice of their own, so nothing else changes. The UDS tab has a "Routine" control.
  - After a re-key the receivers start from where the real senders are. Otherwise a forger who had run ahead would leave the car refusing its own ABS, with the forged speed stuck on the cluster.
  - `Check::Resist` needs evidence, or junk frames would pass it. The car remembers its retired keys and where its receivers stood, and `VehicleStats::last_outdated` says when it last refused a frame that a retired key would have got through. If the car believes a forgery even once, the timer starts over; the mission doesn't fail, because forging first and re-keying underneath is the best way to play it.
  - Transmit used to refuse any key that didn't fit the latest frames. It now also looks for older frames the key fits, so a retired key is refused by the car rather than by the tool.
  - The cluster's seed rule (rotate by 12, XOR `1414`) can be done by hand: move the last hex digit to the front. The briefing gives it, because the player is there with permission.
  - Codex: `routine-control`, `re-keying`.
- **2026-12-12: M6: closing the key leak.** New mission "Shut the hatch", before "New locks": read the key, close the leak, and be refused. Next: flashing.
  - `Setting::KeyReadout`, data ID `0412` on the Lanner's cluster. `01`, the factory setting, is as before. With `00` the network key needs an unlocked ECU, by data ID and by address alike. The older cars don't have it. A scan of `04xx` finds one more data ID than it did.
  - `Check::KeyReadRefused` looks at `VehicleStats::key_refusals`: for each way to the key, whether the last attempt was refused. The car keeps that, not the UDS tab, so clearing the conversation doesn't matter and real tools count. The player has to leave the unlocked session first, because an unlocked tester may still read the key.
  - The switch of sides and Kestrel's workshop notes moved to this mission. "New locks" now happens on a car whose hatch is still open, since its player has to read the key first.
- **2026-12-12: M6: flashing, and the end of Act 5.** New mission "Signed off" closes the campaign: take the key, install Kestrel's update, find the key gone, re-key, and fail to forge with the old one.
  - UDS RequestDownload, TransferData and TransferExit (`34`, `36`, `37`), in an extended session on an unlocked ECU that has a `DiagSpec::firmware` region. Only the Lanner's cluster does. The old software runs until the new image is complete and its signature checks out, so a broken or tampered one changes nothing. Afterwards the ECU is back in its default session.
  - `vehicle_sim::firmware` makes and checks images. A real ECU checks a public-key signature; here a MAC with a key the ECUs never reveal stands in for it.
  - The update takes the key out of the cluster's data IDs and memory, for unlocked testers too ("request out of range"), and removes the `0412` setting, so it can't be set back. It doesn't change the key: that's still routine `0411`.
  - The UDS tab has an Update row with a Flash button, in this mission and in free play with the Lanner. The tester sends the blocks by itself and logs a summary.
  - `Check::InstallUpdate`. In a mission that has it, `KeyReadRefused` counts only after the update.
  - The plan wanted every attack of Acts 2 to 5 refused. The engine's message has no MAC, so its revs can still be forged, and an update to the cluster can't change that. The debrief says so, and that the report does too.
  - The story ends as `STORY.md` planned. Whether John keeps his job is still open.
  - Not checked: CAN FD over a live vcan (needs Linux).
- **2026-12-12: M7: safe saves and settings** (step 2 of §14).
  - `store.rs` reads and writes the player's files. A save goes to a temporary file that then takes the old one's place. A file that can't be parsed is renamed (`progress-unreadable-1.ron`) and the player is told; one that can't even be opened is never replaced.
  - Settings window and `settings.ron`: text size (egui's zoom; the 3-D viewport follows it), graphics (shadows and MSAA), a second set of status colours chosen by simulating colour blindness, the free-play car and the city. `--car` and `--city` override them for one session.
  - A new free-play car counts from the next free play, because `Game::car` is the one being driven and decides whether the UDS tab offers the cluster's update. A new city needs a restart, because the scenery is built once.
  - Progress reset: backs up the save first, keeps `makes_seed`, and keeps the signals unless asked otherwise.
  - Volume waits for the sound step: there's nothing to turn down yet.
- **2026-12-12: M7: the end of the story** (step 3 of §14).
  - A mission can have a `choice` after its outro, and any story line a `when`: `Chose(option)` or `Undecided(choice)`. The answer is in `Progress::choices`. It changes story lines only. It can be left open, also by older saves, and answered later in the Story window. Finishing the mission again asks again.
  - The choice: after *Proof of sender*, tell Brandt that Hilda has written, or give Hilda time to do it. Heard in the outros of *Signed, sealed* and *Signed off* and in the ending. Tests count the words of every version, and check that no version is missing a line.
  - John resigns in the outro of *Signed off*. Hilda's "four years ago" in *Proof of sender* is now "twenty months ago".
  - **Story** window: everything people have said, by act, for finished missions and the current one.
  - **Ending** screen after the last mission (`Act::ending` in the act's file), with the player's totals.
- **2026-12-12: M7: night** (step 4 of §14).
  - Every mission has a `time` (day, evening or night; day if it isn't given), and free play has one in the settings. Ten missions happen after dark. *The getaway* is in the evening, because the next message comes "that night". *Who's who*, where the player looks for a blue car, stays in daylight.
  - `daylight.rs` sets the sky, the sun or moon, the ambient light and the fog. Lit windows, lamps and the pools of light under them are four more meshes, shown after dark. The windows have dice of their own, so the city stays as it was.
  - Headlights draw a beam on the road. Only the cars nearest the camera get a real light as well: 2, 6 or 12 of them, depending on the graphics setting.
  - The simulation doesn't know the time, so no bus data changes. After dark, simple cars are drawn with their headlights on, whatever their driver's habit. A fully simulated car shows what its body module does, so the switch and forged frames still work. A test checks that no such car drives unlit in a dark mission, where it would stand out.
  - The frame rate on integrated graphics isn't measured yet. That's step 6.
- **2026-12-12: M7: sound** (step 5 of §14).
  - `audio.rs` plays the car **on camera**: two engine loops that crossfade and follow the revs, tyre noise that follows the speed, and the indicator relay. It fades with the camera's distance and stops while paused. The console clicks, and has sounds for a right answer, a wrong one, a finished mission and a failed one (`Game::cues`).
  - A tapped car's engine note comes from its real revs. An untapped car has none, so its note comes from driving the same gearbox at its speed. A test keeps the two close, so a tap can't be heard.
  - The first asset files: `crates/hacars/assets/sounds/`. All are synthesised by `scripts/make-sounds.py`, which needs only Python and always makes the same files, so there's nothing to license. They're WAV, about 0.5 MB in all.
  - `audio::assets_dir` looks next to the program first, then in the source tree. Missing files or no sound device only mean silence.
  - A volume setting. Scripted screenshots are silent unless `HACARS_SOUND` is set.
  - On Linux, building now needs the ALSA headers.
- **2026-12-12: M7: show-ready check, the part a machine can do** (step 6 of §14).
  - `HACARS_FPS` measures the frame rate without waiting for the screen. On an M1 MacBook Air (integrated graphics), release build, 1920x1080, 41 cars, chase camera: about 180 fps by day and 123 to 140 at night on Normal, 176 to 208 at night on Low, 110 at night on High. The night overview ran at 128.
  - At night the picture itself takes 3 to 4 ms of a frame on Normal and about 1 ms on Low. The rest, 4 to 5 ms, doesn't depend on the size. So Low should help a much weaker chip.
  - **On an older integrated chip** (2026-12-15): a ThinkCentre M715q with a Ryzen 5 PRO 2400GE and its Radeon Vega 11, on Linux (Mesa 26.3, Hyprland). Release build, 1920x1080 full screen, sandbox with the default traffic, 20 seconds a run. Frames per second on average, from two or three runs of the chase camera and one of the overview:

    | Graphics | Day, chase | Night, chase | Night, overview |
    |---|---|---|---|
    | Low | 143 to 145 | 134 to 136 | |
    | Normal | 73 to 89 | 72 to 76 | 95 |
    | High | 51 to 54 | 44 to 49 | 60 |

    So Normal averages over 60 here, and High doesn't. Not every frame on Normal makes it: the slowest 1% took over 19 to 23 ms by day and 36 to 37 ms at night, where 60 fps allows 16.7. On Low it was under 15 ms. A tiling window manager changes the window's size, so look at the size that `HACARS_FPS` prints; here the window was made full screen.
  - All 32 missions were opened on a fresh save. In about half of them the task was below the fold, with nothing to show it. The card now has half the panel (it had 42%) and a visible scroll bar, and "Your task: …" stays at its foot while the task is out of sight. A click scrolls to it.
  - Screenshots in the README (`docs/images/`).
  - **Open:** one run in 95 didn't exit after its window had closed, and was stopped after 30 seconds. It was while a release build was filling the memory. It never happened again, not in 45 runs with every core busy, so the cause is unknown. If it returns, take a stack sample (`sample <pid>` on macOS) before killing it.
  - **Still to do by a person:** one full run on a fresh save (with step 1), and a frame rate from an older laptop.
- **2026-12-12: M7: a live engine sound**, instead of the two loops.
  - Stretching a loop to follow the revs also moved the resonances of the exhaust, and the two loops sounded like two engines. `engine_sound.rs` now makes every sample from the revs and the throttle: pulses, one a firing, through resonances that stay where they are. No two cylinders are quite alike, idling is uneven, and load makes the sound sharper as well as louder.
  - It's a custom Bevy audio source that never ends, so it's played `ONCE`. `LOOP` would try to record it to the end first.
  - The ignored test `engine_wav` writes a pull to the redline and back to a file, for tuning it by ear.
- **2026-12-12: M9: title screen** (§15.1), before M8.
  - `ui/title.rs`: Continue, New game, Load game, Sandbox, Settings, Credits and Quit, over the city with its traffic and a slow camera. Esc opens a pause menu, once no car is selected.
  - `saves.rs`: each save is a file in `saves/`. It keeps its name, its makes, its city and the mission started last, which Continue goes back to. The old `progress.ron` is copied into the first save and left alone.
  - Moving to another city needs no restart: the four systems in `scene.rs` that build it run again when the road network changes, after clearing the old one. A test moves back and forth and counts what's there.
  - The title screen isn't a Bevy `States`, as planned, but one more thing to start (`Start::Title`). Loading a mission already had to reset everything that leaving one does.
  - The sandbox has its own hidden save, unless one of the player's is chosen (open decision 1 of §15.5, as proposed).
  - A song plays there and fades out when a game starts. It has a volume of its own in the settings. A badge fills the space beside the menu, cut out of its square picture when drawn. These are the first asset files that no script of ours made: both were generated with Google Gemini, which `assets/CREDITS.md` and the credits page say.
  - Free play is no longer where a game starts, nor part of a campaign. A new game opens a page with its missions, and Continue goes to the next one. Free play is now only the **sandbox**, from the title screen.
  - Clicked through by a person (2026-12-13), and fine.

## 7. Risks & Mitigations

| Risk | Mitigation |
|---|---|
| Bridge and time controls conflict (paused or slowed sim vs real tools) | The bridge works on sim time and the game says so; a real-time lock option for timing-sensitive missions |
| Beginners bounce off hex and bits | Act 0 primer, Codex, three hint levels, debriefs that show the answer |
| Bevy API churn | Pin the version; keep the sim in non-Bevy crates; upgrade on purpose, between milestones |
| 3D scope creep (art, physics, AI) | Kinematic driving, CC0 low-poly assets, procedural grid city. Gameplay lives in the console, and the world exists to give context |
| Too hard / too dry for beginners | Short missions, time controls, layered hints, instant visual feedback, a ground-truth "reveal" after each mission |
| Too easy for experts | Procedural makes, hard modes, IDS, checksum RE, gateway and UDS acts |
| Low-end hardware | Target integrated GPUs at 1080p/60 fps; simple materials, instanced cars, few dynamic lights |
| Performance with many cars | CAN LOD (full sim only on tapped cars), ring-buffered logs, UI shows aggregates rather than every frame |
| Encoding bugs breaking validation | Property tests: `decode(encode(v)) ≈ v` for every combination of endianness, signedness, and length |
- **2026-12-12: M10, steps 1 to 3** (§15.2): the world is apart from its graphics, and the player's side no longer knows the answers. Nothing about playing has changed.
  - **`crates/hacars_world`** has `sim/`, `mission/` and the mission files, and builds without Bevy.
  - **Messages instead of locks.** `link.rs` has the `Command`s, the `Update` and the `Link` trait between them. The thread in the same process is its only implementation so far. Commands for a transmitter already name their car and bus, as step 4 needs. The messages can't be written to a network yet: that's for step 5.
  - **`Session`** has the world, the clock and the mission, and grades. The car's layout, VIN and network key stay in it. The real definitions of the signals come with the debrief, and not before.
  - Live objectives are now timed by the session's thread, 100 times a second, instead of once per drawn frame.
  - Readings are graded by the last frame the session put on the viewed bus, not by what the player's tools have captured.
  - **Step 4: several clients in one session**, so far only in one process. The session keeps the taps, the mission, the save, the tap notes and the driver's seat. Each client has its own view, its own place in the traffic and its own news.
    - The save (`Progress`) lives in the session while it's played. Clients send what they want written, and get the whole notebook back when it has changed. Only a client with a save slot writes it to disk.
    - Live goals look at the mission's car, no matter who is looking at what. They used to look at the viewed one.
    - The first to touch the controls gets the driver's seat. It's freed when they leave it or disconnect, and then nobody's foot is on a pedal.
    - Removing a tap that a teammate is viewing asks again first. Periodic transmit jobs have numbers, so that two people can't stop each other's by accident.
    - What teammates do to the clock, the seat and the mission shows in the status bar. `HACARS_TEAMMATE=1` connects a scripted one, to see all this.
  - **Step 5: the network.** `hacars_server` keeps one session for each team, and `hacars --connect` or "Join a server" on the title screen joins one. All of it is in `hacars_world::net`, and the game sees only another `Link`.
    - Messages are serde types in postcard's format, over TCP, with plain threads. Both sides first say their protocol version (`net::VERSION`, to be raised by hand with every change to a message) and then compare a fingerprint of the mission files.
    - A client gets 30 updates a second, with every frame on the tapped buses. That's 150 to 190 kB/s. It moves the cars smoothly between them.
    - The client says how many frames have arrived, and the server keeps the rest. After a broken connection it goes on from there, so captures have no gaps. News on its way at that moment, such as "solved", can be lost; the state it's about can't. A client's place is kept for two minutes and a team's game for four hours. A world that nobody is in stands still.
    - What a client asks while there's no connection is dropped rather than done later.
    - **The game follows the session.** It asks for a start, and changes over when an update says that something else is being played. One's own start, a teammate's and joining late are all the same. Leaving the team starts a session in the process again.
    - The save is written by whoever opened it, as long as the session plays with it, whoever in the team started the mission. Others can keep a copy from the menu. After leaving a team and coming back one is a guest, because the team's copy may be the older one.
    - The SocketCAN bridge is the client's. It spreads the frames out again: 10 ms apart on the bus is 8.5 to 11.4 ms apart on vcan0. The server has no bridge yet.
    - `net/check.rs` corrects or refuses what no window of the game would send. A test feeds a session thousands of nonsensical commands, some with a flipped byte.
    - Now limited in the local game as well: a bus queues at most 2000 frames, and 100 periodic jobs can run on it.
  - **Step 6: the Pi** (2026-12-13), as far as it goes without one.
    - The server builds for `aarch64-unknown-linux-musl` with Rust's own linker (`.cargo/config.toml`): one static file of 2.4 MB, for any 64-bit ARM Linux. `scripts/install-server.sh` installs it over ssh as a sandboxed systemd service.
    - `hacars_server --measure` (`net/load.rs`) serves 1, 2, 4... up to 64 teams with clients of its own over real connections, until the worlds or the updates fall behind. Once with a usual load, and once with the heaviest a team can be: 6 taps at 4x.
    - On four threads of a laptop (i7-13700HX) it kept up with 64 teams of either kind. 64 usual teams took 0.9 cores and 21 MB/s, 64 of the heaviest 2.3 cores and 93 MB/s. The worlds take about six times as much as the network.
    - Processor time is read from `schedstat`. `stat` counts in 10 ms, and hundreds of threads that do little each came out as nothing.
    - **On a Raspberry Pi 4** the usual load (2 players, 3 taps, 1x) took, with the test's clients on the same four cores:

      | Teams | Worlds (cores) | Network (cores) | Speed | Updates/s | Longest wait |
      |---|---|---|---|---|---|
      | 8 | 0.51 | 0.17 | 100% | 30.2 | 35 ms |
      | 16 | 1.26 | 0.35 | 100% | 30.2 | 36 ms |
      | 32 | 1.86 | 1.02 | 100% | 28.4 | 63 ms |
      | 64 | clients couldn't get in | | | | |

      And the heaviest load (4 players, 6 taps, 4x):

      | Teams | Worlds (cores) | Network (cores) | Speed | Updates/s | Longest wait |
      |---|---|---|---|---|---|
      | 4 | 0.61 | 0.22 | 100% | 30.2 | 34 ms |
      | 8 | 1.69 | 0.69 | 100% | 30.0 | 50 ms |
      | 16 | 1.24 | 0.76 | 55% | 9.7 | 693 ms |

      So 16 usual teams are comfortable and 32 about the most. Of the heaviest, it's 8 teams with 32 players: exactly the server's default limits, so whatever players do, a Pi 4 keeps up with those. They stay. 8 such teams get 12 MB/s, which is too much for a 100 Mbit/s network or a weak Wi-Fi.
    - **On a small desktop computer** (2026-12-15): a ThinkCentre M715q with a Ryzen 5 PRO 2400GE, 4 cores with 8 threads. Release build, with the test's clients on the same computer. "Cores" are hardware threads here. The usual load:

      | Teams | Worlds (cores) | Network (cores) | Speed | Updates/s | Longest wait | MB/s |
      |---|---|---|---|---|---|---|
      | 8 | 0.23 | 0.04 | 100% | 30.2 | 33 ms | 3.11 |
      | 16 | 0.50 | 0.08 | 100% | 30.2 | 33 ms | 6.19 |
      | 32 | 1.16 | 0.15 | 100% | 30.3 | 33 ms | 12.45 |
      | 64 | 3.06 | 0.32 | 100% | 30.3 | 33 ms | 24.93 |

      And the heaviest:

      | Teams | Worlds (cores) | Network (cores) | Speed | Updates/s | Longest wait | MB/s |
      |---|---|---|---|---|---|---|
      | 8 | 0.90 | 0.12 | 100% | 30.2 | 33 ms | 12.56 |
      | 16 | 1.85 | 0.22 | 100% | 30.2 | 33 ms | 24.87 |
      | 32 | 4.78 | 0.51 | 100% | 30.2 | 43 ms | 50.08 |
      | 64 | 5.56 | 0.96 | 87% | 21.6 | 360 ms | 88.96 |

      So it keeps up with 64 usual teams, the most that's tested, and with 32 of the heaviest. A team costs more the busier the computer is, probably because two threads share a core. 32 of the heaviest teams need about 400 Mbit/s, so a slower network is full before the processor is.
    - With far too much to do, a world holds its session's lock for long stretches while it catches up, and joining takes longer than the 5 s a client waits. That ended the first report before the heavy load. Now it counts as too much, and the report goes on.
    - **Still to do by a person:** install the service on the Pi, and play the campaign against it.
  - Still given away, for M11 to deal with: the true state of the tapped car (the radar, plots and sounds use it), and `real_lamps` and `engine`, which tell a tapped car from the others. The mission files with their fixed answers are in the game as well.
- **2026-12-13: M12, the horn** (§16). Every car has one, on one bit of the switches' message.
  - The generated makes are as they were apart from the new bit: compared for 900 makes, and a test keeps watch with a hash of 200.
  - `BodyControlModule` holds the horn for `BLINK_CANCEL_DELAY`, like the indicators. `CarView::horn` has "sounding" and a count of honks, so the shortest one isn't missed. `net::VERSION` is 2.
  - In the game: hold B or the button. `audio.rs` plays a loop for the ordinary horns and the tune for vans. Leaving the seat, losing the connection or the window's focus lets go of the horn.
  - The mission *Honk* (`a2-horn`) has a car of its own, `MissionCar::SparrowVan`: a van with the Sparrow's one bus. `act2_tests.rs` plays it the way its hints say.
  - **Saves from before it:** a mission that's done now stays open, whatever comes into the game before it. Continue goes to *Honk* for whoever is past it but not done with Act 2, and doesn't send anybody back from a later act.
  - **Still to do by a person:** hear the four horns, and hold the button.
- **2026-12-13: taking the wheel in the sandbox.** A button drives the car in the console in place of the autopilot, with the controls as the autopilot had them, and "Leave it" hands it back. Also when the driver's connection is lost, so that no car stands in the road.
  - The car keeps to its lane and its route, as in the parked missions. Others follow and brake for it; nothing stops the player from driving through them or a red light.
  - `Seat` says which car it's in, and `net::VERSION` is 3.
  - **Fixed after the first try by a person ("usually the controls do nothing").** The on-screen pedals and the horn let go after 0.8 s or a small move of the mouse, in the missions too: a button that only senses clicks isn't held any longer than a click. Tab left the keyboard with the Menu button. Taking over in the first seconds left the car in Park. And the camera could be on another car than the one taken.
  - `HACARS_INPUT` (`devtools.rs`) plays key presses and clicks, which is how these were found.
- **2026-12-13: one car at a time.** "Take the wheel" took the car in the console, which could be another than the selected one, out of sight. The selected car, the console's tap and the button now agree:
  - Selecting a tapped car (a click, Tab, the tap manager) shows its bus in the console, and picking a tap in the switcher or the manager selects its car. Only when the selection changes (`Focus::newly_selected`), so that either can still be changed afterwards. Anonymous taps are left alone, or selecting would say which car they're on.
  - "Take the wheel" drives the car on camera. On a car that isn't tapped it's disabled and says to tap it first. The card of an untapped car says which tap the console shows.
  - The tap manager's "Follow" is gone: "View" now does both.
  - Clicked through by a person, and fine.
- **2026-12-13: faces.** Story lines have a small round picture of who says them, everywhere the story is shown (`ui/faces.rs`). The unsigned messages have a hooded figure; the narrator sits at a microphone, and Kestrel's statements have its emblem. `scripts/make-faces.sh` makes the 256-pixel pictures from the large ones, which the game doesn't load. Sergeant Brandt's first name is now Jennifer (only `STORY.md` has it).
- **2026-12-13: music during the game.** Four tracks in random order, quietly, in missions and the sandbox (`play_music` in `audio.rs`). Each is played once before any comes again, and never twice in a row. They're brought to the same loudness, about 10 dB below the title screen's song with the default settings. Settings has "Game music" next to "Title music". The tracks are from Pixabay (`CREDITS.md`). A person has listened to the balance with the engine, and it's fine.
- **2026-12-13: "Start bits", a mission before *Speedometer*.** Players found *Speedometer* too big a step: it was the first signal longer than a bit, and which end of it is the start bit was only explained in its debrief.
  - `a1-start-bits` explains the numbering of bits and the start bit of both byte orders, with a widget to try them (`Lesson::SignalLayout`). Then the player defines two of the Sparrow's constants, one in each order. They're told the bytes and the value, so only the placement is asked for. *Speedometer* keeps finding the bytes, the plot and the scale.
  - `Check::PlaceSignal` asks for a signal by its name in the layout, because constants have no `Semantic`.
  - Grading tells the two usual mistakes apart: the wrong end of the right byte, and the right start bit with the other byte order. This helps in every mission that asks for a signal.
  - Signals are marked in the Bits tab by dragging from the start bit to the other end, and the widget works the same way. The tab has the byte order and shows the raw value. Switching the order keeps the same bits and moves the start bit, so trying both is one click.
  - `HACARS_INPUT` can `drag`.
  - Dragging has been tried with a real mouse, and is fine.
  - Players who haven't finished Act 1 find its later missions locked until they've done this one, as with *Honk*. Finished missions stay open.
- **2026-12-13: types of city.** The one layout was plain, so there are three more: *Suburbs*, *Country* and *Expressway crossing*. The old one is now *Harbor city*, and every number of it is the same city as before (compared lane by lane for 30 of them).
  - `sim/cities.rs` holds a street plan for each type. Roads can bend, junctions can be off the grid, and an expressway can be a row or a column of it, with only its ends at street level.
  - The crossing expressways are on viaducts. The traffic still knows no heights: a `Deck` gives the height for a place on the road, and `CarView` carries it to the graphics.
  - Junctions can have stop signs. Cars stop, and then go one at a time, with the turn going round.
  - The type is chosen with the city's number, for a game and for the sandbox, and `--city-type` does it on the command line. Saves without one are harbor cities. The protocol is now version 4.
  - Act 4's getaway and *Who's who* are tested in every type. Two texts no longer name the harbor or a red light.
  - Two cars sometimes brushed past each other at the expressways' merges. That was older than this, and is mended below.
  - `HACARS_FOLLOW=Midtown` selects a car on that road.
- **2026-12-13: an interchange** where the two expressways cross: a cloverleaf with four ramps to the right and four loops to the left, so every way leads to every other but back.
  - The measures are in `cities::clover`. The right lane is cut into five pieces where ramps leave and join. A `Rise` takes a ramp from one deck's height to the other's.
  - Lanes know which others begin or end where they do (`same_start`, `same_end`). Drivers use that to mind cars that are still, or already, half in their lane. Cars from a ramp wait clear of the lane, and have their place once they move over. So nobody brushes past anybody there, also with 110 cars.
  - That only applies at interchanges. Harbor traffic drives exactly as before.
  - The crossing cities got wider blocks, so their numbers give other cities than in the commit before.
- **2026-12-13: cars no longer brush past each other on the expressways.** The interchange's rules now hold wherever an expressway's two lanes part and join. Measured over 24 cities of each type for five minutes: with 45 cars there were 46 contacts on expressways, with 110 cars 426, and now none. Mean speeds are the same.
  - The Intelligent Driver Model now minds whichever car ahead holds the driver back most. It was the nearest one, so a moving car in the next lane could hide a standing queue.
  - Drivers get ready to wait for a gap in time for their speed, not only in the last 30 m. No two cars start side by side where lanes are still one.
  - Cities are the same, but the traffic in them drives differently than before.
  - At lights, now and then two cars still touched. That's mended below.
- **2026-12-13: cars are solid.** They used to drive through each other. Now they push, by mass and speed (`sim/bump.rs`).
  - Cars still follow their lanes as if on rails. A touch makes one `Loose`: a rectangle with mass, momentum and spin, whose tyres roll forwards and grip sideways. Contacts are impulses with a little bounce and friction. There's no damage. Parapets hold cars on the viaducts, and on the ground there's an edge just beyond the pavement.
  - After a hard hit the driver brakes for two seconds, then steers back to the lane, and is on rails again. Who can't go on backs up. Who has waited 8 s for a car that's in the way creeps on and pushes it aside.
  - A tapped car's real speed changes with the hit, so its ABS module reports it and everything on the bus follows.
  - Reversing no longer ends at the start of the lane. A car goes back the way it came.
  - Traffic mustn't crash by itself, so two old flaws at lights had to go. Who gets a green waits for cars that can't stop any more, and who goes straight on minds a car ahead that turns off. Over 24 cities of each type for five minutes, nobody touched anybody with 45 cars, and one pair did with 110.
  - Tests ram cars, knock them about at random and drive recklessly. In a sweep of 64 cities with 75 knocks each, everybody got back to their lane and drove on.
  - **Left:** buildings and lamp posts aren't solid.
- **2026-12-13: the player steers, and crashes can be heard.**
  - The car keeps its lane until somebody turns the wheel (`DriverInput::steers`), and again after **Keep lane** (K). So the parked missions are as they were, and one can drive while looking at the console. While the car steers itself, the wheel really turns, and the bus shows it.
  - A steered car is free on the map (`Loose::free`). Every 10 ms it looks for the nearest lane at its height (`find_lane`), only so that others, the HUD and the parapets know where it is. Others brake for it on the wrong side too. It can go wherever there's road or pavement; the edge beyond that is still invisible.
  - Arrow keys turn the wheel only as far as the tyres can take at that speed, and it goes back by itself on the move. The slider has no such limits. Too fast for a bend, a car goes wide.
  - `KnockView` counts the hits on a car and says how hard the last one was. `audio.rs` plays `crash.wav` or `bump.wav` for anybody's crash, by strength and distance from the camera. `scripts/make-sounds.py` makes both.
  - Two flaws of the solid cars turned up and are mended: a tapped car that rolled back a hair took itself for the car ahead, and a driver who nudges in vain now backs off instead of pinning the other one to a wall.
  - A wild driver in 40 cities never jumped, stayed on the roads, and was back in lane within a minute of letting go. The network protocol is version 5.
  - **To check by hand:** how steering feels, and how the two sounds sound.
- **2026-12-13: the road stands out from the grass.**
  - Asphalt is darker and grass greener, and the ground has textures: grass, asphalt, paving slabs, gravel and fields. `scene/surfaces.rs` draws them when the game starts (512 pixels square, seamless, with mipmaps and anisotropic filtering), so there are still no files.
  - Their meshes have texture coordinates in metres, seen from above, so lanes and junctions join without a seam. The meadow is also tinted in large patches, which hides the repetition.
- **2026-12-13: finishing an act is celebrated.**
  - After the debrief of the last mission left in an act comes a window of its own, with a fanfare (`act_done.wav`), how many hints the act took, and what John and others think of the player's work (`Act::praise`). It leads on to the next act, or to the ending.
  - It comes once, whichever mission was the last to be done, and not when one is played again (`Game::note_act`). The lines stay in the Story window.
  - The mission files changed, so a server and its games have to be updated together.
- **2026-12-13: M8, the Linux part: packages.**
  - `packaging/linux/build.sh` makes an archive (game, server, CLI, `install.sh` for the menu) and an AppImage (the game alone). It builds in an Ubuntu 22.04 container with a pinned Rust: a build made on an up-to-date Fedora needs its glibc and starts nowhere else.
  - The assets are in one pack file, as planned in §14: `hacars.pak`, an uncompressed ZIP of what `packaging/assets.txt` lists. The large portraits stay out. It's read into memory at the start (`pack.rs`), with Bevy's own memory reader, so there's no reader of ours.
  - `packaging/third-party.py` collects the licences of all libraries from their sources into `THIRD-PARTY.txt`.
  - **Left in M8:** packages for macOS, where the game is known to build and run, and for Windows, and Linux on ARM. `pack.py`, `third-party.py` and `assets.txt` are for all of them.
- **2026-12-14: Brakes that can lock, and ABS on some makes.**
  - The brakes ask for up to 1.2 g, the tyres give 1.0 g before the wheels lock and 0.8 g while they slide (`dynamics.rs`). So a stamp on the pedal stops a car later than a firm press, as on real asphalt. The wheels turn again only when the pedal holds less than the sliding tyres pull.
  - The car measures its speed with its wheels (`VehicleState::wheel_mps`): wheel speeds, vehicle speed and the cluster read 0 during a skid, and the engine idles. The HUD calls that "wheels locked", not a lie.
  - ABS is part of a make (`VehicleLayout::abs`): not in the Sparrow, in the Merlin and the Lanner, and drawn for generated makes after all their other dice, so known makes keep their signals. It cycles at 12 Hz, letting the wheels slip up to a quarter of the car's speed.
  - The autopilot's pedal is scaled to the stronger brakes and never presses past 80%, so traffic drives as before and never locks. Only a driver can make tyres screech, so hearing one gives no tap away.
  - A locked car can't steer and its wheels stand still in the scene. Tyres screech (`screech.wav`, from `make-sounds.py`) for any car near the camera; with ABS they chatter.
  - `VehicleState` and `CarView` changed: `net::VERSION` is 6.
  - **Not yet:** a car that keeps to its lane stays on it even when locked; only one the player steers slides straight on. Wheels don't slip sideways, so cornering too fast doesn't screech.
  - The first screech was steady tones over loud hiss and sounded like neither. Now it's noise through narrow resonances (850 Hz and two overtones) whose pitch drifts and warbles by itself, as a tread does that sticks and slips, over a quiet low scrub.
- **2026-12-14: An accelerometer on the bus, for crash detection in later missions.**
  - Two signals, `LongitudinalAccel` and `LateralAccel` (m/s², forwards and left positive), sent by the brake module: the Kestrels in `1B0` ABS_Accel at 50 Hz, the Lanner in free bytes of its signed `0B2`, generated makes in a message of their own, made after all their other dice. A test checks that the first 200 generated makes are otherwise what they were.
  - Forwards it feels the change of speed; sideways, the turn the steering asks for, up to the tyres' grip. Knocks from outside (`Vehicle::knock`, now with the sideways change of speed) come as pulses, smoothed over 50 ms as a sensor does: a 6 m/s knock reads up to about 12 g, ordinary traffic never more than half a g.
  - The Sparrow now has 8 IDs, which Act 0 asks about. The Act 1 debrief calls 1A4's sender the brake module, since the Sparrow has no ABS.
- **2026-12-14: Two missions about them: *Locked up* (Act 1) and *Rescue mode* (Act 2).**
  - *Locked up*, after *Speedometer*: drive the Sparrow, stand on the brake, and read the car's own speed during the skid: 0, while the radar gun says otherwise. A new kind of check, `Check::Drive(Feat)`, watches what the driver really does (`Feat::LockWheels`); a `Cause` goal only counts forged effects.
  - *Rescue mode*, after *Gauge lies*: the body module now unlocks the doors and switches on the hazards when it hears 5 g or more from the accelerometer, and keeps them so until the car is in Park (`VehicleOutputs::crashed`), or the next speed frame would lock them again. The player finds `1B0`'s signal and sends one forged crash to a moving car. The Merlin's gateway doesn't route `1B0` to its body bus, so there it can't happen; the Lanner's accelerometer is in its signed `0B2`.
  - Codex: *Wheel speed* and *Crash unlock*. Tests play both by their hints over six seeds; driving never comes near a crash. `net::VERSION` is 7.
- **2026-12-15: M6: CAN FD checked over a live vcan**, on the Lanner's Drive bus, with can-utils, the kernel's ISO-TP, cantools and a Python script with a CRC and CMAC of its own.
  - 20 seconds of driving are 5000 frames of 16, 32 and 64 bytes. `candump` shows all of them, unchanged and in order. It writes `##5` where `hacars-cli` writes `##1`, because it includes the flag for "this is FD"; `parse_frame` reads both.
  - cantools loads the exported DBC, knows which messages are FD and decodes the speed. All 5000 CRCs are right.
  - The VIN and the cluster's network key can be read with `isotpsend` and `isotprecv` (`-L 72:64:1`). With that key, forged speed and indicator frames from outside are believed. With a wrong key the speed is refused.
  - After a forged flood the real frames are refused for a few seconds, until their counter has caught up with the forged one.
  - Not checked live: the Body and Media buses, and diagnostics from the classic bus through the gateway. They need `vcan1` and `vcan2`.
- **2026-12-15: M11 started: challenges for points, on one's own computer** (step 1 of §15.3).
  - Six challenges in `challenges.ron`, 100 to 500 points. They're ordinary missions with `points`, outside the acts, all open and with every tool. The title screen has an entry for them.
  - Their cars are of generated makes (`MissionCar::Stranger` with one bus, `BigStranger` with a gateway), and a test refuses any check whose answer is in the file. `Check::FindMessage` is the first new one for that: `FindId`, with the ID from the car's layout.
  - `mission/score.rs` has the numbers. An objective has an equal share of the points, and its hints cost 10, 20 and 30% of that, so at least 40% is always left. Wrong answers make the player wait 10 s, then 20, 40, 80 and at most 120.
  - The wait is the session's, in the player's time: the same for a whole team, and no shorter for pausing, speeding up or starting again. What can't be read as an answer (`Verdict::Unclear`) costs nothing. The campaign has no waits.
  - Scores are in `Progress::sheet`. A round is a save of its own, `practice.ron`, with its own makes. "New round" replaces it.
  - `challenge_tests.rs` plays them by their hints over 24 rounds, and once over 149. That showed that the horn's bit can sit right above a counter, where the Diff tool hides it. The hint now says so.
  - The workshop's tester asked every car for Kestrel's setting `0300`. It now asks for the car's own.
  - `net::VERSION` is 8.
  - **For the next step, events on the server:** a client still brings its own save to a `Start`, so it could bring points and drop waits. The save also has `makes_seed`, from which all answers can be worked out. In an event the server has to keep both to itself. The hints are in the program too, for anybody to read without paying.
- **2026-12-15: key combinations are no longer taken for the game's keys.** Ctrl+C to copy also switched the camera. The game's systems now read `GameKeys` (`controls.rs`), which leaves out keys pressed while Ctrl, Alt or Super is held. A key that was down before stays down, so copying doesn't take the foot off the throttle. **New shortcuts should read `GameKeys`**, not Bevy's `ButtonInput<KeyCode>`.
- **2026-12-15: the UDS console's answers stay in sight.** They got what its buttons left over, which was nothing when the mission card was large. Now the conversation's room is set aside first (`controls_height` in `ui/diag.rs`), the buttons scroll when they don't fit, and the mission card gives way while the tab is open (`UDS_HEIGHT`), without forgetting the size the player gave it. Looked at at the normal and the largest text size and the card at 50, 70 and 85%.
- **2026-12-15: M11: events on the server, with a team code for each player** (step 2 of §15.3).
  - `hacars_server --event cup.ron` holds a competition (`event.rs`). The plan has a name, a code, the challenges, the start and end, and how many computers a team may use. Times are written with their offset, "2026-12-20 10:00 +01:00", because a Pi's time zone is often not what one thinks.
  - Whoever has the event's code enters as a new team, and gets a team code. That lets teammates in, and the team back in from any computer. The game remembers it in place of the event's code. A team's name counts as taken only once somebody has really got in with it.
  - A client's `Start` only chooses the challenge. City, seeds and save are the event's, so nobody brings points along or drops a wait. Campaign missions and the sandbox are refused.
  - The makes' seed is drawn when the standings are created and never leaves the server: clients see 0. The traffic's seed is a hash of it and of the number of the try. A test plays all six challenges and searches every update for the seed, the VIN, the network key, the definitions and other teams' codes.
  - The first to solve a challenge gets 10% on top, of its full points. A tie goes to whoever got there first.
  - The standings are written to `cup.standings.ron` after every change, by a thread of their own, in one step. A file that can't be read stops the server from starting rather than being replaced. A server killed with `kill -9` and started again took its player back by itself. The challenge being played starts over, and a wait too.
  - Before and after the event nothing can be started, and answers, hints and goals don't count.
  - `net::VERSION` is 9.
  - **Known gaps:** the hints are still in the program, for anybody to read without paying. Nothing is encrypted, so codes can be overheard on the network *(done the same day, see below)*. The service's folder for events (`StateDirectory`) hasn't been tried on a Pi.
- **2026-12-15: M11: the leaderboard** (step 3 of §15.3): rank, team, points, challenges solved, and how long ago the last one was.
  - In the game it's a window, opened from the top bar or the title screen, with one's own team in green (`ui/event.rs`). The server sends it only when it has changed. "Ago" goes by the server's clock, which every update carries.
  - For a projector or a phone it's a web page, with `--web 8080` (`net/web.rs`), instead of a full-screen view in the game. It's a few lines on the standard library's sockets, serves nothing but the page and its script, and needs no player and no code. The text grows to fill the screen.
  - The page fetches itself every 3 seconds. If the server is gone it keeps the last standings and says "no connection", because a reload would end at the browser's error page.
  - Tried with ten teams in Chromium at 1920x1080 and at a phone's size, and the refresh and the lost connection through a proxy.
  - `net::VERSION` is 10.
- **2026-12-15: M11: the connections are encrypted**, because people at an event have the skills to listen in or to pose as the server.
  - Noise (`Noise_NX_25519_ChaChaPoly_BLAKE2s`, `net/secure.rs`) with the `snow` library: no certificates and no C code, so the build for the Pi stays as simple. It's 0.9.7, because 0.10.0, the newest for Rust 1.85, has a known flaw (RUSTSEC-2026-0626).
  - The server's key is kept with the standings. Every code ends with its fingerprint (80 bits, 16 letters), and the game checks that before it says anything. An impostor gets neither the code nor the team's name.
  - Without an event there's no code, so nothing proves which server it is. That stops listeners, but not somebody in between.
  - `net::VERSION` is 11.
  - **Known gaps:** the hints are still in the program *(done the same day, see below)*, and players can change their own game. The session does the grading and never sends answers, but a changed game can act by itself. Teams can also simply tell each other. The web page isn't encrypted.
- **2026-12-15: M11: challenge hints come from the server, once they're paid for.**
  - They were compiled into the game and the server, and players get both. Now they're only in `events/challenge-hints.ron`. An event's plan names the file, the server checks and reads it at the start, and a session sends a hint's text when it's revealed (`MissionState::hints`). The game shows only what it was sent. `an_event_keeps_its_secrets` also looks for hints that weren't paid for.
  - Challenges outside of events have no hints any more, because it would be the same text for free. Story missions keep theirs.
  - In a challenge the UDS tab suggests nothing: empty fields, no list of standard data IDs. It used to begin with the request for the VIN, which is the last hint of *Papers, please*.
  - The repository has the file, so this holds only as long as players can't read it. If it becomes public, events need hints of their own.
  - `net::VERSION` is 12.
  - **Next: a trial with a few people**, on a Pi. That's the last step.
- **2026-12-15: billboards** along the expressways and on some buildings, with twelve made-up ads.
  - The ads are text and simple shapes in `scene/billboards.ron`, painted at startup with the font egui brings along. To change the jokes, change that file. A test checks that the text fits.
  - Signs on posts stand beside expressways where there's room. Those on walls go where the most drivers look at them, with no building in between; Market Ave counts most, because missions begin there.
  - Nothing else in a city has moved: spots are chosen after the buildings, with dice of their own. Trees are now drawn last, and only those right in front of a sign are left out.
  - The sun stands nearly overhead, so upright signs looked dim. Their material is brighter than white by day, and lit after dark.
- **2026-12-16: the interface no longer flashes.** Now and then all panels were gone for one frame, with the colour of the sky in their place. It happened whenever egui's font texture grew or started again, because bevy_egui (0.43.1) doesn't say that its textures have to be updated before Bevy looks for changed assets. `UiPlugin` now sets that order.
- **2026-12-16: cars stop harder.** Skids felt too long. Tyre grip is now 1.1 before the wheels lock and 0.92 while they slide (it was 1.0 and 0.8), so a skid from 100 km/h takes about 42 m instead of 49. Locking up is still the longest way to stop, with ABS in between, as "Locked up" teaches.
- **2026-12-16: a minimap** over the top right of the 3-D view (`ui/minimap.rs`): the streets around the car on camera with their names, north up, and the cars with a pin. Those beyond it are at its edge. M or the settings hide it, and the overview camera does without. It shows no other cars, so the fleet missions stay puzzles.
- **2026-12-16: the metropolis,** a fifth type of city, about 2.8 by 1.9 km: downtown by the harbor, suburbs around it, and country with farms and villages beyond. The other types are as they were.
  - A `Plan` can have **zones** for its columns and rows. They decide the width of blocks, how much streets bend, traffic lights, and what stands there. Where a street leaves the suburbs it becomes a country road, a `Road` of its own with the same name. Most streets end before that (`Plan::gone`).
  - The expressways across the city run from country to country, so they have **exits**: a street ends on both sides of the viaduct, and ramps go down to it. They use the same slip lanes as the cloverleaf; the right lane is now in as many pieces as there are ramps. A `Rise` can end on the ground.
  - Drivers prefer town (`RoadNetwork::pull`), and there are two cars for every one asked for (`CityType::crowd`), at most 100.
  - `fill_blocks`, `suburbs` and `country` each fill their own zone. Scenery spread over more than 2.2 km is cut into tiles of 450 m (`MeshParts::tiles`), so that what's out of sight isn't drawn.
  - `net::VERSION` is 13. To look at a plan: `HACARS_MAP=/tmp/city.svg cargo test -p hacars_world draw_map -- --ignored`.
- **2026-12-16: sharper turns.** Sharp corners were hard to take with the keys. They now turn the wheel by up to 600°/s instead of 240, slower at speed so that a tap stays a small correction, and go on up to 8.5 m/s² sideways instead of 6. Tyres grip sideways with 9 m/s² instead of 7 (`bump::GRIP`), also after crashes. A 90° turn at 25 km/h takes 7.9 m ahead instead of 12.0, at 50 km/h 24 instead of 34 (`keys_turn_sharp_corners`).
- **2026-12-16: off the road.** Whoever steers can now drive anywhere on the map that isn't solid.
  - What stands where had only been known to the drawing code. It moved to `sim/land.rs` in `hacars_world`, as plain data that the game draws and the simulation collides with, so servers know it too. No city looks any different: all meshes of 20 cities were compared before and after.
  - `sim/solids.rs` has what stops a car: walls, tree trunks, pillars, billboard posts, bales, ponds, hills, the sides of viaducts and ramps where they're low, and the end of the map, 300 m beyond the last street or at the water. Lamp posts, traffic lights and hedges don't stop anybody.
  - On viaducts and ramps the parapets work as before. `Car::raised` says which of the two rules counts.
  - **Soft ground** (`dynamics::Ground`) holds the car back, more the faster it goes, and takes away grip: about 45 km/h is the most on grass, 30 in fields. It's part of the car's own physics, so engine, wheels and bus agree.
  - Whoever lets go far from the road (leaves the seat, the connection, or presses K) is put back on the nearest street when there's a gap in the traffic. Finding the way back between houses would be a lot of work for little.
  - A steered car on a viaduct was compared with every lane of the city in every millisecond. `RoadNetwork::lanes_near` leaves out those that are far away.
- **2026-12-17: a release for Windows.** `packaging/windows/build.ps1` builds a ZIP with the game, the server, the CLI and the pack, on Windows itself.
  - Saves and settings are in `%APPDATA%\hacars`, and on macOS in `~/Library/Application Support/hacars`, where an old `~/.local/share/hacars` moves the first time. Before, Windows had no folder at all and kept nothing.
  - The C runtime is built in (`+crt-static`), so nothing has to be installed first; the script refuses programs that ask for its DLLs.
  - A release build of the game opens no console window. What it prints, `--help` included, is then lost: borrowing the console of the shell it was started from takes `unsafe`, which the workspace forbids.
  - The icon and the name in `hacars.exe` come from `build.rs`; `make-icon.ps1` makes `hacars.ico` out of the Linux icon.
  - Not done: signing, so SmartScreen warns about it, and an installer.
- **2026-12-17: a licence.** HaCARs is free for non-commercial use under the PolyForm Noncommercial License 1.0.0 (`LICENSE.md`, the official text unchanged), and licensed to companies by separate agreement. It isn't "open source" in the OSI sense, which allows no limits on use; PolyForm was chosen over CC BY-NC because it's written for software, and because it names schools and other non-commercial organizations as allowed, which suits an educational game.
  - `NOTICE.md` has the `Required Notice:` line and says what isn't under PolyForm: the Pixabay music (only as part of the game), the generated song and pictures (only unchanged, with the game) and the CC0 sounds. It also tells whoever passes on a build to include `THIRD-PARTY.txt`. All libraries are permissive, or offer a permissive choice, so nothing conflicts.
  - Contributors agree once to `CLA.md`, which lets their work be licensed commercially too; `CONTRIBUTING.md` says how.
  - Every crate has `license = "PolyForm-Noncommercial-1.0.0"`. The Linux and Windows releases carry `LICENSE.md` and `NOTICE.md`, and the credits page names the licence.
- **2026-12-17: braking without a skid.** Down used to push the pedal all the way, which locks the wheels of any car without ABS. It now stops just short of that: at `VehicleParams::firmest_brake`, 95% of what the tyres can take on the ground under the car (87% of the pedal on a road, 57% on grass). Shift+Down stamps on it, all the way; letting go of Shift eases it back. The world puts the limit into `CarSnapshot::firmest_brake`, because only it knows the ground (`net::VERSION` 14). The "Locked up" mission and its hint say to use Shift. On the bus the pedal reads what it is, so 87% rather than 100% with Down.
- **2026-12-17: measuring the Pi from another computer.** The Pi's own measurement ran the test's clients on its four cores as well, which no event does. Since encryption came, those clients also decrypt everything, and the Pi's results looked a third to half worse than on 2026-12-13 (16 usual teams: worlds 1.98 cores instead of 1.26). On a laptop the same commits differ by 4% (usual) and 12% (heaviest), so the code isn't what got slower.
  - `hacars_server --measured` serves like a server, for up to 64 teams of 4, forgets a team as soon as it leaves, and answers on the next port with its `Health`: processor time by thread, how many worlds it runs, its temperature, its fastest core's clock, and on a Pi whether the firmware slows it down (`get_throttled`, bits 1 to 3). `hacars_server --measure <host>` runs the clients and asks for it once a second (`net/load.rs`, `measure_remote`). It waits for the last step's worlds to end before the next.
  - The table has three more columns for both kinds: the hottest °C, the slowest MHz and "slowed".
  - `scripts/install-server.sh --measure` now starts the Pi's side on port 7238, measures from here, and stops it.
  - First run on the Pi 4, the clients on another computer: 16 usual teams and 4 of the heaviest, as before. 59 °C at most and 1800 MHz under load, so it didn't slow down; its kernel has no `get_throttled`, so "slowed" says "?". Worlds at 16 usual teams: 2.00 cores, as with the clients on the Pi (1.98). The next step failed at about 13 MB/s in both tables, with waits of 140 ms even for one team, which looks like the network (Wi-Fi or 100 Mbit) rather than the Pi. To measure again over gigabit Ethernet.
- **2026-12-17: leaner updates.** Every update has all the cars in the world, 30 times a second: 75% of what a usual team gets. A car took 132 bytes, 41 of them its look, plate and street, which hardly change, and 64 for eight `f64`s. Now `net/cars.rs` sends the cars of an update apart. Each side of a connection remembers what was said last about each car, so those three go only when they change, and both forget a car when it's gone (an id can be another car in the next game). The numbers go as `f32`, under a millimetre across the largest map. The game still gets whole `CarView`s. `net::VERSION` 15.
  - A usual team now takes 0.24 MB/s instead of 0.40 (-40%), the heaviest 1.42 instead of 1.75 (-19%): theirs is mostly bus frames, at 21 bytes each already lean. It costs no processor time; there's less to encrypt.
  - Compressing the connection was measured too (deflate, one stream per connection): about half the size, at 35 to 75 µs an update on a laptop, several times that on a Pi, whose processor was near its limit as well. Not done for now.
- **2026-12-17: cars in steps.** A car's numbers now go as steps from the last update, in small units: 1 cm, 1/8192 of a turn for the heading, 1 mrad, 0.1 km/h, 4 rpm... Postcard writes a number from -64 to 63 in one byte, so a step usually takes one, and a jump a few more; the first step, from 0, is the whole number. Steps are taken from what the client has, so rounding never adds up (`small_steps_dont_add_up`). Lamps and switches are the bits of one byte, and look, plate and place travel in a list of their own, only for the cars where they changed. A car takes under 20 bytes an update instead of 91. `net::VERSION` 16.
  - A usual team: 0.12 MB/s (0.40 before these two changes, -70%). The heaviest: 1.19 MB/s (1.75, -32%), now mostly bus frames at about 21 bytes each. `bandwidth` (ignored test) now measures what's sent.
- **2026-12-17: frames in fewer bytes.** `net/frames.rs` sends the bus traffic of an update apart, and exactly: tools show times to the nanosecond. A stream (car, bus, ID, kind, length, sender) is described once per connection and then named by its number, after 4096 both sides start afresh. A frame's time is the step from the frame before (they can go back, as cars interleave; the times have no common unit, and guessing from a stream's period didn't help: the bus's arbitration moves them by hundreds of µs). Its data is a bit for each byte that changed since the stream's last frame, then those bytes: only 23% of them do. A frame takes about 7 bytes instead of 21. `net::VERSION` 17.
  - A usual team: 0.09 MB/s, the heaviest 0.54 (0.40 and 1.75 before the three changes: -78% and -69%). The server's network threads work a little more for it: 1.68 cores instead of 1.38 for 64 of the heaviest teams on a laptop.
  - **The Pi 4 again**, measured from another computer: it keeps up with 16 usual teams (at 32 it gave 26.8 updates a second, where 27 are asked for) and now with 8 of the heaviest instead of 4. 32 usual teams took 2.7 MB/s, where 6.4 was all it could get through before. The limit is now its processor: about 3.5 of its 4 cores at the edge (worlds 2.2, network 1.2 for 32 usual teams; 2.1 and 1.4 for 8 of the heaviest), at 62 °C at most and the full 1800 MHz. The network threads also make each client's update, which is why they take almost as much as the worlds. The longest wait was 140 to 235 ms even for one team, against 34 ms on one computer: that's the link between the two.
- **2026-12-17: where the network threads' time goes.** Timed stage by stage on a laptop (no `perf` there): making each client's update, under the session's lock, took 15 to 28%; packing its cars and frames 25 to 45%; postcard 13 to 19%; encrypting and sending the rest. Waiting for the lock was small. Packing is now quicker: all the frames of an update share one buffer for their changes (which also saves a byte each), the memories use a quick hash (FxHash's: their keys are cars and streams, which nobody outside chooses), and cars that have gone are found by the update they were last in instead of a new set each time. For 8 of the heaviest teams the network threads went from 0.23 to 0.17 cores. `net::VERSION` 18.
  - After this, measured with `--measure` on the laptop: 64 of the heaviest teams take 1.50 cores of network threads (1.68 before) and 29.6 MB/s (32.6).
  - **Left to try, for more teams on a Pi** (its processor is the limit now, not the network):
    - *Share a session's cars.* They're the same for every client of a team, but each client's thread has them made (`World::views`) and packed apart. Making them once per world step, and packing them once for the clients that are at the same point, would help most for teams of four.
    - *Make updates outside the session's lock.* `Session::update` runs under the lock that the world needs to step, so many clients slow the world down. Taking a cheap copy under the lock and building the rest outside would free it.
    - *The viewed car's `CarSnapshot`* goes whole in every update, with its `VehicleState` of `f64`s: the next largest part of a usual update after the cars. Steps, as for the cars, would shrink it.
    - *Cheaper worlds.* At 16 usual teams the worlds take 2 of the Pi's cores, mostly the tapped cars' ECUs in 1 ms steps. That needs a profile of `Vehicle::step` on the Pi (`perf` from `linux-perf`), and is the larger project.
    - *Compression*, measured 2026-12-17 (deflate, one stream per connection): about half the size, at the cost of processor time the Pi doesn't have. Only for a slow network, such as Wi-Fi at an event, and then as an option.
    - *Encrypting and sending* (21 to 40%) is mostly one system call per update, which stays.
    - *"slowed"* shows "?" on the Pi: its kernel has no `get_throttled` where `load.rs` looks. Temperature and clock tell the same for now.
  - **The Pi 4 with this** (from another computer, 2026-12-17): 16 usual teams, and 32 only just not: 27.2 updates a second, where the test asks for 27.27, at full speed. 8 of the heaviest now with room to spare (29.5 updates a second, 27.8 before); 16 is too many. Network threads: 0.94 cores for 32 usual teams (1.24 before), 0.86 for 8 of the heaviest (1.37). The worlds are the limit now: 2.4 cores in both. At most 62 °C and 1800 MHz. The longest wait is still 145 to 250 ms even for one team, from the link between the two computers.
  - **Where this was left (2026-12-17):** next could be a `--teams` option for `--measure`, to find the limit between 16 and 32 usual teams (it only doubles) and to measure teams of four that play as usual; then the list above, the worlds first, since they're what limits the Pi.
- **2026-12-18: a release for macOS.** `packaging/macos/build.sh` builds a disk image on a Mac with Apple Silicon: the game as an app, and the server and the CLI in a folder beside it. With that, M8 has packages for all three systems.
  - `hacars.pak` is in the app's `Contents/Resources`, because only programs may be next to the program in a signed app. `pack.rs` looks there too.
  - It needs macOS 14.2, because cpal links to `AudioHardwareDestroyProcessTap`. Of all the functions the programs import, it's the only one newer than macOS 11. Older versions weren't tried, nor 14.2 itself: it was tested on 27.2.
  - The script refuses programs that need libraries a Mac doesn't come with.
  - Signing with a Developer ID and notarizing are in the script (`HACARS_SIGN`, `HACARS_NOTARIZE`), but untried, since there's no certificate yet. Without them, macOS blocks the first start until the player allows it.
  - Not done: Macs with Intel chips.
- **2026-12-18: releases built on GitHub.** `.github/workflows/release.yml` runs the three packaging scripts on GitHub's computers, all with the Rust version that the Linux container pins.
  - A tag `v<version>` puts the packages and one list of checksums into a draft release; a person publishes it. A tag that doesn't match `Cargo.toml` is refused before anything is built. Started by hand, it only builds.
  - Nothing is kept between runs: releases are rare, and a build from nothing is the more honest one.
  - Not done: signing for macOS there, which needs the certificate in the repository's secrets, and running the tests on GitHub.
- **2026-12-18: M13 started: Lockdown** (mode 1 of §15.4). Two teams protect a Lanner each, and then attack a copy of the other's.
  - There's no shared world yet. Each team has its session, and the two share a `Duel` (`duel.rs`): the clock, the defences, the targets hit. Teams on a server meet in its `Lobby`; practice is against a car with defences chosen at random.
  - The targets are a mission (`lockdown.ron`) that's only played in a duel, so hints, progress bars and goals are the usual ones. While defending, a team can try them on its own car.
  - The other team's factory key is known from the start, or a new key would be worth nothing. New workshop codes bring the workshop's tester of Act 3, which gives the new rule away to whoever listens. A signed engine message is new (`hardened_lanner`).
  - **Balance:** a new key and a patched cluster together can't be beaten, so they cost the whole budget and leave the revs and the door locks open (300 of 550 points). Everything else can be broken, only more slowly. `every_defence_holds_back_what_it_says` plays every set that a team can afford.
  - Defences are bought, not done by hand over UDS, so nobody can break their own car with them. The check that a defended car still works, which the plan had, isn't needed.
  - The cars come from seeds that stay on the server, and keys don't follow from what can be seen. `net::VERSION` is 19.
- **2026-12-20: Python, and ignition lockouts.**
  - `hacars_script` runs the player's programs with RustPython 0.6, on the player's computer. `can` is like python-can, so a program also works on real tools. Built without `host_env`, the interpreter has no files, no network and no other programs. Its standard library isn't used: as published it doesn't compile, so `prelude.py` has the parts of `math`, `random`, `struct`, `collections` and `functools` that are needed.
  - Time was the hard part. The game hears of the bus once per picture, so a program that sleeps for 5 ms would send three frames at once every 16 ms. It has a clock of its own that goes through the time since the last picture, what it sends carries that clock's time, and the transmitter keeps the gaps (`TxCommand::Script`, network version 20). Tests play the missions with 7 to 100 ms between pictures.
  - A program can always be stopped, even inside `except: pass`. After ten polite requests the interpreter is unwound.
  - `vehicle_sim/src/lockout.rs`: five kinds of box, from a code of three digits to AES-CMAC with a key that answers anybody. Cars can now have their engine off, which only a lockout does. Everything else is as it was.
  - *Locked Out*, six missions between Acts 2 and 3, as an interlude, so that the numbers of the acts in texts and saves stay true. It comes that early so that Python is there for Acts 3 to 5. Two challenges for points: *Immobile* and *Keep talking*.
  - **Licence:** RustPython can't be built without `malachite`, which is LGPL 3.0 only. `NOTICE.md` and `THIRD-PARTY.txt` say what that means. **Open:** whether that's acceptable, above all for commercial agreements.
  - **Open:** `send_periodic` in the `can` module. Building a release with it for Windows and macOS.
- **2026-12-20: Heist instead of Lockdown.** Buying defences and then attacking a copy of a car wasn't fun, so Lockdown is gone, with its mission, its rules and the hardened Lanner. Now both teams are in one city and steal parked cars.
  - The shared world of §15.4 exists: `heist.rs` has a `Match` with the world, and a `Seat` for each team's session. Taps, transmitters and score are each team's own, and each can send 500 frames a second per bus.
  - Car parks (`sim/lots.rs`) are new, eight in a city, and only in cities made for a heist. The two that are furthest apart are the bases. Traffic flows as well with the parked cars as without.
  - Each car's make, lockout and assistant come from a secret of the match, so nothing learnt from one car opens the next.
  - Sabotage: eight bytes FF lock a lockout again, but not in the first 20 s after its release, so that the thief has a chance. The parking assistant takes orders for wheel, throttle and brake. The driver's brake beats its throttle, and standing still for 5 s to search the car throws the other team's tap out.
  - A tap is exclusive until its team has driven the car. An empty car can be stolen from the thieves.
  - A player can drive one car and listen to another. `net::VERSION` is 21.
  - The ring around a selected car floats half a metre up, since pavements and ramps covered parts of it.
  - **Open:** nobody has played it yet, so times and points are guesses. Teams of several people have one van between them.
- **2026-12-20: Ultra graphics** (`shine.rs`). Physically based paint with a clear coat, glass, chrome and water, which reflect the real surroundings.
  - A camera at the car on camera films one side of a cube in each picture (256 pixels wide), and Bevy filters it for rough surfaces. So reflections in moving cars are up to six pictures old, and those in other cars and in buildings are seen from this car's place.
  - The car itself is hidden from that camera, or its paint tinted everything around it. Car bodies are shaded as if slightly domed, because a flat panel reflects a single spot.
  - Screen-space reflections were the other way. They need deferred rendering without MSAA, and only show what's already in the picture.
  - Release build, 1920x1080, chase camera, GeForce RTX 4070 Laptop: 101 fps by day and by night, against 176 and 178 on High. Not measured on integrated graphics.
- **2026-12-20: weather, wet roads and bumps** (`weather.rs`). Clear (4 in 10), cloudy, rain (2 each), sun after rain and mist (1 each), chosen at every start, or fixed in the settings.
  - It changes the sky, the sun, the fog and the ground, and nothing on any bus. Roads aren't slippery. In rain and mist, cars that aren't really simulated drive with their lights on.
  - Wet ground is darker, with puddles that are drawn as a map of roughness, spread wider than the asphalt's texture so that nobody sees it repeat. On Ultra they mirror the surroundings, on the other levels they only shine where lights fall on them.
  - A dark patch lies under each car on wet roads. The reflections are filmed without the car, so the road would mirror the sky there.
  - Asphalt, paving, gravel and grass have normal maps on Ultra, worked out from their own textures.
- **2026-12-20: water that moves and can be heard** (`splash.rs`, `audio.rs`).
  - Drops burst on the road round the car on camera, wheels throw up spray on wet roads, and a front wheel that goes into a puddle splashes. The puddles are the ones in the picture: `Puddles` is both the texture and what `spray` asks.
  - Every car has wipers, hatchbacks and wagons also at the back. They go while it rains and somebody drives. They're only part of the model: a signal for them would change the traffic of every make, and players' saved signals with it.
  - Four sounds by `make-sounds.py`: rain, the hiss of a wet road, a splash and a wiper's stroke. The rain is heard everywhere, the wet road and the wipers from the car on camera, splashes from any car near it.
- **2026-12-20: puddles mirror the street** (`puddles.rs`, `puddles.wesl`), on Ultra: cars, headlights, windows, traffic lights, trees and the sky.
  - The cube of reflections is filmed from one place, so it can't show a car above a puddle. A second camera looks up from below the road, with half the window's pixels each way. The road's material shows its picture, clear where water stands and smeared up and down where it's only damp.
  - Lamps are only as bright as paint can be, so they have a glare that only this camera sees.
  - It fits one height, that of the road under the car on camera. On slopes it fades out, and roads at other heights keep the old reflections, as do pavements.
  - A road that gets wet for the first time keeps its shader, or it's missing for up to a second while a new one is made. So dry roads already have a (blank) map of roughness, and on Ultra the material that mirrors.
  - **Open:** on High and below, puddles still mirror nothing.
- **2026-12-24: twice the frame rate on processors with many threads** (`threads` in `main.rs`). Bevy spreads its systems' work over nearly all threads there are, and on an i7-13700HX (24 threads) that was 16. The pieces take microseconds, so the threads mostly woke each other up and fought over locks. Now it's 4 at most (`WORKERS`).
  - Release build, 1920x1080, chase camera, GeForce RTX 4070 Laptop, a metropolis in the evening with 81 cars, frames per second before and after: Low 244 and 567, Normal 146 and 421, High 189 and 366, Ultra in the rain 60 and 139. The numbers before vary a lot, on High from 137 to 247.
  - From 2 to 8 workers there's hardly a difference on High, but on Ultra 4 are better than 6 or 8. Processors with 8 threads had 4 before, so nothing changes there.
  - The graphics chip needs only 1.4 ms of a picture on High. `HACARS_GPU=1` with `HACARS_FPS` shows it for each pass. For the processor, build with `--features bevy/trace_chrome`; its files grow by gigabytes in seconds.
  - Tried and dropped: not writing the places of cars that stand still. It made no difference.
- **2026-12-24: detailed cars and trees on High and Ultra.** Normal and Low look as before.
  - **Cars** (`car_view/fine.rs`). The body is one curved surface made from the same `Design` as the plain one: wings that swell over the wheels, real wheel arches, round corners, a line along the doors. Lamps, grille, plates, shut lines and handles are patches of that surface a little further out, so they fit wherever it bends. Tyres have grooves and rims have spokes. Each part has a plain and a fine mesh (`Meshes`), and `refine` swaps them within 75 m of the camera.
  - **Trees** (`scene/trees.rs`) have trunks, branches, and twigs with leaves or needles drawn in code on flat cards, which are lit as if they were the surface of the whole crown. There are five kinds with leaves and five with needles, turned and stretched. They stand in squares of 60 m: from afar a square is one plain mesh, and within 190 m its trees are single ones. A metropolis has over 10,000 trees, so they can't all be.
  - One number that isn't one (a cosine a little below zero to a fractional power) makes a whole mesh vanish. `is_sound` checks for that in the tests.
  - The van's wipers are a little shorter, or they'd stick out beside the round corners of its windscreen.
  - Frames per second before and after, measured as above (GeForce RTX 4070 Laptop, a metropolis): High about 370 and 328, Ultra 188 and about 160, Ultra in the rain 139 and 126, Low the same.
  - **Open:** not measured on integrated graphics.
- **2026-12-24: a limit for the frame rate** in the settings (`limit_frames` in `settings.rs`): the display's own, as always, or 30, 60, 90 or 120, for less heat and noise and a longer battery life. It waits at the end of a picture, so that input isn't older than it has to be. `HACARS_FPS` ignores it, and now also measures at full speed in a window without the focus, which Bevy otherwise holds at 60.
- **2026-12-24: puddles that sound wet.** The wet road was a loud hiss, mostly above 1 kHz and played faster with speed, and the one splash was a burst of the same, so driving through puddles was shrill. Now the road is a low wash. A splash is a few surges of water that swell and run into each other, with a soft gurgle under them. A first version with a thump and sharp bubbles sounded like a hammer on a tin sheet: nothing in water begins suddenly or has a clear tone. There are four, played in changing order and hardly faster than recorded.

---

## 8. Ethics & Framing
- All makes, IDs, and algorithms are fictional and procedurally generated. Nothing maps to a real vehicle.
- The game teaches *concepts and methodology* (what's in public courses and talks such as the Car Hacking Village), not exploits for real cars.
- In-game framing: you're a security researcher on a test track or in a "simulation range", with a short note on responsible disclosure and legal limits.

---

## 9. Decisions (agreed 2026-12-09)

| # | Topic | Decision | Effect on the plan |
|---|---|---|---|
| 1 | Audience | Accessible to beginners and hobbyists, reaching **professional level** by the end | Add an Act 0 primer and the Codex (§10); add Act 5 for professional-level topics (§11) |
| 2 | Real-tool bridge | **Priority** | Bridge moves into M1 and is a core feature (§12) |
| 3 | Platforms | **Linux first**; cross-platform is the end goal | SocketCAN behind a Linux-only cargo feature; the core crates stay platform-neutral |
| 4 | Narrative | **Story campaign**, written after the fundamentals work | Story work starts after M3; missions are built so a story can be layered on (§13) |
| 5 | Art | **Reasonably low-poly**; must run on modest hardware | Performance budget: integrated GPUs, 1080p at 60 fps |
| 6 | CAN FD | **Yes, eventually** | Frame type supports FD **from day one**; FD gameplay arrives in Act 5 (§11) |

---

## 10. Beginner On-Ramp → Professional Exit

### Act 0: "Primer" (before Act 1)
Short, interactive lessons inside the game world, each under 5 minutes and skippable:
- **What is a CAN bus?** Animated cars, ECUs as nodes, frames as packets on a shared wire.
- **Hex and binary**: a widget where you flip bits and watch the hex and decimal values update.
- **Anatomy of a frame**: ID, DLC, data; standard vs extended IDs.
- **Bytes, bits and byte order**: the same two bytes read big-endian and little-endian.
- **Scale and offset**: raw value → physical value (e.g. `raw × 0.25 = rpm`).

### The Codex
An in-game reference that fills in as you learn: every concept the game introduces gets an entry with a diagram, an example taken from your own captures, and the **equivalent real-world command** (e.g. "the ID view is like `cansniffer -c can0`").

### Layered hints
Three hint levels per objective (a nudge, a method, nearly the answer), plus a post-mission **debrief** that shows the ground truth and explains it.

### Gradual hand-off to real tools
- Acts 0–1: in-game tools only, heavily guided.
- Act 2: optional "try it with the real tool" side objectives through the bridge (e.g. "send this frame with `cansend vcan0 …`").
- Acts 3–5: some objectives are **easiest with real tools or your own scripts** (python-can, cantools), which is how professionals actually work.

---

## 11. Act 5: "Modern Architecture" (professional level)
Comes after the Fleet act and introduces current automotive practice (all fictional implementations):
- **CAN FD**: 64-byte payloads, bit-rate switching, DLC→length mapping, many signals packed into large frames.
- **End-to-end protection profiles**: CRC plus counter plus data ID, modeled on AUTOSAR E2E concepts.
- **Authenticated messages**: a truncated MAC with a freshness counter, modeled on SecOC concepts. The player learns why simple injection fails, and has to find a weakness in the game's fictional key handling (e.g. a key readable through a badly protected diagnostic service).
- **Diagnostic depth**: more UDS services, routine control, memory reads, and flashing as a concept.
- **Final campaign missions** combine everything across a mixed fleet.

**Design consequence now:** `can_core::CanFrame` supports classic CAN and CAN FD from the start (`data` up to 64 bytes, `fd` and `brs` flags, valid FD lengths only), and the bus timing model accounts for the faster data phase. That avoids a painful refactor later.

### Status and remaining work (M6)
The **attack half** of Act 5 is built and playable (see the 2026-12-12 log entry): four parked Lanner missions from reading a 64-byte FD frame to forging an authenticated one, ending at the leaked key. What follows is the **defender finale**, where the player switches sides and hardens the car against their own Acts 2–5 attacks, as `STORY.md` describes. Decided direction: the full finale including flashing, and attacks that are *demonstrably refused* rather than merely a config read-back.

**Done (2026-12-12):** the vertical slice: RoutineControl, key rotation, `Resist`, *New locks* and its tests; then the close-the-leak setting, `KeyReadRefused` and *Shut the hatch*; then flashing, *Signed off* and the `secure-programming` Codex entry. CAN FD over a live vcan was checked on 2026-12-15, the last thing left for M6.

**Phase 1 — sim foundations (`can_core` + `vehicle_sim`).**
- **RoutineControl (`0x31`)** in `can_core::uds` (`routine_request`, `describe`) and `diag.rs`, gated on extended session + unlock.
- **Mutable key + rotation.** The key is already centralized as `Vehicle::key` (read by `build_frame`, `check_frame` and the diag `Context` alike), so re-keying is an assignment, not a refactor: a "rotate network key" routine reseeds it from a fresh deterministic source, after which the leaked key fails and a new-key frame passes. The rotate effect travels back from `diag.rs` the same way a WriteData setting does.
- **Close-the-leak setting.** A new writable `Setting` on the cluster, **default leaky** so Acts 2–5 stay byte-identical; when cleared, reading the `NetworkKey` DID and its memory region returns `SecurityAccessDenied` unless unlocked.
- **Flashing (`0x34`/`0x36`/`0x37`).** RequestDownload → block length, TransferData (sequence), RequestTransferExit → finalize; a completed transfer to the cluster's firmware region removes the key-read exposure permanently.

**Phase 2 — mission mechanics (`hacars`).** Two new `Check`s:
- `Resist { goal, hold }` — the inverse of `Cause`: passes when forged frames are present on the target ID but the car does **not** meet `goal` for `hold` seconds, and starts over if it ever does. Needs the `Scene` to expose "attacker frames seen recently" so it can't be passed by doing nothing. Graded live in `tick_goals`.
- `KeyReadRefused` — watches the UDS tester read `0410` (and the memory address) and get a negative response. Light: no scene/attacker plumbing.

**Phase 3 — content (appended to `act5.ron`; still Act 5).** A logical escalation, since the in-story attacker already holds the leaked key:
1. **Shut the hatch** — close the key-read path with the setting (field mitigation). Proof: `KeyReadRefused`.
2. **New locks** — rotate the key so the leaked one is dead. Proof: `Resist{ ClusterSpeedAtLeast(200) }`, replaying the Act 5 forged speed with the *old* key.
3. **Signed off** — flash the patched cluster (the permanent form of step 1); final demonstration that every Act 2–5 attack is refused. Proof: combined `Resist`. The debrief contrasts the reversible toggle (field mitigation) with the shipped flash; the report is reopened and published with a date.
- Codex: `routine-control`, `re-keying`, `secure-programming`.

**Phase 4 — tests.** `vehicle_sim/tests/lanner.rs`: rotation kills the old key and the new one works; a finished flash refuses the key read; the setting gates the read. `act5_tests.rs`: each defender mission solvable the hinted way across seeds (unlock, rotate/write/flash over the UDS tester, then the `Resist`/`KeyReadRefused` proof holds).

**Build order.** A vertical slice first — RoutineControl + rotation + `Resist` + *New locks* + its tests — proves the whole defender loop (re-key over UDS, old attack visibly fails) before flashing, the setting toggle and the other two missions. Determinism caveat throughout: the leaky default and a dedicated rotation seed keep existing cities, saves and missions unchanged.

---

## 12. Real-Tool Bridge (priority feature)

**Goal:** everything the player can do in the in-game console, they can also do with real Linux tools against the running game.

### How it works
- The `can_bridge` crate. Its SocketCAN code is only compiled on Linux (a target `cfg`, not a cargo feature). Other platforms get the same API, but `open` returns `Unsupported`.
- Each tapped car can be mapped to a SocketCAN interface: `hacars-car1` → `vcan0`, and so on. Multi-bus cars (Act 3) can expose one interface per bus.
- **Game → vcan**: every frame on the tapped bus is written to the interface.
- **vcan → game**: frames written by external tools (`cansend`, `canplayer`, python-can scripts, SavvyCAN) are read and **injected into the game bus as attacker frames**, exactly like the in-game transmit tool.
- **Echo suppression**: the bridge ignores the frames it wrote itself, so they don't come back in as injections.
- Runs on its own thread, connected to the sim through lock-free channels. The game never blocks on I/O.
- CAN FD: interfaces get opened in FD mode (`CANFD_MTU`) once FD content exists.

### Time control and the bridge
- The bridge works on simulation time. When the game is paused, the bridge stops; in slow motion, external tools see slowed-down traffic. The game tells the player this, because the timestamps from real tools will look stretched.
- A "real-time lock" option disables time controls while the bridge is active, for missions where exact timing matters.

### Setup help
- `scripts/setup-vcan.sh` creates and brings up the vcan interfaces (needs root once: `modprobe vcan`, `ip link add … type vcan`).
- The game checks for the interfaces at startup and shows the exact commands if they're missing.
- The headless `hacars_cli` gets the same bridge, so the sim can be used without the 3D game, for tests and for practicing.

### Logs
- Import and export the `candump -l` log format, so captures move freely between the game and real tools.
- DBC export of the player's signal databases, usable directly in SavvyCAN or cantools.

---

## 13. Story
The story bible is [`STORY.md`](STORY.md): cast, timeline, what's revealed when, and the rules for writing mission text. It combines the three early ideas (a new hire at a test range, a tampered ride-share fleet, and switching from attack to defence) into one campaign.

- Missions stay **data-driven** (RON), so dialogue can be added without code changes: a mission's `intro` and `outro` are lists of lines with a `speaker` and a `text`.
- A mission can ask the player a question (`choice`), and later lines can depend on the answer (`when`).

---

## 14. M7: Story & Polish (planned 2026-12-12)

The test for everything here is the milestone's own: ready to show other people.

**Already there:** the campaign story for Acts 0 to 5, DBC export, saved progress, a settings screen (step 2), night (step 4) and sound (step 5).

Each step can be built and committed on its own.

1. **Playtest and fix.** Play every mission by hand, starting with *Shut the hatch*, *New locks* and *Signed off*, which only tests have played. Best done by someone new to the game. It runs alongside the other steps.
2. **Safe saves and settings.** *Done 2026-12-12, volume with step 5.* The first to build: later steps need somewhere to keep their settings, and playtesters need progress they can trust.
   - Write the save to a temporary file and rename it. Keep a copy of a save that can't be read: today the game starts fresh and the next save overwrites it. Add a progress reset that asks first, and keeps `makes_seed`.
   - A settings screen, stored apart from progress: text size, volume, graphics quality, colours that work for colour-blind players, and the free-play car and city.
3. **Finish the story.** *Done 2026-12-12.* The two decisions below, a log where messages can be read again, and an ending screen.
4. **Night.** *Done 2026-12-12.* Each mission has a fixed time of day; free play lets the player choose. Headlight beams, street lamps, lit windows, with few dynamic lights. **Visual only:** traffic must not switch its headlights on because it's dark, or the bus data of existing missions changes.
5. **Sound.** *Done 2026-12-12.* With a volume setting. The first asset files (see below): an engine loop whose pitch follows the real revs, indicator clicks, tyres and interface sounds. Needs Bevy's `audio` feature. Sound follows the **car on camera**, never the selected tap, or it gives away the fleet missions.
6. **Show-ready check.** *Measured and screenshots taken 2026-12-12. The full run by hand is still to do.* 1080p at 60 fps on integrated graphics, one full run on a fresh save, and screenshots in the README.

**Asset files** (decided 2026-12-12). Until now the scene had none. Now it may:
- **While developing: loose files** in `crates/hacars/assets/`, loaded by path through Bevy's `AssetServer`. The folder comes with step 5, the first that needs it.
- **In releases: one pack file** (M8), a ZIP with our own extension such as `hacars.pak`, read by a small `AssetReader` of ours. It's registered as the default asset source before `DefaultPlugins`, so the paths in the code stay the same. If the pack turns out small, it can be built into the program instead.
- **Finding the folder:** Bevy looks next to the program unless cargo started it, so `target/debug/hacars` run directly (as for the scripted screenshots) wouldn't find `crates/hacars/assets/`. Set the location ourselves. A missing file must not stop the game: it warns and goes on without.
- **Licences:** CC0 or similarly free only, with the source of every file in `assets/CREDITS.md`.
- **What stays in code:** the generated city, the mission text (compiled in), and for now the cars, whose paint, wheels and lamps are driven from code. glTF models are possible later; Bevy's loader is already in the build.

**Story decisions** (details in `STORY.md`, section 10):
- **John resigns.** The lab's new disclosure policy is the last thing he does there.
- **The player decides whether to tell Brandt that Hilda has made contact.** The answer is kept in the saved progress. It changes later lines, never a puzzle, a hint or which missions open.

**Not in M7:** challenge modes, daily seeds, DBC import and door animations. Packaging is M8.

---

## 15. Later: title screen, server, capture the flag (planned 2026-12-12, not scheduled)

M9 needs nothing from the others and can come at any time, even before M8. M11 needs M10. If M9 comes first, "Join a server" is later one more entry on its title screen.

### 15.1 M9: Title screen

*Built 2026-12-12. What follows is the plan; the log in §6 says what came out differently.*

| Entry | What it does |
|---|---|
| **Continue** | The save last played. Hidden if there is none |
| **New game** | Asks for a name and starts the campaign with a new save |
| **Load game** | Lists the saves with their name, missions done and when last played. Also deletes one, after asking |
| **Sandbox** | Today's free play, with a page to choose the car, city, traffic and time of day first |
| **Settings** | The window there is now |
| **Credits** | People, libraries and their licences, and `assets/CREDITS.md` |
| **Quit** | |

Today the game starts straight in the world, with one save (`progress.ron`). What has to change:

1. **Changing the city without a restart.** The road network and the scene are built once, at startup. They must be torn down and rebuilt. This is the biggest piece, and the rest can be built first.
2. **Game states.** Title and playing, as a Bevy `States`. Esc in the game opens a pause menu that leads back to the title.
3. **Several saves.** Each is a file of its own, written through `store.rs`. The old `progress.ron` becomes the first one and isn't deleted. A save keeps its own `makes_seed`, because its signals depend on it. Settings stay shared by all saves.
4. **Sandbox and saves.** The sandbox has every tool from the start, so it must not unlock anything in a campaign. Signals found there are kept only if its makes are a save's: *open decision 1*.
5. **Scripts skip the title.** `HACARS_SHOTS`, `HACARS_MISSION` and the command-line options go straight into the world as they do now.

Behind the title: the city with its traffic and a slow camera, with nothing tapped.

### 15.2 M10: Client and server

**What helps already.** `sim/` and `mission/` don't use Bevy. The world has its own thread, and the GUI meets it in few places: `sync.rs` copies out a snapshot and the bus events once per frame, and `ui/mod.rs`, `controls.rs` and `game.rs` send changes back. (`devtools.rs` also reaches in.)

**What's in the way.**
- All of it is in the `hacars` crate, so a server would have to build Bevy.
- The GUI changes the world by locking it, not by sending messages.
- The world has one player at one screen: one viewed tap, one driver, one set of time controls. `World::active` decides what the GUI shows and what the bridge carries, so two people couldn't look at different buses.
- The client knows the answers. `Game` holds the car's true layout, VIN and network key, and `CarSnapshot` carries the key and the car's true state. Even `CarView` tells which cars are tapped. That's fine on one's own computer, not in a competition.

**Steps.** The game stays playable after each one.

1. *(done)* **A crate without Bevy** for `sim/`, the mission data and the grading, say `hacars_world`. The story text can stay with it.
2. *(done)* **Messages instead of locks.** One `Command` enum for everything a client can ask, and one `Update` with a snapshot and bus events. The GUI uses only these, through a trait with one implementation at first: the thread in the same process. Single player keeps working that way for good, with no server to start.
3. *(done)* **The session moves to the world's side:** the active mission, its objectives, grading and hints. The client sends "my answer to objective 2 is 0x1A4" and gets right or wrong. Layout, VIN and key no longer leave it.
4. *(done)* **Several people in one session** (decided 2026-12-12). A player can be a team on several computers, so this is designed in from the start. Who has what:

   | Shared by the session | Each client's own |
   |---|---|
   | The world, its cars and taps | The viewed tap and bus, the camera |
   | Transmit jobs and the UDS tester on each bus | Captures, filters, plots and the frame being edited |
   | The active mission, answers, hints and score | Which windows are open, all settings |
   | Saved signals and tap notes | Its SocketCAN bridge, which follows its own view |
   | Pause and speed: anyone may change them, and all see who did | |

   - `World::active` becomes a view for each client, and every command says which car and bus it's for.
   - Only one person drives at a time. The seat is taken and given up, and is freed if that client disconnects.
   - When two people change the same thing, the server takes them in the order they arrive, and everyone sees the result. Untapping a car that a teammate is viewing needs a warning.
   - Someone who joins late gets the session's current state, but captures begin when they join.
   - This can be built and tested without a network, as two clients in one process.
5. *(done)* **The network.** A `hacars_server` program and `hacars --connect host:port`. TCP and plain threads, since a local network is fast enough and nothing may be lost. Messages are serde types in a compact binary format, with a protocol version checked on connecting.
   - Both sides build the city from its number, so only the cars are sent.
   - Car positions go out about 20 to 30 times a second, and the client smooths between them. Bus events are batched, but every one on a client's tapped buses is sent, each with its simulation time, so the tools see exact timing.
   - A client that loses its connection gets its session back when it returns.
6. *(built and measured)* **The Pi.** Build for 64-bit ARM Linux, run as a service, and measure how many sessions, and how many clients, one Pi holds. Untapped cars are cheap. Tapped ones run in 1 ms steps, so they decide it. Measure this early, as M11 depends on it.

**The SocketCAN bridge belongs to the client** when the two are apart: a player wants `candump vcan0` on their own computer. The server may bridge as well, for real CAN hardware on the Pi.

**Security.** Meant for a network one trusts. The server must still survive bad input: limits on message size, rate and number of clients, and no panic on nonsense. *Since 2026-12-15 it's encrypted, and in an event the server proves itself; without an event it's still for trusted networks.*

### 15.3 M11: Capture the flag

**Each player gets a world of their own** on the server (decided 2026-12-12). All get the same seeds, so the puzzles are equal, and nobody can disturb anyone else. A shared world, where players attack each other, comes later (§15.4).

**A player may be a team** (decided 2026-12-12). The game doesn't know the difference: a player has one name, one world and one score. How many people are behind it is up to the organizers of the event, and they may each connect from their own computer (§15.2, step 4). The wait after a wrong answer is the player's, not the computer's, or a big team could guess faster.

**Scoring**, with numbers to tune:

| What | Points |
|---|---|
| A challenge solved | 100 to 500, by difficulty, set in its RON file |
| First to solve it | a bonus of 10% |
| A hint | costs a share of that challenge's points, more for each level |
| A wrong answer | no points lost, but a growing wait before the next try |
| A tie | whoever reached the score first is ahead |

The wait matters: a bus has only a few dozen IDs, so without one, guessing beats decoding.

**Challenges are not the campaign's missions as they are.** The program contains the hand-written cars and the fixed answers in the mission files, so anyone can look them up. Competition challenges use generated makes, from a seed only the server knows and that changes with every event. Generated missions already take their answers from the car's layout. Any `Check` with a fixed answer in its RON needs a version that does the same.

**The server decides everything:** answers, live goals, hints, time and points. It sends a client only what the player may see. For example, it mustn't send which car an anonymous tap is on, or the `real_lamps` and `engine` fields that tell a tapped car from the others. A test should check every message of a whole session for secrets.

**An event** has a name, a join code, a list of challenges, and a start and end time, all in one RON file. A player chooses a name and gets a team code. Whoever has the code can join as that player, from any computer, and nobody else can. The score belongs to the player, so it doesn't matter who disconnects. An event can limit the connections for each player; without a limit in its file, there is none but the server's own. Scores are saved after every change, so a power cut on the Pi loses nothing.

**The leaderboard** shows rank, name, points, challenges solved and the time of the last one. It's a window in the game, and a full-screen view for a projector that needs no player. A plain web page from the server would also do for that, and works on a phone.

**Steps:** points and limits on one's own computer *(done 2026-12-15)*, then events and players on the server *(done 2026-12-15)*, then the leaderboard *(done 2026-12-15)*, then a trial with a few people.

### 15.4 M13: Player vs player (planned 2026-12-18, changed 2026-12-20)

*(built)* **Heist.** Two teams, one city, twenty parked cars with ignition lockouts. Tap one from within 15 m, defeat its lockout, drive it to the base; harder lockouts are worth more. Cars on their way can be locked again or steered by the other team.

*(dropped)* **Lockdown.** Protect a car on a budget, then attack a copy of the other team's.

Not built, and only worth it if people want another mode: **Marked.** Both teams drive one car each among traffic that looks alike. Whoever comes within 15 m for 3 s plants a tap. Forging the enemy's hazards for 3 s scores, and marking a civilian costs a point.

So that it stays possible, M10 keeps three things apart: a **client** (one computer, with its view), a **session** (a player, with their score and taps) and a **world**. At first each session has a world to itself, with any number of clients.

### 15.5 Open decisions

| # | Question | Proposal |
|---|---|---|
| 1 | Does the sandbox share the makes and signals of a save? *Built this way* | Yes, if a save is chosen when starting it. Otherwise it has makes of its own, and its signals can be exported |
| 2 | Can players pause and change speed in a competition? | Yes. The world is theirs alone, and the event's clock runs on regardless |
| 3 | Can the campaign be played on a server, and who keeps the save? | Yes. The client that started the session keeps it, so one can go on without the server |

**Keep in mind until then:** no Bevy in `sim/` and `mission/`, no new places where the GUI locks the world, and no more answers in what the GUI gets.

---

## 16. M12: The horn (planned 2026-12-12, built 2026-12-13)

Every car gets a horn. One bit in a CAN message sounds it, so the player can honk by driving, or by sending the frame. It's a small feature that can be built at any time.

**On the bus.**
- A new `Semantic::HornSwitch`, one bit in the steering column's switch message, beside the hazard and headlight switches. 1 while the horn is pressed.

| Make | Message | Bit |
|---|---|---|
| Sparrow, Merlin | `25F` `SCM_Switches` | 20, the next free one |
| Lanner | `1C3` `SCM_Switches` | 72, a free one (it's authenticated, so the frame needs a valid MAC) |
| Generated makes | the one with `TurnStalk` | any free one, from the seed |

- **Generated makes must not change otherwise.** The bit is placed after the whole make is finished, with dice of its own. If it simply joined the `switches` list, every later choice would differ and players' saved signals would be wrong.
- The body module sounds the horn from the frame it *received*, never from `VehicleState`. It holds the horn for `BLINK_CANCEL_DELAY` after the last "on", as it does for the indicators, or the real module's "off" frames would chop up an injected honk. It goes quiet after `RX_TIMEOUT` without switch messages.

**Honking.**
- In the driver's seat: hold **B** (H is the headlights), or a button in the seat panel. Letting go, leaving the seat or losing the window's focus releases it.
- From the tools: send the frame with the bit set. Nothing new is needed.
- Traffic and scripted drivers never honk, so the bit stays 0 in the existing missions and their bus data doesn't change.

**Sound.** The body style chooses it, and the bus knows nothing about it:

| Body | Horn |
|---|---|
| Hatchback | one high, thin note |
| Sedan | two notes together |
| Wagon | two notes, lower |
| **Van** | ***La Cucaracha***, the opening phrase, on a musical air horn |

- The ordinary horns sound for as long as the bit is set. The van plays its phrase to the end once it has started, and repeats it while the bit stays set, so a single frame is enough for the whole tune.
- The WAV files come from `scripts/make-sounds.py`, like the others. The melody is traditional; we play our own notes and use no recording.
- Like every other sound, it's heard only from the **car on camera**, at the volume in the settings, and it's silent while paused.

**The mission: "Honk"** (decided 2026-12-12), `a2-horn` in Act 2, after *All at once*. Those two missions say which bit to set. Here the player finds it first, so it joins Act 1's listening to Act 2's sending.

- **The car** is a parked van, so the reward is the tune. Vans in traffic have the large make's three buses and a gateway, which come only in Act 3. So this is a new `MissionCar` with a van's body and the Sparrow's single bus and layout: `25F` is where the player knows it from.
- **Objective 1: find the horn.** The player has the controls: hold B and see which bit of `25F` changes, then save it as a signal. Graded like the signals of Act 1, against the car's layout.
- **Objective 2: honk by sending.** A new `Goal::Horn`, held for three seconds, with a repeating frame that is faster than the real module's 20 ms. `Goal::genuine` must cover the horn, so that pressing B doesn't count.
- **The text** doesn't name the bit in the briefing; only the last hint of objective 1 does. It mustn't give away the tune either. Three hints per objective, as everywhere.
- **Existing saves:** missions in an act open one after the other, so a player who is past this point would find later Act 2 missions they haven't finished locked until they've honked. Completed missions must stay open. Check both with an old save.
- **Story:** a light moment before the gauges start to lie. Add it to `STORY.md`.

**Steps.**
1. `vehicle_sim`: the semantic, `DriverInput` and `VehicleState`, the three kinds of layout, the body module. Tests: an injected frame sounds the horn on every make, it stops again, and generated makes are the same as before apart from the new bit.
2. `hacars_world`: the horn in `CarView`, as "sounding now" and a count of honks, because a short one can begin and end between two updates. Add `HornSwitch` to the names missions can use (`mission/data.rs`). Messages change, so raise `net::VERSION`.
3. `hacars`: the key and button, the sounds, and `README.md`.
4. The mission: `Goal::Horn`, the van, the text in `act2.ron` and `STORY.md`, and a test that plays it the way its hints say.
