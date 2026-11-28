"""Minor loose items: shuffled, unless the player says no in the new-game menu.

  python3 -I loose_items.py --romfs DUMP --originals ORIG --seed N -o MOD

What pots, rocks, crates and the like (not grass) drop is their Banc Drop__DropActor
(Obj_Rupee_Green, Obj_Heart, Obj_MagicJar_Small...). These are shuffled
among themselves; each changed placement also gets
    Drop__CheckActor: <MINOR_OFF>  Drop__DropActor_Substitute: <its own>
as the game's chests that give arrows instead of a bow you have: holding
the CheckActor drops the substitute. MINOR_OFF (Item_Rando_SueltosFijos) is
a hidden pouch item (a copy of Item_Token_Gold with no special deal) that
the new-game menu gives when the player does not want them shuffled
(extras.py), so they drop what the game drops. Enemies, chests and the
logic's locations are not touched.

Run after apply.py (it edits the Banc files apply.py wrote) and
dungeon_items.py (RSDB).
"""

import argparse
import glob
import os
import random
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import logic as L  # noqa: E402
from apply import block_hash, split_actors  # noqa: E402

MINOR = {"Obj_Rupee_Green", "Obj_Rupee_Blue", "Obj_Rupee_Red", "Obj_Rupee_Purple", "Obj_Heart",
         "Obj_MagicJar_Small", "Obj_DekuSeed", "Obj_DekuStick", "Obj_Bomb", "Obj_ArrowBundle_Small"}
# Grass stays as it is (the user's choice): only pots, rocks, crates...
KEEP = ("Obj_Plant_Grass_",)
BASE = "Item_Token_Gold"


def spots(romfs, mod):
    """(rel, hash, vanilla drop) of every minor drop, reading the Banc files
    apply.py already wrote when there is one."""
    out = []
    for f in sorted(glob.glob(os.path.join(romfs, "Banc/**/*.bcett.byml.yml"), recursive=True)):
        rel = os.path.relpath(f, romfs)
        text = open(f).read().split("\nAiGroups:\n")[0]
        for blk in re.split(r"\n  - ", "\n" + text):
            g = re.search(r"(?m)^\s*Gyaml: (\S+)$", blk)
            d = re.search(r"(?m)^\s*Drop__DropActor: (\S+)$", blk)
            if (g and d and g.group(1).startswith("Obj_") and not g.group(1).startswith(("Obj_TBox",) + KEEP)
                    and d.group(1) in MINOR and "Drop__CheckActor" not in blk):
                out.append((rel, block_hash("  - " + blk), d.group(1)))
    return out


def hidden_actor(a, out):
    name = L.MINOR_OFF
    dst = os.path.join(out, "Pack/Actor", name + ".pack.d")
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(os.path.join(a.originals, "Pack/Actor", BASE + ".pack.d"), dst)
    src = os.path.join(dst, f"Actor/{BASE}.engine__actor__ActorParam.bgyml.yml")
    text = open(src).read().replace(f"ActorName/{BASE}.", f"ActorName/{name}.")
    os.remove(src)
    open(os.path.join(dst, f"Actor/{name}.engine__actor__ActorParam.bgyml.yml"), "w").write(text)
    rsdb = os.path.join(out, "RSDB")
    subprocess.run([sys.executable, "-I", os.path.join(HERE, "rsdb_rows.py"), rsdb, rsdb, f"{name}={BASE}"],
                   check=True, stdout=subprocess.DEVNULL)
    path = os.path.join(rsdb, "PouchActorInfo.Product.111.rstbl.byml.yml")
    text = open(path).read()
    i = text.index(f"__RowId: {name}\n")
    start = text.rindex("\n- ", 0, i)
    row = text[start:i].replace("PouchSpecialDeal: TokenGold", "PouchSpecialDeal: None")
    row = re.sub(r"FixedMaxNum: \d+", "FixedMaxNum: 1", row)
    open(path, "w").write(text[:start] + row + text[i:])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--romfs", required=True)
    ap.add_argument("--originals", required=True)
    ap.add_argument("--seed", type=int, required=True)
    ap.add_argument("-o", "--out", required=True)
    ap.add_argument("--mode", choices=("ask", "yes", "no"), default="ask",
                    help="ask: the new-game menu decides; yes: always shuffled; no: never")
    a = ap.parse_args()
    out = os.path.join(a.out, "romfs")
    if a.mode == "no":
        print("minor loose items: vanilla")
        return

    found = spots(a.romfs, out)
    drops = [d for _, _, d in found]
    random.Random(a.seed * 31 + 5).shuffle(drops)
    by_file = {}
    for (rel, h, old), new in zip(found, drops):
        if new != old:
            by_file.setdefault(rel, {})[h] = (old, new)
    for rel, changes in sorted(by_file.items()):
        dst = os.path.join(out, rel)
        src = dst if os.path.exists(dst) else os.path.join(a.romfs, rel)
        head, blocks, tail = split_actors(open(src).read())
        done = 0
        for i, b in enumerate(blocks):
            h = block_hash(b)
            if h in changes:
                old, new = changes[h]
                if a.mode == "yes":
                    b2, n = re.subn(rf"(?m)^(\s*)Drop__DropActor: {old}$", rf"\g<1>Drop__DropActor: {new}", b)
                else:
                    b2, n = re.subn(rf"(?m)^(\s*)Drop__DropActor: {old}$",
                                    rf"\g<1>Drop__CheckActor: {L.MINOR_OFF}\n\g<1>Drop__DropActor: {new}\n"
                                    rf"\g<1>Drop__DropActor_Substitute: {old}", b)
                assert n == 1, (rel, h)
                blocks[i] = b2
                done += 1
        assert done == len(changes), rel
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        open(dst, "w").write(head + "".join(blocks) + tail)
    if a.mode == "ask":
        hidden_actor(a, out)
    print(f"minor loose items: {sum(map(len, by_file.values()))}/{len(found)} changed in "
          f"{len(by_file)} scenes" + (" (unless the player turns them down)" if a.mode == "ask" else ""))


if __name__ == "__main__":
    main()
