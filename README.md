# HaCARs

An educational 3D game (Rust + Bevy) about reverse engineering and manipulating automotive CAN bus traffic.
See [`docs/PLAN.md`](docs/PLAN.md) for the full design.

![A tapped car at night, with its CAN traffic in the console](docs/images/night.png)

| | |
|---|---|
| ![Plotting a signal next to the radar gun's speed](docs/images/plot.png) | ![The generated city from above, with six tapped cars](docs/images/city.png) |
| ![Talking to an ECU over UDS](docs/images/diagnostics.png) | 40 missions take you from "what is a CAN bus?" to forging signed messages and then closing the hole. The tools work like `candump`, `cansniffer` and SavvyCAN, and on Linux the real ones can join in. |

## Status

The campaign, Acts 0 to 5, can be played to its end. What's being worked on now is the polish before a first release (M7 in [the plan](docs/PLAN.md)).

| Crate | What it is |
|---|---|
| `crates/can_core` | CAN / CAN FD frames, DBC-style signals, checksums & counters, a solver that recovers a message's counter and checksum from observed frames, message authentication (AES-CMAC with a freshness value), timed bus with arbitration, DBC read/write, candump/cansend formats. Its only dependency is serde. |
| `crates/vehicle_sim` | Simulated cars: driving model, ECUs that send *and react to* frames, one or more buses joined by a gateway, three reference cars (the single-bus Kestrel Sparrow, the three-bus Kestrel Merlin and the CAN FD Kestrel Lanner), a generator for other makes, scripted demo driver. |
| `crates/can_bridge` | Connects a simulated bus to a SocketCAN interface (Linux) in both directions, with echo suppression. |
| `crates/hacars_server` | `hacars_server`: runs worlds for games on other computers. |
| `crates/hacars_cli` | `hacars-cli`: headless simulator. Prints traffic like `candump`, or bridges it to `vcan`. |
| `crates/hacars_world` | The city's traffic, the taps, the missions and their grading, without graphics. |
| `crates/hacars_script` | Runs the player's Python programs ([RustPython](https://rustpython.github.io)) on a car's bus, with a `can` module like python-can's and nothing of the computer in reach. |
| `crates/hacars` | **The game** (Bevy 0.20 + egui): a generated city with an expressway and 40 cars in traffic; tap up to six of them and work on their buses in the console. |

## Play

```sh
scripts/setup-vcan.sh        # once, optional: lets real tools join in on vcan0
cargo run -p hacars          # or: cargo run -p hacars -- --no-bridge
cargo run -p hacars -- --city 7 --traffic 60    # straight into the sandbox: another city, busier streets
cargo run -p hacars -- --city-type crossing     # another type of city: harbor, suburbs, country, crossing or metro
cargo run -p hacars -- --car lanner             # the sandbox in the CAN FD car
```

Builds and runs on Linux, on Windows and on macOS (Apple Silicon, M1 and later). The SocketCAN bridge is Linux-only; on Windows and macOS the game and CLI run fine without it (the bridge simply reports it's unsupported, so `--no-bridge` and the `scripts/setup-vcan.sh` steps below don't apply).

For smooth play, use a release build: `cargo run --release -p hacars`. On an M1 MacBook Air it runs at over 120 fps in full HD with Normal graphics. A small desktop computer with a Ryzen 5 PRO 2400GE and its integrated Vega 11 graphics averages over 70 fps on Normal and about 140 on Low. On a weaker machine, try Low in the settings. High adds detailed cars and trees near the camera. With a fast graphics card, try Ultra: paint, glass and chrome reflect the city around them, under a sky with clouds. A laptop with a GeForce RTX 4070 averages about 160 fps on it, 125 when the road is wet and puddles mirror the street, and over 300 on High. The weather changes from one start to the next: clear, cloudy, rain, sun on wet roads, or mist. When it rains, wipers go, wheels throw up spray and puddles splash, and you hear all of it. But it changes nothing on the bus and no road is slippery, and the settings can keep it as you like it. `HACARS_FPS="20,chase"` measures yours.

**A release for Linux** comes from `packaging/linux/build.sh`, which needs only podman or docker. It puts two files in `dist/`, for 64-bit x86 distributions from 2022 on (glibc 2.35):

- `HaCARs-<version>-x86_64.AppImage`: the game in one file. Make it executable and start it.
- `hacars-<version>-linux-x86_64.tar.xz`: the game, the server and the CLI. Run `./hacars` from the folder, or `./install.sh` to have it in the menu.

**A release for Windows** comes from `packaging/windows/build.ps1`, run on Windows with Rust's MSVC toolchain and Python. It puts `hacars-<version>-windows-x86_64.zip` in `dist/`: the game, the server and the CLI, for 64-bit Windows 10 and 11, with nothing else to install. It isn't signed yet, so Windows warns before the first start ("More info", then "Run anyway").

**A release for macOS** comes from `packaging/macos/build.sh`, run on a Mac with Apple Silicon, Rust and Xcode's command line tools. It puts `hacars-<version>-macos-arm64.dmg` in `dist/`: the game as an app to drag onto Applications, with the server and the CLI in a folder beside it, for macOS 14.2 and later. Without an Apple developer certificate, macOS blocks the first start until it's allowed in System Settings > Privacy & Security ("Open Anyway"). With one, `HACARS_SIGN` and `HACARS_NOTARIZE` sign the release and have Apple notarize it; the script says how.

**All three at once** are built on GitHub by `.github/workflows/release.yml`. Pushing a tag that matches the version in `Cargo.toml` (`git tag v0.1.0 && git push origin v0.1.0`) puts them into a draft release, to look at and publish. Started by hand, under Actions > Release > Run workflow, it only builds, and the packages are attached to the run.

On Linux, sound needs the ALSA development files to build: `libasound2-dev` on Debian and Ubuntu, `alsa-lib-devel` on Fedora, `alsa-lib` on Arch.

| Key | Action |
|---|---|
| Space | Pause / resume |
| `.` | Step 10 ms |
| `[` / `]` | Slower / faster (0.1× to 4×) |
| C | Camera: chase, orbit (drag and scroll), overview (drag to pan, scroll to zoom) |
| M | Show or hide the minimap: the streets around the car on camera, north up, with your other taps in blue |
| Click a car | Select it: the camera follows it, and its card offers **Tap its bus**. A tapped car's bus also goes to the console |
| Tab / Esc | Select the next tapped car / go back to the one in the console |
| Esc with nothing selected | The pause menu |

In parked missions you're in the driver's seat. In the sandbox, **Take the wheel** (bottom left) puts you in the seat of the selected car, which must be tapped, and **Leave it** hands it back to the autopilot. The car keeps to its lane by itself and goes straight on where it can, until you turn the wheel. Then you steer, wherever you like: on the wrong side, over lawns and fields, anywhere up to the edge of the map. Buildings, trees, pillars and parapets are solid, and water and hills stop you too. Off the road the car bogs down: it's slower, most of all in fields, and the tyres grip less. **Keep lane** (K) has the car find its lane again. If that's too far away, the car stops and is put back on the nearest street, as it is when you leave the seat out there. Cars are solid: drive into one and you push it, spin it or bounce off, by weight and speed. Nothing breaks, and the speed on the bus jumps with the car. Afterwards its driver steers back to the lane. The brake key brakes as hard as the tyres allow without locking the wheels. Stamp on it with Shift+Down and they lock: the tyres screech, the car slides on without steering, and since it measures its speed with its wheels, the cluster and the speed on the bus drop to 0. Easing off stops it sooner. Some makes have ABS, which lets the brakes off and on a dozen times a second instead: the wheel speeds on the bus dip in step with it.

| Key | Action |
|---|---|
| Down / Up (hold) | Brake, as hard as the tyres allow without locking / throttle |
| Shift+Down (hold) | Stamp on the brake: the pedal goes all the way down |
| Left / Right | Steer |
| K | Keep lane: the car steers, or you do |
| P R N D | Gear selector |
| H | Headlights |
| B (hold) | Horn |
| T | Start the engine, in cars with an ignition lockout |
| Q / E, Z | Left / right indicator, hazards |

**The world.** There are five types of city, and any number of each. You choose when you start a game or the sandbox, and every mission can be played in all of them. The *suburbs* have wide blocks, bending streets and stop signs. The *country* has winding roads between fields, farms and a village. In the *expressway crossing*, two expressways on viaducts cross above the city, joined by a cloverleaf interchange. The *metropolis* is several times larger and has all of it: a city centre with towers by the harbor, suburbs around it, and open country with farms and villages beyond. Two expressways run through it to the edges of the map, with exits on the way, and it has twice the traffic. The first type is the *harbor city*. Each is generated from a seed: a grid of streets (one lane each way, parking strips, pavements, zebra crossings) with fixed-time traffic lights at every junction, and the Harbor Expressway along the waterfront, two lanes each way, reached by ramps from the city's southern corners. Forty cars drive it with a car-following model: they keep their distance, slow for turns, stop at red, decide at amber whether they can stop in comfort, wait for the junction to clear and for room on the far side, and merge where the expressway's right lane ends. A few drivers run fresh reds. Billboards stand along the expressways and hang on some buildings; what they say is in `crates/hacars/src/scene/billboards.ron`, if you have a better joke. Untapped cars are cheap kinematic models; a **tapped** car gets the full simulation (ECUs and a CAN bus, driven through pedals), joining the world's clock in gear and at speed. Its lamps then come from its own body module, so a spoofed frame lights *that* car's indicators. Each tap keeps recording while you look at another; switch by selecting another tapped car or with the row of taps above the tools (which also selects that car), and name and annotate them in **Manage…**. The SocketCAN bridge carries the bus you're viewing.

**Makes.** Missions use Kestrels. In the sandbox more than half of the traffic comes from three other makes, and each has its own IDs, signal positions, scales, byte order, checksums, buses and diagnostics. They're generated for you the first time you play and then stay the same, so nobody else's notes will help you. Your saved signals are kept per make, and each make exports to its own DBC file. For endless practice outside the game, `hacars-cli --car gen:N` runs a car of make number N, and `--car gen:N:large` its model with a gateway.

**Buses and gateways.** Hatchbacks and wagons have everything on one bus. Sedans and vans have two or three, joined by a gateway. The Kestrels are the Sparrow, with one, and the Merlin, with Powertrain, Body and Infotainment buses joined by a gateway that forwards only some IDs, one way. Tap one and a **Bus** row appears under the taps: the tools, and Transmit, work on the bus you pick. A spoofed frame only matters where the ECU you want to fool can hear it. The Merlin's gateway also has an intrusion detection system that notices floods and unknown IDs; the HUD shows what it has seen. To give real tools all three at once, use `--vcan vcan0,vcan1,vcan2`.

**Authenticated messages.** The Kestrel Lanner (`--car lanner`) signs the messages that matter, so knowing the checksum isn't enough to forge them: you need the car's secret key, and it's somewhere in the car. To build such a frame with your own script, compute AES-128-CMAC over the CAN ID (4 bytes), the data between the CRC and the MAC, and the 32-bit freshness value, all big-endian; the first 4 bytes of the result go at the end of the frame, and the CRC is worked out last. The rolling counter is the lowest byte of the freshness value. With the key, you can find the rest by trying values against a captured frame.

**Missions** (top bar) holds the campaign: Act 0, a five-lesson primer (the CAN bus, hex and binary, frames, byte order, scale/offset/sign); Act 1, "Listen": find the brake, headlights, speed, RPM, steering angle, gear and odometer in live traffic, and lock the wheels to see the car believe it's standing still; Act 2, "Speak": inject frames and watch the car react — flash the indicators and hazards, find a van's horn and honk it, beat the rolling counter and checksum that guard the safety messages to make the speedometer and tachometer lie, and fake a crash that unlocks a moving car's doors; an interlude, "Locked Out", where you learn to work with Python and defeat five ignition lockouts, each harder than the last; Act 3, "Through the Gateway": a three-bus car with a gateway, where you question ECUs, overhear a workshop unlocking one, and slip past intrusion detection; Act 4, "The Fleet": tell five anonymous taps apart by what their cars do, search a fleet for one odometer, mark a getaway car before it reaches the expressway, and take on a make that's different for every player; and Act 5, "Modern Architecture": a CAN FD car that signs its messages, where you find the leaked key that forges them, then change sides, close the leak and watch your own attacks fail. Every objective has three hints, and every mission ends with a debrief that shows the real signal definition. When an act is done, your boss has something to say about it. The **Codex** collects what you've learned, each entry with its real-world command. The HUD shows the instrument cluster next to the radar gun, so a spoofed gauge reads red against the truth.

**Challenges** (title screen) are puzzles for points, in cars of makes you've never met: find a message, define a signal, sound the horn, fool the cluster, work out a workshop's secret, start a car that somebody has fitted a lockout to. Every tool is there from the start. Hints cost points, and a wrong answer makes you wait before the next try, longer each time. A new round has new makes, so nothing from the last one helps.

**Heist** (title screen) is for two teams in one city, or for practising alone against the clock. Twenty cars are parked in car parks and along the streets, each of its own make, with its own IDs, formats and keys, and each with an ignition lockout. Drive your van to within 15 m of one, tap it, defeat the lockout, get in, and bring the car to your base. A three-digit code is worth 100 points, a box with real cryptography 1500. A car that's being driven can still be hacked: get close enough to tap it, and you can lock its ignition again, or steer, accelerate and brake it through its parking assistant. Whoever that happens to can defeat the lockout once more, or stop and search the car for the tap. The panel on the right explains every kind of box. To play against somebody, join the same server under two team names (two games on one computer work too, with the server on `localhost`), and choose "Play against another team" in both. The time, distances, cars and points are in `crates/hacars_world/missions/heist-rules.ron`; a server takes another such file with `--heist <file>`, and practice takes one from `HACARS_HEIST`. It's a first version, to find out what's fun.

The **tap panel**'s tools unlock as you go:

| Tool | Like | What it does |
|---|---|---|
| ID view | `cansniffer` | One row per ID; bytes coloured by how recently they changed. Click an ID to select it, or a byte to start a signal there |
| Raw log | `candump` | Every frame; freeze, filter; frames from real tools in cyan |
| Diff | SavvyCAN notch | Record a baseline, do one thing, see only the bits that behaved differently (counters hidden) |
| Bits | SavvyCAN bit view | One ID as a bit grid; flips glow; drag across bits to mark your signal |
| Signals | a DBC editor | Define a signal (bits, byte order, sign, scale, offset); live decoded value; submit it as an answer; your own database, exportable as DBC |
| Plot | SavvyCAN graphing | Your signal over time next to a known quantity (radar speed, your steering, pedals) |
| Transmit | `cansend` / `cangen` / `canplayer` | Send a frame once or repeating; a frame builder that encodes a signal value into the bits; auto counter and auto checksum to get past a receiver's checks, and an auto MAC once you have the car's key; replay a capture |
| UDS | `isotpsend` / `isotprecv` | Ask an ECU questions over ISO-TP: read and write data by ID, read memory by address, start routines, flash the maker's update, scan for IDs nobody documented, change session, unlock it with a seed and key. On a CAN FD car the conversation runs over CAN FD, and the gateway re-segments it so you can still reach the ECUs from the classic bus. Answers are explained |
| Crack | manual RE / scripts | Recover a message's rolling counter and checksum (including a hidden data ID) from captured frames, and drop them straight into Transmit. On cars that authenticate messages, check a key against the capture |
| Python | `python-can` | Write programs that listen, work things out and send |

**Python.** The interlude after Act 2 brings the Python tab, and from there on it's in every mission, in the sandbox and in the challenges, for whoever likes programs better than windows. The interpreter is built in, so nothing has to be installed. A program that works there also works on `vcan0` or a real car with [python-can](https://python-can.readthedocs.io), apart from the line that opens the bus:

```python
import can

bus = can.Bus()                      # outside the game: can.Bus("vcan0", interface="socketcan")
for message in bus:
    if message.arbitration_id == 0x1A4:
        print(message.timestamp, message.data.hex(" "))
```

`recv(timeout)`, `send`, `set_filters` and `Message` are as in python-can, except that 11-bit IDs need `is_extended_id=False` there too, which is easy to forget. `time.sleep()` and `time.time()` go by the car's clock, so a program waits while the game is paused. There are also `math`, `random`, `struct`, `collections`, `itertools` and `functools`, each with what's used most, and no files or network. F5 runs the program. Only one runs at a time, and it's stopped when you leave the mission. Programs are kept as files, one per mission, in `programs/` next to the saves, and all saves share them; **Open** copies an earlier one into the editor.

**Story** keeps what people have told you in the missions, in case you want to read it again. Near the end it also asks you something, and people remember the answer.

**Settings** has the text size, graphics quality, a limit for the frame rate (it never exceeds your display's), volume, title music, the quiet music during the game, colour-blind friendly colours, the weather, the time of day in the sandbox, and a progress reset that keeps a backup.

**Title screen.** **New game** starts the campaign with a save of its own: its name, its city, your progress, your signals and the other makes on the road. You choose a mission from its list, and only then get to the car. **Continue** goes on with the mission you were at. The **Sandbox** has every tool and no missions; choose the car, city, traffic and time of day, and whether to use the makes and signals of one of your saves. `--car`, `--city`, `--traffic` and `--seed` skip the title screen and start the sandbox, with the makes of the save last played.

Saves are in `~/.local/share/hacars/saves/` (on Windows `%APPDATA%\hacars\saves\`, on macOS `~/Library/Application Support/hacars/saves/`), the settings next to it (`$HACARS_DATA_DIR` overrides the folder). Progress from before there were several saves becomes the first of them, and the old `progress.ron` stays where it is. A save the game can't read is set aside there, never overwritten.
With vcan0 up, `candump vcan0` shows exactly what the game shows, and `cansend vcan0 25F#0000090000000000` (sent repeatedly) makes the car indicate left.

Developer screenshots: `HACARS_SHOTS="8,chase,ids,/tmp/a.png;20,overview,log,/tmp/b.png" cargo run -p hacars` (see `crates/hacars/src/devtools.rs` for starting a mission, pre-filling a signal, and `HACARS_TAP=3` to tap nearby cars). `cargo test -p hacars_world traffic_report -- --ignored --nocapture` prints traffic statistics for tuning. Mission text lives in `crates/hacars_world/missions/*.ron`.

## Play on a server, alone or as a team

The simulation can run on another computer, and several people can play one game together. They share the city, the taps, the mission and its save. Each has their own view, camera and captures.

```sh
cargo run --release -p hacars_server                                  # on the server: it needs no screen
cargo run --release -p hacars -- --connect pi.local --name Ann --team Red   # on each player's computer
```

Or choose "Join a server" on the title screen. Whoever names the same team plays together, and each team has a city of its own. Whoever starts a game has its save; the others can keep a copy from the menu. If the connection breaks, the game picks up where it was. Both sides need the same version of HaCARs. `hacars_server --help` lists the options, and the server listens on TCP port 7228.

**Hold an event.** The server can run a competition: the challenges for points, with the same cars for every team and makes that nobody has seen before. Write its rules into a file and start the server with it:

```ron
(
    name: "Spring cup",
    code: "kestrel",                          // to enter as a new team
    challenges: ["c-brake", "c-horn"],        // all of them if left out
    starts: Some("2026-12-20 10:00 +01:00"),  // these three can be left out too
    ends: Some("2026-12-20 16:00 +01:00"),
    computers: Some(4),                       // for each team at the same time
    hints: Some("challenge-hints.ron"),       // a file next to this one; without it there are none
)
```

```sh
cargo run --release -p hacars_server -- --event cup.ron --teams 16 --clients 64 --web 8080
cargo run --release -p hacars -- --connect pi.local --name Ann --team Red --code KESTREL-ABCD-EFGH-JKLM-NPQR
```

When it starts, the server prints the complete code for new teams: yours, and four groups of letters that belong to this server's key. Hand out all of it, on paper or on the projector rather than over the event's network. The game sends a code only to the server that has this key, so nobody can pose as the server to collect codes.

A new team enters with the event's code and gets a code of its own. Teammates join with that one, and it's the way back in from any computer. The first team to solve a challenge gets 10% more for it. The server keeps the points, in `cup.standings.ron` next to the event's file, so a restart or a power cut loses none. That file also has every team's code, in case one is forgotten (the same four groups go behind it), the server's private key, and the number all answers follow from, so keep it to yourself. If it's moved away, a new key is made and the old codes stop working. The times go by the server's clock, so check it on a Pi without a network.

**Hints** cost points, so players mustn't get them any other way. They're in no program, only in `events/challenge-hints.ron`: copy it next to the event's file, and keep it to yourself. The server sends a hint to a team once it's paid for. For the same reason, challenges that somebody plays on their own computer have no hints.

The **leaderboard** is a window in the game. With `--web 8080` the server also shows it as a web page, at `http://pi.local:8080/`, for a projector or a phone. It keeps itself up to date. With the same points, the team that had them first is ahead.

The bridge to real tools is on the player's computer: `candump vcan0` there shows the bus that player is looking at.

**On a Raspberry Pi** with a 64-bit system, the server can run as a service that starts with the Pi. This builds it on your computer, with no cross compiler, and installs it over ssh; run it again to update:

```sh
scripts/install-server.sh pi@pi.local
scripts/install-server.sh --measure pi@pi.local   # only find out how many teams this Pi can serve
```

The measurement serves more and more teams until the Pi can't keep up. The Pi runs only the server, as at an event, and the players' clients run on your computer, so it also measures the network between them. It shows how hot the Pi's processor gets, and whether the Pi slows itself down to stay cool, which it does without a heatsink or fan. To measure any other server the same way, start `hacars_server --measured` on it and `hacars_server --measure <that computer>` on another; it uses the port you give with `--port` and the one after it. `hacars_server --measure` alone runs the clients on the same computer, which makes the server's share look larger than it is. The server takes 8 teams and 32 players unless told otherwise (`--teams`, `--clients`). A Raspberry Pi 4 keeps up with that many even if all of them run six taps at 4x speed, and with 16 teams of two that play as usual (measured with the players on other computers: its processor is the limit, not the network); `scripts/hacars-server.service` says how to change that for the service. A small desktop computer with a Ryzen 5 PRO 2400GE (4 cores) keeps up with 32 of the heaviest teams, or at least 64 usual ones; `--teams 32 --clients 128` suits it. `journalctl -u hacars-server` shows who comes and goes.

**Safety.** Everything between the game and the server is encrypted, with the [Noise protocol](https://noiseprotocol.org/). In an event the codes also prove that the server is the right one. Without an event there are no passwords: anyone who can reach the server can join any team, and somebody in control of the network could pose as the server, so use it only on a network you trust. The leaderboard's web page isn't encrypted. It only shows what everybody may see, but on a hostile network somebody could show a false one; the one in the game is safe.

## Headless tools

```sh
cargo run --release -p hacars_cli                         # 10 s of traffic, like `candump vcan0`
cargo run --release -p hacars_cli -- -r --filter 1A4,25F  # live, two IDs only
cargo run --release -p hacars_cli -- -f log -d 60 > sparrow.log   # candump -l log
cargo run --release -p hacars_cli -- -f decoded           # with ground-truth decoding (spoilers!)
cargo run --release -p hacars_cli -- --export-dbc sparrow.dbc     # ground-truth DBC for SavvyCAN/cantools
cargo run --release -p hacars_cli -- --car merlin         # three buses, as vcan0, vcan1 and vcan2
cargo run --release -p hacars_cli -- --car lanner         # CAN FD, end-to-end protected messages
cargo run --release -p hacars_cli -- --car gen:7          # a car of a generated make
```

The logs work with real can-utils (`log2asc`, `canplayer`), and the DBC opens in SavvyCAN and cantools.

### Real-tool bridge (Linux)

```sh
scripts/setup-vcan.sh                                          # once: creates vcan0 (asks for sudo)
cargo run --release -p hacars_cli -- --vcan vcan0 --driver parked
candump -ta vcan0                                              # terminal 2: watch the car
cansend vcan0 25F#0000010000000000                             # terminal 3: flick the left stalk
```

For the three-bus Merlin, create three interfaces (`scripts/setup-vcan.sh vcan0 vcan1 vcan2`) and use `--car merlin --vcan vcan0,vcan1,vcan2`.

The ECUs also answer UDS diagnostics over ISO-TP (requests on 7E0 to 7E3 and 7DF):

```sh
isotprecv -s 7E0 -d 7E8 vcan0 &                                # waits for the answer
echo "22 F1 90" | isotpsend -s 7E0 -d 7E8 vcan0                # engine, what's your VIN?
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

## Licence

HaCARs is free for non-commercial use (hobby projects, study, research, schools, universities and charities) under the [PolyForm Noncommercial License 1.0.0](LICENSE.md). Commercial use needs a separate agreement with its author. [NOTICE.md](NOTICE.md) has the details: what the licence covers, the music and pictures that keep their own terms, and the libraries' licences that go along with every build.

Contributions are welcome under the [Contributor License Agreement](CLA.md); see [CONTRIBUTING.md](CONTRIBUTING.md).

## Ground rules

- All vehicle makes, IDs and algorithms are fictional.
- `can_core` and `vehicle_sim` never depend on Bevy. The game crate (M1) builds on them.
