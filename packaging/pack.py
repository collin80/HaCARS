#!/usr/bin/env python3
"""Pack the files in packaging/assets.txt into one: packaging/pack.py hacars.pak

It's a ZIP without compression: nearly all of it is MP3 and JPEG. The same files always
give the same pack.
"""

import sys
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ASSETS = HERE.parent / "crates/hacars/assets"

if len(sys.argv) != 2:
    sys.exit(__doc__)
names = [line for line in (HERE / "assets.txt").read_text().splitlines() if line and not line.startswith("#")]
with zipfile.ZipFile(sys.argv[1], "w", zipfile.ZIP_STORED) as pack:
    for name in sorted(names):
        pack.writestr(zipfile.ZipInfo(name), (ASSETS / name).read_bytes())
