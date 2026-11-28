#!/bin/sh
# The N64 randomizer's (OoTR, MIT licence) dungeon regions, helpers and
# location list, pinned to one commit: regions.py reads them as data.
#   ./fetch_ootr.sh [OUT_DIR]   (default salidas/randomizer/ootr)
set -eu
REV=4164d79037b598342fab0479160f4e100cf85a59
OUT=${1:-"$(dirname "$0")/../../../salidas/randomizer/ootr"}
BASE="https://raw.githubusercontent.com/OoTRandomizer/OoT-Randomizer/$REV"
mkdir -p "$OUT"
for f in "Bosses" "Bottom of the Well" "Deku Tree" "Dodongos Cavern" "Fire Temple" "Forest Temple" \
         "Ganons Castle" "Gerudo Training Ground" "Ice Cavern" "Jabu Jabus Belly" "Shadow Temple" \
         "Spirit Temple" "Water Temple"; do
  curl -fsS -o "$OUT/$f.json" "$BASE/data/World/$(printf %s "$f" | sed 's/ /%20/g').json"
done
curl -fsS -o "$OUT/LogicHelpers.json" "$BASE/data/LogicHelpers.json"
curl -fsS -o "$OUT/LocationList.py.txt" "$BASE/LocationList.py"
curl -fsS -o "$OUT/LICENSE" "$BASE/LICENSE"
echo "OoTR $REV -> $OUT"
