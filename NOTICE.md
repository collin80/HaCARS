Required Notice: Copyright 2026 Collin Kidder (https://github.com/collin80/HaCARS)

# HaCARs: licence notice

HaCARs is free for non-commercial use under the
[PolyForm Noncommercial License 1.0.0](LICENSE.md). Hobby projects, personal study,
research, schools, universities, charities and other non-commercial organizations may
use, change and pass it on under those terms, as long as `LICENSE.md` and this notice
(the `Required Notice:` line above at least) go along with it.

**Commercial use needs a separate written agreement with Collin Kidder.** That includes
selling HaCARs or something built from it, using it in paid training or a paid
service, and using it inside a company for its business. To ask about one, open an
issue at https://github.com/collin80/HaCARS or contact Collin Kidder through GitHub
(https://github.com/collin80).

## What the PolyForm licence covers

Everything in this repository that was made for HaCARs: the source code, the missions,
the story and Codex text, the scripts, the packaging, the documentation and the
generated city and car data. The exceptions are listed below.

## What it doesn't cover

These files keep their own terms. `crates/hacars/assets/CREDITS.md` lists each of them
with its source.

- **The music during the game** (`crates/hacars/assets/sounds/` files from Pixabay,
  named after their authors). They are under the
  [Pixabay Content License](https://pixabay.com/service/license-summary/), not under
  PolyForm. They may be passed on only as part of the game, never on their own or as
  music files taken out of it, and that applies to anyone who passes HaCARs on.
- **The title song, the title badge, the portraits and the faces cut out of them**
  (`sounds/Two_Magic_Wires.mp3`, `images/*.jpeg`, `images/faces/*.jpeg`). They were
  generated with Google Gemini. They are not offered under PolyForm or any other
  licence: they may be passed on unchanged, as part of HaCARs.
- **The sound effects** (`crates/hacars/assets/sounds/*.wav`), made by
  `scripts/make-sounds.py`, stay CC0 as `CREDITS.md` says. Anyone may use them for
  anything. The script itself is under PolyForm, like the rest of the code.

## Libraries

HaCARs is built with Rust libraries (crates), each under its own licence: nearly all
MIT, Apache 2.0, or a choice of these, and a few under BSD, ISC, Zlib, Unicode, MPL 2.0
and the font licences of egui's fonts. `Cargo.lock` lists them all.

**One is under the GNU LGPL 3.0 only**: `malachite` (four crates), the whole numbers of
RustPython, which runs the player's Python programs. HaCARs uses it unchanged. The LGPL
lets you replace it with a version of your own, so for that, and for the debugging it
takes, you may change and take apart any build of HaCARs, whatever else its licence
says. Everything needed to build it is in this repository. Only the game contains it, not
the server or the CLI.

Where a library offers a choice that includes the GPL or LGPL, HaCARs uses it under one of the
permissive licences it offers. HaCARs uses the MPL 2.0 libraries unchanged; their
source is at the addresses in `THIRD-PARTY.txt`.

The PolyForm licence doesn't change the terms of any library. Their licences ask that
their copyright notices and licence texts go along with the programs, so every release
has `THIRD-PARTY.txt`, which `packaging/third-party.py` collects from the libraries'
own sources. **Whoever passes on a build of HaCARs has to include that file too**: for
a build of your own, make it with

```sh
python3 packaging/third-party.py x86_64-unknown-linux-gnu hacars hacars_server hacars_cli > THIRD-PARTY.txt
```

(with your own target in place of `x86_64-unknown-linux-gnu`).

## Contributions

Contributions are welcome, under the [Contributor License Agreement](CLA.md). See
[CONTRIBUTING.md](CONTRIBUTING.md).
