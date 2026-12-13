#!/usr/bin/env bash
# Make the small pictures shown next to story lines (crates/hacars/assets/images/faces/)
# from the large ones. Run it again after changing a picture or a crop. Needs ImageMagick.
set -euo pipefail

cd "$(dirname "$0")/../crates/hacars/assets/images"
mkdir -p faces

# name, large picture, and the square to cut out: its side, then its left and top edge
face() {
    magick "$2" -crop "$3x$3+$4+$5" +repage -resize 256x256 -strip -quality 90 "faces/$1.jpeg"
}

face john     JohnSolberg.jpeg     1560  248  20
face anton    AntonReyes.jpeg      1640  180  80
face brandt   SargeantBrandt.jpeg  1360  353  10
face hilda    HildaAchterberg.jpeg 1400  350  40
face unsigned UnknownFigure.jpeg   1700  178  50
face narrator Narrator.jpeg        1430  350  64
# Only the emblem: the name below it would be too small to read.
face kestrel  KestrelCars.jpeg     1038  505 223
