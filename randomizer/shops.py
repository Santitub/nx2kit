"""Shop actors for the items the seed puts on shop shelves.

  python3 -I shops.py SPOILER LOCATIONS_SHOPS --romfs DUMP --originals ORIG --seed N -o MOD

apply.py turns a shelf into Shop_Rando_<item>; this makes that actor from
the game's Shop_Armor_Goron (ORIG/Pack/Actor, YAML): the shop parts are
kept, and the item's parts written new:
  ModelInfo         FmdbName/ModelProjectName of the item's ActorInfo row
  AnimationParam    the item's AnimationResources (if any)
  PouchContentParam PouchActor = the item (or logic.SHOP_POUCH[item])
  GameParameterTable + PriceParam (BuyingPrice)
  ActorNameRef      the pouch actor's name, so the shelf shows its texts
and its RSDB rows: ActorInfo from Shop_Armor_Goron with the item's model,
bounds and animations; GameActorInfo from Shop_Armor_Goron; PouchActorInfo
from the pouch actor with the price. Prices are 10..95 rupees (no wallet
needed), from the seed.

The shopkeepers' ShopParam GoodsList (what is sold and its price, by
ShopItemIndex) gets the new shelf actors too (keepers()).

Run after dungeon_items.py and ocarinas.py: the rows are added to MOD's RSDB.
"""

import argparse
import json
import os
import random
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import logic as L  # noqa: E402
from apply import shop_actor  # noqa: E402

BASE = "Shop_Armor_Goron"
ROWID = r'(?m)^[- ] __RowId: "?([^"\n]+)"?$'
GONE = [  # the tunic's own parts in the template pack
    f"Actor/{BASE}.engine__actor__ActorParam.bgyml.yml",
    "Component/AnimationParam/Obj_Armor_Goron.engine__component__AnimationParam.bgyml.yml",
    "Component/ModelInfo/Obj_Armor_Goron.engine__component__ModelInfo.bgyml.yml",
    "Component/PouchContentParam/Obj_Armor_Goron.game__component__PouchContentParam.bgyml.yml",
    "GameParameter/GameParameterTable/Obj_Armor_Goron.engine__actor__GameParameterTable.bgyml.yml",
    "GameParameter/PlayerEquipmentActor/Obj_Armor_Goron.game__actor__PlayerEquipmentActor.bgyml.yml",
    "GameParameter/PriceParam/Obj_Armor_Goron.game__pouchcontent__PriceParam.bgyml.yml",
]


def table(rsdb, t):
    path = os.path.join(rsdb, f"{t}.Product.111.rstbl.byml.yml")
    head, body = open(path).read().split("\n", 1)
    rows = [r for r in re.split(r"(?m)^(?=- )", body) if r]
    return path, head, rows, {re.search(ROWID, r).group(1): i for i, r in enumerate(rows)}


def field(row, k):
    m = re.search(rf"(?m)^[- ] {k}: (.*)$", row)
    return m and m.group(1)


def block(row, k):
    m = re.search(rf"(?m)^[- ] {k}:\n(?:    .*\n)+", row)
    return m and m.group(0)


def put(row, k, text):
    """Replace (or add, before __RowId) the field k, text being its full lines."""
    pat = rf"(?m)^([- ]) {k}:(?: .*\n|\n(?:    .*\n)+)"
    if re.search(pat, row):  # keep the "- " of a row's first field
        return re.sub(pat, lambda m: m.group(1) + text[1:], row, count=1)
    return sort_row(re.sub(r"(?m)^  __RowId:", lambda m: text + m.group(0), row, count=1))


def sort_row(row):
    """Fields in key order, as the game's tables have them."""
    fields = re.findall(r"(?m)^[- ] \S.*\n(?:    .*\n)*", row)
    assert "".join(fields) == row, row
    fields = sorted(["  " + f[2:] for f in fields], key=lambda f: f[2:].split(":")[0].encode())
    return "- " + "".join(fields)[2:]


def keepers(shops, place, orig, out):
    """What a shop sells, and at what price, is its shopkeeper's ShopParam
    GoodsList (in ShopItemIndex order), not the shelf: each changed slot's
    entry gets the new shelf actor. Only the ShopParam goes in the pack
    folder (`nx2 pack --game` keeps the pack's other files)."""
    by_keeper = {}
    for lid, it in place.items():
        l = shops[lid]
        if it != l["item"]:
            for k in l["keepers"]:
                by_keeper.setdefault(k, []).append((l, it))
    n = 0
    for k, slots in sorted(by_keeper.items()):
        src_dir = os.path.join(orig, "Pack/Actor", k + ".pack.d/Component/ShopParam")
        for fn in sorted(os.listdir(src_dir)):
            text = open(os.path.join(src_dir, fn)).read()
            entries = list(re.finditer(r"(?m)^  - Actor: Work/Actor/(\S+)\.engine__actor__ActorParam\.gyml$", text))
            for l, it in sorted(slots, key=lambda s: -s[0]["index"]):
                m = entries[l["index"]]
                assert m.group(1) == l["item"], (k, fn, l["id"], m.group(1))
                text = text[:m.start(1)] + shop_actor(it) + text[m.end(1):]
            dst = os.path.join(out, "Pack/Actor", k + ".pack.d/Component/ShopParam", fn)
            os.makedirs(os.path.dirname(dst), exist_ok=True)
            open(dst, "w").write(text)
            n += 1
    print(f"shops: {n} shopkeeper lists ({len(by_keeper)} shopkeepers)")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("spoiler")
    ap.add_argument("shops")
    ap.add_argument("--romfs", required=True)
    ap.add_argument("--originals", required=True)
    ap.add_argument("--seed", type=int, required=True)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()

    shops = {l["id"]: l for l in json.load(open(a.shops))["locations"]}
    place = {x["id"]: x["item"] for x in json.load(open(a.spoiler))["locations"] if x["id"] in shops}
    # Game shelves (Shop_*) moved between shops exist already.
    items = sorted({it for lid, it in place.items() if it != shops[lid]["item"] and not it.startswith("Shop_")})
    rng = random.Random(a.seed * 7919 + 17)
    price = {it: rng.randrange(10, 100, 5) for it in items}
    out = os.path.join(a.out, "romfs")
    rsdb = os.path.join(out, "RSDB")

    # The vanilla rows the new ones copy from (the game's RSDB).
    _, _, actor_rows, actor_ix = table(os.path.join(a.romfs, "RSDB"), "ActorInfo")
    _, _, pouch_rows, pouch_ix = table(os.path.join(a.romfs, "RSDB"), "PouchActorInfo")

    for it in items:
        pouch = L.SHOP_POUCH.get(it, it)
        model_row = actor_rows[actor_ix[it]]
        fmdb, proj = field(model_row, "FmdbName"), field(model_row, "ModelProjectName")
        assert fmdb and proj, f"{it}: no model in ActorInfo"
        assert pouch in pouch_ix, f"{pouch}: no PouchActorInfo row"
        name = shop_actor(it)
        dst = os.path.join(out, "Pack/Actor", name + ".pack.d")
        shutil.rmtree(dst, ignore_errors=True)
        shutil.copytree(os.path.join(a.originals, "Pack/Actor", BASE + ".pack.d"), dst)
        for g in GONE:
            os.remove(os.path.join(dst, g))

        def write(rel, text, dst=dst):
            os.makedirs(os.path.dirname(os.path.join(dst, rel)), exist_ok=True)
            open(os.path.join(dst, rel), "w").write(text)

        anim = block(model_row, "AnimationResources")
        comp = {
            "ASInfoRef": "?Component/ASInfo/Item_Shop.engine__component__ASInfo.bgyml",
            "ASRef": "?AS/Item_Common.root.asb",
            "ActorNameRef": f"?ActorSystem/ActorName/{pouch}.engine__actor__ActorName.bgyml",
            "GameParameterTableRef": f"?GameParameter/GameParameterTable/{name}.engine__actor__GameParameterTable.bgyml",
            "ModelInfoRef": f"?Component/ModelInfo/{name}.engine__component__ModelInfo.bgyml",
            "PouchContentRef": f"?Component/PouchContentParam/{name}.game__component__PouchContentParam.bgyml",
        }
        if anim:
            comp["AnimationRef"] = f"?Component/AnimationParam/{name}.engine__component__AnimationParam.bgyml"
            write(f"Component/AnimationParam/{name}.engine__component__AnimationParam.bgyml.yml",
                  anim[2:].replace("\n    ", "\n  "))
        write(f"Actor/{name}.engine__actor__ActorParam.bgyml.yml",
              '"$parent": Work/Actor/Shop_Item_Base.engine__actor__ActorParam.gyml\nComponents:\n'
              + "".join(f'  {k}: "{v}"\n' for k, v in sorted(comp.items())))
        write(f"Component/ModelInfo/{name}.engine__component__ModelInfo.bgyml.yml",
              "DebugModelScale:\n  X: 1.0\n  \"Y\": 1.0\n  Z: 1.0\n"
              f"FmdbName: {fmdb}\nModelProjectName: {proj}\n")
        write(f"Component/PouchContentParam/{name}.game__component__PouchContentParam.bgyml.yml",
              '"$parent": Work/Component/PouchContentParam/Default.game__component__PouchContentParam.gyml\n'
              "GetDemoOffsetPos:\n  X: 0.0\n  \"Y\": 0.2\n  Z: 0.0\n"
              "GetType: !u 1746592023\nIsNotOpenStockNumDisplay: true\nIsPickedUpEmitXlinkKey: true\n"
              f"PouchActor: Work/Actor/{pouch}.engine__actor__ActorParam.gyml\n")
        write(f"GameParameter/GameParameterTable/{name}.engine__actor__GameParameterTable.bgyml.yml",
              '"$parent": Work/GameParameter/GameParameterTable/Obj_Item_Base.engine__actor__GameParameterTable.gyml\n'
              "Category: GameParameterTableDefault\nComponents:\n"
              '  GamePhysicsControllerParam: "?GameParameter/GamePhysicsControllerParam/'
              'Obj_Item_ForceIgnoreEnableMotionBlocker.game__physics__GamePhysicsControllerParam.bgyml"\n'
              f'  PriceParam: "?GameParameter/PriceParam/{name}.game__pouchcontent__PriceParam.bgyml"\n')
        write(f"GameParameter/PriceParam/{name}.game__pouchcontent__PriceParam.bgyml.yml",
              f"BuyingPrice: {price[it]}\nSellingPrice: 1\n")

    keepers(shops, place, a.originals, out)
    if not items:
        print("shops: no changes")
        return
    # RSDB: clone the template's rows, then make them the item's.
    subprocess.run([sys.executable, "-I", os.path.join(HERE, "rsdb_rows.py"), rsdb, rsdb]
                   + [f"{shop_actor(it)}={BASE}" for it in items], check=True, stdout=subprocess.DEVNULL)
    path, head, rows, ix = table(rsdb, "ActorInfo")
    for it in items:
        src, i = actor_rows[actor_ix[it]], ix[shop_actor(it)]
        row = rows[i]
        row = put(row, "ActorName", f"  ActorName: {L.SHOP_POUCH.get(it, it)}\n")
        for k in ("FmdbName", "ModelProjectName"):
            row = put(row, k, f"  {k}: {field(src, k)}\n")
        for k in ("ModelAabbMax", "ModelAabbMin", "AnimationResources"):
            b = block(src, k)
            if b:
                row = put(row, k, b)
            elif k == "AnimationResources":
                row = re.sub(r"(?m)^  AnimationResources:\n(?:    .*\n)+", "", row)
        heap = max(int(field(row, "InstanceHeapSize")), int(field(src, "InstanceHeapSize") or 0))
        rows[i] = put(row, "InstanceHeapSize", f"  InstanceHeapSize: {heap}\n")
    open(path, "w").write(head + "\n" + "".join(rows))
    path, head, rows, ix = table(rsdb, "PouchActorInfo")
    for it in items:
        row = pouch_rows[pouch_ix[L.SHOP_POUCH.get(it, it)]]
        row = re.sub(ROWID, lambda m: m.group(0).replace(m.group(1), shop_actor(it)), row, count=1)
        row = put(row, "BuyingPrice", f"  BuyingPrice: {price[it]}\n")
        row = put(row, "SellingPrice", "  SellingPrice: 1\n")
        rows[ix[shop_actor(it)]] = row
    open(path, "w").write(head + "\n" + "".join(rows))
    print(f"shops: {len(items)} new items on shelves:",
          ", ".join(f"{it} ({price[it]})" for it in items))


if __name__ == "__main__":
    main()
