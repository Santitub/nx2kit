"""Build the OOTRemakeRandomizer mod for one seed.

  python3 -I build_mod.py --seed N --romfs DUMP_ROMFS --game GAME.nup -o OUT [--nx2 PATH]

DUMP_ROMFS: `nx2 dump GAME.nup -p 1 --dir Event --dir Banc --dir GameData
--dir RSDB --dir Pack/Actor/Item_Melody_ ... -o DUMP` (Event/EventFlow as
JSON; Banc, GameData, RSDB and Event/EventSetting as YAML; the
Item_Melody_* packs); salidas/randomizer/game_romfs is one. The locations are
read from salidas/randomizer (locations_chests.py, locations_events.py,
locations_shops.py, locations_skulltulas.py).

Steps: fill.py places the items (OUT/spoiler.json), apply.py writes
them into OUT/mod, extras.py adds the progressive upgrades, the new-game
options menu, the ocarina travel and debug menu and the skip settings,
dungeon_items.py makes the per-dungeon keys, maps and compasses, ocarinas.py the
ocarinas' display actors, shops.py the shop actors of the shelves, loose_items.py shuffles the minor
loose items (pots, grass) behind the new-game menu's switch, and
`nx2 pack` turns OUT/mod into OUT/OOTRemakeRandomizer/romfs, ready for the
emulator's load folder.
"""

import argparse
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.normpath(os.path.join(HERE, "../../.."))
NAME = "OOTRemakeRandomizer"


def run(*cmd):
    print("+", " ".join(os.path.basename(c) if i < 3 else c for i, c in enumerate(cmd)), flush=True)
    subprocess.run(cmd, check=True)


def steps(a):
    """The Python steps for options `a` (seed, romfs, originals,
    locations, out; optional vanilla, minor_loose, keys, regions, census):
    script and arguments of each, in order. The web version runs the same
    list."""
    spoiler = os.path.join(a.out, "spoiler.json")
    mod = os.path.join(a.out, "mod")
    shops = next(u for u in a.locations if u.endswith("locations_shops.json"))
    orig = ["--romfs", a.romfs, "--originals", a.originals]
    vanilla = getattr(a, "vanilla", None)
    minor = getattr(a, "minor_loose", None) or "ask"
    regions = getattr(a, "regions", None) or os.path.join(ROOT, "salidas/randomizer/regions")
    keys = getattr(a, "keys", None) or "ring"
    return [
        [os.path.join(HERE, "fill.py"), *a.locations, "--seed", str(a.seed), "-o", spoiler,
         "--regions", regions, "--keys", keys,
         *(["--vanilla", vanilla] if vanilla is not None else [])],
        [os.path.join(HERE, "apply.py"), spoiler, *a.locations, "--romfs", a.romfs, "-o", mod],
        [os.path.join(HERE, "extras.py"), "--romfs", a.romfs, "-o", mod, "--minor-loose", minor],
        [os.path.join(HERE, "dungeon_items.py"), *orig, "-o", mod,
         *(["--census", a.census] if getattr(a, "census", None) else [])],
        [os.path.join(HERE, "ocarinas.py"), *orig, "-o", mod],
        [os.path.join(HERE, "loose_items.py"), *orig, "--seed", str(a.seed), "-o", mod, "--mode", minor],
        [os.path.join(HERE, "shops.py"), spoiler, shops, *orig, "--seed", str(a.seed), "-o", mod],
    ]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, required=True)
    ap.add_argument("--romfs", required=True)
    ap.add_argument("--game", required=True, help="the game's NUP (for nx2 pack)")
    ap.add_argument("-o", "--out", required=True)
    ap.add_argument("--nx2", default=os.path.join(HERE, "../target/release/nx2"))
    ap.add_argument("--originals", default=os.path.join(ROOT, "salidas/randomizer/originals"),
                    help="the game's Item_Dungeon_* packs and icons (dungeon_items.py)")
    ap.add_argument("--vanilla", help="groups left as in the game, comma separated (logic.GROUPS; "
                    "default: the Skulltula tokens)")
    ap.add_argument("--minor-loose", choices=("ask", "yes", "no"), default="ask",
                    help="minor loose items: ask at a new game, always or never shuffled")
    ap.add_argument("--keys", choices=("loose", "dungeon", "ring"), default="ring",
                    help="small keys: each one anywhere, each in its dungeon or a key ring per dungeon")
    ap.add_argument("--regions", default=os.path.join(ROOT, "salidas/randomizer/regions"),
                    help="regions.py output (the dungeons' room-by-room logic)")
    ap.add_argument("--locations", nargs="+", default=[
        os.path.join(ROOT, "salidas/randomizer/locations_chests.json"),
        os.path.join(ROOT, "salidas/randomizer/locations_events.json"),
        os.path.join(ROOT, "salidas/randomizer/locations_shops.json"),
        os.path.join(ROOT, "salidas/randomizer/locations_skulltulas.json")])
    a = ap.parse_args()

    py = [sys.executable, "-I"]
    os.makedirs(a.out, exist_ok=True)
    mod = os.path.join(a.out, "mod")
    final = os.path.join(a.out, NAME)
    for d in (mod, final):
        shutil.rmtree(d, ignore_errors=True)
    for step in steps(a):
        run(*py, *step)
    run(a.nx2, "pack", mod, "--game", a.game, "-o", final)
    print(f"{NAME} (seed {a.seed}): {final}/romfs; spoiler log in {os.path.join(a.out, 'spoiler.json')}")


if __name__ == "__main__":
    main()
