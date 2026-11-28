"""Reachability with the randomizer logic (logic.py) and an assumed fill.

  python3 -I fill.py LOCATIONS...                 # check the vanilla game
  python3 -I fill.py LOCATIONS... --seed N -o OUT # place the items, write the spoiler

LOCATIONS: locations_chests.json (locations_chests.py),
locations_events.json (event gifts and loose items, locations_events.py),
locations_shops.json and locations_skulltulas.json. The vanilla check walks the game with every
location holding its original item and fails if the goal is not reached or
if a progression item's location has no rule. The fill shuffles the
progression items (logic.ITEMS, the small keys as SmallKey_<Zone>#n or
key rings KeyRing_<Zone> (--keys), the boss keys as BossKey_<Zone>)
among the locations that have a rule,
with assumed fill: each item goes where it is reachable with every item not
placed yet, so the seed can always be finished. Other contents (rupees,
maps, compasses, hearts...) are shuffled among the remaining locations.
Dungeon items are written as their per-dungeon actor (logic.dungeon_actor).

Dungeons: regions.py's output (--regions) gives every dungeon location
the regions it needs (reached by each age, as N64's exits say) and the keys
of the remake's key doors in front of its room: one more than the other
doors the player can open first, so no order of opening leaves the player
stuck. The vanilla check instead opens the doors by a search (some order
must finish the game); the loose keys the game leaves on the floor stay and
count.
"""

import argparse
import collections
import json
import os
import random
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import logic as L  # noqa: E402
from locations_chests import category as chest_category  # noqa: E402

AGES = ("child", "adult")
DEFAULT_ROOMS = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                              "../../../salidas/randomizer/regions"))
WORDS = {"and", "or", "not", "True"}


def compile_expr(expr, macros=L.MACROS):
    """Expression -> function(have, age) -> bool."""

    def name(m):
        w = m.group(0)
        if w in WORDS:
            return w
        if w in AGES:
            return f"(age == {w!r})"
        if re.fullmatch(r"Tokens\d+", w):
            return f"(tokens(have) >= {int(w[6:])})"
        k = re.fullmatch(r"SmallKeys(\d+)_(\w+)", w)
        if k:
            return f"(keys(have, {k.group(2)!r}) >= {int(k.group(1))})"
        k = re.fullmatch(r"(Keys_[A-Za-z]+)_\d+", w)  # N64's key count (ootr.py)
        if k:
            w = k.group(1)
        if w in L.SONGS:
            return f"(({w!r} in have) and m('Ocarina'))"
        if w in macros:
            return f"m({w!r})"
        return f"({w!r} in have)"

    code = re.sub(r"[A-Za-z_]\w*", name, expr)
    return eval(f"lambda have, age, m: {code}", {"tokens": tokens, "keys": keys})  # our own data, not input


def tokens(have):
    return sum(1 for x in have if x.startswith(TOKEN))


TOKEN = "Token#"  # Token#001...: the gold tokens as logic items (they count)


def keys(have, zone):
    """Small keys of a dungeon the player holds: its key ring gives all the
    shuffled ones, each loose key (SmallKey_<Zone>#n) one."""
    ring = L.KEY_RING.get(zone, 0) if f"KeyRing_{zone}" in have else 0
    return ring + sum(1 for x in have if x.startswith(f"SmallKey_{zone}#"))


KEY_MODES = ("loose", "dungeon", "ring")


def load_rooms(path):
    """regions.py's output: zone -> its regions, exits and locations."""
    out = {}
    for name in sorted(os.listdir(path)):
        if name.endswith(".json"):
            d = json.load(open(os.path.join(path, name)))
            out[d["dungeon"]] = d
    return out


def region_event(region, age):
    """The event "region reached as child/adult" (same name as ootr.at_event)."""
    return "R_" + re.sub(r"\W", "", region.replace(" ", "_")) + "_" + age


def possible(rule):
    """False when nothing can pass the rule (a trick, a setting off)."""
    have = set(re.findall(r"[A-Za-z_]\w*", rule))
    f = compile_expr(rule, {})
    return any(f(have, a, lambda n: True) for a in AGES)


def key_items(locs, fixed=frozenset(), mode="loose"):
    """Location id -> the key item its vanilla key becomes: a loose key
    SmallKey_<Zone>#<n> (also every vanilla one: it stays and counts), or
    with key rings the first small key spot of a dungeon (by id) holds its
    ring (KeyRing_<Zone>) and the others None (junk); a boss key spot
    BossKey_<Zone>."""
    out, n = {}, {}
    for l in sorted(locs, key=lambda l: l["id"]):
        if not l["random"]:
            continue
        if l["category"] == "small_key":
            z = l["zone"]
            n[z] = n.get(z, 0) + 1
            if mode == "ring" and l["id"] not in fixed:
                out[l["id"]] = f"KeyRing_{z}" if n[z] == 1 else None
            else:
                out[l["id"]] = f"SmallKey_{z}#{n[z]}"
        elif l["category"] == "boss_key":
            out[l["id"]] = f"BossKey_{l['zone']}"
    assert not n or n == L.KEY_RING, n
    return out


def key_actor(name):
    kind, zone = name.split("#")[0].split("_")[:2]
    return L.dungeon_actor(f"Item_Dungeon_{kind}", zone)


class Logic:
    def __init__(self, locs, fixed=frozenset(), rooms=None, key_mode="loose", known=None):
        """`fixed`: ids kept vanilla (their items stay and count, the keys
        too). `rooms`: load_rooms(), the room-by-room logic of the dungeons;
        without it every location of a dungeon asks for all its keys.
        key_mode: loose (each small key an item, anywhere), dungeon (each
        in its own dungeon) or ring (one key ring per dungeon).
        `known`: location -> item of a whole placement (the vanilla check):
        its key doors are opened by check_vanilla's search (Room_ and Open_
        tokens) instead of asking for keys."""
        assert key_mode in KEY_MODES, key_mode
        self.fixed = set(fixed)
        self.key_mode = key_mode
        self.known = known
        rooms = rooms or {}
        self.rooms = rooms
        self.locs = {l["id"]: l for l in locs if l["random"] and l["category"] != "reward"}
        keyed = key_items(locs, self.fixed, key_mode)
        self.spare = {lid for lid, k in keyed.items() if k is None}
        self.keys = {lid: k for lid, k in keyed.items() if k}
        # The loose keys the game leaves on the floor (not shuffled).
        self.floor = {lid: f"SmallKey_{z}#suelta{i}" for z, d in rooms.items()
                      for i, lid in enumerate(d.get("fixed_keys", []), 1)}
        self.fixed |= set(self.floor)
        skull = sorted(lid for lid, l in self.locs.items() if l["kind"] == "skulltula")
        self.tokens = {lid: f"{TOKEN}{i:03}" for i, lid in enumerate(skull, 1)}
        names = set(self.keys.values()) | set(self.floor.values())
        # Keys_<Zone> (dungeons without room logic): all its keys.
        src = dict(L.MACROS)
        for zone in L.DUNGEONS:
            n = sum(1 for k in names if k.startswith(f"SmallKey_{zone}#")) + L.KEY_RING.get(zone, 0) * (
                f"KeyRing_{zone}" in names)
            src[f"Keys_{zone}"] = f"SmallKeys{n}_{zone}" if n else "True"
        self.macros = {k: compile_expr(v, src) for k, v in src.items()}
        c = lambda e: compile_expr(e, src)  # noqa: E731

        def boss(zone):
            return f"BossKey_{zone}" if f"BossKey_{zone}" in names else "True"

        ev_src = dict(L.EVENTS)
        for zone, (_, access, _, clear) in L.DUNGEONS.items():
            ev_src[zone + "Clear"] = f"({access}) and ({clear}) and Keys_{zone} and {boss(zone)}"
        room_rules = {}
        for zone, d in rooms.items():
            new_ev, new_loc = self.room_logic(zone, d)
            for k, v in new_ev.items():
                ev_src[k] = v
            room_rules.update(new_loc)
        self.events = {k: c(v) for k, v in ev_src.items()}
        self.goal = c(L.GOAL)
        self.rules = {}
        for lid, (zone, _rule) in room_rules.items():
            if lid in self.floor:
                self.rules[lid] = c(_rule)
        for lid, l in self.locs.items():
            if lid in room_rules and not l["dungeon"]:  # another scene's, from a room (the Colossus hands)
                self.rules[lid] = c(room_rules[lid][1])
            elif lid in L.RULES:
                rule = L.RULES[lid]
                # A song left as in the game keeps its lesson, played on
                # an ocarina (whichever one the shuffle gave).
                if lid in self.fixed and l["category"] == "song":
                    rule = f"({rule}) and Ocarina"
                self.rules[lid] = c(rule)
            elif l["kind"] == "skulltula" and not l["dungeon"]:
                self.rules[lid] = c(" or ".join(f"({L.SKULLTULA_RULES[a]})" for a in l["ages"]))
            elif lid in room_rules:
                self.rules[lid] = c(room_rules[lid][1])
            elif l["dungeon"]:
                vanilla, access, early, clear = L.DUNGEONS[l["zone"]]
                need = early if l["item"] == vanilla else clear
                last = boss(l["zone"]) if l["item"] == "Obj_Heart_Container" else "True"
                self.rules[lid] = c(f"({access}) and ({need}) and Keys_{l['zone']} and {last}")
        unknown = set(L.RULES) - set(self.locs)
        assert not unknown, f"rules for unknown locations: {sorted(unknown)}"

    def open_rooms(self, have):
        """Room_<zone>_<r> for the rooms reached through the doors opened
        (Open_<zone>_<i> in have), for check_vanilla's search."""
        out = set()
        for zone, d in self.rooms.items():
            if d.get("room_keys") is None or not d.get("doors"):
                continue
            doors = d["doors"] or []
            opened = [set(x["rooms"]) for i, x in enumerate(doors) if f"Open_{zone}_{i}" in have]
            graph = {int(k): v for k, v in (d.get("graph") or {}).items()}
            seen, todo = {0}, [0]
            while todo:
                r = todo.pop()
                nxt = set(graph.get(r, ()))
                for dr in opened:
                    if r in dr:
                        nxt |= dr
                for t in nxt - seen:
                    seen.add(t)
                    todo.append(t)
            if len(opened) == len(doors):  # rooms off the graph: all doors open
                seen |= {int(r) for r, n in d["room_keys"].items() if n == len(doors)}
            out |= {f"Room_{zone}_{r}" for r in seen}
        return out

    def openable(self, have):
        """Doors whose lock the player stands at with a key to spare."""
        out = []
        for zone, d in self.rooms.items():
            if d.get("room_keys") is None or not d.get("doors"):
                continue
            doors = d["doors"] or []
            spent = sum(1 for i in range(len(doors)) if f"Open_{zone}_{i}" in have)
            if keys(have, zone) <= spent:
                continue
            for i, x in enumerate(doors):
                if f"Open_{zone}_{i}" in have or not any(f"Room_{zone}_{r}" in have for r in x["rooms"]):
                    continue
                if x.get("approach") and not self.test(compile_expr(x["approach"]), have):
                    continue
                out.append(f"Open_{zone}_{i}")
        return out

    def room_logic(self, zone, d):
        """Events (each region reached by each age, the dungeon's own events,
        its Clear) and location rules from regions.py's data. Small keys:
        each room asks for its room_keys (the remake's doors); a dungeon
        whose doors are inside one room keeps N64's counts."""
        access = L.ROOM_ACCESS.get(zone, L.DUNGEONS[zone][1])
        R = region_event
        room_keys = d.get("room_keys")
        total = d.get("key_doors", 0)
        search = bool(room_keys is not None and self.known is not None and d.get("doors"))

        def gate(rooms):
            """Keys to ask in the rooms (the most of them)."""
            if room_keys is None:
                return "True"
            if search:  # check_vanilla opens the doors itself
                return " and ".join(f"Room_{zone}_{r}" for r in rooms if r >= 0) or "True"
            n = max([room_keys.get(str(r), 0) for r in rooms] or [0])
            return f"SmallKeys{n}_{zone}" if n else "True"

        def region_gate(reg):
            return gate(d["regions"][reg]["rooms"])

        def tx(rule):
            rule = re.sub(r"\bAt_(\w+)", lambda m: f"(((R_{m.group(1)}_child and child) or "
                          f"(R_{m.group(1)}_adult and adult)) and {at_gate.get(m.group(1), 'True')})", rule)
            if room_keys is None:
                rule = re.sub(rf"\bKeys_{zone}_(\d+)\b", rf"SmallKeys\1_{zone}", rule)
                rule = re.sub(rf"\bKeys_{zone}\b", f"SmallKeys{total}_{zone}", rule)
            else:  # the rooms' doors ask for them
                rule = re.sub(rf"\bKeys_{zone}(_\d+)?\b", "True", rule)
            return rule

        at_gate = {R(reg, "x")[2:-2]: region_gate(reg) for reg in d["regions"]}

        def here(reg):
            return f"(({R(reg, 'child')} and child) or ({R(reg, 'adult')} and adult))"

        into = {}
        for a in AGES:
            into.setdefault(R(d["entry"], a), []).append(f"{a} and ({access})")
        events = {}
        for reg, r in d["regions"].items():
            for t, rule in r["exits"].items():
                for a in AGES:
                    into.setdefault(R(t, a), []).append(f"{R(reg, a)} and {a} and ({tx(rule)})")
            for ev, rule in r["events"].items():
                events.setdefault(ev, []).append(f"{here(reg)} and {region_gate(reg)} and ({tx(rule)})")
        out = {k: " or ".join(f"({x})" for x in v) for k, v in {**into, **events}.items()}
        locs = {}
        for lid, m in d["locations"].items():
            regs, rule = m["needs"]
            assert regs, (zone, lid)
            # A location with no room: the rooms of its regions.
            rooms_here = [m["room"]] if m["room"] is not None and m["room"] >= 0 else [
                x for reg in regs for x in d["regions"][reg]["rooms"]]
            at = " or ".join(f"({' and '.join(R(x, a) for x in regs)} and {a})" for a in AGES)
            locs[lid] = (zone, f"({at}) and {gate(rooms_here)} and ({tx(rule)})")
        # Beating the boss: its event (Ev_Defeat_*), Ganon: reaching him.
        defeat = [e for e in events if e.startswith("Ev_Defeat_")]
        if defeat:
            out[zone + "Clear"] = defeat[0]
        elif zone == "InsideGanonCastle":
            out[zone + "Clear"] = f"{here('Ganondorf Boss Room')} and {region_gate('Ganondorf Boss Room')}"
        return out, locs

    def test(self, f, have):
        ages = AGES if "MasterSword" in have else ("child",)
        for age in ages:
            memo = {}

            def m(k, age=age, memo=memo):
                if k not in memo:
                    memo[k] = False  # a macro is never its own requirement
                    memo[k] = self.macros[k](have, age, m)
                return memo[k]

            if f(have, age, m):
                return True
        return False

    def sweep(self, have, placed):
        """Grow `have` with every event and placed item reachable from it.
        placed: location id -> logic item name (progression only)."""
        have = set(have)
        seen = set()
        while True:
            new = [e for e, f in self.events.items() if e not in have and self.test(f, have)]
            got = [lid for lid, it in placed.items()
                   if lid not in seen and lid in self.rules and self.test(self.rules[lid], have)]
            if not new and not got:
                return have, seen
            have.update(new)
            for lid in got:
                seen.add(lid)
                have.add(placed[lid])


    def spheres(self, placed):
        """Playthrough: the progression locations opened at each step, each
        step with what the steps before it gave."""
        have, seen, out = set(), set(), []
        while True:
            have, _ = self.sweep(have, {})
            got = [lid for lid in placed if lid not in seen and self.test(self.rules[lid], have)]
            if not got:
                return out, have
            out.append(got)
            seen.update(got)
            have |= {placed[lid] for lid in got}


def progression(lg, locs):
    out = {l["id"]: L.ITEMS[l["item"]] for l in locs if l["random"] and l["item"] in L.ITEMS}
    out.update(lg.keys)
    out.update(lg.tokens)
    out.update(lg.floor)
    return out


def check_vanilla(lg, locs):
    """Walk the vanilla game: every item where it is, the small keys loose
    (lg made with key_mode loose) in their own spots. The remake's key
    doors are opened by a search: some order of opening them (one key
    each) must reach the goal, as a player who knows the game would. The
    fill asks more (any order of opening must work)."""
    assert lg.key_mode != "ring"
    placed = progression(lg, locs)
    lg = Logic(locs, lg.fixed - set(lg.floor), lg.rooms, lg.key_mode, known=placed)
    bad = [lid for lid in placed if lid not in lg.rules]
    assert not bad, f"progression locations without a rule: {bad}"

    def settle(have):
        while True:
            have, seen = lg.sweep(have, placed)
            rooms = lg.open_rooms(have) - have
            if not rooms:
                return have, seen
            have |= rooms

    tried = set()

    def search(have):
        have, seen = settle(have)
        if lg.test(lg.goal, have):
            return have, seen, []
        best = (have, seen, None)
        doors = lg.openable(have)
        # Keys open only their own dungeon's doors, so dungeons do not
        # compete: branch on one dungeon's doors at a time.
        zone = doors[0].split("_")[1] if doors else None
        for door in [x for x in doors if x.split("_")[1] == zone]:
            state = frozenset(x for x in have if x.startswith("Open_")) | {door}
            if state in tried:
                continue
            tried.add(state)
            h, s_, order = search(have | {door})
            if order is not None:
                return h, s_, [door] + order
            if len(s_) > len(best[1]):
                best = (h, s_, None)
        return best

    have, seen, order = search(set())
    # Past the goal, the doors still shut: open them all (each with a key).
    while order is not None and lg.openable(have):
        door = lg.openable(have)[0]
        order.append(door)
        have, seen = settle(have | {door})
    missing = sorted(set(placed) - seen)
    ok = order is not None
    print(f"vanilla: {len(seen)}/{len(placed)} progression items reached, "
          f"goal {'reached' if ok else 'NOT reached'}"
          + (f", key doors opened in order: {len(order)}" if ok else ""))
    for lid in missing:
        print("  not reached:", *((lg.locs[lid]["zone"], lg.locs[lid]["item"]) if lid in lg.locs else (lid,)))
    reach = [lid for lid, f in lg.rules.items() if lg.test(f, have)]
    print(f"locations with a rule: {len(lg.rules)}, reachable at the end: {len(reach)}")
    return ok and not missing


def picky(l):
    """A spot where a chained upgrade or a dungeon item would go wrong: the
    flow checks IsGet of what it gives, or adds it without GetPouchContent."""
    return l.get("isget") or l.get("direct") or l["id"] in L.GATED


def shop_junk(item):
    """Junk that leaves a shop slot as it is (its vanilla shelf)."""
    return chest_category(item) in ("rupees", "consumable") or item.startswith("Obj_Rupee")


def shop_ok(item):
    """What a shop shelf can sell: not songs (taught by a demo), the ocarinas
    (no model in the get demo), the fairies' gifts, hearts, chained upgrades
    or dungeon items (a shop adds the item itself, see picky)."""
    return (item.startswith("Item_") or item in L.SHOP_POUCH) and item != "Item_Token_Gold" and not (item in {a for c in L.PROGRESSIVE for a in c} or L.is_dungeon_actor(item)
                or item.startswith(("Obj_Heart_", "Item_Melody_", "Item_FairyBless_")) or item in L.SHOWN_AS)


RESTRICTED = ("shop", "skulltula")


def fits(l, item, own_dungeon=None):
    """Whether the spot can hold the item (actor name); own_dungeon: the
    zone a small key must stay in (key mode dungeon)."""
    if own_dungeon and l["zone"] != own_dungeon:
        return False
    if l["kind"] == "shop":
        return shop_ok(item) or shop_junk(item)
    if l["kind"] == "skulltula":  # a drop: a token or rupees (an Obj_* actor)
        return item == "Item_Token_Gold" or item.startswith(("TBox_Rupee", "Obj_Rupee"))
    return True


def place(lg, prog, rng):
    """Assumed fill of the progression items, or None at a dead end. The
    GATED locations are filled first, with items that are in the pool once."""
    slots = [lid for lid in lg.rules if lid not in lg.fixed]
    # Vanilla progression (the tokens on their Skulltulas...) is where it is.
    placed = {lid: it for lid, it in prog.items() if lid in lg.fixed}
    items = [it for lid, it in prog.items() if lid not in placed]
    rng.shuffle(items)
    # The small keys first (popped from the end): with every other item
    # still assumed, the dungeons are open to them.
    items.sort(key=lambda it: it.startswith(("SmallKey_", "KeyRing_", "BossKey_")))
    # Chained upgrades and keys never go where a flow checks IsGet of the
    # item given (no IsGet flag exists for the per-dungeon actors).
    prog_names = {L.ITEMS[a] for chain in L.PROGRESSIVE for a in chain if a in L.ITEMS}
    prog_names |= set(lg.keys.values()) | set(lg.tokens.values())
    actor = {v: k for k, v in L.ITEMS.items()}
    gated = [lid for lid in L.GATED if lid in lg.rules and lid not in placed]
    rng.shuffle(gated)
    for lid in gated:
        for it in [x for x in items if items.count(x) == 1 and x not in prog_names]:
            rest = list(items)
            rest.remove(it)
            have, _ = lg.sweep(set(rest), placed)
            if lg.test(lg.rules[lid], have):
                items, placed[lid] = rest, it
                break
        else:
            return None
    while items:
        it = items.pop()
        # What is reachable with every item still to place.
        have, _ = lg.sweep(set(items), placed)
        free = [lid for lid in slots if lid not in placed and lg.test(lg.rules[lid], have)
                and not (it in prog_names and picky(lg.locs[lid]))
                and fits(lg.locs[lid], actor.get(it, "Item_Token_Gold" if it.startswith(TOKEN) else it),
                         it.split("#")[0][len("SmallKey_"):] if lg.key_mode == "dungeon"
                         and it.startswith("SmallKey_") else None)]
        if not free:
            return None
        placed[rng.choice(free)] = it
    return placed


def fill(lg, locs, seed, tries=50):
    rng = random.Random(seed)
    prog = progression(lg, locs)
    for _ in range(tries):
        placed = place(lg, prog, rng)
        if placed is not None:
            break
    else:
        raise RuntimeError(f"no fill in {tries} tries: the items left to shuffle do not fit the "
                           "spots left (shuffle more groups)")
    have, _ = lg.sweep(set(), placed)
    assert lg.test(lg.goal, have), "seed not beatable"

    actor = {v: k for k, v in L.ITEMS.items()}
    actor.update({k: key_actor(k) for k in lg.keys.values()})
    actor.update({k: "Item_Token_Gold" for k in lg.tokens.values()})
    placed = {lid: it for lid, it in placed.items() if lid not in lg.floor}
    out = {lid: actor[it] for lid, it in placed.items()}
    # Vanilla spots keep their own actor (a logic name can stand for
    # several: the bottles).
    out.update({lid: lg.locs[lid]["item"] for lid in placed if lid in lg.fixed})
    # Dungeon rewards: among themselves (they are not logic items).
    rewards = [l for l in locs if l["random"] and l["category"] == "reward" and l["id"] not in lg.fixed]
    prizes = [l["item"] for l in rewards]
    rng.shuffle(prizes)
    out.update({l["id"]: it for l, it in zip(rewards, prizes)})
    rest = [l for l in locs if l["random"] and l["id"] not in out and l["id"] not in lg.fixed]
    junk = [L.dungeon_actor(l["item"], l["zone"]) if l["item"] in L.DUNGEON_GENERIC else l["item"]
            for l in locs if l["random"] and l["id"] not in lg.fixed and l["category"] != "reward"
            and l["item"] not in L.ITEMS and l["id"] not in lg.keys and l["id"] not in lg.tokens and l["id"] not in lg.spare
            and l["kind"] != "shop"]
    # The small key spots without the ring and the shop slots get more of
    # the common junk.
    # (The game's chest rupees, also when the chests stay vanilla.)
    common = sorted(l["item"] for l in locs if l["kind"] == "chest" and l["random"]
                    and l["item"].startswith(("TBox_Rupee", "Obj_Rupee")))
    shops = [l for l in locs if l["random"] and l["kind"] == "shop" and l["id"] not in lg.fixed]
    junk += [rng.choice(common) for _ in list(lg.spare) + shops]
    rng.shuffle(junk)
    assert len(junk) == len(rest)
    # Progressive upgrades (bags, wallets), maps and compasses go first to
    # spots that do not check IsGet of what they give.
    chained = {a for chain in L.PROGRESSIVE for a in chain} | {j for j in junk if L.is_dungeon_actor(j)}
    rng.shuffle(rest)
    rest.sort(key=picky)
    junk.sort(key=lambda it: it not in chained)
    assert all(not picky(l) for l, it in zip(rest, junk) if it in chained), "too many upgrades for the spots"
    pairs = list(zip(rest, junk))
    # A shop slot or a Skulltula with junk it cannot hold (a heart piece...)
    # swaps it with a plain spot's.
    for i, (l, it) in enumerate(pairs):
        if not fits(l, it):
            j = next((j for j, (m, jt) in enumerate(pairs) if m["kind"] not in RESTRICTED and fits(l, jt)
                      and not (picky(m) and it in chained)), None)
            if j is None:
                raise RuntimeError(f"{l['id']}: {it} does not fit here and no plain spot is left "
                                   "to swap with")
            pairs[i], pairs[j] = (l, pairs[j][1]), (pairs[j][0], it)
    # Every shop slot sells a real item (not junk, which would leave the
    # vanilla shelf): it swaps its junk for a plain spot's sellable item.
    for i, (l, it) in enumerate(pairs):
        if l["kind"] == "shop" and shop_junk(it):
            js = [j for j, (m, jt) in enumerate(pairs) if m["kind"] not in RESTRICTED and shop_ok(jt)
                  and not shop_junk(jt) and fits(m, it)]
            if js:
                j = rng.choice(js)
                pairs[i], pairs[j] = (l, pairs[j][1]), (pairs[j][0], it)
    out.update({l["id"]: it for l, it in pairs})
    # The slots still with junk sell a game shelf (Shop_*) of another
    # shop's: those shelves are shuffled among them, the ones with a
    # quantity board ("×10") among the slots that have one.
    for with_board in (False, True):
        plain = [l for l in shops if l["id"] not in placed and shop_junk(out[l["id"]])
                 and bool(l.get("board")) == with_board]
        shelves = [l["item"] for l in plain]
        for _ in range(200):  # no shop sells one thing twice, if it can be
            rng.shuffle(shelves)
            out.update({l["id"]: s for l, s in zip(plain, shelves)})
            sold = [(l["shop"], it) for l in shops for it in [out[l["id"]]]
                    if it.startswith("Shop_") or not shop_junk(it)]
            if len(sold) == len(set(sold)):
                break
    return out, placed


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("locations", nargs="+")
    ap.add_argument("--seed", type=int)
    ap.add_argument("-o", "--out", help="spoiler JSON")
    ap.add_argument("--regions", default=DEFAULT_ROOMS,
                    help="regions.py output (room-by-room dungeon logic)")
    ap.add_argument("--keys", choices=KEY_MODES, default="loose",
                    help="small keys: each one anywhere (loose), in its dungeon (dungeon) or a key ring "
                         "per dungeon (ring)")
    ap.add_argument("--vanilla", default=",".join(L.DEFAULT_VANILLA),
                    help="groups left as in the game, comma separated (logic.GROUPS; empty: none)")
    a = ap.parse_args()
    vanilla = sorted(g for g in a.vanilla.split(",") if g)
    # Skulltulas only drop tokens or rupees, and the rupees come from the
    # chests: without them the heart pieces... would have nowhere to go.
    for g, need in L.REQUIRES.items():
        if g not in vanilla and need in vanilla:
            sys.exit(f"shuffling {g} needs {need} shuffled too")
    # The fill's room logic asks that any order of opening the key doors
    # works; the game's own key spots only pass with some orders.
    if "small_keys" in vanilla:
        sys.exit("the small keys cannot stay as in the game: shuffle them (--keys dungeon keeps each one "
                 "in its own dungeon)")

    locs = []
    for path in a.locations:
        d = json.load(open(path))
        for l in d["locations"] if isinstance(d, dict) else d:
            locs.append(dict(l, kind=l.get("kind", "chest")))
    ids = [l["id"] for l in locs]
    assert len(ids) == len(set(ids)), "a location is in two files"
    rooms = load_rooms(a.regions)
    if not check_vanilla(Logic(locs, rooms=rooms), locs):
        sys.exit("the logic cannot finish the vanilla game")
    if a.seed is None:
        return
    lg = Logic(locs, L.fixed_ids(locs, vanilla), rooms, a.keys)
    out, placed = fill(lg, locs, a.seed)
    by_id = {l["id"]: l for l in locs}
    spoiler = {"seed": a.seed, "options": {"vanilla": vanilla, "keys": a.keys}, "locations": [
        {"id": lid, "kind": by_id[lid]["kind"], "zone": by_id[lid]["zone"], "pos": by_id[lid].get("pos"),
         "vanilla": by_id[lid]["item"], "item": it}
        for lid, it in sorted(out.items(), key=lambda kv: (by_id[kv[0]]["zone"], kv[0]))]}

    steps, have = lg.spheres(dict(placed, **{lid: lg.floor[lid] for lid in lg.floor}))
    steps = [[lid for lid in st if lid not in lg.floor] for st in steps]
    steps = [st for st in steps if st]
    assert lg.test(lg.goal, have) and sum(map(len, steps)) == len(placed)
    spoiler["playthrough"] = [[{"item": placed[lid], "zone": by_id[lid]["zone"], "id": lid} for lid in st]
                              for st in steps]
    print(f"seed {a.seed}: {len(out)} locations, {len(steps)} spheres"
          + (f"; vanilla: {', '.join(vanilla)}" if vanilla else ""))
    for n, st in enumerate(spoiler["playthrough"], 1):
        print(f"  {n}: " + ", ".join(f"{x['item']} ({x['zone']}"
                                    + (f" {x['id']})" if not x["id"].isdigit() else ")") for x in st))
    if a.out:
        json.dump(spoiler, open(a.out, "w"), ensure_ascii=False, indent=1)


if __name__ == "__main__":
    main()
