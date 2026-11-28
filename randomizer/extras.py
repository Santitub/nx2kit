"""The OOTRemakeRandomizer pieces that are not item placement.

  python3 -I extras.py --romfs DUMP_ROMFS -o MOD

Run after apply.py on the same MOD: a flow apply.py already wrote
(Dm_SY_Ocarina teaches songs) is edited there, the others are read from
DUMP_ROMFS (`nx2 dump` with Event/EventFlow as JSON, and
RSDB/GameAnalyzedEventInfo and Event/EventSetting as YAML). Writes into
MOD/romfs:

  GetPouchContent  (every item get) progressive upgrades: before Event0
            adds the item, a member of a logic.PROGRESSIVE chain becomes
            the lowest level not got yet (IsGet.<level>), so a longshot
            found first gives the hookshot. The ocarinas' display actors
            (logic.SHOWN_AS) become the ocarina of their level.
  OpeningEvent  a new game skips the Deku Tree intro and, before Navi's
            wake-up cutscene, asks whether to watch that cutscene.
  Dm_SY_Ocarina  taking out the ocarina asks Tocar / Viajar / Depuración
            (play, travel, debug; the menus are in Spanish): travel to any region with either age, and debug actions (every
            item, every song, stones and medallions, sword and shield,
            upgrades at maximum, hearts, open routes, empty the inventory).
            They are applied there and then (pouch and GameData), so
            nothing has to remember them.
  DisableSkip  off, so the title, intro and credits can be skipped.
  RSDB/GameAnalyzedEventInfo  the new subflow calls added to SubFlowList.
  Mals     the menus' texts, in EventFlowMsg/Dm_SY_Ocarina (the opening
            menu uses them too: a talk can name another flow's messages).
"""

import argparse
import copy
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import logic as L  # noqa: E402

MSG = "EventFlowMsg/Dm_SY_Ocarina"


# ---------------------------------------------------------------- flows

class Flow:
    """Adds events with fresh names to a BFEVFL JSON document."""

    def __init__(self, doc, prefix, talk, actor_defs):
        self.doc = doc
        self.fc = doc["flowchart"]
        self.prefix = prefix
        self.names = {e["name"] for e in self.fc["events"]}
        self.n = 0
        self.talk = talk
        self.actor_defs = actor_defs
        self.first = len(self.fc["events"])

    def actor(self, name):
        for a in self.fc["actors"]:
            if a["name"] == name and not a.get("sub_name"):
                return a
        a = copy.deepcopy(self.actor_defs[name])
        a["actions"], a["queries"] = [], []
        self.fc["actors"].append(a)
        return a

    def new(self, ev):
        while f"{self.prefix}{self.n}" in self.names:
            self.n += 1
        ev["name"] = f"{self.prefix}{self.n}"
        self.names.add(ev["name"])
        self.fc["events"].append(ev)
        if "actor" in ev:
            a = self.actor(ev["actor"])
            key, val = ("queries", ev["query"]) if ev["type"] == "switch" else ("actions", ev["action"])
            if val not in a[key]:
                a[key].append(val)
        return ev["name"]

    def action(self, actor, action, params, nxt):
        ev = {"type": "action", "actor": actor, "action": action}
        if params is not None:
            ev["params"] = params
        if nxt:
            ev["next"] = nxt
        return self.new(ev)

    def switch(self, actor, query, params, cases):
        """cases: list (case i -> cases[i]) or dict."""
        if isinstance(cases, list):
            cases = {str(i): c for i, c in enumerate(cases)}
        ev = {"type": "switch", "actor": actor, "query": query, "cases": cases}
        if params:
            ev["params"] = params
        return self.new(ev)

    def wait(self, frames, nxt):
        return self.action("GameSystemActor", "EventWait", {"IsWaitEnd": True, "Frames": frames}, nxt)

    def menu(self, label, choices):
        """Talk with choices [(label number, next event)] and its switch."""
        assert 1 <= len(choices) <= 4
        p = dict(self.talk, MessageId=f"{MSG}:{label}", ChoiceNumber=len(choices), ChoiceDefaultNo=0,
                 ChoiceCancelNo=0)
        for i in range(4):
            p[f"ChoiceLabel{i + 1}"] = choices[i][0] if i < len(choices) else 0
        sw = self.switch("GameSystemActor", f"EventQueryTalkChoice{len(choices)}", None, [c[1] for c in choices])
        return self.action("SystemTextNPC", "EventTalk", p, sw)

    def give(self, actors, nxt, num=1, equip=False):
        """Add (num > 0) or remove (num < 0) each actor, one frame apart,
        with no message."""
        for a in reversed(actors):
            nxt = self.wait(1, nxt)
            nxt = self.action("PouchSystemActor", "EventTriggerAddOrRemovePouchContent", {
                "Num": num, "IsEquipDIrect": equip, "IsSetMessageTargetActorName": False, "Actor": a,
                "IsGetEvent": False}, nxt)
        return nxt

    def set_bool(self, name, value, nxt):
        return self.action("GameDataActor", "EventTriggerSetGameDataBool",
                           {"GameDataName": name, "Index": -1, "Value": value}, nxt)

    def added_subflows(self):
        return [e["name"] for e in self.fc["events"][self.first:] if e["type"] == "subflow"]


def actor_defs(*docs):
    out = {}
    for d in docs:
        for a in d["flowchart"]["actors"]:
            if not a.get("sub_name"):
                out.setdefault(a["name"], a)
    return out


# ---------------------------------------------------------------- progressive

def progressive(doc, defs):
    """GetPouchContent: chain members become the lowest level not got."""
    fc = doc["flowchart"]
    ev = {e["name"]: e for e in fc["events"]}
    e0 = ev["Event0"]
    assert e0["action"] == "EventTriggerAddOrRemovePouchContent" and e0["params"]["Actor"] == {"argument": "ActorName"}
    into = [e for e in fc["events"] if e.get("next") == "Event0"]
    assert len(into) == 1, into
    f = Flow(doc, "RandoProg", None, defs)
    nxt = "Event0"
    for chain in reversed(L.PROGRESSIVE):
        adds = [f.new(dict(copy.deepcopy(e0), params=dict(e0["params"], Actor=a))) for a in chain]
        level = adds[-1]
        for k in reversed(range(len(chain) - 1)):
            # IsGet: case 0 = got it -> next level; 1 -> this level.
            level = f.switch("GameDataActor", "EventQueryIsGameDataBool",
                             {"GameDataName": f"IsGet.{chain[k]}", "Index": -1}, {"0": level, "1": adds[k]})
        # A display actor (an ocarina's _Get) gives its chain too.
        for name in reversed([n for a in chain for n in ([a, L.SHOWN_AS[a]] if a in L.SHOWN_AS else [a])]):
            nxt = f.switch("GameDataActor", "EventQueryIsGameDataString64",
                           {"GameDataName": "Shop_SelectItemName", "Index": -1, "Value": name}, {"0": level, "1": nxt})
    # EventTrigger* actions apply later: wait before comparing.
    nxt = f.wait(2, nxt)
    into[0]["next"] = f.action("GameDataActor", "EventTriggerSetGameDataString64", {
        "GameDataName": "Shop_SelectItemName", "Index": -1, "Value": {"argument": "ActorName"}}, nxt)
    return sum(map(len, L.PROGRESSIVE))


# ---------------------------------------------------------------- texts

class Texts:
    """Choice labels are numeric MSBT labels ("%04d") of MSG, questions are
    named labels."""

    def __init__(self):
        self.msgs = {}
        self.by_text = {}
        self.n = 300

    def choice(self, text):
        if text not in self.by_text:
            while self.n in RESERVED:
                self.n += 1
            self.by_text[text] = self.n
            self.msgs[f"+{self.n:04d}"] = text
            self.n += 1
        return self.by_text[text]

    def question(self, label, text):
        self.msgs["+" + label] = text
        return label


# The travel menu's numbers (kept from the ViajeRapido mod) are 100..159.
RESERVED = set(range(100, 160))


# ---------------------------------------------------------------- opening

SWORD_SHIELD = ["Item_Sword_Kokiri", "Obj_Shield_Deku"]
UPGRADES = ["Item_BombBag_Small", "Item_BombBag_Medium", "Item_BombBag_Large",
            "Item_BulletBag_Medium", "Item_BulletBag_Large", "Item_Quiver_Medium", "Item_Quiver_Large",
            "Item_StickBag_Medium", "Item_StickBag_Large", "Item_NutBag_Medium", "Item_NutBag_Large",
            "Item_Wallet_Medium", "Item_Wallet_Large"]
HEART = "Obj_Heart_Container"
# GameData flags of the open routes.
MIDO = ("KokiriForest_Npc_Kokiri_Mido_Child_Blocker", False)
DOOR_OF_TIME = ("Market_Child_TimeTempleDoor_Opened", True)


def opening(doc, talk, defs, tx, ask_minor=True):
    """OpeningEvent: skip the intro cutscene, then ask before Navi's
    cutscene (Event27 -> Event5) whether to shuffle the minor loose items
    (unless the build already decided) and whether to watch it."""
    fc = doc["flowchart"]
    ev = {e["name"]: e for e in fc["events"]}
    load = fc["entry_points"]["Opening_LoadingKokiriForest"]
    assert load["main_event"] == "Event3" and ev["Event3"]["params"]["EventName"] == "Dm_Kokiri_0000"
    load["main_event"] = "Event18"  # wait for the scene, fade in (as after a skip)
    assert ev["Event27"]["next"] == "Event5" and ev["Event5"]["params"]["EventName"] == "Dm_Kokiri_0030"
    f = Flow(doc, "RandoOpt", talk, defs)

    navi = f.menu(tx.question("Rando_Opt_Navi", "¿Ver la cinemática del despertar con Navi?"),
                  [(tx.choice("Saltar"), "Event25"), (tx.choice("Ver"), "Event5")])
    first = navi
    if ask_minor:
        # No: the hidden item that makes them drop the game's own (loose_items.py).
        first = f.menu(tx.question("Rando_Opt_Sueltos", "OOT Remake Randomizer\n¿Mezclar también los objetos "
                                   "menores de vasijas, rocas y cajas?"),
                       [(tx.choice("Sí"), navi), (tx.choice("No"), f.give([L.MINOR_OFF], navi))])
    ev["Event27"]["next"] = first
    return len(fc["events"]) - f.first


# ---------------------------------------------------------------- ocarina

# (text, child (banc, start), adult (banc, start)); one banc for both ages
# in dungeons.
REGIONS = [
    ("Bosque y Hyrule", [
        ("Bosque Kokiri", ("KokiriForest_Child", "EntrancePos"), ("KokiriForest_Adult", "EntrancePos")),
        ("Bosque Perdido", ("LostWood_Child", "LostWood_Entrance"), ("LostWood_Adult", "LostWood_Entrance")),
        ("Prado Sagrado", ("SacredForestMeadow_Child", "ForestMinuet"), ("SacredForestMeadow_Adult", "ForestMinuet")),
        ("Campo de Hyrule", ("HyruleField_Child", "EntrancePos"), ("HyruleField_Adult", "EntrancePos")),
        ("Mercado", ("Market_Child", "Market_Entrance"), ("Market_Adult", "Market_Entrance")),
        ("Templo del Tiempo", ("Market_Child", "LightPrelude"), ("Market_Adult", "LightPrelude")),
        ("Castillo de Hyrule", ("HyruleCastle", "HyruleCastle_Entrance"), ("GanonCastle", "GanonCastleEntrance")),
    ]),
    ("Kakariko, montaña y Zora", [
        ("Aldea Kakariko", ("KakarikoVillage_Child", "KakarikoVillage_Entrance"),
         ("KakarikoVillage_Adult", "KakarikoVillage_Entrance")),
        ("Cementerio", ("Graveyard_Child", "ShadowNocturne"), ("Graveyard_Adult", "ShadowNocturne")),
        ("Montaña de la Muerte", ("DeathMountainTrail_Child", "MountainTrail_KakarikoSide"),
         ("DeathMountainTrail_Adult", "MountainTrail_KakarikoSide")),
        ("Ciudad Goron", ("GoronCity_Child", "GoronCity_MountainTrailSide"),
         ("GoronCity_Adult", "GoronCity_MountainTrailSide")),
        ("Cráter", ("DeathMountainCrater_Child", "FireBolero"), ("DeathMountainCrater_Adult", "FireBolero")),
        ("Río Zora", ("ZoraRiver_Child", "ZoraRiver_Entrance"), ("ZoraRiver_Adult", "ZoraRiver_Entrance")),
        ("Dominio Zora", ("ZoraDomain_Child", "ZoraDomain_FromZoraRiver"),
         ("ZoraDomain_Adult", "ZoraDomain_FromZoraRiver")),
        ("Fuente Zora", ("ZoraFountain_Child", "ZoraFountain_FromZoraDomain"),
         ("ZoraFountain_Adult", "ZoraFountain_FromZoraDomain")),
    ]),
    ("Lago y Gerudo", [
        ("Lago Hylia", ("HyruleField_Child", "WaterSerenade"), ("HyruleField_Adult", "WaterSerenade")),
        ("Valle Gerudo", ("GerudoValley_Child", "GerudoValley_Entrance"),
         ("GerudoValley_Adult", "GerudoValley_Entrance")),
        # No child fortress: a child lands in the valley.
        ("Fortaleza Gerudo", ("GerudoValley_Child", "GerudoValley_Entrance"),
         ("GerudoFortress_Adult", "GerudoFortress_FromGerudoValley")),
        ("Desierto Encantado", ("HountedWasteland_Child", "EntrancePos"),
         ("HountedWasteland_Adult", "HountedWasteland_FromGerudoFortress")),
        ("Coloso del Desierto", ("DesertColossus_Child", "SpiritRequiem"), ("DesertColossus_Adult", "SpiritRequiem")),
    ]),
    ("Mazmorras", [
        ("Árbol Deku", ("InsideTheDekuTree", "Entrance")),
        ("Cueva de los Dodongos", ("DodongoCavern", "DodongoCavern_MountainTrailSide")),
        ("Tripa de Jabu-Jabu", ("InsideJabuJabuBelly", "InsideJabuJabuBelly_FromZoraFountain")),
        ("Templo del Bosque", ("ForestTemple", "ForestTemple")),
        ("Templo del Fuego", ("FireTemple", "FireTemple")),
        ("Templo del Agua", ("WaterTemple", "WaterTemple_FromLakeHylia")),
        ("Templo de la Sombra", ("ShadowTemple", "Entrance")),
        ("Templo del Espíritu", ("SpiritTemple", "SpiritTemple_Entrance")),
        ("Fondo del pozo", ("BottomOfTheWell", "Well_KakarikoSide")),
        ("Caverna de hielo", ("IceCavern", "IceCavern_FromZoraFountain")),
        ("Campo de entrenamiento", ("GerudoTrainingGround", "GerudoTrainingGround_FromGerudoFortress")),
        ("Castillo de Ganon", ("InsideGanonCastle", "Entrance")),
    ]),
]
# Travel labels, as in the ViajeRapido mod.
L_TRAVEL, L_PLAY, L_MORE, L_CANCEL, L_CHILD, L_ADULT = 100, 101, 102, 103, 104, 105
L_REGION, L_DEST = 110, 120

ALL_ITEMS = [
    "Item_Sword_Kokiri", "Obj_Shield_Deku", "Obj_Shield_Hylian", "Item_Shield_Mirror", "Item_Sword_Biggoron",
    "Obj_Armor_Goron", "Obj_Armor_Zora", "Item_HeavyBoot", "Item_HoverBoot",
    "Item_Range_SlingShot", "Item_Range_Bow", "Item_Arrow_Fire", "Item_Arrow_Ice", "Item_Arrow_Light",
    "Item_Boomerang", "Item_Hookshot", "Item_Longshot", "Item_Hammer", "Item_GlassTruth", "Item_MagicBean",
    "Item_DinFire", "Item_FaroreWind", "Item_NayruLove", "Item_Ocarina_Time",
    "Item_Bottle", "Item_Bottle", "Item_Bottle", "Item_Bottle",
    "Item_Gauntlet_Goron", "Item_Gauntlet_Silver", "Item_Gauntlet_Gold", "Item_Scale_Silver", "Item_Scale_Gold",
    "Item_FairyBless_MP", "Item_FairyBless_MPDouble", "Item_FairyBless_DefenseDouble",
    "Item_AgonyStone", "Item_Token_Gerudo", "Item_BombchuBundle_Large",
] + UPGRADES
SONGS = [a for a in L.ITEMS if a.startswith("Item_Melody_")]
STONES = ["Item_Stone_Forest", "Item_Stone_Fire", "Item_Stone_Water", "Item_Medal_Forest", "Item_Medal_Fire",
          "Item_Medal_Water", "Item_Medal_Shadow", "Item_Medal_Spirit", "Item_Medal_Light"]


def no_sword_cutscene(doc):
    """The Kokiri sword chest (GetEventName Get_StoneOfForest_GetSword)
    plays Dm_Kokiri_0063 after opening it, which equips the Kokiri sword
    whatever the chest held: skip it always (Navi's lines stay)."""
    ev = {e["name"]: e for e in doc["flowchart"]["events"]}
    cut = ev["Event372"]
    assert cut.get("params", {}).get("EventName") == "Dm_Kokiri_0063", cut
    assert ev["Event16"]["next"] == "Event372"
    ev["Event16"]["next"] = cut["next"]
    doc["flowchart"]["events"].remove(cut)
    return doc


def warp(f, banc, start):
    return f.action("GameSystemActor", "EventReserveBancChange", {
        "IsWaitEnd": True, "NextPosition": [0.0, 0.0, 0.0], "NextStartRot": [0.0, 0.0, 0.0],
        "NextBanc": banc, "NextStartPos": start, "BootEventName": "", "IsStartOnEvent": False,
        "EventStarterName": "", "IsItemWarp": False, "FadePattern": 2}, None)


def to_age(f, child, then):
    """Become a child (child=True) or an adult, if not already, then `then`."""
    era = f.new({"type": "subflow", "flowchart": "ReplaceEquipmentForEraChange",
                 "entry_point": "ReplaceEquipmentForEraChange",
                 "next": f.set_bool("Sequence_IsChildhood", child, then)})
    # EventQueryPlayerIsChild: case 0 = child.
    return f.switch("Player_Event", "EventQueryPlayerIsChild", None, [then, era] if child else [era, then])


def ocarina(doc, defs, tx):
    """Dm_SY_Ocarina: Tocar / Viajar / Depuración on taking out the ocarina."""
    entry, play = "PlayOcarinaFree", "Event84"
    talk = copy.deepcopy(next(e for e in doc["flowchart"]["events"] if e["name"] == "Event7")["params"])
    f = Flow(doc, "Tp", talk, defs)
    labels = {L_TRAVEL: "Viajar", L_PLAY: "Tocar la ocarina", L_MORE: "Más...", L_CANCEL: "Cancelar",
              L_CHILD: "Niño", L_ADULT: "Adulto"}
    end = f.wait(1, None)
    n_dest = L_DEST
    regions = []
    for r, (rname, dests) in enumerate(REGIONS):
        labels[L_REGION + r] = rname
        entries = []
        for d in dests:
            name, child = d[0], d[1]
            adult = d[2] if len(d) > 2 else child
            labels[n_dest] = name
            age = f.menu(tx.question("Tp_Age", "¿Con qué edad?"), [
                (L_CHILD, to_age(f, True, warp(f, *child))), (L_ADULT, to_age(f, False, warp(f, *adult))),
                (L_CANCEL, end)])
            entries.append((n_dest, age))
            n_dest += 1
        # Pages of 3 destinations + "Más...", built from the last one back.
        pages = [entries[i:i + 3] for i in range(0, len(entries), 3)]
        nxt = None
        for page in reversed(pages):
            tail = (L_CANCEL, end) if nxt is None else (L_MORE, nxt)
            nxt = f.menu(tx.question("Tp_Dest", "¿Adónde?"), page + [tail])
        regions.append((L_REGION + r, nxt))
    assert n_dest <= 160 and set(labels) <= RESERVED
    region = f.menu(tx.question("Tp_Region", "¿A qué zona?"), regions)

    done = f.wait(1, None)
    routes = f.menu(tx.question("Rando_Dbg_Routes", "Rutas abiertas (experimental)"), [
        (tx.choice("Mido aparta"), f.set_bool(*MIDO, done)),
        (tx.choice("Puerta del Tiempo"), f.set_bool(*DOOR_OF_TIME, done)),
        (tx.choice("Las dos"), f.set_bool(*MIDO, f.set_bool(*DOOR_OF_TIME, done))),
        (L_CANCEL, end)])
    hearts = f.menu(tx.question("Rando_Dbg_Hearts", "¿Cuántos contenedores de corazón añadir?"), [
        (tx.choice(f"+{n}"), f.give([HEART] * n, done)) for n in (2, 7)] + [
        (tx.choice("Al máximo (20)"), f.give([HEART] * 17, done)), (L_CANCEL, end)])
    page3 = f.menu(tx.question("Rando_Dbg_3", "Depuración"), [
        (tx.choice("Rutas abiertas"), routes),
        (tx.choice("Borrar inventario"), f.give(ALL_ITEMS, done, num=-1)),
        (L_CANCEL, end)])
    page2 = f.menu(tx.question("Rando_Dbg_2", "Depuración"), [
        (tx.choice("Espada y escudo"), f.give(SWORD_SHIELD, done, equip=True)),
        (tx.choice("Bolsas y monedero al máximo"), f.give(UPGRADES, done)),
        (tx.choice("Corazones"), hearts),
        (L_MORE, page3)])
    debug = f.menu(tx.question("Rando_Dbg_1", "Depuración"), [
        (tx.choice("Todos los objetos"), f.give(ALL_ITEMS, done)),
        (tx.choice("Todas las canciones"), f.give(SONGS, done)),
        (tx.choice("Piedras y medallones"), f.give(STONES, done)),
        (L_MORE, page2)])
    top = f.menu(tx.question("Tp_Menu", "Ocarina"), [(L_PLAY, play), (L_TRAVEL, region),
                                                     (tx.choice("Depuración"), debug)])

    ep = doc["flowchart"]["entry_points"][entry]
    assert ep["main_event"] == play
    ep["main_event"] = top
    ep["subflow_events"] = ep.get("subflow_events", []) + f.added_subflows()
    tx.msgs.update({f"+{k:04d}": v for k, v in labels.items()})
    return talk, len(doc["flowchart"]["events"]) - f.first


# ---------------------------------------------------------------- RSDB

ANALYZED = "RSDB/GameAnalyzedEventInfo.Product.111.rstbl.byml.yml"


def add_subflows(text, owner, new):
    """Add the flowcharts `new` to the SubFlowList of `owner`'s row and of
    every row whose SubFlowList has `owner`, keeping the lists sorted."""
    head, body = text.split("\n", 1)
    rows = [r for r in re.split(r"(?m)^(?=- )", body) if r]
    n = 0
    for i, r in enumerate(rows):
        rid = re.search(r'(?m)^[- ] __RowId: "?([^"\n]+)"?$', r).group(1)
        m = re.search(r"(?m)^  SubFlowList:\n((?:    - .*\n)+)", r)
        if not m:
            assert rid != owner
            continue
        subs = [line[6:] for line in m.group(1).splitlines()]
        if rid != owner and owner not in subs:
            continue
        subs = sorted(set(subs) | set(new), key=str.lower)  # the game sorts them case-blind
        rows[i] = r[:m.start(1)] + "".join(f"    - {x}\n" for x in subs) + r[m.end(1):]
        n += 1
    return head + "\n" + "".join(rows), n


# ---------------------------------------------------------------- main

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--romfs", required=True)
    ap.add_argument("-o", "--out", required=True)
    ap.add_argument("--minor-loose", choices=("ask", "yes", "no"), default="ask",
                    help="the minor loose items (loose_items.py --mode): only ask asks at a new game")
    a = ap.parse_args()
    out = os.path.join(a.out, "romfs")
    flowdir = os.path.join(out, "Event/EventFlow")
    os.makedirs(flowdir, exist_ok=True)

    def load(name):
        p = os.path.join(flowdir, name + ".bfevfl.json")
        if os.path.exists(p):
            return json.load(open(p))
        return json.load(open(os.path.join(a.romfs, "Event/EventFlow", name + ".json")))

    def save(name, doc):
        json.dump(doc, open(os.path.join(flowdir, name + ".bfevfl.json"), "w"), ensure_ascii=False, indent=1)

    docs = {n: load(n) for n in ("GetPouchContent", "OpeningEvent", "Dm_SY_Ocarina")}
    defs = actor_defs(*docs.values())
    tx = Texts()
    np = progressive(docs["GetPouchContent"], defs)
    talk, no = ocarina(docs["Dm_SY_Ocarina"], defs, tx)
    nop = opening(docs["OpeningEvent"], talk, defs, tx, ask_minor=a.minor_loose == "ask")
    sword = no_sword_cutscene(load("Get_StoneOfForest"))
    save("Get_StoneOfForest", sword)
    for n, d in docs.items():
        save(n, d)
    print(f"GetPouchContent: {np} progressive items; Dm_SY_Ocarina: +{no} events; OpeningEvent: +{nop} events")

    skip = "Event/EventSetting/EventSettingComponent/SkipSetting/DisableSkip.engine__event__SkipSetting.bgyml.yml"
    text = open(os.path.join(a.romfs, skip)).read()
    assert "IsDisableSkip: true" in text
    os.makedirs(os.path.dirname(os.path.join(out, skip)), exist_ok=True)
    open(os.path.join(out, skip), "w").write(text.replace("IsDisableSkip: true", "IsDisableSkip: false"))

    rsdb, n = add_subflows(open(os.path.join(a.romfs, ANALYZED)).read(), "Dm_SY_Ocarina",
                           ["ReplaceEquipmentForEraChange"])
    os.makedirs(os.path.dirname(os.path.join(out, ANALYZED)), exist_ok=True)
    open(os.path.join(out, ANALYZED), "w").write(rsdb)

    mals_path = os.path.join(out, "Mals/EUes.Product.110.sarc.json")
    mals = json.load(open(mals_path)) if os.path.exists(mals_path) else {}
    mals.setdefault(MSG, {}).update(tx.msgs)
    os.makedirs(os.path.dirname(mals_path), exist_ok=True)
    json.dump(mals, open(mals_path, "w"), ensure_ascii=False, indent=1)
    print(f"{ANALYZED}: {n} rows; {len(tx.msgs)} texts")


if __name__ == "__main__":
    main()
