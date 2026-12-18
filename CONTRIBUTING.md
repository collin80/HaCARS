# Contributing to HaCARs

Thank you for wanting to help.

## Licence and agreement

HaCARs is free for non-commercial use under the
[PolyForm Noncommercial License 1.0.0](LICENSE.md), and is licensed separately to
companies (see [NOTICE.md](NOTICE.md)). For that to stay possible, every contributor
agrees to the [Contributor License Agreement](CLA.md) once. You keep the copyright in
your work; the agreement lets the maintainer license it under both kinds of terms.

To agree, put this in the description of your first pull request:

> I have read the HaCARs Contributor License Agreement (CLA.md, version 1.0) and
> agree to it for this and all my future contributions to HaCARs.

A pull request from someone who hasn't agreed can't be merged.

## Other people's work

Don't submit code, pictures, sounds or text that you didn't make unless its licence
lets it be passed on with HaCARs, also commercially (MIT, Apache 2.0, BSD, Zlib, CC0
and the like; not the GPL or "non-commercial" licences). Say where it comes from in the
pull request. A new asset gets a line in `crates/hacars/assets/CREDITS.md`, with its
source and licence, and in `packaging/assets.txt`. A new library is checked by
`packaging/third-party.py` and the credits test, and the libraries the game uses
directly are named on its credits page (`LIBRARIES` in `crates/hacars/src/ui/title.rs`).

## Working on it

`README.md` describes the game, and `CLAUDE.md` its architecture and commands. Before
sending a change:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets   # kept at zero warnings
cargo test --workspace
```

All makes, IDs and algorithms in HaCARs are made up. Please keep it that way: no real
manufacturers' CAN databases or security algorithms.
