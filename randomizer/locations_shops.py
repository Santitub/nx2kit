"""Shop shelves that the randomizer may change (like N64 OoTR's Shopsanity 4).

  python3 -I locations_shops.py ROMFS [-o salidas/randomizer]

A shelf is a Banc actor whose Gyaml is a Shop_* actor (Shop_DekuStick...):
the shop actor carries the model, the price (GameParameterTable PriceParam)
and the pouch actor it sells (PouchContentParam.PouchActor). The same shelf
is placed again in every variant of the scene (child, adult, alternative),
with its own Hash, so a slot is (shop, ShopItemIndex) and holds every Hash
of it. Shops are found by grouping the shelves of a zone by distance.

A shelf links (Links) to its quantity board (Shop_Board_Bundle_NN, the
"×10" sign under it) and the shopkeeper (Npc_*_Shop_*) links to the
shelves; the shopkeeper's ShopParam GoodsList, in ShopItemIndex order, is
what the shop sells and its price (shops.py rewrites it).

Each shop gives its SLOTS first item slots (by ShopItemIndex; no price
boards Shop_Board_*). The mask shop is left out (child masks stay). The
slot's "item" is the vanilla shelf: apply.py keeps it when the slot gets
junk, so the pool gets a junk rupee for it (fill.py). Buying goes
through EventTriggerGetItemAtShop, not GetPouchContent (direct).

Output: OUT/locations_shops.json (kind shop).
"""

import argparse
import glob
import json
import math
import os
import re

SLOTS = 4
NEAR = 3.0  # neighbour shelves are < 2.5 m apart, the Market shops 6 m
SKIP = ("Shop_Board_", "Shop_Mask_")
# Shop names (zone, a shelf it sells) -> id.
NAMES = {
    ("KokiriForest", "Shop_Weapon_Shield_Deku"): "kokiri",
    ("Market", "Shop_Weapon_Shield_Hylian"): "market_bazaar",
    ("Market", "Shop_Bottle_Fairy"): "market_potions",
    ("Market", "Shop_BombchuBundle_01"): "bombchus",
    ("KakarikoVillage", "Shop_Weapon_Shield_Hylian"): "kakariko_bazaar",
    ("KakarikoVillage", "Shop_Bottle_Fairy"): "kakariko_potions",
    ("GoronCity", "Shop_Armor_Goron"): "goron",
    ("ZoraDomain", "Shop_Armor_Zora"): "zora",
}


def gyaml(blk):
    g = re.search(r"\n\s*Gyaml: (\S+)", "\n" + blk)
    return g and g.group(1)


def shelves(romfs):
    """Every Shop_* shelf, with the quantity board it links to (Links ->
    Shop_Board_Bundle_NN, "×10") and the shopkeepers that link to it."""
    out = []
    for f in sorted(glob.glob(os.path.join(romfs, "Banc/**/*.bcett.byml.yml"), recursive=True)):
        rel = "romfs/" + os.path.relpath(f, romfs)[:-len(".yml")] + ".zs"
        zone = os.path.basename(os.path.dirname(f))
        text = open(f).read().split("\nAiGroups:\n")[0]
        blocks = re.split(r"\n  - ", "\n" + text)
        by_hash = {re.search(r"Hash: !ul (\d+)", b).group(1): b for b in blocks if "Hash: !ul" in b}
        for blk in blocks:
            g = gyaml(blk)
            if not (g and g.startswith("Shop_")):
                continue
            h = re.search(r"Hash: !ul (\d+)", blk).group(1)
            idx = re.search(r"ShopItemIndex: (\d+)", blk)
            t = re.search(r"Translate:\s*\n\s*- (\S+)\s*\n\s*- (\S+)\s*\n\s*- (\S+)", blk)
            boards = [d for d in re.findall(r"Dst: !ul (\d+)", blk)
                      if d in by_hash and (gyaml(by_hash[d]) or "").startswith("Shop_Board_Bundle_")]
            keepers = sorted({gyaml(b) for b in blocks if f"Dst: !ul {h}\n" in b + "\n"
                              and (gyaml(b) or "").startswith("Npc_")})
            out.append({"zone": zone, "file": rel, "gyaml": g, "index": int(idx.group(1)) if idx else 0,  # 0 is not written
                        "hash": h, "pos": [float(x) for x in t.groups()],
                        "boards": boards, "board": gyaml(by_hash[boards[0]]) if boards else None,
                        "keepers": keepers})
    return out


def shops(rows):
    """Single-linkage groups of the shelves of each zone (all variants)."""
    groups = []
    for r in rows:
        near = [g for g in groups if g[0]["zone"] == r["zone"]
                and any(math.dist(r["pos"], s["pos"]) < NEAR for s in g)]
        merged = [r] + [s for g in near for s in g]
        groups = [g for g in groups if g not in near] + [merged]
    return groups


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("romfs")
    ap.add_argument("-o", "--out", default="salidas/randomizer")
    a = ap.parse_args()

    locs, seen = [], set()
    for g in shops(shelves(a.romfs)):
        zone = g[0]["zone"]
        names = [n for (z, sold), n in NAMES.items() if z == zone and any(s["gyaml"] == sold for s in g)]
        if not names:
            assert all(s["gyaml"].startswith(SKIP) for s in g), (zone, sorted({s["gyaml"] for s in g}))
            continue
        assert len(names) == 1, (zone, names)
        name = names[0]
        assert name not in seen, name
        seen.add(name)
        slots = {}
        for s in g:
            if not s["gyaml"].startswith(SKIP):
                slots.setdefault(s["index"], []).append(s)
        for idx in sorted(slots)[:SLOTS]:
            ss = slots[idx]
            assert len({s["gyaml"] for s in ss}) == 1, (name, idx, ss)
            # Some scene variants have no board for it.
            board = {s["board"] for s in ss} - {None}
            assert len(board) <= 1, (name, idx, board)
            locs.append({
                "id": f"shop.{name}.{idx}", "kind": "shop", "zone": zone, "dungeon": False,
                "item": ss[0]["gyaml"], "category": "shop", "shop": name, "index": idx,
                "hashes": [s["hash"] for s in ss], "files": sorted({s["file"] for s in ss}),
                "board": min(board, default=None), "boards": sorted({b for s in ss for b in s["boards"]}),
                "keepers": sorted({k for s in g for k in s["keepers"]}),
                "direct": True, "random": True, "not_random": []})
    missing = set(NAMES.values()) - seen
    assert not missing, missing
    os.makedirs(a.out, exist_ok=True)
    json.dump({"locations": locs}, open(os.path.join(a.out, "locations_shops.json"), "w"),
              ensure_ascii=False, indent=1)
    print(f"shops: {len(seen)}, slots: {len(locs)}")
    for l in locs:
        print(f"  {l['id']:28} {l['item']:28} {len(l['hashes'])} variants, board {l['board']}, {l['keepers']}")


if __name__ == "__main__":
    main()
