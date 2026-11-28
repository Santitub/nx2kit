#!/usr/bin/env python3
"""Rooms of every dungeon, from the game's scene files (Banc).

  python3 -I rooms.py --romfs DUMP_ROMFS LOCATIONS... -o OUT_DIR

What the game stores (verified on the remake's Banc, 2026-11-27):
- every dungeon actor has Dynamic.DefaultDungeonRoomIndex: its room;
- every room is an AiGroup with Dynamic.DungeonRoomID (its logic module
  is <Dungeon>_Level_Room_NN_Prefab); its References hold a
  DungeonRoomCenterAnchor and the room's DungeonRoomArea boxes, which
  are the room's ENTRANCES (doorways), not its volume;
- two rooms whose entrance boxes touch are joined there (closer than
  NEAR2 but not touching: "near", a short gap such as a drop);
- room 0 is no room: no AiGroup has DungeonRoomID 0, it is the default
  index (the entrance area and actors with no room);
- doors: Obj_*DoorChainLock_A_01/_A_04 (a lock on each side of a small
  key door), Obj_DoorChainLock_A_02 (the boss door), *SwitchShutter*
  (bars opened by a switch or by beating the room).

The room numbers are NOT the N64 game's in general (pots and hearts per
room only agree in a few rooms); rooms_ootr.py places them by hand.

Writes OUT_DIR/<Dungeon>.json: rooms (centre, prefab, gimmicks,
locations), links (rooms, kind, where) and locked doors.
"""
import argparse
import collections
import glob
import json
import math
import os
import re

import yaml

DUNGEONS = ["InsideTheDekuTree", "DodongoCavern", "InsideJabuJabuBelly", "ForestTemple", "FireTemple",
            "WaterTemple", "ShadowTemple", "SpiritTemple", "BottomOfTheWell", "IceCavern",
            "GerudoTrainingGround", "InsideGanonCastle"]

# Actor -> what it tells about getting through (first match wins).
GIMMICKS = [
    (r"DoorChainLock_A_02", "boss_door"),
    (r"DoorChainLock", "key_door"),
    (r"SwitchShutter", "shutter"),
    (r"CrackWall|CrackFloor|BrokenStair|WallCrack", "bombs"),
    (r"Hammer", "hammer"),
    (r"HookShotTarget|HookShotDecoration|AirWall_Hookshot|FloatFloor_HookShot", "hookshot"),
    (r"EyeSwitch", "eye"),
    (r"GlassTruth|_Truth$", "lens"),
    (r"SpiderWeb", "web"),
    (r"CandleStick|CandleStand|Torch", "torch"),
    (r"SongOfTimeBlock", "song_of_time"),
    (r"TriForcePoint|WaterTemple_Triforce", "zeldas_lullaby"),
    (r"SolarSwitch", "sun"),
    (r"Mirror", "mirror"),
    (r"RedIce", "red_ice"),
    (r"BlueFire", "blue_fire"),
    (r"DiveSwitch", "dive"),
    (r"RupeeToken_Silver", "silver_rupee"),
    (r"MovableBox|SliderBox", "block"),
    (r"LiftRock", "rock"),
    (r"StepSwitch|Stepswitch", "switch"),
    (r"SwitchHit", "crystal"),
    (r"Ladder|ClimbWall", "ladder"),
    (r"Elevator", "elevator"),
    (r"WaterPlane|WaterLevel", "water"),
    (r"DungeonBoss", "boss"),
    (r"MiddleBoss", "miniboss"),
    (r"EnemyCounter", "enemies"),
    (r"^Obj_TBox", "chest"),
]
NEAR = 4.0  # entrance boxes closer than this (game units) are one doorway
# Closer than this, but not NEAR: two rooms' entrances face each other
# across a short gap (a drop, a lift, a corridor bend); kind "near".
NEAR2 = 6.0
# Actors standing right in front of a lock that need an item to clear
# (checked over every lock of the 12 dungeons: only Fire's 0-15 has one).
BLOCKERS = {r"HammerSlipPillar": "Hammer and adult"}


class _Loader(yaml.SafeLoader):
    pass


def _tagged(loader, suffix, node):
    if isinstance(node, yaml.ScalarNode):
        return loader.construct_scalar(node)
    if isinstance(node, yaml.SequenceNode):
        return loader.construct_sequence(node)
    return loader.construct_mapping(node)


_Loader.add_multi_constructor("!", _tagged)


def vec(p):
    return [float(x) for x in p]


def gimmick(name):
    for pat, kind in GIMMICKS:
        if re.search(pat, name):
            return kind
    return None


def load(scene, romfs):
    acts, groups = {}, []
    for f in sorted(glob.glob(os.path.join(romfs, "Banc", scene, "*.bcett.byml.yml"))):
        doc = yaml.load(open(f), _Loader)
        for a in doc.get("Actors", []):
            acts[str(a["Hash"])] = a
        groups += [g for g in doc.get("AiGroups", []) if "DungeonRoomID" in (g.get("Dynamic") or {})]
    return acts, groups


def room_of(a):
    r = (a.get("Dynamic") or {}).get("DefaultDungeonRoomIndex")
    return None if r is None else int(r)


def scan(scene, romfs, locs):
    acts, groups = load(scene, romfs)
    rooms = {}
    for g in groups:
        rid = int(g["Dynamic"]["DungeonRoomID"])
        m = re.search(r"Level_Room_(\w+?)_Prefab", g.get("Logic", ""))
        r = rooms.setdefault(rid, {"id": rid, "prefab": m.group(1) if m else None, "center": None,
                                   "entrances": [], "gimmicks": collections.Counter(), "enemies": collections.Counter(),
                                   "locations": []})
        for ref in g.get("References", []):
            a = acts.get(str(ref["Reference"]))
            if not a or "Translate" not in a:
                continue
            if a["Gyaml"] == "DungeonRoomArea":
                r["entrances"].append([round(x, 2) for x in vec(a["Translate"])])
            elif a["Gyaml"] == "DungeonRoomCenterAnchor":
                r["center"] = [round(x, 2) for x in vec(a["Translate"])]
    for a in acts.values():
        rid = room_of(a)
        if rid is None:
            continue
        r = rooms.setdefault(rid, {"id": rid, "prefab": None, "center": None, "entrances": [],
                                   "gimmicks": collections.Counter(), "enemies": collections.Counter(),
                                   "locations": []})
        g = a.get("Gyaml", "")
        if g.startswith("Enemy_"):
            r["enemies"][re.sub(r"_[0-9]+$", "", g[6:])] += 1
        kind = gimmick(g)
        if kind:
            r["gimmicks"][kind] += 1

    # Doorways: entrance boxes of two rooms that touch.
    ents = [(rid, vec(p)) for rid, r in rooms.items() for p in r["entrances"]]
    links = {}
    for i, (r1, p1) in enumerate(ents):
        for r2, p2 in ents[i + 1:]:
            if r1 != r2 and math.dist(p1, p2) < NEAR:
                key = tuple(sorted((r1, r2)))
                links.setdefault(key, [round((x + y) / 2, 2) for x, y in zip(p1, p2)])
    gaps = {}
    for i, (r1, p1) in enumerate(ents):
        for r2, p2 in ents[i + 1:]:
            key = tuple(sorted((r1, r2)))
            if r1 != r2 and key not in links and math.dist(p1, p2) < NEAR2:
                gaps.setdefault(key, [round((x + y) / 2, 2) for x, y in zip(p1, p2)])

    # Locked doors: group the locks of one door (one on each side), then
    # the two rooms whose entrances are nearest.
    locks = [a for a in acts.values() if re.search(r"DoorChainLock", a.get("Gyaml", ""))
             and not a["Gyaml"].startswith("Dm_")]
    doors = []
    for a in locks:
        p = vec(a["Translate"])
        boss = a["Gyaml"].endswith("_A_02")
        for d in doors:
            if d["boss"] == boss and math.dist(d["pos"], p) < 3:
                d["locks"].append(a)
                break
        else:
            doors.append({"boss": boss, "pos": p, "locks": [a]})
    locked = []
    for d in doors:
        best = {}
        for rid, q in ents:
            best[rid] = min(best.get(rid, 1e9), math.dist(d["pos"], q))
        near = sorted(best.items(), key=lambda x: x[1])[:2]
        sides = sorted({room_of(a) for a in d["locks"] if room_of(a) is not None})
        clear = len(near) == 2 and near[1][1] < NEAR
        blockers = sorted({rule for a in acts.values() if "Translate" in a
                           and math.dist(vec(a["Translate"]), d["pos"]) < 2.5
                           for pat, rule in BLOCKERS.items() if re.search(pat, a.get("Gyaml", ""))})
        locked.append({"kind": "boss" if d["boss"] else "small_key", "pos": [round(x, 2) for x in d["pos"]],
                       "rooms": sorted(r for r, _ in near) if clear else None,
                       "nearest": [[r, round(x, 1)] for r, x in near], "lock_rooms": sides,
                       "locks": len(d["locks"]), "approach": " and ".join(blockers) or None})
        if clear:
            key = tuple(sorted(r for r, _ in near))
            links.setdefault(key, [round(x, 2) for x in d["pos"]])

    # What stands in each doorway.
    doorish = [(gimmick(a["Gyaml"]), a["Gyaml"], vec(a["Translate"])) for a in acts.values()
               if "Translate" in a and re.search(r"Door|Shutter", a.get("Gyaml", ""))
               and not a["Gyaml"].startswith(("Land_", "PushAirWall", "Dm_"))]
    out_links = []
    for (r1, r2), p in sorted(links.items()):
        here = sorted({(k or "door") for k, g, q in doorish if math.dist(p, q) < NEAR})
        kind = next((k for k in ("boss_door", "key_door", "shutter") if k in here),
                    "door" if here else "open")
        out_links.append({"rooms": [r1, r2], "kind": kind, "pos": p})
    lockpos = [vec(a["Translate"]) for a in locks]
    for (r1, r2), p in sorted(gaps.items()):
        # Not across a locked door (its two sides can stand apart).
        if (r1, r2) not in links and all(math.dist(p, q) >= NEAR2 for q in lockpos):
            out_links.append({"rooms": [r1, r2], "kind": "near", "pos": p})

    # The randomizer's locations in each room.
    for l in locs:
        if l.get("zone") != scene:
            continue
        rid = l.get("room")
        if rid is None and l.get("hash"):
            a = acts.get(str(l["hash"]))
            rid = room_of(a) if a else None
        entry = {"id": l["id"], "kind": l.get("kind", "chest"), "item": l["item"], "category": l["category"]}
        if rid is None:
            entry["room"] = None
            rooms.setdefault(-1, {"id": -1, "prefab": None, "center": None, "entrances": [],
                                  "gimmicks": collections.Counter(), "enemies": collections.Counter(),
                                  "locations": []})["locations"].append(entry)
        else:
            rooms.setdefault(rid, {"id": rid, "prefab": None, "center": None, "entrances": [],
                                   "gimmicks": collections.Counter(), "enemies": collections.Counter(),
                                   "locations": []})["locations"].append(entry)
    # Loose small keys (not shuffled: on the floor, not in a chest).
    for a in acts.values():
        if a.get("Gyaml") == "Obj_Dungeon_SmallKey" and room_of(a) is not None:
            rooms[room_of(a)]["locations"].append({"id": f"loose_key.{a['Hash']}", "kind": "loose_key",
                                                   "item": "Obj_Dungeon_SmallKey", "category": "small_key"})
    for r in rooms.values():
        r["gimmicks"] = dict(sorted(r["gimmicks"].items()))
        r["enemies"] = dict(sorted(r["enemies"].items()))
    linked = {x for l in out_links for x in l["rooms"]}
    return {"dungeon": scene, "rooms": [rooms[k] for k in sorted(rooms)], "links": out_links,
            "locked_doors": locked, "isolated": sorted(set(rooms) - linked - {-1})}


def read_locations(paths):
    locs = []
    for p in paths:
        d = json.load(open(p))
        locs += d["locations"] if isinstance(d, dict) else d
    return locs


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("locations", nargs="+")
    ap.add_argument("--romfs", required=True)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()
    locs = read_locations(a.locations)
    os.makedirs(a.out, exist_ok=True)
    for scene in DUNGEONS:
        d = scan(scene, a.romfs, locs)
        json.dump(d, open(os.path.join(a.out, scene + ".json"), "w"), ensure_ascii=False, indent=1)
        nloc = sum(len(r["locations"]) for r in d["rooms"])
        noroom = sum(len(r["locations"]) for r in d["rooms"] if r["id"] == -1)
        kinds = collections.Counter(l["kind"] for l in d["links"])
        print(f"{scene:22} {len(d['rooms']):3} rooms, {len(d['links']):3} links {dict(kinds)}, "
              f"{len(d['locked_doors'])} locked doors ({sum(1 for x in d['locked_doors'] if x['rooms'])} "
              f"clear), isolated {d['isolated']}, {nloc} locations" + (f" ({noroom} with no room)" if noroom else ""))


if __name__ == "__main__":
    main()
