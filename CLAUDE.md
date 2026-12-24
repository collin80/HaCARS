# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

HaCARs is an educational 3D game (Rust, Bevy 0.20, egui) about reverse engineering car CAN bus traffic. `README.md` describes the game and its tools. `docs/PLAN.md` holds the design, the milestones, and a dated log of what was built and why.

## Commands

```sh
cargo run -p hacars                            # the game (-- --no-bridge to skip SocketCAN, -- --city 7 --traffic 60)
cargo run -p hacars_cli -- -f log -d 60        # headless: one car's traffic in candump format
cargo run -p hacars_server                     # worlds for games on other computers (hacars --connect localhost)
cargo run --release -p hacars_server -- --measure   # how many teams this computer can serve
cargo run --release -p hacars_server -- --measure pi.local   # ...or that one, started with --measured
scripts/install-server.sh pi@pi.local          # cross-build for a Pi and install it as a service
scripts/install-server.sh --measure pi@pi.local   # measure the Pi from here, installing nothing

cargo test --workspace
cargo test -p hacars_world act4                # tests whose path contains "act4"
cargo test -p hacars_script                    # the Python interpreter, and the interlude played with real programs
cargo test -p vehicle_sim --test gateway       # one integration test file
cargo test -p hacars_world vcan -- --ignored --test-threads=1   # the game's bridge and a network client's, live (vcan0, can-utils)
cargo test -p can_bridge -- --ignored          # live vcan tests (needs scripts/setup-vcan.sh, which uses sudo)
cargo test -p hacars_world traffic_report -- --ignored --nocapture   # traffic statistics, for tuning

cargo clippy --workspace --all-targets         # kept at zero warnings
cargo fmt --all
```

### Checking the UI

The game can take scripted screenshots and exit. Each shot is `seconds,camera,tab,path`; `crates/hacars/src/devtools.rs` documents the other `HACARS_*` variables. Build first, so linking doesn't eat a timeout, and always set `HACARS_DATA_DIR`: the default is the player's real save in `~/.local/share/hacars/` (`%APPDATA%\hacars\` on Windows, `~/Library/Application Support/hacars/` on macOS).

```sh
cargo build -p hacars
HACARS_DATA_DIR=/tmp/hacars HACARS_MISSION=a4-getaway HACARS_SHOTS="10,chase,ids,/tmp/a.png" target/debug/hacars
```

### Releases

`packaging/linux/build.sh` builds the Linux archive and AppImage in a container (Ubuntu 22.04, because a program needs at least the C library it was built with) and puts them in `dist/`. A release has its assets in one file, `hacars.pak`, next to the program (in a macOS app in `Contents/Resources`); `pack.rs` reads it, and falls back to the loose files. **A new asset has to be listed in `packaging/assets.txt`** (a test checks it). `packaging/windows/build.ps1` builds the Windows ZIP on Windows, with the C runtime built in; `crates/hacars/build.rs` puts the icon into the `.exe`, and a release build of the game has no console window of its own. `packaging/macos/build.sh` builds the macOS disk image on a Mac with Apple Silicon, signed and notarized if it's given a certificate.

`.github/workflows/release.yml` runs all three on GitHub: for a tag `v<version>` into a draft release, or by hand just to build. It takes the Rust version from `packaging/linux/Containerfile`, so change it only there.

## Architecture

Dependencies go one way: `can_core` (frames, signals, buses, DBC, ISO-TP/UDS) → `vehicle_sim` (a car and its ECUs) → `hacars_world` (traffic, taps, missions, grading) → `hacars` (the game). `hacars_script` (Python for the player) needs only `can_core`, and only the game uses it. `hacars_cli` needs only `vehicle_sim`, and `hacars_server` only `hacars_world`. `can_bridge` connects `can_core` buses to SocketCAN for both programs.

- Only `hacars` may depend on Bevy. The rest is tested headlessly, and `hacars_server` runs it without a screen. `main.rs` imports `hacars_world`'s `sim` and `mission`, so in the game they're still `crate::sim` and `crate::mission`.
- Only the `hacars` and `hacars_script` crates need a recent Rust. The others declare Rust 1.85, so no let-chains there (the compiler doesn't complain about them).

### The bus is the truth

ECUs act on the latest *valid frame they received*, not on the car's physical state. The cluster shows the speed it hears from the ABS module, so a spoofed frame really changes it. Don't shortcut this by having an ECU read `VehicleState` for something it should learn from the bus. On cars with several buses, an ECU hears only its own bus plus what the gateway routes there.

A make's CAN layout is data (`VehicleLayout`), and code finds signals by `Semantic`, never by ID. The makes are the hand-written Kestrels in `reference.rs` (Sparrow with one bus, Merlin with three and intrusion detection), the CAN FD Kestrel Lanner in `lanner.rs` (a make of its own, "Kestrel Next", because no ID means the same) and any number generated from a seed in `procgen.rs`. The same seed must keep giving the same make, because players' saved signals depend on it.

### World, thread and UI

- `sim/world.rs` holds all the traffic. Untapped cars are cheap kinematic models; a **tapped** car gets a full `Vehicle` in 1 ms steps.
- Cars are solid (`sim/bump.rs`). They follow lanes as if on rails until something touches them; then `Car::loose` holds a rigid body's offset, heading, slip and spin until the driver has steered back. A car the player steers is `Loose::free`: its place is on the map, and its lane is only the nearest one. It can leave the road (`Car::off_road`), so ask `Car::height` and `Car::place`, not the lane. There `sim/solids.rs` stops it; on viaducts and ramps (`Car::raised`) the edge of the road does. For a speed along the lane use `Car::pace`, not `v`. Ordinary traffic must never touch, or it crashes: `flows_safely` checks it.
- `session.rs` is one game: its world, time controls and mission, **and the answers**. It does all grading. `runner.rs` gives it a thread. Several clients can be connected: what's in `Session` is shared, what's in its `Client` (view, traffic not yet taken, news) is each one's own. `World::active` is only where they begin looking.
- The game reaches it only through a `Link` (`link.rs`): it sends `Command`s and gets an `Update` once per frame, which `sync.rs` turns into `Latest` and the bus `Capture`s (`FrameSet::Pull`). Rendering, camera and input read those (`FrameSet::Apply`). The UI collects commands while drawing and sends them afterwards in `ui/mod.rs`; `Game::requests` holds those about the mission. Never put an answer in an `Update`, and don't call `Link::update` twice in a frame, because it takes the events and the news. Only `devtools.rs` has a way round it (`Backdoor`).
- The session can be on a server: `net/` has the protocol, the server (a session for each team) and `NetLink`, a `Link` like the local one. Messages are postcard, which needs every field in order, so no `skip_serializing_if` or untagged enums in anything that's sent. Everything after the greeting is encrypted (`net/secure.rs`, Noise by `snow`); write to its `Sender` and never to the `TcpStream`. Codes for an event end with the fingerprint of the server's key, which the client checks before it sends anything. **Raise `net::VERSION` when a message, or a type inside one, changes.** The cars and frames of an `Update` travel apart (`net/cars.rs`, `net/frames.rs`): each side of a connection remembers each car and each stream of frames, so only what changed is sent, cars' numbers as steps in small units and frames exactly. A new `CarView` field has to go in there too (the compiler says so). Whatever a new `Command` carries has to be checked in `net/check.rs`.
- A server can hold an event (`event.rs`, `--event`). One `Event` is shared by the sessions of all teams. It has the secret `makes_seed`, the team codes and who was first, and saves the standings after every change. In a session with an event, `Session::by_the_rules` replaces whatever a client puts in its `Start`, and points only count while `is_open`. Clients get the save without its `makes_seed` (0), and never write it to disk. `an_event_keeps_its_secrets` searches every update for answers. The leaderboard (`Event::ranking`) goes into an `Update` only when it has changed, and `net/web.rs` serves it as a web page; team names have to be escaped there.
- A heist (`heist.rs`) is two teams in one world. Its `Match` holds the `World`, the clock and the score; each team's session has a `Seat` in it. **Lock the session first, then the match**, and never lock the match twice in one expression. What teams do with cars goes through `sim/world/crew.rs`. A car has a transmitter for each team (`tx`, `rival_tx`), and the other team's frames reach a player without saying whose they are. Never send a team the other's taps, or any car's secrets: `updates_keep_the_secrets` searches for them. Numbers belong in `heist-rules.ron`. In a heist `Game::active` is `None`, as in the sandbox, so ask `Game::heist`; a player drives the car they sit in while the console shows another, so ask `Latest::hands` and not `latest.car`.
- Car parks (`sim/lots.rs`) only exist in a `City` with `lots`, which only a heist asks for, so all other cities stay as they are. `lots[0]` and `lots[1]` are the bases. Every car to steal has a parking assistant (`vehicle_sim/src/assistant.rs`), which is the way to steer it over the bus.
- The player's Python programs run on the player's computer, never on a server (`hacars_script`, with RustPython). `programs.rs` feeds the running one from `pull` and sends what it sent as a `TxCommand::Script`. A program has a clock of its own that goes through the time between two pictures, and `Transmitter::follow_script` keeps the gaps it left; read the head of `hacars_script/src/lib.rs` before touching either. The `can` and `time` modules are in `prelude.py`. No module may reach files, programs or the network: `there_is_no_way_out` checks it, so never turn on RustPython's `host_env`. Its parser is held at one version in `Cargo.toml`, because later ones don't compile with it, and `Cargo.lock` needs `icu_*` 2.4 (`CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=allow cargo update -p ...` if they fall back). One of its libraries is under the LGPL: see `NOTICE.md`.
- An ignition lockout (`vehicle_sim/src/lockout.rs`) is a box somebody fitted, not part of a `VehicleLayout`: a mission's `lockout` puts it in through `World::fit_lockout`. It keeps the engine off (`VehicleState::engine_on`), which otherwise always runs. Its secrets come from the car's seed and the save's makes. `hacars_script/tests/missions.rs` defeats each kind with a program.
- Who drives a tapped car is `Driver` in `sim/world.rs`. In parked missions the seat is there from the start, and leaving it frees it for a teammate. In the sandbox `Command::TakeWheel` replaces the autopilot, and leaving the seat (or losing the connection) brings it back.
- The game never assumes that a start has happened. `ask_to_start` sends it, and `follow` (`game.rs`) changes over when `Latest::entered` says the session plays something else, whoever started it. `online.rs` swaps the link when joining or leaving a team.
- `Game::active` is the player's copy of the mission (`MissionState`) plus what they've typed. What happens in it arrives as `News`. While a game runs the session also has the save: change it with a `Command` (`KeepSignal`, `Decide`...), never in `Game::progress`, which is overwritten by the next `Notebook`.
- A city is a `City`: a `CityType` and a number. `sim/cities.rs` has the street plan of each type, `sim/roads.rs` builds the lanes from it, `sim/land.rs` says what stands on it, and `scene.rs` with `scene/places.rs` draws it. Harbor cities must stay as they are. A *Metro* has zones (`Plan::zone`, `RoadNetwork::zones`): downtown, suburbs and country, each with its own roads, lights and scenery, so ask the road or the junction (`RoadNetwork::rural`) and not the `CityType` what something looks like. Its expressways have `exits`. Every type needs a Market Ave and an expressway, and no street above 60 km/h, because missions rely on them; tests check it. Lanes are flat paths, and only a road's `Deck` gives them a height.
- Everything random is seeded. When adding a random choice, use separate dice or draw after the existing ones, or every existing city and mission changes.
- The game starts at a title screen (`ui/title.rs`), which is the city with nothing tapped. What to play next goes into `Game::pending`: a mission, the sandbox or a page of the title screen. A campaign is only missions; challenges are missions too, and the sandbox is the only place without one. `follow` loads it in `FrameSet::Start`, between `Pull` and `Apply`, and `scene.rs` rebuilds the city there when `NetRes` changes. Everything built from the road network needs the `Scenery` marker, or it stays behind.
- A save is a `Progress` in `saves/<number>.ron` (`saves.rs`), the sandbox without a save has `sandbox.ron`, and the challenges have `practice.ron`. Scripted runs, and options such as `--city`, skip the title screen.
- Saves and settings go through `store.rs`, which replaces files in one step and sets unreadable ones aside. New fields need a serde default, or old saves stop loading.
- The scene has no asset files (the title screen has a song and a picture, and the people in the story have faces, all listed in `assets/CREDITS.md`): cars and buildings are built from primitives in code, and `scene/surfaces.rs` draws the textures of the ground at startup. Meshes using those have texture coordinates in metres. The WAV files in `crates/hacars/assets/sounds/` are made by `scripts/make-sounds.py`; change the script, not the files. `scripts/make-faces.sh` likewise cuts `images/faces/` out of the large portraits. The engine has no file: `engine_sound.rs` synthesises it live from revs and throttle. To hear it without driving: `HACARS_ENGINE_WAV=/tmp/engine.wav cargo test -p hacars engine_wav -- --ignored`.
- On High and Ultra, cars and trees near the camera have detailed meshes (`Quality::detailed`): `car_view/fine.rs` and `scene/trees.rs`. Both models of a car come from the same `Design`, and lamps, wheels and wipers are in the same places on both. A new part of a car needs a plain and a fine mesh (`Meshes`, in `CarModel::parts`). A tree's two models have to be equally large.
- Ultra graphics are in `shine.rs`: a camera at the car on camera films the reflections, one side of a cube in each picture. A material that should look different there is reported with `Finishes::note`, and keeps its usual look on all other levels. Whatever isn't really in the world (pins, rings) belongs on the `MARKERS` layer, or it's reflected. Lights and the player's camera need `shine::everything()`, because roads and the car on camera have layers of their own.
- The weather (`weather.rs`) is only for the eye, like the time of day, and never reaches the simulation. It comes from the hour, the city and the game's number, so a team has the same. Ground and road paint get wet through `Finish::soak`, on every level of graphics. Meshes with texture coordinates get tangents and second, wider coordinates (for puddles) in `MeshParts::build`. Nothing painted on the ground may lie at the same height as something else. Scripted runs have clear weather unless the settings or `HACARS_ANY_WEATHER` say otherwise.
- Puddles mirror the street on Ultra through a camera below the road (`puddles.rs`). It must never draw a road (`WetRoad`, layer `ROADS`), because roads show its picture. Which camera sees what is in the layers at the top of `shine.rs`; a new camera needs its own set of them.
- What water does is in `splash.rs`: drops, spray and splashes, with `Noises` for `audio.rs`. Where puddles are is `scene::surfaces::Puddles`, which also draws them. Wipers (`car_view.rs`) belong to the model and are on no bus.
- What the billboards say is `scene/billboards.ron`; `scene/billboards.rs` paints it and finds the walls. The signs' places, like those of all buildings, trees, fields and pillars, are decided in `sim/land.rs` (`RoadNetwork::land`, worked out when first asked for); `scene.rs` and `scene/places.rs` only draw them. A new kind of building has to be reported with `Landscape::note`, or a sign may stand in it, and added in `Solids::new`, or cars drive through it. Trees that would hide a sign are taken out at the end, after their dice are rolled.
- The music during the game is `TRACKS` in `audio.rs`, shuffled, each with a loudness that makes them equally loud. Measure a new one with `ffmpeg -i file -af ebur128 -f null -` and bring it to -20 LUFS.
- Sound (`audio.rs`) follows the car on camera, never the viewed tap, or it gives away the fleet missions. Crashes are heard from any car near the camera.

### Missions

Mission and Codex text is RON in `crates/hacars_world/missions/`, compiled into the binary; a new act file must be added to `ACT_FILES` in `mission/data.rs`. Acts are found by their number but come in the order of that list. An `interlude` isn't counted, so call acts by `Act::name`.

- `Mission::setup` gives a `Setup` (`sim/scenario.rs`), which builds the world. Missions about several cars name a `FleetScene`.
- An objective's `Check` says how it's answered: graded from what the player types (`mission/grade.rs`), reported as a tap or car (`Answer::Car`), or watched live (`Goal`, in `Session::tick_goals`). The answers come from the mission car's layout.
- Challenges (`challenges.ron`) are missions with `points`, outside the acts: use `Campaign::playable` to find either. Their cars are always of generated makes and no answer may be in the file. Their hints are in `events/challenge-hints.ron`, which only an event's server reads (`hints` in its plan): never compile them in outside of tests or put them in a package. `MissionState::hints` carries the text of those that were revealed. `mission/score.rs` has what hints and wrong answers cost. The session keeps the score (`Progress::sheet`) and the waits.
- A mission's `script` is the Python program that's in the editor to begin with. Test the finished one in `hacars_script/tests/missions.rs`, at several frame rates.
- Every act has `praise`, from John at least, shown once when its last open mission is done (`Game::note_act`, `celebrate`).
- Tests enforce exactly three hints per objective and that some mission unlocks every `Tool`.
- `mission/act3_tests.rs` and `act4_tests.rs` play missions headlessly the way their hints say, over several seeds. Do the same for new missions: hints must hold for every seed and every generated make.
- Wrong-answer feedback says what's wrong, never the answer. Check that the HUD, tap list and markers don't give it away either.

## Conventions

- All makes, IDs and algorithms are fictional.
- `docs/PLAN.md` section 5 is the original design and differs from the code in places (crates used, file layout, `FixedUpdate`). Trust the code.
- When a step of a milestone is finished, add a dated entry at the end of the log in `docs/PLAN.md` (it begins in section 6 and goes on after the table in section 7, up to section 8), and update `README.md` if players would notice.
- egui's proportional font has no "→" glyph (the monospace one does), so avoid it in UI and mission text.
