#!/usr/bin/env python3
"""Room-by-room dungeon logic: the N64 randomizer's regions on the remake's rooms.

  python3 -I regions.py --ootr OOTR_DIR --rooms ROOMS_DIR -o OUT_DIR

OOTR_DIR: fetch_ootr.sh. ROOMS_DIR: rooms.py (the remake's rooms,
links and locations). The room -> region table is rooms_ootr.py.

For each dungeon it writes OUT_DIR/<Dungeon>.json:
- regions: rooms, exits, locations and events, with the rules translated
  to logic.py's language (ootr.py);
- locations: every remake location of the dungeon -> its region(s) and
  rule, and the N64 location(s) it was matched with;
and checks, printing a report (also OUT_DIR/report.txt):
1. every remake location has a region, every N64 chest/token a remake one;
2. the matched N64 location's region holds the remake room (else the room
   table or the remake moved the chest);
3. every N64 exit inside the dungeon has a remake doorway between the two
   regions' rooms (rooms.py links or rooms_ootr.py passages);
4. the remake key doors are on N64 exits that need keys;
5. the vanilla dungeon can be finished: with every item from outside the
   dungeon, walking its regions and taking its own vanilla items as they
   are reached, all its locations are reached (both ages if the dungeon's
   access allows them).

Matching a remake location with an N64 one: the dungeon item, map,
compass, boss key and boss heart by kind, anywhere in the dungeon; the
rest (small keys, tokens, junk) by kind among the N64 locations of the
room's regions. When several remake and N64 locations of one kind share
the regions, each remake one takes all their rules (and): a rule may ask
too much, never too little.
"""
import argparse
import collections
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fill as A  # noqa: E402
import logic as L  # noqa: E402
import ootr as O  # noqa: E402
from rooms_ootr import DATA  # noqa: E402

AGES = ("child", "adult")
# Remake item -> N64 vanilla item (the dungeon items).
MAJOR = {
    "Item_Range_SlingShot": "Slingshot", "Item_Range_Bow": "Bow", "Item_Boomerang": "Boomerang",
    "Item_BombBag_Small": "Bomb Bag", "Item_Hammer": "Megaton Hammer", "Item_Longshot": "Progressive Hookshot",
    "Item_HoverBoot": "Hover Boots", "Item_GlassTruth": "Lens of Truth", "Item_HeavyBoot": "Iron Boots",
    "Item_Gauntlet_Gold": "Progressive Strength Upgrade", "Item_Arrow_Ice": "Ice Arrows",
}
UNIQUE = ("map", "compass", "boss_key", "boss_heart")


def kind_remake(l):
    it = l.get("item") or ""
    if l["kind"] == "skulltula":
        return "token"
    if it in MAJOR:
        return "major:" + MAJOR[it]
    if it.endswith("Heart_Container"):
        return "boss_heart"
    return {"small_key": "key", "boss_key": "boss_key"}.get(l["category"]) or (
        "map" if "Dungeon_Map" in it else "compass" if "Dungeon_Compass" in it else "junk")


def kind_n64(t, item, name):
    if t == "GS Token":
        return "token"
    if t == "BossHeart" or name.endswith(" Heart") and "Heart Container" in (item or "Heart Container"):
        return "boss_heart"
    if t == "Freestanding" and (item or "").startswith("Small Key ("):
        return "key"
    if t != "Chest":
        return None
    if item in MAJOR.values():
        return "major:" + item
    for pre, k in (("Map", "map"), ("Compass", "compass"), ("Boss Key", "boss_key"), ("Small Key", "key")):
        if item.startswith(pre + " ("):
            return k
    return "junk"


class Dungeon:
    def __init__(self, ootr_dir, rooms_dir, zone):
        self.zone = zone
        self.name = next(k for k, v in O.ZONE.items() if v == zone)
        self.data = DATA[zone]
        helpers = O.read_json(os.path.join(ootr_dir, "LogicHelpers.json"))
        own = O.read_json(os.path.join(ootr_dir, self.name + ".json"))
        bosses = {r["region_name"]: r for r in O.read_json(os.path.join(ootr_dir, "Bosses.json"))}
        regions = {r["region_name"]: r for r in own}
        todo = [t for r in own for t in (r.get("exits") or {})]
        while todo:  # the boss rooms (and Ganon's tower) from Bosses.json
            t = todo.pop()
            if t in bosses and t not in regions and "Blue Warp" not in t:
                regions[t] = bosses[t]
                todo += list(bosses[t].get("exits") or {})
        self.raw = regions
        self.ll = O.read_locations(os.path.join(ootr_dir, "LocationList.py.txt"))
        tr = O.Translator(helpers, zone)
        self.regions = {}
        for name, r in regions.items():
            ex = {t: tr(rule) for t, rule in (r.get("exits") or {}).items() if t in regions}
            self.regions[name] = {
                "exits": ex,
                "locations": {k: tr(v) for k, v in (r.get("locations") or {}).items()},
                "events": {O.event(k): tr(v) for k, v in (r.get("events") or {}).items()},
            }
        for (a, b), (rule, _why) in (self.data.get("exits") or {}).items():
            a, b = self.full(a), self.full(b)
            if rule is None:
                self.regions[a]["exits"].pop(b, None)
            else:
                self.regions[a]["exits"][b] = rule
        # Silver rupee puzzles: every rupee of the puzzle, each where it is.
        silver = collections.defaultdict(list)
        for reg, r in self.regions.items():
            for loc, rule in r["locations"].items():
                t, _s, _f, item = self.ll.get(loc, ("?", None, None, None))
                if t == "SilverRupee":
                    silver[item[len("Silver Rupee ("):-1]].append((reg, rule))
        self.silver = {}
        for puzzle, rupees in silver.items():
            ev = O.silver_event(puzzle.replace(" ", "_"))
            self.silver[ev] = rupees
            self.regions[own[0]["region_name"]]["events"][ev] = " and ".join(
                f"({O.at_event(reg)} and ({rule}))" for reg, rule in rupees)
        self.assumed = sorted(tr.assumed)
        self.unknown = sorted(tr.unknown)
        self.entry = own[0]["region_name"]  # each OoTR dungeon file starts with its entrance
        self.remake = json.load(open(os.path.join(rooms_dir, zone + ".json")))
        # navmesh.py's links (next to rooms/; none if it was not run).
        nav = os.path.join(os.path.dirname(os.path.normpath(rooms_dir)), "navmesh", zone + ".json")
        self.navmesh = [tuple(x) for x in json.load(open(nav))["links"]] if os.path.exists(nav) else []
        self.room_regions = {int(k): [self.full(x) for x in (v if isinstance(v, list) else [v])]
                             for k, v in self.data["rooms"].items()}

    def possible(self, rule):
        """False when no item set and no age can pass it (settings off)."""
        have = set(L.ITEMS.values()) | set(L.EVENTS) | {w for w in re.findall(r"\w+", rule)}
        f = A.compile_expr(rule)
        return any(f(have, a, lambda n: True) for a in AGES)

    def full(self, short):
        if short in self.raw:
            return short
        name = f"{self.name} {short}"
        if name not in self.raw:
            raise KeyError(f"{self.zone}: no region {short!r}")
        return name

    # ------------------------------------------------------------------
    def n64_locations(self):
        out = {}
        for reg, r in self.regions.items():
            for loc, rule in r["locations"].items():
                t, _scene, _flag, item = self.ll.get(loc, ("?", None, None, None))
                k = kind_n64(t, item, loc)
                if k:
                    out[loc] = {"region": reg, "rule": rule, "kind": k, "item": item}
        return out

    def match(self):
        n64 = self.n64_locations()
        used = set()
        out = {}
        locs = [(r["id"], l) for r in self.remake["rooms"] for l in r["locations"] if l["kind"] != "event"]
        # 0. by hand (rooms_ootr.py "locations")
        for (room, k), (name, rule, _why) in (self.data.get("locations") or {}).items():
            for r2, l in locs:
                if r2 == room and kind_remake(l) == k and l["id"] not in out:
                    if name:
                        name = name if name in n64 else f"{self.name} {name}"
                        used.add(name)
                    out[l["id"]] = {"room": room, "kind": k, "n64": [name] if name else [], "how": "by_hand",
                                    "regions": list(self.room_regions.get(room, ())), "rule": rule}
        # 0b. another scene's locations reached from a room (rooms_ootr "outside")
        for lid, (room, name, _why) in (self.data.get("outside") or {}).items():
            name = f"{self.name} {name}"
            assert name in n64, name
            used.add(name)
            out[lid] = {"room": room, "kind": "outside", "n64": [name], "how": "by_hand",
                        "regions": list(self.room_regions.get(room, ())), "rule": None}
        # 1. dungeon-wide by unique kind
        for room, l in locs:
            k = kind_remake(l)
            if l["id"] in out:
                continue
            if k in UNIQUE or k.startswith("major:"):
                c = [n for n, x in n64.items() if x["kind"] == k and n not in used]
                if c:
                    used.add(c[0])
                    out[l["id"]] = {"room": room, "kind": k, "n64": [c[0]], "how": "unique"}
        # 2. by kind within the room's regions
        groups = collections.defaultdict(list)
        for room, l in locs:
            if l["id"] in out:
                continue
            regs = tuple(self.room_regions.get(room, ()))
            groups[(regs, kind_remake(l))].append((room, l))
        for (regs, k), members in groups.items():
            c = [n for n, x in n64.items() if x["kind"] == k and x["region"] in regs and n not in used]
            used.update(c)
            how = "room" if len(c) == len(members) == 1 else "group" if c else "unmatched"
            for room, l in members:
                out[l["id"]] = {"room": room, "kind": k, "n64": c, "how": how,
                                "regions": list(regs)}
        self.n64 = n64
        self.unmatched_n64 = sorted(n for n, x in n64.items() if n not in used and x["kind"] != "junk")
        self.locs = out
        return out

    def location_needs(self, lid):
        """(regions, local rule): reach every region and pass the rule."""
        m = self.locs[lid]
        if m["how"] == "unique":
            n = self.n64[m["n64"][0]]
            return [n["region"]], n["rule"]
        if m["how"] == "by_hand":
            regs = sorted(set(m["regions"]) | {self.n64[n]["region"] for n in m["n64"]})
            return regs, m["rule"] or " and ".join(f"({self.n64[n]['rule']})" for n in m["n64"]) or "True"
        regs = m.get("regions") or []
        regs = sorted(set(regs) | {self.n64[n]["region"] for n in m["n64"]})
        rule = " and ".join(f"({self.n64[n]['rule']})" for n in m["n64"]) or "True"
        return regs, rule

    # ------------------------------------------------------------------
    def reach(self, have, ages):
        """Fixpoint: (region, age) reached and events, from the entry."""
        have = set(have)
        at = {a: set() for a in ages}
        for a in ages:
            at[a].add(self.entry)
        comp = {}

        def ok(rule, age):
            f = comp.get(rule)
            if f is None:
                f = comp[rule] = A.compile_expr(rule)
            extra = {O.at_event(r) for r in at[age]}
            h = have | extra
            return f(h, age, lambda name: macro(name, h, age))

        def macro(name, h, age):
            f = mcomp.get(name)
            if f is None:
                f = mcomp[name] = A.compile_expr(L.MACROS[name])
            return f(h, age, lambda n2: macro(n2, h, age))

        mcomp = {}
        changed = True
        while changed:
            changed = False
            for a in ages:
                for reg in list(at[a]):
                    r = self.regions[reg]
                    for ev, rule in r["events"].items():
                        if ev not in have and ok(rule, a):
                            have.add(ev)
                            changed = True
                    for t, rule in r["exits"].items():
                        if t not in at[a] and ok(rule, a):
                            at[a].add(t)
                            changed = True
        return at, have, ok

    def reachable_locations(self, have, ages):
        at, have2, ok = self.reach(have, ages)
        got = set()
        for lid in self.locs:
            regs, rule = self.location_needs(lid)
            for a in ages:
                if all(r in at[a] for r in regs) and ok(rule, a):
                    got.add(lid)
                    break
        return got, at, have2


# ----------------------------------------------------------------------
def logic_name(remake_item, zone):
    if remake_item in L.ITEMS:
        return L.ITEMS[remake_item]
    return None


def all_outside_items(zone):
    """Every logic item and event, as if the rest of the game was done."""
    have = set(L.ITEMS.values()) | set(L.EVENTS)
    have |= {f"Keys_{z}" for z in L.KEY_RING} | {f"BossKey_{z}" for z in L.KEY_RING} | {"BossKey_InsideGanonCastle"}
    return have


def check_vanilla(d):
    """Take out the dungeon's own items, walk it picking them up."""
    have = all_outside_items(d.zone)
    own = {}
    for r in d.remake["rooms"]:
        for l in r["locations"]:
            if l["id"] not in d.locs:
                continue
            name = logic_name(l.get("item"), d.zone)
            if l["category"] == "small_key":
                name = f"Keys_{d.zone}"
            elif l["category"] == "boss_key":
                name = f"BossKey_{d.zone}"
            if name:
                own.setdefault(name, []).append(l["id"])
    have -= set(own)
    if d.zone not in L.KEY_RING:
        have.add(f"Keys_{d.zone}")
    if not any(l["category"] == "boss_key" for r in d.remake["rooms"] for l in r["locations"]):
        have.add(f"BossKey_{d.zone}")
    access = L.DUNGEONS[d.zone][1]
    f = A.compile_expr(access)
    full = set(L.ITEMS.values()) | set(L.EVENTS)

    def macro(name, h, age):
        return A.compile_expr(L.MACROS[name])(h, age, lambda n: macro(n, h, age))

    ages = tuple(a for a in AGES if f(full, a, lambda n, a=a: macro(n, full, a)))
    while True:
        got, at, _ = d.reachable_locations(have, ages)
        new = {name for name, ids in own.items() if name not in have and any(i in got for i in ids)}
        if not new:
            break
        have |= new
    missing = sorted(set(d.locs) - got)
    return ages, missing, sorted(set(own) - have), at


def check_exits(d):
    links = {tuple(sorted(l["rooms"])): l["kind"] for l in d.remake["links"]}
    for a, b, _why in d.data.get("passages", []):
        links.setdefault(tuple(sorted((a, b))), "passage")
    rooms_of = collections.defaultdict(set)
    for room, regs in d.room_regions.items():
        for r in regs:
            rooms_of[r].add(room)
    for reg, rooms in (d.data.get("areas") or {}).items():
        rooms_of[d.full(reg)].update(rooms)
    bad, ok = [], collections.Counter()
    for a, r in d.regions.items():
        for b, rule in r["exits"].items():
            if a == b or not d.possible(rule):
                continue
            ra, rb = rooms_of.get(a, set()), rooms_of.get(b, set())
            if not ra or not rb:
                bad.append(f"{a} -> {b}: {'no room' if not ra else ''} {'no target room' if not rb else ''}")
                continue
            kinds = {links[tuple(sorted((x, y)))] for x in ra for y in rb if tuple(sorted((x, y))) in links}
            if ra & rb:
                ok["same room"] += 1
            elif kinds - {"passage"}:
                ok["Banc link"] += 1
            elif kinds:
                ok["link by hand"] += 1
            else:
                bad.append(f"{a} {sorted(ra)} -> {b} {sorted(rb)}: no link in the remake")
    # key doors
    region = {room: regs for room, regs in d.room_regions.items()}
    keys = []
    modeled = 0
    for (x, y), kind in links.items():
        if kind != "key_door":
            continue
        rx, ry = region.get(x, []), region.get(y, [])
        need = [(a, b) for a in rx for b in ry for (a, b) in ((a, b), (b, a))
                if b in d.regions.get(a, {}).get("exits", {}) and "Keys_" in d.regions[a]["exits"][b]]
        same = set(rx) & set(ry)
        if need:
            modeled += 1
        else:
            keys.append(f"key door {x}-{y} ({', '.join(rx)} / {', '.join(ry)})"
                        + (": same region" if same else ": the N64 exit asks no key"))
    return ok, bad, keys, modeled


def key_doors(d):
    """The remake's small key doors on its room graph (rooms.py), and the
    keys each room asks. A door joins the rooms of its locks and of the
    entrance boxes it touches (rooms_ootr "key_doors" where those miss a
    side). The player may open every other door reachable without a door
    first, so that door asks for one more key than those: no order of
    opening can leave the player stuck. A room asks for the most of the
    doors it is behind (rooms off the graph: every key).
    A door with an "approach" (rooms.py: an item blocks the lock, e.g.
    hammer pillars) lists it, and each door the other doors it counts
    ("before"), so fill.py can drop one whose approach item is only
    behind the door itself (a known placement, the vanilla check).
    Navmesh links (navmesh.py) inside one door's rooms put those rooms on
    the same side (its entrance boxes may touch three rooms).
    Returns (doors, room -> keys, rooms off the graph, room graph: room ->
    rooms reached without a key door) or None when the
    doors are inside one room (then N64's own key counts are used)."""
    doors, approach = [], []
    for x in d.remake["locked_doors"]:
        if x["kind"] != "small_key":
            continue
        rooms = set(x["rooms"] or ()) | set(x["lock_rooms"]) | {r for r, dist in x["nearest"] if dist < 2}
        if len(rooms) < 2:
            key = (x["lock_rooms"][0], *(round(v) for v in x["pos"]))
            if key not in (d.data.get("key_doors") or {}):
                return None
            rooms = set(d.data["key_doors"][key][0])
        doors.append(frozenset(rooms))
        approach.append(x.get("approach"))
    if not doors:
        return [], {}, [], {}
    # The room graph: Banc doorways and key doors both ways, the hand
    # passages (rooms_ootr) in the direction(s) of their N64 exits (a drop
    # is one-way). A passage with no N64 exit either way: both ways.
    arcs = collections.defaultdict(set)
    def n64_ways(a, b):
        ra, rb = set(d.room_regions.get(a, ())), set(d.room_regions.get(b, ()))
        ab = bool(ra & rb) or any(t in rb and d.possible(rule) for x in ra for t, rule in d.regions[x]["exits"].items())
        ba = bool(ra & rb) or any(t in ra and d.possible(rule) for x in rb for t, rule in d.regions[x]["exits"].items())
        return ab, ba

    d.near_checked = []
    for l in d.remake["links"]:
        a, b = l["rooms"]
        if l["kind"] == "near":
            # A short gap between entrance boxes: kept only where N64's
            # regions agree (same region, or an exit), in those directions.
            ab, ba = n64_ways(a, b)
            d.near_checked.append((a, b, ab, ba))
            if ab:
                arcs[a].add(b)
            if ba:
                arcs[b].add(a)
        elif l["kind"] != "key_door":
            arcs[a].add(b)
            arcs[b].add(a)
    for a, b, _ in d.data.get("passages", []):
        if any({a, b} <= dr for dr in doors):
            continue
        ab, ba = n64_ways(a, b)
        if ab or not ba:
            arcs[a].add(b)
        if ba or not ab:
            arcs[b].add(a)
    for a, b in d.navmesh:
        if any({a, b} <= dr and len(dr) > 2 for dr in doors):
            arcs[a].add(b)
            arcs[b].add(a)
    rooms = {r["id"] for r in d.remake["rooms"] if r["id"] >= 0}

    def reach(skip):
        seen, todo = {0}, [0]
        while todo:
            r = todo.pop()
            nxt = set(arcs[r])
            for dr in doors:
                if dr != skip and r in dr:
                    nxt |= dr
            for t in nxt - seen:
                seen.add(t)
                todo.append(t)
        return seen

    full = reach(None)
    gate = {}
    out = []
    for i, dr in enumerate(doors):
        seen = reach(dr)
        before = [j for j, e in enumerate(doors) if e != dr and e & seen]
        need = len(before) + 1
        far = sorted(full - seen)
        out.append({"rooms": sorted(dr), "keys": need, "behind": far, "before": before, "approach": approach[i]})
        for r in far:
            gate[r] = max(gate.get(r, 0), need)
    off = sorted(rooms - full)
    for r in off:
        gate[r] = len(doors)
    graph = {str(r): sorted(arcs[r]) for r in sorted(rooms) if arcs[r]}
    return out, gate, off, graph


def run(ootr_dir, rooms_dir, out_dir):
    os.makedirs(out_dir, exist_ok=True)
    report, table = [], []
    total_bad = 0
    for zone in DATA:
        d = Dungeon(ootr_dir, rooms_dir, zone)
        d.match()
        hows = collections.Counter(m["how"] for m in d.locs.values())
        moved = []
        for lid, m in d.locs.items():
            if m["how"] == "unique":
                reg = d.n64[m["n64"][0]]["region"]
                if m["room"] in d.room_regions and reg not in d.room_regions[m["room"]]:
                    moved.append(f"room {m['room']} ({m['kind']}): N64 {reg[len(d.name) + 1:] or reg}")
        nolocs = sorted({m["room"] for m in d.locs.values() if m["room"] not in d.room_regions})
        ok, bad, keys, modeled = check_exits(d)
        ages, missing, not_got, _ = check_vanilla(d)
        report.append(f"== {zone}: {len(d.regions)} regions, {len(d.locs)} locations {dict(hows)}")
        if nolocs:
            report.append(f"   rooms with locations and no region: {nolocs}")
        if d.unmatched_n64:
            report.append(f"   N64 with no remake match: {len(d.unmatched_n64)} "
                          f"({', '.join(n[len(d.name) + 1:] for n in d.unmatched_n64)})")
        for x in moved:
            report.append(f"   moved: {x}")
        report.append(f"   N64 exits with a remake link: {sum(ok.values())}/{sum(ok.values()) + len(bad)} "
                      f"{dict(ok)}")
        for x in bad:
            report.append(f"     missing: {x}")
        for x in keys:
            report.append(f"   {x}")
        nkeys = sum(1 for r in d.remake["rooms"] for l in r["locations"] if l["category"] == "small_key")
        ndoors = sum(1 for x in d.remake["locked_doors"] if x["kind"] == "small_key")
        if nkeys or ndoors:
            loose = ndoors - nkeys if ndoors > nkeys else 0
            report.append(f"   keys {nkeys}, key doors {ndoors}"
                          + (f" ({loose} fixed loose key, outside the randomizer)" if loose else
                             "" if nkeys == ndoors else "  (different)"))
        kd = key_doors(d)
        if kd is None:
            report.append("   keys: doors inside a room, N64 counts")
        elif kd[0]:
            report.append("   key doors: " + ", ".join(f"{'-'.join(map(str, x['rooms']))} asks {x['keys']}"
                                                         for x in kd[0])
                          + (f"; rooms outside the graph (ask for all): {kd[2]}" if kd[2] else ""))
        if getattr(d, "near_checked", None):
            report.append("   near links (gaps < 6 between entrances): " + ", ".join(
                f"{p}-{q} " + ("N64 yes" if ab and ba else f"N64 {p}->{q}" if ab else f"N64 {q}->{p}" if ba
                               else "N64 no: dropped") for p, q, ab, ba in d.near_checked))
        report.append(f"   vanilla ({'/'.join(ages)}): {len(d.locs) - len(missing)}/{len(d.locs)} reachable"
                      + (f", not taken: {not_got}" if not_got else ""))
        for lid in missing:
            m = d.locs[lid]
            report.append(f"     not reachable: room {m['room']} {m['kind']} {d.location_needs(lid)}")
        total_bad += len(missing) + len(nolocs)
        table.append(f"== {zone}")
        for lid, m in sorted(d.locs.items(), key=lambda x: (x[1]["room"], x[1]["kind"])):
            regs, rule = d.location_needs(lid)
            short = [r[len(d.name) + 1:] if r.startswith(d.name + " ") else r for r in regs]
            n64 = [n[len(d.name) + 1:] if n.startswith(d.name + " ") else n for n in m["n64"]]
            table.append(f"  room {m['room']:3} {m['kind']:28} {m['how']:15} {' + '.join(short):45} "
                         f"N64: {', '.join(n64) or '-'}")
        # Silver rupees: the remake's (rooms.py gimmick silver_rupee) in
        # the rooms of the N64 rupees' regions.
        for ev, rupees in sorted(d.silver.items()):
            regs = sorted({reg for reg, _ in rupees})
            rooms = sorted({rm for rm, rr in d.room_regions.items() if set(rr) & set(regs)})
            n = sum(r["gimmicks"].get("silver_rupee", 0) for r in d.remake["rooms"] if r["id"] in rooms)
            report.append(f"   silver rupees {ev[10:]}: N64 {len(rupees)}, remake {n} in rooms {rooms}"
                          + ("" if n >= len(rupees) else "  (MISSING)"))
        out = {
            "dungeon": zone, "ootr_name": d.name, "entry": d.entry,
            # Remake key doors, and how many of them are on an N64 exit
            # that asks for keys (fill.py counts the others as unknown).
            "key_doors": ndoors, "key_doors_on_n64": modeled,
            # Room -> small keys it asks (key_doors()); null: N64's counts.
            "room_keys": None if kd is None else {str(r): n for r, n in sorted(kd[1].items())},
            "doors": None if kd is None else kd[0],
            "graph": None if kd is None else kd[3],
            "regions": {n: {"rooms": sorted(rm for rm, regs in d.room_regions.items() if n in regs), **r}
                        for n, r in d.regions.items()},
            "locations": {lid: {**m, "needs": d.location_needs(lid)} for lid, m in d.locs.items()},
            "fixed_keys": sorted(lid for lid in d.locs if lid.startswith("loose_key.")),
            "assumed": d.assumed, "unknown": d.unknown,
        }
        json.dump(out, open(os.path.join(out_dir, zone + ".json"), "w"), ensure_ascii=False, indent=1)
    text = "\n".join(report)
    open(os.path.join(out_dir, "report.txt"), "w").write(text + "\n\n" + "\n".join(table) + "\n")
    print(text)
    return total_bad


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--ootr", required=True)
    ap.add_argument("--rooms", required=True)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()
    sys.exit(1 if run(a.ootr, a.rooms, a.out) else 0)


if __name__ == "__main__":
    main()
