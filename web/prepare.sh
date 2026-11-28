#!/bin/sh
# Builds the web version into web/: the nx2 WebAssembly module, the
# randomizer scripts and the location lists. Then serve web/ with any
# static server, e.g. `python3 -m http.server -d web 8000`.
set -e
cd "$(dirname "$0")/.."
ROOT=../..
CARGO_TARGET_DIR=target/wasm cargo build --release -p nx2-web --target wasm32-unknown-unknown
wasm-bindgen --target no-modules --no-typescript --out-dir web/pkg \
    target/wasm/wasm32-unknown-unknown/release/nx2_web.wasm
rm -rf web/rando web/data
mkdir -p web/rando web/data
cp randomizer/*.py web/rando/
for f in chests events shops skulltulas; do
    cp "$ROOT/salidas/randomizer/locations_$f.json" web/data/
done
cp "$ROOT/salidas/llaves/llaves.json" web/data/key_census.json
# The dungeons' room-by-room logic (regions.py) and its list for the worker.
mkdir -p web/data/regions
cp "$ROOT"/salidas/randomizer/regions/*.json web/data/regions/
ls web/data/regions | grep '\.json$' > web/data/regions/LIST
# Locations per option group (logic.GROUPS), for the page.
python3 -I - web/data randomizer <<'PY'
import json, sys
sys.path.insert(0, sys.argv[2])
import logic as L
locs = []
for f in ("chests", "events", "shops", "skulltulas"):
    d = json.load(open(f"{sys.argv[1]}/locations_{f}.json"))
    locs += [dict(l, kind=l.get("kind", "chest")) for l in (d["locations"] if isinstance(d, dict) else d)]
groups = {g: sum(1 for l in locs if l["random"] and p(l)) for g, p in L.GROUPS.items()}
json.dump({"groups": groups, "default_vanilla": list(L.DEFAULT_VANILLA), "requires": L.REQUIRES},
          open(f"{sys.argv[1]}/groups.json", "w"), indent=1)
PY
ls randomizer/*.py | xargs -n1 basename > web/rando/LIST
echo "web/ ready"
