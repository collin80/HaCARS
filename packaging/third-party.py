#!/usr/bin/env python3
"""List the libraries in the programs, with their licences: third-party.py TARGET PACKAGE...

Most licences ask for their text to go along with the program. This prints each library
that's built in, and then every text once, with the libraries it came with.
"""

import json
import subprocess
import sys
from pathlib import Path

if len(sys.argv) < 3:
    sys.exit(__doc__)
target, roots = sys.argv[1], sys.argv[2:]
LICENCE = ("licen", "copying", "notice", "copyright", "unlicense", "ofl", "ufl")

data = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target]))
packages = {p["id"]: p for p in data["packages"]}
nodes = {n["id"]: n for n in data["resolve"]["nodes"]}

# What only builds or tests need isn't in the programs.
todo = [i for i, p in packages.items() if p["name"] in roots and p["source"] is None]
used = set(todo)
while todo:
    for dep in nodes[todo.pop()]["deps"]:
        if any(kind["kind"] is None for kind in dep["dep_kinds"]) and dep["pkg"] not in used:
            used.add(dep["pkg"])
            todo.append(dep["pkg"])
libraries = sorted((packages[i] for i in used if packages[i]["source"]), key=lambda p: (p["name"], p["version"]))

texts, without = {}, []
for p in libraries:
    folder = Path(p["manifest_path"]).parent
    found = {f for f in [*folder.iterdir(), *folder.glob("LICENSE*/*")]
             if f.is_file() and f.name.lower().startswith(LICENCE) and f.suffix.lower() not in (".rs", ".html")}
    if p["name"] == "epaint_default_fonts":
        found |= set((folder / "fonts").glob("*.txt"))
    if p["name"] == "libffi-sys":
        found.add(folder / "libffi" / "LICENSE")
    if p["license_file"]:
        found.add(folder / p["license_file"])
    label = f'{p["name"]} {p["version"]}'
    if not found:
        without.append(label)
    for f in sorted(found):
        text = "\n".join(line.rstrip() for line in f.read_text(errors="replace").strip().splitlines())
        texts.setdefault(text, []).append(label)

print("HaCARs is built with these libraries. Their licences follow the list.\n")
for p in libraries:
    print(f'{p["name"]} {p["version"]}: {p["license"] or "see its text below"}. {p["repository"] or ""}'.rstrip())
print("\nThese come without a text of their own, under the licences named above:")
print(", ".join(without) + ".")
print("\nThe text of the MPL 2.0 is at https://mozilla.org/MPL/2.0/. Each library's source is at the address in the list.")
if "linux" in target:
    print("\nThe AppImage starts with the AppImage type 2 runtime (MIT), which contains libfuse (LGPL 2.1),")
    print("squashfuse (BSD), musl (MIT) and zstd (BSD). https://github.com/AppImage/type2-runtime")
if "windows-msvc" in target:
    print("\nThe programs contain Microsoft's C runtime, which its licence allows to pass on with them.")
# These don't bring their text, and the LGPL asks for it, and the GPL that it builds on.
lgpl = [f'{p["name"]} {p["version"]}' for p in libraries if p["license"] == "LGPL-3.0-only"]
if lgpl:
    print("\nThese are under the GNU LGPL 3.0, and HaCARs uses them unchanged: " + ", ".join(lgpl) + ".")
    print("You may change them and build HaCARs with your version: its source, with instructions, is at")
    print("https://github.com/collin80/HaCARS. You may also take HaCARs apart as far as debugging that needs.")
    for name in ("LGPL-3.0.txt", "GPL-3.0.txt"):
        text = (Path(__file__).parent / "licences" / name).read_text()
        texts.setdefault("\n".join(line.rstrip() for line in text.strip().splitlines()), []).extend(lgpl)
for text, names in sorted(texts.items(), key=lambda t: t[1]):
    print("\n" + "=" * 80)
    print(", ".join(dict.fromkeys(names)))
    print("=" * 80 + "\n")
    print(text)
