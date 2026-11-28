"""Turn a seed (fill.py spoiler) into a mod folder for `nx2 pack --game`.

  python3 -I apply.py SPOILER.json LOCATIONS... --romfs DUMP_ROMFS -o MOD
  python3 -I apply.py - LOCATIONS... --romfs DUMP_ROMFS -o MOD --set ID=ACTOR ...

DUMP_ROMFS is an `nx2 dump` romfs with Banc and GameData as YAML,
Event/EventFlow as JSON and Pack/Actor/Item_Melody_*.pack.d. `-` instead of
a spoiler starts from the vanilla placement, and `--set` changes single
locations (for tests). Writes MOD/romfs/... as `nx2 pack` reads it:

  Banc      chests get the new Drop__DropActor (the conditional keys of
            Obj_TBox_A_06 are dropped, it becomes the plain chest of its
            size) and keep their size whatever they hold. Loose items
            (heart pieces, boss heart containers) become a small chest with the
            same Hash, so their saved "taken" flag is reused; in a dungeon
            the chest takes the DefaultDungeonRoomIndex of the nearest actor
            that has one.
  Events    the item parameter of the location's events (every branch of
            its prize). In the location's
            flow every IsGet.<vanilla item> becomes IsGet.<new item> (the
            flow sets or checks it), and also in logic.GATED's flows. A song
            location teaching another song gets that song's MelodyType; one
            giving something else has its teaching calls (Dm_SY_Ocarina
            Learning*, which add the song) replaced by a one-frame wait.
            Chest-only junk (TBox_*) is given as its Obj_* actor; an
            ocarina as its display actor (logic.SHOWN_AS, ocarinas.py).
  Songs     Item_Melody_* show a green rupee (their ModelInfo is Obj_Rupee):
            Sheik's six get his harp, the others the Fairy Ocarina.
"""

import argparse
import copy
import glob
import json
import math
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import logic as L  # noqa: E402

MELODY = {
    "Item_Melody_ZeldaLullaby": 0, "Item_Melody_EponaSong": 1, "Item_Melody_SariaSong": 2,
    "Item_Melody_SunSong": 3, "Item_Melody_TimeSong": 4, "Item_Melody_StormSong": 5,
    "Item_Melody_ForestMinuet": 6, "Item_Melody_FireBolero": 7, "Item_Melody_WaterSerenade": 8,
    "Item_Melody_SpiritRequiem": 9, "Item_Melody_ShadowNocturne": 10, "Item_Melody_LightPrelude": 11,
}
SHEIK = {"Item_Melody_ForestMinuet", "Item_Melody_FireBolero", "Item_Melody_WaterSerenade",
         "Item_Melody_SpiritRequiem", "Item_Melody_ShadowNocturne", "Item_Melody_LightPrelude"}
# Song location -> flows that teach it, when not the location's own flow.
TEACH = {"song.suns_song": ["Dm_MelodyGet_Sun"]}
LEARN = {"LearningOcarinaPlayExample", "LearningOcarinaFollowExample", "LearningOcarinaPlayAuto",
         "LearningOcarinaPlayAutoForSeek"}
# Chest model families: small, big.
SIZES = {"Obj_TBox_A_01": ("Obj_TBox_A_01", "Obj_TBox_A_02"), "Obj_TBox_A_02": ("Obj_TBox_A_01", "Obj_TBox_A_02"),
         "Obj_TBox_A_06": ("Obj_TBox_A_01", "Obj_TBox_A_02"),
         "Obj_TBox_A_01_NoBake": ("Obj_TBox_A_01_NoBake", "Obj_TBox_A_02_NoBake"),
         "Obj_TBox_A_02_NoBake": ("Obj_TBox_A_01_NoBake", "Obj_TBox_A_02_NoBake"),
         "Obj_TBox_A_06_NoBake": ("Obj_TBox_A_01_NoBake", "Obj_TBox_A_02_NoBake")}


def event_actor(item):
    """Chest-only actors (TBox_*: the chest gives them) as events name them:
    TBox_Rupee_Red -> Obj_Rupee_Red, Tbox_MagicJar_Large -> Obj_MagicJar_Large."""
    if item.lower().startswith("tbox_"):
        return "Obj_" + {"DekuNutBundle": "DekuNut"}.get(item[5:], item[5:])
    return item


def big(item):
    # A loose small key (Item_Dungeon_SmallKey_<Zone>) keeps the small chest.
    return item in L.ITEMS or item.startswith(("Item_Dungeon_BossKey_", "Item_Dungeon_KeyRing_"))


# ---------------------------------------------------------------- Banc

def split_actors(text):
    """(head, [actor block], tail) of a bcett YAML: the blocks of the first
    top-level list (Actors), each starting with '  - '."""
    m = re.search(r"(?m)^Actors:\n", text)
    start = m.end()
    end = re.search(r"(?m)^\S", text[start:])
    end = start + end.start() if end else len(text)
    body = text[start:end]
    cuts = [x.start() for x in re.finditer(r"(?m)^  - ", body)]
    blocks = [body[a:b] for a, b in zip(cuts, cuts[1:] + [len(body)])]
    return text[:start], blocks, text[end:]


def block_hash(b):
    m = re.search(r"(?m)^    Hash: !ul (\d+)", b)
    return m and m.group(1)


def translate(b):
    m = re.search(r"(?m)^    Translate:\n      - (\S+)\n      - (\S+)\n      - (\S+)", b)
    return m and [float(x) for x in m.groups()]


def set_dynamic(b, item, gyaml):
    """Chest block with Drop__DropActor = item and model gyaml."""
    lines = b.split("\n")
    first = lines[0][4:]  # after '  - '
    rest = lines[1:]
    if first.startswith("Dynamic:"):
        dyn, i = [], 0
        while i < len(rest) and rest[i].startswith("      "):
            dyn.append(rest[i])
            i += 1
        rest = rest[i:]
    else:
        dyn, rest = [], ["    " + first] + rest
    dyn = [d for d in dyn if not re.match(r"      Drop__(DropActor|CheckActor|DropActor_Substitute):", d)]
    dyn.append(f"      Drop__DropActor: {item}")
    dyn.sort(key=lambda d: d.split(":")[0])
    rest = [re.sub(r"^    Gyaml: \S+", f"    Gyaml: {gyaml}", r) for r in rest]
    return "\n".join(["  - Dynamic:"] + dyn + rest)


def room_index(blocks, pos):
    best = None
    for b in blocks:
        m = re.search(r"(?m)^      DefaultDungeonRoomIndex: (\d+)", b)
        p = translate(b)
        if m and p:
            d = math.dist(p, pos)
            if best is None or d < best[0]:
                best = (d, m.group(1))
    return best and best[1]


def board(blk, gyaml):
    """A shop's quantity board block showing `gyaml` (Shop_Board_Bundle_NN),
    or, for an item with none, put 100 m under the shop (it is linked from
    the shelf and the shopkeeper, so it stays)."""
    if gyaml:
        b, n = re.subn(r"(?m)^((?:  - |    )Gyaml: )Shop_Board_\S+$", rf"\g<1>{gyaml}", blk, count=1)
        assert n == 1
        return b
    m = re.search(r"(?m)^(    Translate:\n      - \S+\n      - )(\S+)$", blk)
    assert m, blk
    return blk[:m.start(2)] + f"{float(m.group(2)) - 100:.6f}" + blk[m.end(2):]


def shop_actor(item):
    if item.startswith("Shop_"):  # a game shelf moved to another shop
        return item
    return "Shop_Rando_" + item


def patch_banc(romfs, out, changes):
    """changes: Hash -> (loc, new item)."""
    files = {}
    # Quantity board of each game shelf (Shop_* -> Shop_Board_Bundle_NN).
    boards = {loc["item"]: loc.get("board") for loc, _ in changes.values() if loc["kind"] == "shop"}
    for h, (loc, _) in changes.items():
        for f in loc["files"]:
            files.setdefault(f, set()).add(h)
    done = set()
    for rel, hashes in sorted(files.items()):
        src = os.path.join(romfs, rel[len("romfs/"):-len(".zs")] + ".yml")
        head, blocks, tail = split_actors(open(src).read())
        for i, b in enumerate(blocks):
            h = block_hash(b)
            if h not in hashes:
                continue
            loc, item = changes[h]
            gyaml = re.search(r"(?m)Gyaml: (\S+)", b).group(1)
            shown = L.SHOWN_AS.get(item, item)
            if loc["kind"] == "skulltula":
                # Its drop (locations_skulltulas.py): an Obj_* actor; no
                # table, as the Gerudo guards that drop keys.
                obj = "Obj_Token_Gold" if item == "Item_Token_Gold" else event_actor(item)
                b2 = set_dynamic(b, obj, gyaml).replace(
                    f"      Drop__DropActor: {obj}", f"      Drop__DropActor: {obj}\n      Drop__DropTable: None")
            elif loc["kind"] == "shop":
                # The shelf becomes the shop actor of the item (shops.py).
                b2, n = re.subn(r"(?m)^((?:  - |    )Gyaml: )\S+$", rf"\g<1>{shop_actor(item)}", b, count=1)
                assert n == 1
                # Its quantity board shows the new shelf's, or goes away.
                for j, other in enumerate(blocks):
                    if block_hash(other) in loc.get("boards", ()):
                        blocks[j] = board(other, boards.get(item))
            elif loc["kind"] == "loose":
                # Small, whatever it holds: the size never tells the content.
                b2 = set_dynamic(b, shown, "Obj_TBox_A_01")
                if loc["dungeon"] and "DefaultDungeonRoomIndex" not in b2:
                    r = room_index(blocks, translate(b))
                    if r:
                        b2 = b2.replace("  - Dynamic:\n", f"  - Dynamic:\n      DefaultDungeonRoomIndex: {r}\n", 1)
            else:
                # The chest keeps its size (the user's choice); only A_06,
                # whose conditional keys are dropped, becomes the plain
                # chest of the same size.
                fam = SIZES.get(gyaml) if gyaml.startswith("Obj_TBox_A_06") else None
                b2 = set_dynamic(b, shown, fam[loc.get("size") == "big"] if fam else gyaml)
            blocks[i] = b2
            done.add(h)
        dst = os.path.join(out, rel[:-len(".zs")] + ".yml")
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        open(dst, "w").write(head + "".join(blocks) + tail)
    missing = set(changes) - done
    assert not missing, f"not found in Banc: {sorted(missing)[:5]}"
    return len(files)


# ---------------------------------------------------------------- Events

class Flows:
    def __init__(self, evdir):
        self.dir, self.docs = evdir, {}

    def get(self, name):
        if name not in self.docs:
            self.docs[name] = json.load(open(os.path.join(self.dir, name + ".json")))
        return self.docs[name]

    def variants(self, name):
        return [n for n in (name, name + ".110") if os.path.exists(os.path.join(self.dir, n + ".json"))]

    def write(self, out):
        d = os.path.join(out, "romfs/Event/EventFlow")
        os.makedirs(d, exist_ok=True)
        for name, doc in self.docs.items():
            json.dump(doc, open(os.path.join(d, name + ".bfevfl.json"), "w"), ensure_ascii=False, indent=1)
        return len(self.docs)


def events(doc):
    return {e["name"]: e for e in doc["flowchart"]["events"]}


def replace_isget(doc, swap):
    """IsGet.<old> -> IsGet.<new> for every old -> new in swap, in one pass
    (two locations of one flow can trade items)."""
    n = 0
    for e in doc["flowchart"]["events"]:
        p = e.get("params") or {}
        name = p.get("GameDataName")
        if isinstance(name, str) and name.startswith("IsGet.") and name[6:] in swap:
            p["GameDataName"] = f"IsGet.{swap[name[6:]]}"
            n += 1
    return n


def teach(doc, song):
    """Learning calls teach `song` (MelodyType), or nothing when None."""
    fc = doc["flowchart"]
    n = 0
    for e in fc["events"]:
        if e.get("type") != "subflow" or e.get("flowchart") != "Dm_SY_Ocarina" or e.get("entry_point") not in LEARN:
            continue
        n += 1
        if song is not None:
            if "MelodyType" in (e.get("params") or {}):
                e["params"]["MelodyType"] = MELODY[song]
            continue
        nxt = e.get("next")
        for k in list(e):
            if k not in ("name", "next"):
                del e[k]
        e.update(type="action", actor="EventSystemActor", action="EventWait",
                 params={"IsWaitEnd": True, "Frames": 1})
        if nxt is None:
            e.pop("next", None)
        for ep in fc["entry_points"].values():
            if e["name"] in ep.get("subflow_events", []):
                ep["subflow_events"].remove(e["name"])
    assert n, "no learning calls"
    return n


def patch_event(flows, loc, item, swaps):
    """Rewrite the location's item; record the IsGet swaps in swaps[flow]."""
    vanilla = loc["item"]
    item = event_actor(L.SHOWN_AS.get(item, item) if not loc.get("direct") else item)
    for name in flows.variants(loc["flow"]):
        evs = events(flows.get(name))
        for e in loc.get("events", [loc["event"]]):
            param = loc.get("event_params", {}).get(e, loc["param"])
            assert evs[e]["params"][param] == loc.get("event_items", {}).get(e, vanilla), (loc["id"], name, e)
            evs[e]["params"][param] = item
    # The flow's IsGet.<vanilla> checks follow the new item (none when the
    # flow has no such check: two scrubs of one flow give heart pieces).
    for g in [loc["flow"]] * bool(loc.get("isget")) + L.GATED.get(loc["id"], []):
        for name in flows.variants(g):
            assert swaps.setdefault(name, {}).setdefault(vanilla, item) == item, (loc["id"], name)
    if loc["category"] == "song":
        no_lesson(flows, loc)


def no_lesson(flows, loc):
    """Songs are items: the song location gives its item (the event's
    GetPouchContent) with no lesson, whatever it is."""
    for t in TEACH.get(loc["id"], [loc["flow"]]):
        for name in flows.variants(t):
            teach(flows.get(name), None)


# ---------------------------------------------------------------- Songs

def patch_songs(romfs, out):
    n = 0
    for song in MELODY:
        src = os.path.join(romfs, "Pack/Actor", song + ".pack.d")
        dst = os.path.join(out, "romfs/Pack/Actor", song + ".pack.d")
        for f in glob.glob(os.path.join(src, "**/*"), recursive=True):
            if os.path.isdir(f):
                continue
            rel = os.path.relpath(f, src)
            text = open(f).read()
            if "/ModelInfo/" in "/" + rel:
                model = "Item_Harp_Sheik" if song in SHEIK else "Item_Ocarina_Fairy"
                assert "FmdbName: Obj_Rupee" in text, f
                text = re.sub(r"(?m)^FmdbName: .*$", f"FmdbName: {model}", text)
                text = re.sub(r"(?m)^ModelProjectName: .*$", f"ModelProjectName: {model}", text)
            os.makedirs(os.path.dirname(os.path.join(dst, rel)), exist_ok=True)
            open(os.path.join(dst, rel), "w").write(text)
        n += 1
    return n


# ---------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("spoiler", help="fill.py spoiler JSON, or - for the vanilla placement")
    ap.add_argument("locations", nargs="+")
    ap.add_argument("--romfs", required=True)
    ap.add_argument("-o", "--out", required=True)
    ap.add_argument("--set", action="append", default=[], metavar="ID=ACTOR")
    a = ap.parse_args()

    locs = {}
    for path in a.locations:
        d = json.load(open(path))
        for l in d["locations"] if isinstance(d, dict) else d:
            locs[l["id"]] = dict(l, kind=l.get("kind", "chest"))
    place, vanilla = {}, []
    if a.spoiler != "-":
        spoiler = json.load(open(a.spoiler))
        place = {x["id"]: x["item"] for x in spoiler["locations"]}
        vanilla = spoiler.get("options", {}).get("vanilla", [])
    for s in a.set:
        lid, item = s.split("=", 1)
        assert lid in locs, lid
        place[lid] = item
    changes = {lid: it for lid, it in place.items() if it != locs[lid]["item"]}

    banc = {locs[lid]["hash"] if locs[lid]["kind"] in ("loose", "skulltula") else lid: (locs[lid], it)
            for lid, it in changes.items() if locs[lid]["kind"] in ("chest", "loose", "skulltula")}
    banc.update({h: (locs[lid], it) for lid, it in changes.items() if locs[lid]["kind"] == "shop"
                 for h in locs[lid]["hashes"]})
    flows = Flows(os.path.join(a.romfs, "Event/EventFlow"))
    swaps = {}
    for lid, it in changes.items():
        if locs[lid]["kind"] == "event":
            patch_event(flows, locs[lid], it, swaps)
    # Songs left where they are keep their lessons.
    for lid, l in locs.items():
        if l["kind"] == "event" and l["category"] == "song" and lid not in changes and "songs" not in vanilla:
            no_lesson(flows, l)
    for name, swap in swaps.items():
        replace_isget(flows.get(name), swap)
    nb = patch_banc(a.romfs, a.out, banc)
    nf = flows.write(a.out)
    ns = patch_songs(a.romfs, a.out)
    print(f"{len(changes)} locations changed: {nb} scenes, {nf} flows, {ns} songs with a model -> {a.out}")


if __name__ == "__main__":
    main()
