"""Chest locations for the randomizer (Ocarina of Time remake, Switch 2).

  nx2 dump NUP -p 1 --dir Banc --dir GameData -o DUMP
  python3 -I locations_chests.py salidas/mapa_cofres/cofres.json DUMP/romfs -o salidas/randomizer

cofres.json (mapa_cofres.py, the chest census) has one record per chest and scene variant;
this makes one record per chest (its Hash), with what the randomizer needs:

  scene_ages  child / adult / both: which variants of the scene place it (a
              scene without _Child/_Adult files is both). Not logic: whether
              an age can reach it is the randomizer's logic. The chest is one
              object, opened once for both ages.
  files       every Banc file that places it (all must be patched)
  size        small / big (Obj_TBox_A_02 and A_03 use the big models)
  item        original content and its category
  conditional Drop__CheckActor + Drop__DropActor_Substitute: gives the
              substitute when the player already has CheckActor (A_06)
  spawn       SpawnType set: appears after a condition (enemies, switch)
  event       GetEventName: a GameData flag set when opened (story, hints)
  saved       its Hash is a Bool64bitKey in GameDataList (opened state is
              saved); chests added by mods have none
  random      whether the randomizer may change it, and why not:
              trap chests (A_04, an enemy), repeatable ones
              (IsEnableRepeatOpen: Coliseum gold rupees), no save flag,
              no content.

Writes locations_chests.json and locations_chests.csv and prints a summary.
"""

import argparse
import collections
import csv
import glob
import json
import os
import re

DUNGEONS = {
    "InsideTheDekuTree", "DodongoCavern", "InsideJabuJabuBelly", "ForestTemple", "FireTemple",
    "WaterTemple", "ShadowTemple", "SpiritTemple", "BottomOfTheWell", "IceCavern",
    "GerudoTrainingGround", "InsideGanonCastle", "GerudoFortress",
}
BIG = {"Obj_TBox_A_02", "Obj_TBox_A_02_NoBake", "Obj_TBox_A_03", "Obj_TBox_A_03_NoBake"}


def category(item):
    if item is None:
        return "nothing"
    if item.startswith("Item_Dungeon_SmallKey"):
        return "small_key"
    if item.startswith("Item_Dungeon_BossKey"):
        return "boss_key"
    if item.startswith(("Item_Dungeon_Map", "Item_Dungeon_Compass")):
        return "map_compass"
    if item.lower().startswith("tbox_rupee"):
        return "rupees"
    if item.startswith(("Obj_Heart_Piece", "Item_Heart")):
        return "heart"
    if re.search(r"Bundle|MagicJar|ScrubBusinessSeed", item, re.I) or item.startswith("TBox_Shield"):
        return "consumable"
    return "major"


def placements(romfs):
    """Hash -> {files, dynamic params} for every Obj_TBox_* actor."""
    out = {}
    for f in sorted(glob.glob(os.path.join(romfs, "Banc/**/*.bcett.byml.yml"), recursive=True)):
        rel = "romfs/" + os.path.relpath(f, romfs)[:-len(".yml")] + ".zs"
        text = open(f).read().split("\nAiGroups:\n")[0]
        for blk in re.split(r"\n  - ", "\n" + text):
            g = re.search(r"\n\s*Gyaml: (Obj_TBox_\S+)", "\n" + blk)
            h = re.search(r"Hash: !ul (\d+)", blk)
            if not (g and h):
                continue
            p = out.setdefault(h.group(1), {"gyaml": g.group(1), "files": [], "dyn": {}})
            p["files"].append(rel)
            d = re.search(r"Dynamic:\n((?:      .*\n)*)", blk + "\n")
            if d:
                for k, v in re.findall(r"^      (\w+): (.*)$", d.group(1), re.M):
                    p["dyn"][k] = v.strip()
    return out


def saved_flags(romfs):
    gd = glob.glob(os.path.join(romfs, "GameData/GameDataList.Product.*.byml.yml"))
    assert gd, "GameDataList not dumped"
    text = open(sorted(gd)[-1]).read()
    m = re.search(r"(?ms)^  Bool64bitKey:\n(.*?)^  \w+:\n", text)
    return set(re.findall(r"Hash: !ul (\d+)", m.group(1)))


def age_of(variant):
    # KakarikoVillage_Adult_Alternative (after the fire) is adult too.
    if "_Child" in variant:
        return "child"
    if "_Adult" in variant:
        return "adult"
    return "both"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("chests")
    ap.add_argument("romfs", help="nx2 dump romfs with Banc and GameData as YAML")
    ap.add_argument("-o", "--out", default="salidas/randomizer")
    a = ap.parse_args()

    recs = json.load(open(a.chests))
    place = placements(a.romfs)
    flags = saved_flags(a.romfs)
    by_hash = collections.defaultdict(list)
    for r in recs:
        by_hash[r["hash"]].append(r)
    missing = set(place) - set(by_hash)
    assert not missing, f"chests not in {a.chests}: {sorted(missing)[:5]}"

    locs = []
    for h, rs in by_hash.items():
        r = rs[0]
        p = place[h]
        dyn = p["dyn"]
        ages = {age_of(x["variant"]) for x in rs}
        ages = "both" if "both" in ages or ages == {"child", "adult"} else ages.pop()
        item = dyn.get("Drop__DropActor")
        loc = {
            "id": h, "zone": r["zone"], "zone_name": r["zone_name"], "dungeon": r["zone"] in DUNGEONS,
            "scene_ages": ages, "floor": r["floor"], "room": r["room"], "pos": [r["x"], r["y"], r["z"]],
            "chest": p["gyaml"], "size": "big" if p["gyaml"] in BIG else "small",
            "item": item, "item_name": r["item_name"], "category": category(item),
            "conditional": ({"check": dyn["Drop__CheckActor"], "substitute": dyn.get("Drop__DropActor_Substitute")}
                            if "Drop__CheckActor" in dyn else None),
            "spawn": "SpawnType" in dyn, "event": dyn.get("GetEventName"),
            "saved": h in flags, "files": sorted(set(p["files"])),
        }
        why = []
        if p["gyaml"] == "Obj_TBox_A_04":
            why.append("trap")
        if dyn.get("IsEnableRepeatOpen") == "true":
            why.append("reopenable")
        if not loc["saved"]:
            why.append("no opened flag")
        if item is None and "trap" not in why:
            why.append("empty")
        loc["random"], loc["not_random"] = not why, why
        locs.append(loc)
    locs.sort(key=lambda l: (not l["dungeon"], l["zone"], l["floor"] or "", l["pos"]))

    os.makedirs(a.out, exist_ok=True)
    json.dump(locs, open(os.path.join(a.out, "locations_chests.json"), "w"), ensure_ascii=False, indent=1)
    cols = ["id", "zone", "zone_name", "dungeon", "scene_ages", "floor", "room", "chest", "size", "item", "item_name",
            "category", "conditional", "spawn", "event", "saved", "random", "not_random", "x", "y", "z", "files"]
    with open(os.path.join(a.out, "locations_chests.csv"), "w", newline="") as fh:
        w = csv.writer(fh)
        w.writerow(cols)
        for l in locs:
            row = dict(l, x=l["pos"][0], y=l["pos"][1], z=l["pos"][2],
                       conditional=json.dumps(l["conditional"]) if l["conditional"] else "",
                       not_random=";".join(l["not_random"]), files=";".join(l["files"]))
            w.writerow([row[c] for c in cols])

    ok = [l for l in locs if l["random"]]
    print(f"chests: {len(locs)}  randomizable: {len(ok)}")
    print("left out:", dict(collections.Counter(w for l in locs for w in l["not_random"])))
    print("scene variants:", dict(collections.Counter(l["scene_ages"] for l in ok)))
    print("size:", dict(collections.Counter(l["size"] for l in ok)))
    print("contents:", dict(collections.Counter(l["category"] for l in ok).most_common()))
    print("in dungeons:", sum(l["dungeon"] for l in ok), " outside:", sum(not l["dungeon"] for l in ok))
    print("conditional:", sum(bool(l["conditional"]) for l in ok), " appear on a condition:",
          sum(l["spawn"] for l in ok), " with an event:", sum(bool(l["event"]) for l in ok))
    print("A_03:", [(l["zone"], l["item"]) for l in locs if l["chest"].startswith("Obj_TBox_A_03")])


if __name__ == "__main__":
    main()
