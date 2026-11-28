"""Ocarinas that show in the get-item demo.

  python3 -I ocarinas.py --romfs DUMP_ROMFS --originals ORIGINALS -o MOD

The ocarina actors are player accessories: the chest demo binds them but
draws nothing. So each ocarina gets a display actor <Ocarina>_Get
(logic.SHOWN_AS): Item_Melody_TimeSong (songs with an ocarina model show
fine) with only the ocarina's ModelInfo, its RSDB rows (ActorInfo with the
ocarina's model and bounds; the instance heap of an ocarina is smaller than
this actor's), icons and texts. Chests and gifts hold the _Get actor and
GetPouchContent gives the real ocarina instead: the ocarinas are a
logic.PROGRESSIVE chain, and extras.py compares the chain with the _Get
names. Verified in game with the PruebaObjetos mod (ocarinas_muestra.py).

DUMP_ROMFS: Pack/Actor/{Item_Melody_TimeSong,Item_Ocarina_*}.pack.d (YAML).
ORIGINALS: UI/Tex/Icon(Sh) raw .bntx of the ocarinas and Mals/ocarinas.json
(their ActorMsg texts). Run after dungeon_items.py: the RSDB rows are added to the
tables it wrote in MOD.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import logic as L  # noqa: E402

BASE = "Item_Melody_TimeSong"
TABLES = ("ActorInfo", "GameActorInfo", "PouchActorInfo")
ROWID = r'(?m)^[- ] __RowId: "?([^"\n]+)"?$'


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--romfs", required=True)
    ap.add_argument("--originals", required=True)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()
    out = os.path.join(a.out, "romfs")
    packs = os.path.join(out, "Pack/Actor")

    for oc, name in L.SHOWN_AS.items():
        src = os.path.join(a.romfs, "Pack/Actor", BASE + ".pack.d")
        ocd = os.path.join(a.romfs, "Pack/Actor", oc + ".pack.d")
        dst = os.path.join(packs, name + ".pack.d")
        shutil.rmtree(dst, ignore_errors=True)
        shutil.copytree(src, dst)
        os.remove(os.path.join(dst, f"Actor/{BASE}.engine__actor__ActorParam.bgyml.yml"))
        shutil.rmtree(os.path.join(dst, "Component/ModelInfo"))
        shutil.copytree(os.path.join(ocd, "Component/ModelInfo"), os.path.join(dst, "Component/ModelInfo"))
        model = f"Component/ModelInfo/{oc}.engine__component__ModelInfo.bgyml"
        pouch = "Component/PouchContentParam/KeyItemMelody.game__component__PouchContentParam.bgyml"
        assert os.path.exists(os.path.join(dst, model + ".yml")) and os.path.exists(os.path.join(dst, pouch + ".yml"))
        open(os.path.join(dst, f"Actor/{name}.engine__actor__ActorParam.bgyml.yml"), "w").write(
            '"$parent": Work/Actor/Item_EventObject_Base.engine__actor__ActorParam.gyml\n'
            "Components:\n"
            f'  ActorNameRef: "?ActorSystem/ActorName/{name}.engine__actor__ActorName.bgyml"\n'
            f'  ModelInfoRef: "?{model}"\n'
            f'  PouchContentRef: "?{pouch}"\n')
        for icon in ("UI/Tex/Icon/{}.bntx", "UI/Tex/IconSh/{}_Sh.bntx"):
            os.makedirs(os.path.dirname(os.path.join(out, icon.format(name))), exist_ok=True)
            shutil.copy(os.path.join(a.originals, icon.format(oc)), os.path.join(out, icon.format(name)))

    # RSDB rows: the song's, with the ocarina's model in ActorInfo.
    rsdb = os.path.join(out, "RSDB")
    for t in TABLES:
        assert os.path.exists(os.path.join(rsdb, f"{t}.Product.111.rstbl.byml.yml")), "run dungeon_items.py first"
    subprocess.run([sys.executable, "-I", os.path.join(HERE, "rsdb_rows.py"), rsdb, rsdb]
                   + [f"{n}={BASE}" for n in L.SHOWN_AS.values()], check=True, stdout=subprocess.DEVNULL)
    path = os.path.join(rsdb, "ActorInfo.Product.111.rstbl.byml.yml")
    head, body = open(path).read().split("\n", 1)
    rows = [r for r in re.split(r"(?m)^(?=- )", body) if r]
    by_id = {re.search(ROWID, r).group(1): i for i, r in enumerate(rows)}
    for oc, name in L.SHOWN_AS.items():
        src_row, i = rows[by_id[oc]], by_id[name]
        row = rows[i]
        for k in ("FmdbName", "ModelProjectName"):
            v = re.search(rf"(?m)^  {k}: (.*)$", src_row).group(1)
            row, n = re.subn(rf"(?m)^  {k}: .*$", f"  {k}: {v}", row)
            assert n == 1, (oc, k)
        for k in ("ModelAabbMax", "ModelAabbMin"):
            block = re.search(rf"(?m)^  {k}:\n(?:    .*\n)+", src_row).group(0)
            row, n = re.subn(rf"(?m)^  {k}:\n(?:    .*\n)+", lambda _: block, row)
            assert n == 1, (oc, k)
        rows[i] = row
    open(path, "w").write(head + "\n" + "".join(rows))

    # Texts: the ocarina's own.
    mals_path = os.path.join(out, "Mals/EUes.Product.110.sarc.json")
    mals = json.load(open(mals_path)) if os.path.exists(mals_path) else {}
    texts = json.load(open(os.path.join(a.originals, "Mals/ocarinas.json")))
    pc = mals.setdefault("ActorMsg/PouchContent", {})
    for oc, name in L.SHOWN_AS.items():
        for suffix in ("Name", "Caption", "GetMessage", "GetCaption"):
            pc[f"+{name}_{suffix}"] = texts[f"{oc}_{suffix}"]
    json.dump(mals, open(mals_path, "w"), ensure_ascii=False, indent=1)
    print("ocarinas de muestra:", list(L.SHOWN_AS.values()))


if __name__ == "__main__":
    main()
