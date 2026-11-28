"""Gold Skulltulas as locations, kept with their tokens.

The user does not want enemy drops shuffled by default, so group
skulltulas is in logic.DEFAULT_VANILLA: each Skulltula keeps its token,
and the logic counts the tokens it can reach for the Skulltula House
(TokensN). With --vanilla without it, apply.py changes the drops as
follows.


  python3 -I locations_skulltulas.py ROMFS [-o salidas/randomizer]

An Enemy_Skulltula_Gold drops what its pack's DropParam says
(DropTable_Token_Gold -> Obj_Token_Gold); its Blackboard has
Drop__DropActor as an instance parameter, so a Banc placement can name
another drop (the game does it for enemies: Gerudo guards drop
Obj_Dungeon_SmallKey_GerudoFortress_*). A drop is a physical actor (Obj_*),
so a Skulltula only gets tokens or rupees (fill.py); the 100 tokens go
anywhere else too, and the Skulltula House rewards count them.

A placement can be in several variants of a scene (child and adult) with
one Hash; "ages" says which (from the Banc file names).

Output: OUT/locations_skulltulas.json (kind skulltula).
"""

import argparse
import glob
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from locations_chests import DUNGEONS  # noqa: E402

GYAML = "Enemy_Skulltula_Gold"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("romfs")
    ap.add_argument("-o", "--out", default="salidas/randomizer")
    a = ap.parse_args()

    out = {}
    for f in sorted(glob.glob(os.path.join(a.romfs, "Banc/**/*.bcett.byml.yml"), recursive=True)):
        rel = "romfs/" + os.path.relpath(f, a.romfs)[:-len(".yml")] + ".zs"
        zone = os.path.basename(os.path.dirname(f))
        base = os.path.basename(f)
        text = open(f).read().split("\nAiGroups:\n")[0]
        for blk in re.split(r"\n  - ", "\n" + text):
            if not re.search(rf"(?m)^\s*Gyaml: {GYAML}$", blk):
                continue
            h = re.search(r"Hash: !ul (\d+)", blk).group(1)
            assert "Drop__" not in blk, h
            t = re.search(r"Translate:\s*\n\s*- (\S+)\s*\n\s*- (\S+)\s*\n\s*- (\S+)", blk)
            r = out.setdefault(h, {
                "id": f"skulltula.{zone}.{h}", "kind": "skulltula", "zone": zone, "dungeon": zone in DUNGEONS,
                "item": "Item_Token_Gold", "category": "token", "hash": h,
                "pos": [float(x) for x in t.groups()], "ages": [], "files": [],
                "random": True, "not_random": []})
            r["files"].append(rel)
            ages = {"child"} if "_Child_" in base else {"adult"} if "_Adult_" in base else {"child", "adult"}
            r["ages"] = sorted(set(r["ages"]) | ages)
    locs = sorted(out.values(), key=lambda l: (not l["dungeon"], l["zone"], l["id"]))
    os.makedirs(a.out, exist_ok=True)
    json.dump({"locations": locs}, open(os.path.join(a.out, "locations_skulltulas.json"), "w"),
              ensure_ascii=False, indent=1)
    print(f"skulltulas: {len(locs)} ({sum(l['dungeon'] for l in locs)} in dungeons)")


if __name__ == "__main__":
    main()
