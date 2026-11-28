"""Item locations that are not chests: event gifts and items lying in scenes.

  nx2 dump NUP -p 1 --dir Event/EventFlow --dir Banc --dir GameData -o DUMP
  python3 -I locations_events.py DUMP/romfs -o salidas/randomizer

Two kinds, same record shape as locations_chests.py (id, zone, dungeon,
item, category, random, not_random, files) plus where the item is named:

  event   an event flow gives the item by name: a subflow call to
          GetPouchContent / Dm_SY_GetInEvent with `ActorName`, a call to
          NpcCommon's hand-over (`ReveiveItem`, sic, or `ReceiveItem`) or the
          Skulltula house reward (`TakenRewardActor`), or an
          EventTriggerAddOrRemovePouchContent with `Actor`. `flow`, `event`
          and `param` say which parameter to rewrite; `events` lists every
          event that gives the location's item (`event_items`: their vanilla
          items, `event_params`: their parameter), as one prize can have several branches (a bag upgrade
          gives the medium or the large bag depending on the pouch);
          `files` lists every version of the flow (X.bfevfl and
          X.110.bfevfl). `isget` says the flow checks IsGet.<vanilla item>.
          Songs are also added by Dm_SY_Ocarina when learnt (`also_adds`).
  loose   an actor placed in a Banc scene (heart pieces, boss heart
          containers): `hash`, `gyaml`, `pos`; saved by its Hash like chests.

EVENTS is curated: the item gifts worth randomizing whose giver is known.
Left out, with the reason, in SKIPPED: shops and repeatable sales and
upgrades given at several thresholds of a minigame. `direct` says an event
adds the item to the pouch itself (EventTriggerAddOrRemovePouchContent),
not through GetPouchContent, so the mod's progressive and dungeon-item
chains do not run there.
"""

import argparse
import glob
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from locations_chests import DUNGEONS, category as chest_category, saved_flags  # noqa: E402

# id: (zone, flow, event or (events...)): several events are branches of one
# prize, all get the new item.
EVENTS = {
    "song.zeldas_lullaby": ("HyruleCastle", "Dm_MelodyGet_Zelda", "Event111"),
    "song.eponas_song": ("LonLonRanch", "Dm_MelodyGet_Epona", "Event11"),
    "song.sarias_song": ("SacredForestMeadow", "Dm_MelodyGet_Saria", "Event109"),
    "song.suns_song": ("Graveyard", "Dm_MelodyGet_Sun_03", "Event34"),
    "song.song_of_time": ("TempleOfTime", "Dm_MelodyGet_Time", "Event4"),
    "song.song_of_storms": ("KakarikoVillage", "Dm_MelodyGet_Storm", "Event29"),
    "song.minuet": ("SacredForestMeadow", "Dm_MelodyGet_Forest", "Event22"),
    "song.bolero": ("DeathMountainCrater", "Dm_MelodyGet_Fire", "Event192"),
    "song.serenade": ("IceCavern", "Dm_MelodyGet_Water", "Event29"),
    "song.nocturne": ("KakarikoVillage", "Dm_MelodyGet_Shadow", "Event21"),
    "song.prelude": ("TempleOfTime", "Dm_MelodyGet_Shine", "Event53"),
    "song.requiem": ("DesertColossus", "Dm_MelodyGet_Spilit", "Event17"),
    "npc.zeldas_letter": ("HyruleCastle", "Dm_HrlCastle_0050", "Event59"),
    "npc.darunia_bracelet": ("GoronCity", "Dm_Goron_0030", "Event127"),
    "npc.gerudo_card": ("GerudoFortress", "Dm_Gerudo_0025", "Event294"),
    "npc.potions_bottle": ("Market", "Npc_Hylia_020_Shop_Child", "Event171"),
    "npc.poe_bottle": ("Market", "Npc_Hylia_048_BottleShop", "Event329"),
    "npc.rooftop_heart": ("KakarikoVillage", "Npc_Hylia_001_Adult", "Event4"),
    "npc.dampe_heart": ("Graveyard", "Npc_Hylia_Dampe_001", "Event628"),
    "npc.skull_kid_heart": ("LostWood", "Npc_SkullKid_Child", "Event71"),
    "npc.forest_ocarina_heart": ("LostWood", "Npc_SkullKid_Child_02", "Event24"),
    "npc.light_arrows": ("TempleOfTime", "Dm_TimeTemple_0130", "Event85"),
    "fairy.din": ("HyruleCastle", "Dm_FairyFountain_Din", "Event212"),
    "fairy.farore": ("ZoraFountain", "Dm_FairyFountain_Frore", "Event174"),
    "fairy.nayru": ("DesertColossus", "Dm_FairyFountain_Nayru", "Event163"),
    "fairy.magic": ("DeathMountainTrail", "Dm_FairyFountain_Power", "Event141"),
    "fairy.double_magic": ("HyruleCastle", "Dm_FairyFountain_Wisdom", "Event144"),
    "fairy.double_defense": ("DeathMountainCrater", "Dm_FairyFountain_Courage", "Event144"),
    "minigame.diving": ("ZoraDomain", "MiniGame_Diving", "Event21"),
    # Two paths each, behind the same "got it" flag.
    "minigame.fishing_child": ("LakeHylia", "MiniGame_Fishing", ("Event821", "Event573")),
    "minigame.fishing_adult": ("LakeHylia", "MiniGame_Fishing", ("Event822", "Event579")),
    "minigame.frogs": ("ZoraRiver", "MiniGame_FrogTenors", "Event384"),
    "minigame.horseback_archery": ("GerudoFortress", "Minigame_HorsebackArchery", "Event322"),
    # Rewards for doing something (each behind its own flag, not IsGet).
    "npc.skulltulas_10": ("KakarikoVillage", "GatheringTokenGold", "Event398"),
    "npc.skulltulas_20": ("KakarikoVillage", "GatheringTokenGold", "Event75"),
    "npc.skulltulas_30": ("KakarikoVillage", "GatheringTokenGold", "Event194"),
    "npc.skulltulas_40": ("KakarikoVillage", "GatheringTokenGold", "Event200"),
    "npc.skulltulas_50": ("KakarikoVillage", "GatheringTokenGold", "Event219"),
    "npc.rolling_goron": ("GoronCity", "Npc_Goron_006_Child", ("Event58", "Event92")),
    "npc.lake_dive_heart": ("LakeHylia", "Npc_Hylia_045_Child", "Event113"),
    "npc.richard_dog": ("Market", "SubEvent_FindRichard", "Event16"),
    "npc.cucco_bottle": ("KakarikoVillage", "Minigame_CatchCucco", "Event181"),
    "npc.lost_woods_seeds": ("LostWood", "Dm_LostWood_0040", ("Event30", "Event17")),
    "npc.deku_theater_sticks": ("LostWood", "LostWood_ScrubForestStageElder_SkullMaskFirst", ("Event29", "Event32")),
    "npc.deku_theater_nuts": ("LostWood", "LostWood_ScrubForestStageElder_TrueMaskFirst", ("Event2", "Event31")),
    "minigame.bombchu_bowling_1": ("Market", "MiniGame_BombchuBowling", "Event309"),
    "minigame.bombchu_bowling_2": ("Market", "MiniGame_BombchuBowling", ("Event304", "Event306")),
    "minigame.bombchu_bowling_3": ("Market", "MiniGame_BombchuBowling", "Event143"),
    "minigame.market_shooting": ("Market", "MiniGame_HitTarget", ("Event241", "Event378")),
    "minigame.kakariko_shooting": ("KakarikoVillage", "MiniGame_HitTarget", ("Event381", "Event242")),
    "minigame.horseback_archery_quiver": ("GerudoFortress", "Minigame_HorsebackArchery", ("Event320", "Event319")),
    "minigame.talon_cuccos": ("LonLonRanch", "Minigame_FindOutCucco", "Event23"),
    # Ocarinas: added directly (EventTriggerAddOrRemovePouchContent), then shown.
    "ocarina.fairy": ("LostWood", "Dm_Kokiri_0155", ("Event68", "Event77")),
    "ocarina.time": ("HyruleField", "Dm_MelodyGet_Time", ("Event70", "Event229")),
    # Tunics: Darunia's son, King Zora thawed.
    "tunic.goron": ("GoronCity", "SageOfFire", "Event18"),
    "tunic.zora": ("ZoraDomain", "SageOfWater", "Event242"),
    # Adult trade sequence (the Pocket Cucco hatches from the egg by itself).
    "trade.egg": ("KakarikoVillage", "Npc_Hylia_049_Adult", "Event264"),
    "trade.cojiro": ("KakarikoVillage", "Npc_Hylia_049_Adult", "Event234"),
    "trade.mushroom": ("LostWood", "Npc_Hylia_017_Adult", ("Event100", "Event116")),
    "trade.potion": ("KakarikoVillage", "Npc_Hylia_053_Adult", "Event167"),
    "trade.saw": ("LostWood", "Npc_Kokiri_Fado_Adult", "Event123"),
    "trade.broken_sword": ("GerudoValley", "Npc_Hylia_012_Adult", "Event58"),
    "trade.prescription": ("DeathMountainTrail", "Npc_Goron_Biggoron_Adult", "Event232"),
    "trade.frog": ("ZoraDomain", "Npc_Zora_KingZora_adult", ("Event131", "Event87")),
    "trade.eye_drops": ("LakeHylia", "Npc_Hylia_045_Adult", ("Event26", "Event27", "Event45")),
    "trade.claim_check": ("DeathMountainTrail", "Dm_DeathMtTrail_0050", "Event21"),
    "trade.biggoron_sword": ("DeathMountainTrail", "Npc_Goron_Biggoron_Adult", "Event123"),
    # Dungeon rewards (category reward): shuffled among themselves only. What
    # the world checks are quest flags set when the dungeon is cleared
    # (Get_StoneOfForest_IsCompleted_Exp...), not the stones in the pouch.
    "reward.InsideTheDekuTree": ("InsideTheDekuTree", "Dm_Kokiri_0130", "Event22"),
    "reward.DodongoCavern": ("DodongoCavern", "Dm_DeathMtTrail_0025", "Event26"),
    "reward.InsideJabuJabuBelly": ("InsideJabuJabuBelly", "Dm_ZoraFountain_0030", "Event3"),
    "reward.ForestTemple": ("ForestTemple", "Dm_Awake_Forest_Get", "Event13"),
    "reward.FireTemple": ("FireTemple", "Dm_Awake_Fire_Get", "Event13"),
    "reward.WaterTemple": ("WaterTemple", "Dm_Awake_Water_Get", "Event13"),
    "reward.ShadowTemple": ("ShadowTemple", "Dm_Awake_Shadow_Get", "Event3"),
    "reward.SpiritTemple": ("SpiritTemple", "Dm_Awake_Spirit_Get", "Event14"),
    "reward.light": ("TempleOfTime", "Dm_SageRoom_0005", "Event48"),
    # One-time Deku scrubs (Enemy_Scrub_Business_Common): the Banc's
    # ScrubBusiness_ShopItemActorName0 only picks the branch, these events
    # give the item (Shop_SelectItemName is the get demo's).
    "scrub.heart_field": ("HyruleField", "Enemy_Scrub_Business_Common", ("Event645", "Event653")),
    "scrub.heart_crater": ("DeathMountainCrater", "Enemy_Scrub_Business_Common", ("Event293", "Event144")),
    "scrub.sticks": ("LostWood", "Enemy_Scrub_Business_Common", ("Event322", "Event317", "Event555")),
    "scrub.nuts": ("LostWood", "Enemy_Scrub_Business_Common", ("Event326", "Event318")),
}

SKIPPED = {
    "Dm_InsideJabu_Jabu_0030 Event181 (Ruto shows the stone)": "only shown",
    "Dm_TimeTemple_0030, DoorOfTime, Dm_FinalBattle_0010 (Master Sword)": "fixed (adult age)",
    "Npc_Bonooru (Scarecrow's Song)": "the player composes it, over two visits",
    "Npc_Zora_011_Shop_Adult (Zora Tunic)": "sale",
    "SubEvent_GetSwordBigGoron (the egg hatches)": "automatic",
    "Npc_Hylia_023_Shop_Child, SubEvent_MaskSalesman, Npc_Hylia_030_Child": "masks (the salesman's chain)",
    "Enemy_Scrub_Business_* (but the one-time sales), Npc_Hylia_053_Adult, Animal_Cow": "repeatable sales",
    "GatheringTokenGold Event215, MiniGame_HorseRace, Npc_Hylia_RunningMan_Adult, MiniGame_Fishing (rupees), "
    "MiniGame_BombchuBowling Event81, MiniGame_HitTarget Event8/382, MiniGame_Diving Event15":
        "repeatable rupees, or prizes with the item in an argument",
    "MiniGame_Fishing Event567 (rod)": "rented and given back",
    "Minigame_FindOutCucco Event244/304": "milk sale",
}

GIVE_KEYS = ("ActorName", "Actor", "ReveiveItem", "ReceiveItem", "TakenRewardActor")
LOOSE = {"Obj_Heart_Piece", "Obj_GerudoValley_Heart_Piece", "Obj_Heart_Container"}


def category(item, lid=""):
    if lid.startswith("reward."):
        return "reward"
    if item.startswith("Item_Melody_"):
        return "song"
    if item == "Obj_Heart_Container":
        return "heart"
    return chest_category(item)


def flow_events(evdir):
    """flow name -> {event name: event} for every X.json (X.110.json apart)."""
    out = {}
    for f in glob.glob(os.path.join(evdir, "*.json")):
        name = os.path.basename(f)[:-5]
        d = json.load(open(f))
        if "flowchart" in d:
            out[name] = {e["name"]: e for e in d["flowchart"].get("events", [])}
    return out


def given(ev):
    p = ev.get("params") or {}
    if p.get("GameDataName") == "Shop_SelectItemName" and isinstance(p.get("Value"), str):
        return "Value", p["Value"]
    for key in GIVE_KEYS:
        if isinstance(p.get(key), str):
            return key, p[key]
    raise ValueError(f"{ev['name']}: no literal item")


def loose_items(romfs, flags):
    out = {}
    for f in sorted(glob.glob(os.path.join(romfs, "Banc/**/*.bcett.byml.yml"), recursive=True)):
        rel = "romfs/" + os.path.relpath(f, romfs)[:-len(".yml")] + ".zs"
        zone = os.path.basename(os.path.dirname(f))
        text = open(f).read().split("\nAiGroups:\n")[0]
        for blk in re.split(r"\n  - ", "\n" + text):
            g = re.search(r"\n\s*Gyaml: (\S+)", "\n" + blk)
            h = re.search(r"Hash: !ul (\d+)", blk)
            if not (g and h) or g.group(1) not in LOOSE:
                continue
            t = re.search(r"Translate:\s*\n\s*- (\S+)\s*\n\s*- (\S+)\s*\n\s*- (\S+)", blk)
            r = out.setdefault(h.group(1), {
                "id": h.group(1), "kind": "loose", "zone": zone, "dungeon": zone in DUNGEONS,
                "gyaml": g.group(1), "item": "Obj_Heart_Piece" if "Heart_Piece" in g.group(1) else g.group(1),
                "pos": [float(x) for x in t.groups()] if t else None, "hash": h.group(1),
                "saved": h.group(1) in flags, "files": []})
            r["files"].append(rel)
    return list(out.values())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("romfs", help="nx2 dump romfs with Event/EventFlow as JSON, Banc and GameData as YAML")
    ap.add_argument("-o", "--out", default="salidas/randomizer")
    a = ap.parse_args()

    evdir = os.path.join(a.romfs, "Event/EventFlow")
    flows = flow_events(evdir)
    locs = []
    for lid, (zone, flow, evs) in EVENTS.items():
        evs = [evs] if isinstance(evs, str) else list(evs)
        given_by = {e: given(flows[flow][e]) for e in evs}
        param, item = given_by[evs[0]]
        files = [f"romfs/Event/EventFlow/{n}.bfevfl.zs" for n in (flow, flow + ".110") if n in flows]
        for n in files[1:]:
            for e in evs:
                assert given(flows[flow + ".110"][e]) == given_by[e], (lid, n)
        isget = any((e.get("params") or {}).get("GameDataName") == "IsGet." + item for e in flows[flow].values())
        direct = any(flows[flow][e].get("action") == "EventTriggerAddOrRemovePouchContent" for e in evs)
        loc = {"id": lid, "kind": "event", "zone": zone, "dungeon": zone in DUNGEONS, "item": item,
               "category": category(item, lid), "flow": flow, "event": evs[0], "events": evs,
               "event_items": {e: it for e, (_, it) in given_by.items()},
               "event_params": {e: p for e, (p, _) in given_by.items()}, "param": param, "isget": isget, "direct": direct,
               "files": files, "random": True, "not_random": []}
        if item.startswith("Item_Melody_"):
            oc = [e["name"] for e in flows["Dm_SY_Ocarina"].values()
                  if (e.get("params") or {}).get("Actor") == item]
            loc["also_adds"] = [{"flow": "Dm_SY_Ocarina", "event": n, "param": "Actor"} for n in oc]
        locs.append(loc)

    for r in loose_items(a.romfs, saved_flags(a.romfs)):
        r["category"] = category(r["item"])
        r["random"], r["not_random"] = r["saved"], [] if r["saved"] else ["no saved flag"]
        locs.append(r)
    locs.sort(key=lambda l: (l["kind"], not l["dungeon"], l["zone"], l["id"]))

    os.makedirs(a.out, exist_ok=True)
    json.dump({"locations": locs, "skipped": SKIPPED},
              open(os.path.join(a.out, "locations_events.json"), "w"), ensure_ascii=False, indent=1)
    ev = [l for l in locs if l["kind"] == "event"]
    lo = [l for l in locs if l["kind"] == "loose"]
    print(f"events: {len(ev)}  loose: {len(lo)} ({sum(l['random'] for l in lo)} randomizable)")
    for l in locs:
        print(f"  {l['kind']:7} {l['zone']:22} {l['item']:30} {l['id']}")


if __name__ == "__main__":
    main()
