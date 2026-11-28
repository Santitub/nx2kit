"""Per-dungeon key rings, boss keys, maps and compasses.

  python3 -I dungeon_items.py --romfs DUMP_ROMFS --originals ORIGINALS -o MOD [--census KEYS_JSON]

The game gives these items to the dungeon the player is in, so a key found
elsewhere would count nowhere. For each kind and each dungeon that has it,
an actor Item_Dungeon_<Kind>_<Zone> (logic.dungeon_actor) is made in
MOD/romfs:
  - Pack/Actor/<name>.pack.d: the game's pack (ORIGINALS; the small key's
    for a key ring), only the ActorParam file renamed, plus UI icons, RSDB
    rows (rsdb_rows.py, from DUMP_ROMFS/RSDB) and Spanish texts (Mals
    +labels).
  - Flows: the actor name is copied to Shop_SelectItemName, two frames pass
    (EventTrigger* actions apply later; queries are immediate), then a chain
    of comparisons applies the item to its own dungeon:
      key ring -> DungeonInfo.<Zone>.SmallKeyNum += logic.KEY_RING[zone]
      small key -> DungeonInfo.<Zone>.SmallKeyNum += 1
      boss key / map / compass -> DungeonInfo.<Zone>.IsGet{BossKey,Map,Compass} = true
    * GetPouchContent (every item get, small chests): after Event0 adds the
      item to the pouch; no match -> Event83 (vanilla).
    * Dm_SY_Treasurebox (big chests): they ask
      EventQueryTreasureBoxIsDungeonCommonItemInside and give dungeon items
      with EventGetDungeon* (current dungeon), never reaching
      GetPouchContent. Success_AddContent now runs the chain first; a match
      shows the get message and opens the pick-up window, skipping the
      pouch; no match -> Event19 (vanilla).
Run after extras.py (GetPouchContent is edited in MOD). Verified in game
with the PruebaObjetos mod (keys from any chest, small or big).

ORIGINALS: Pack/Actor/Item_Dungeon_{SmallKey,BossKey,Map,Compass}.pack.d
(nx2 dump, YAML) and UI/Tex/Icon(Sh)/<same>.bntx (raw).
KEYS_JSON: codigo/scripts/llaves_mazmorras.py (dungeon names, which use
small keys).
"""

import argparse
import json
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import logic as L  # noqa: E402

ROOT = os.path.normpath(os.path.join(HERE, "../../.."))
ICON = "UI/Tex/Icon/{}.bntx"
ICON_SH = "UI/Tex/IconSh/{}_Sh.bntx"
# kind -> DungeonInfo member, counter (+1) or flag (= true)
MEMBER = {"KeyRing": ("SmallKeyNum", True), "SmallKey": ("SmallKeyNum", True), "BossKey": ("IsGetBossKey", False),
          "Map": ("IsGetMap", False), "Compass": ("IsGetCompass", False)}

DE = {
    "ForestTemple": "del Templo del Bosque", "FireTemple": "del Templo del Fuego",
    "WaterTemple": "del Templo del Agua", "ShadowTemple": "del Templo de las Sombras",
    "SpiritTemple": "del Templo del Espíritu", "BottomOfTheWell": "del fondo del pozo",
    "GerudoTrainingGround": "del Centro de entrenamiento gerudo",
    "InsideGanonCastle": "del castillo de Ganondorf", "GerudoFortress": "de la Fortaleza gerudo",
    "InsideTheDekuTree": "del Gran Árbol Deku", "DodongoCavern": "de la Caverna de los Dodongos",
    "InsideJabuJabuBelly": "de la tripa de Jabu-Jabu", "IceCavern": "de la Caverna de hielo",
}
RED, BLUE = "{201.0:02010101}", "{201.0:01000001}"
TEXTS = {  # name, get message, caption
    "KeyRing": (RED + "Llavero ({n})", "¡Has encontrado el " + RED + "llavero {de}!\n" + "¡Contiene {k}!",
                "Las llaves pequeñas {de}:\nabren sus puertas cerradas."),
    "SmallKey": (RED + "Llave pequeña ({n})", "¡Has encontrado una " + RED + "llave pequeña\n{de}!",
                 "Abre una puerta cerrada {de}."),
    "BossKey": (RED + "Gran llave ({n})", "¡Has encontrado la " + RED + "gran llave\n{de}!",
                "Permite acceder a la guarida\ndel enemigo final {de}."),
    "Map": (BLUE + "Mapa ({n})", "¡Has encontrado el " + BLUE + "mapa\n{de}!",
            "Un detallado mapa {de},\nque incluso indica tu posición actual."),
    "Compass": (RED + "Brújula ({n})", "¡Has encontrado la " + RED + "brújula\n{de}!",
                "Revela la ubicación de los cofres\ny otros secretos {de}."),
}


def declare(fc, actor, kind, name):
    a = next(a for a in fc["actors"] if a["name"] == actor and not a.get("sub_name"))
    if name not in a[kind]:
        a[kind].append(name)


def chain(fc, prefix, made, no_match, after):
    """<prefix>Is<i> compares Shop_SelectItemName with each made actor and
    <prefix>Set<i> applies it to its dungeon, then goes to `after`.
    Returns the first event's name."""
    for kind, name in [("actions", "EventTriggerAddOrSubGameDataInt"), ("actions", "EventTriggerSetGameDataBool"),
                       ("queries", "EventQueryIsGameDataString64")]:
        declare(fc, "GameDataActor", kind, name)
    for i, (a, kind, z) in enumerate(made):
        member, counter = MEMBER[kind]
        fc["events"].append({
            "name": f"{prefix}Is{i}", "type": "switch", "actor": "GameDataActor",
            "query": "EventQueryIsGameDataString64",
            "params": {"GameDataName": "Shop_SelectItemName", "Index": -1, "Value": a},
            "cases": {"0": f"{prefix}Set{i}", "1": f"{prefix}Is{i + 1}" if i + 1 < len(made) else no_match},
        })
        if counter:
            ev = {"action": "EventTriggerAddOrSubGameDataInt",
                  "params": {"GameDataName": f"DungeonInfo.{z}.{member}",
                             "Value": L.KEY_RING[z] if kind == "KeyRing" else 1, "Index": -1}}
        else:
            ev = {"action": "EventTriggerSetGameDataBool",
                  "params": {"GameDataName": f"DungeonInfo.{z}.{member}", "Value": True, "Index": -1}}
        fc["events"].append({"name": f"{prefix}Set{i}", "type": "action", "actor": "GameDataActor", **ev,
                             "next": after})
    return f"{prefix}Is0"


def name_and_wait(prefix, value, nxt):
    return [
        {"name": f"{prefix}Name", "type": "action", "actor": "GameDataActor",
         "action": "EventTriggerSetGameDataString64",
         "params": {"GameDataName": "Shop_SelectItemName", "Index": -1, "Value": value}, "next": f"{prefix}Wait"},
        {"name": f"{prefix}Wait", "type": "action", "actor": "GameSystemActor", "action": "EventWait",
         "params": {"IsWaitEnd": True, "Frames": 2}, "next": nxt},
    ]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--romfs", required=True)
    ap.add_argument("--originals", required=True)
    ap.add_argument("-o", "--out", required=True)
    ap.add_argument("--census", default=os.path.join(ROOT, "salidas/llaves/llaves.json"))
    a = ap.parse_args()
    out = os.path.join(a.out, "romfs")
    census = json.load(open(a.census))
    names = {z: d["nombre"] for z, d in census.items()}

    made = []  # (actor, kind, zone)
    packs = os.path.join(out, "Pack/Actor")
    for kind, zones in L.DUNGEON_KINDS.items():
        if kind in ("KeyRing", "SmallKey"):
            assert set(zones) == {z for z, d in census.items() if d["usa_llaves"]} - {"GerudoFortress"}, zones
        src_name = L.TEMPLATE.get(kind, f"Item_Dungeon_{kind}")
        src = os.path.join(a.originals, "Pack/Actor", src_name + ".pack.d")
        assert os.path.isdir(src), src
        for z in zones:
            name = L.dungeon_actor(f"Item_Dungeon_{kind}", z)
            made.append((name, kind, z))
            dst = os.path.join(packs, name + ".pack.d")
            shutil.rmtree(dst, ignore_errors=True)
            shutil.copytree(src, dst)
            d = os.path.join(dst, "Actor")
            os.rename(os.path.join(d, f"{src_name}.engine__actor__ActorParam.bgyml.yml"),
                      os.path.join(d, f"{name}.engine__actor__ActorParam.bgyml.yml"))
            for pattern in (ICON, ICON_SH):
                i = os.path.join(out, pattern.format(name))
                os.makedirs(os.path.dirname(i), exist_ok=True)
                shutil.copy(os.path.join(a.originals, pattern.format(src_name)), i)

    rsdb = os.path.join(out, "RSDB")
    os.makedirs(rsdb, exist_ok=True)
    subprocess.run([sys.executable, "-I", os.path.join(HERE, "rsdb_rows.py"), os.path.join(a.romfs, "RSDB"), rsdb]
                   + [f"{n}={L.TEMPLATE.get(k, 'Item_Dungeon_' + k)}" for n, k, _ in made], check=True,
                   stdout=subprocess.DEVNULL)

    mals_path = os.path.join(out, "Mals/EUes.Product.110.sarc.json")
    mals = json.load(open(mals_path)) if os.path.exists(mals_path) else {}
    pc = mals.setdefault("ActorMsg/PouchContent", {})
    for n, k, z in made:
        # Control tags have braces: substitute by hand, not with str.format.
        many = L.KEY_RING.get(z, 0)
        keys = f"{many} llaves pequeñas" if many > 1 else "1 llave pequeña"
        name, get, cap = (t.replace("{n}", names[z]).replace("{de}", DE[z]).replace("{k}", keys) for t in TEXTS[k])
        pc[f"+{n}_Name"], pc[f"+{n}_GetMessage"], pc[f"+{n}_GetCaption"] = name, get, cap
    os.makedirs(os.path.dirname(mals_path), exist_ok=True)
    json.dump(mals, open(mals_path, "w"), ensure_ascii=False, indent=1)

    flowdir = os.path.join(out, "Event/EventFlow")

    def load(name):
        p = os.path.join(flowdir, name + ".bfevfl.json")
        return json.load(open(p if os.path.exists(p) else os.path.join(a.romfs, "Event/EventFlow", name + ".json")))

    def save(name, doc):
        json.dump(doc, open(os.path.join(flowdir, name + ".bfevfl.json"), "w"), ensure_ascii=False, indent=1)

    # Small chests and every other get: Event0 -> RandoKeyName -> RandoKeyWait -> RandoKeyIs0..
    doc = load("GetPouchContent")
    fc = doc["flowchart"]
    ev = {e["name"]: e for e in fc["events"]}
    assert not any(n.startswith("RandoKey") for n in ev), "already patched"
    assert ev["Event0"]["next"] == "Event83"
    declare(fc, "GameDataActor", "actions", "EventTriggerSetGameDataString64")
    fc["events"] += name_and_wait("RandoKey", {"argument": "ActorName"}, chain(fc, "RandoKey", made, "Event83",
                                                                              "Event83"))
    ev["Event0"]["next"] = "RandoKeyName"
    save("GetPouchContent", doc)

    # Big chests: Success_AddContent -> RandoBigName -> RandoBigWait -> RandoBigIs0..
    doc = load("Dm_SY_Treasurebox")
    fc = doc["flowchart"]
    assert not any(e["name"].startswith("RandoBig") for e in fc["events"]), "already patched"
    ep = fc["entry_points"]["Success_AddContent"]
    vanilla_main = "Event19"
    assert ep["main_event"] == vanilla_main and any(
        e["name"] == vanilla_main and e.get("query") == "EventQueryTreasureBoxIsDungeonCommonItemInside"
        for e in fc["events"])
    declare(fc, "GameDataActor", "actions", "EventTriggerSetGameDataString64")
    declare(fc, "GameSystemActor", "actions", "EventWait")
    fc["events"] += name_and_wait("RandoBig", {"argument": "ContentName"},
                                  chain(fc, "RandoBig", made, vanilla_main, "RandoBigDisplay"))
    fc["events"].append({"name": "RandoBigDisplay", "type": "subflow", "flowchart": "GetPouchContent",
                         "entry_point": "DisplayGetByActorName",
                         "params": {"ActorName": {"argument": "ContentName"}}, "next": "Event15"})
    ep["main_event"] = "RandoBigName"
    ep["subflow_events"] = ep.get("subflow_events", []) + ["RandoBigDisplay"]
    save("Dm_SY_Treasurebox", doc)

    counts = {k: len(z) for k, z in L.DUNGEON_KINDS.items()}
    print(f"dungeon items: {len(made)} actors {counts}")


if __name__ == "__main__":
    main()
