"""Logic of the chest randomizer: what it takes to reach each chest.

The rules are conservative: a rule may ask for more than the game needs,
never less, so that every seed the generator accepts can be finished. A rule
that asks too little could hide a required item behind itself.

A song in a rule means the song and an ocarina (fill.py adds the
ocarina to every song name). Songs are items like any other: a song
location gives its item with no lesson (apply.py removes the learning
calls), so it needs no ocarina.

Expressions use item, event and macro names with `and`, `or`, `not`,
parentheses, `True`, `child` and `adult`. They are evaluated in an age
context: `child` / `adult` say which age is being tried (adult needs the
Master Sword event).

  ITEMS   randomized chest contents that matter (game actor -> logic name).
  MACROS  named sub-expressions, evaluated in the same age context
          (places: "can child/adult be in Gerudo Valley").
  EVENTS  world state that persists across ages once achieved: songs,
          stones, medallions, NPC items, dungeons cleared. Not randomized.
  DUNGEONS  per dungeon: access, "early" (enough to reach the chest that
          holds the dungeon's own vanilla item) and "clear" (enough to open
          every chest). Chests get `clear`, except the vanilla item's chest,
          which gets `early`, so the vanilla game is solvable.
  RULES   rules by location id outside the dungeon rules: overworld chests,
          event gifts (songs, fairies, NPCs) and loose items. A rule here
          wins over the dungeon one. A location without a rule is junk only:
          it never holds a progression item (its access is not checked well
          enough yet). Rules marked "estimated" come from the N64 game and
          the position, not from checking the remake.

Based on the N64 game and adjusted to the remake where the data showed a
difference (hover boots are in the Shadow Temple, the Golden Gauntlets in
Ganon's Castle, the Silver Gauntlets and Mirror Shield chests sit on the
Desert Colossus hands). The ocarinas, tunics and adult trade items are
shuffled like any item. The spiritual stones and medallions are shuffled
among the dungeon rewards only (category reward): the world checks quest
flags set when a dungeon is cleared, not the items, so EVENTS keeps
"KokiriEmerald" etc. as "that dungeon cleared".

Boss keys, maps and compasses are shuffled too, as one actor per dungeon
(dungeon_actor; dungeon_items.py makes them count for their own dungeon), and the
small keys (fill.py --keys) one by one (SmallKey_<Zone>#n) or as key
rings (as the N64 randomizer's Key Rings option: one item per dungeon,
KeyRing_<Zone>, gives all of its shuffled small keys; the other key spots
get junk). With the room-by-room logic (regions.py) each dungeon location
asks for the keys of the doors in front of its room; without it (DUNGEONS
below) every location of a dungeon asks for all its keys, and its boss
heart and its "Clear" also for its boss key.
"""

ITEMS = {
    "Item_Sword_Kokiri": "KokiriSword",
    "Item_Range_SlingShot": "Slingshot",
    "Item_Boomerang": "Boomerang",
    "Item_BombBag_Small": "BombBag",
    "Item_Range_Bow": "Bow",
    "Item_Hammer": "Hammer",
    "Item_HeavyBoot": "IronBoots",
    "Item_HoverBoot": "HoverBoots",
    "Item_Hookshot": "Hookshot",
    "Item_Longshot": "Longshot",
    "Item_GlassTruth": "Lens",
    "Item_Gauntlet_Silver": "SilverGauntlets",
    "Item_Gauntlet_Gold": "GoldGauntlets",
    "Item_Shield_Mirror": "MirrorShield",
    "Item_Melody_ZeldaLullaby": "ZeldasLullaby",
    "Item_Melody_EponaSong": "EponasSong",
    "Item_Melody_SariaSong": "SariasSong",
    "Item_Melody_SunSong": "SunsSong",
    "Item_Melody_TimeSong": "SongOfTime",
    "Item_Melody_StormSong": "SongOfStorms",
    "Item_Melody_ForestMinuet": "MinuetOfForest",
    "Item_Melody_FireBolero": "BoleroOfFire",
    "Item_Melody_WaterSerenade": "SerenadeOfWater",
    "Item_Melody_ShadowNocturne": "NocturneOfShadow",
    "Item_Melody_LightPrelude": "PreludeOfLight",
    "Item_Melody_SpiritRequiem": "RequiemOfSpirit",
    "Item_ZeldaLetter": "ZeldasLetter",
    "Item_Gauntlet_Goron": "GoronBracelet",
    "Item_Token_Gerudo": "GerudoCard",
    "Item_Bottle": "Bottle",
    "Item_Arrow_Light": "LightArrows",
    "Item_DinFire": "DinsFire",
    "Item_FaroreWind": "FaroresWind",
    "Item_NayruLove": "NayrusLove",
    "Item_FairyBless_MP": "Magic",
    "Item_FairyBless_MPDouble": "DoubleMagic",
    "Item_FairyBless_DefenseDouble": "DoubleDefense",
    "Item_Scale_Silver": "SilverScale",
    "Item_Scale_Gold": "GoldScale",
    "Item_Ocarina_Fairy": "FairyOcarina",
    "Item_Ocarina_Time": "OcarinaOfTime",
    "Obj_Armor_Goron": "GoronTunic",
    "Obj_Armor_Zora": "ZoraTunic",
    # Adult trade sequence.
    "Item_PocketEgg": "PocketEgg",
    "Item_CojiroCucco": "Cojiro",
    "Item_OddMushroom": "OddMushroom",
    "Item_OddPowder": "OddPotion",
    "Item_PoacherSaw": "PoacherSaw",
    "Item_BrokenSword": "BrokenSword",
    "Item_Prescription": "Prescription",
    "Item_EyeballFrog": "EyeballFrog",
    "Item_EyeDrop": "EyeDrops",
    "Item_ClaimCheck": "ClaimCheck",
    "Item_Sword_Biggoron": "BiggoronSword",
}
SONGS = {v for k, v in ITEMS.items() if k.startswith("Item_Melody_")}

MACROS = {
    "Ocarina": "FairyOcarina or OcarinaOfTime",
    # Mido lets the child out once the Deku Tree is done; the adult leaves freely.
    "LeaveForest": "KokiriEmerald or adult",
    "Field": "LeaveForest",
    # The Kakariko guard lets the child up with Zelda's letter.
    "DeathMountain": "Field and ((child and ZeldasLetter) or adult)",
    "GoronCity": "DeathMountain",
    # The child gets past the boulder with bombs or by diving under it.
    "ZoraRiver": "Field and (adult or BombBag or SilverScale or GoldScale)",
    "ZoraDomain": "ZoraRiver and ZeldasLullaby",
    "ZoraFountainChild": "child and ZoraDomain and KingZoraMoved",
    "ZoraFountainAdult": "adult and ZoraDomain and KingZoraMoved",
    "BlastOrSmash": "BombBag or (adult and Hammer)",
    "Strength1": "GoronBracelet",
    # Upgrades are progressive (PROGRESSIVE): the first one found is the
    # lower level, so either item gives the lower level and both the upper.
    "HookshotA": "adult and (Hookshot or Longshot)",
    "LongshotA": "adult and Hookshot and Longshot",
    "Strength2": "adult and (SilverGauntlets or GoldGauntlets)",
    "Strength3": "adult and SilverGauntlets and GoldGauntlets",
    "LensM": "Lens and Magic",
    "GerudoValleyCross": "adult and (LongshotA or EponasSong)",
    "ColossusAdult": "adult and GerudoCard and LensM and (HoverBoots or LongshotA)",
    "SpiritChildEntry": "child and Field and RequiemOfSpirit and Slingshot",
    "SpiritMirror": "ColossusAdult and Strength2 and HookshotA",
}

EVENTS = {
    "KokiriEmerald": "InsideTheDekuTreeClear",
    "GoronRuby": "DodongoCavernClear",
    "RutosLetter": "child and Field",
    "KingZoraMoved": "child and ZoraDomain and RutosLetter",
    "ZoraSapphire": "InsideJabuJabuBellyClear",
    # The Door of Time: the three stones and the song (the Ocarina of Time
    # comes with the stones, where the song is taught).
    "MasterSword": "KokiriEmerald and GoronRuby and ZoraSapphire and SongOfTime",
    "FireArrows": "adult and WaterMedallion and Bow",
    "ForestMedallion": "ForestTempleClear",
    "FireMedallion": "FireTempleClear",
    "WaterMedallion": "WaterTempleClear",
    "ShadowMedallion": "ShadowTempleClear",
    "SpiritMedallion": "SpiritTempleClear",
    "SpiritChildDone": "SpiritChildEntry and Boomerang and BombBag",
    "SpiritAdultDone": "SpiritMirror and MirrorShield and BombBag and LensM and Bow",
}

ALL_MEDALLIONS = ("ForestMedallion and FireMedallion and WaterMedallion and ShadowMedallion "
                  "and SpiritMedallion")

# zone: (vanilla item found inside or None, access, early, clear). early and
# clear are added to access.
DUNGEONS = {
    "InsideTheDekuTree": ("Item_Range_SlingShot", "child and KokiriSword", "True", "True"),
    "DodongoCavern": ("Item_BombBag_Small",
                      "DeathMountain and ((child and (GoronBracelet or BombBag)) or "
                      "(adult and (Strength1 or BombBag or Hammer)))",
                      "True", "BombBag"),
    "InsideJabuJabuBelly": ("Item_Boomerang", "ZoraFountainChild and Bottle", "True", "Boomerang and Slingshot"),
    "ForestTemple": ("Item_Range_Bow", "HookshotA", "True", "Bow"),
    "FireTemple": ("Item_Hammer", "adult and DeathMountain and GoronTunic", "BombBag",
                   "BombBag and Hammer and HookshotA and Bow"),
    "WaterTemple": ("Item_Longshot", "adult and Field and IronBoots and ZoraTunic and HookshotA",
                    "ZeldasLullaby", "ZeldasLullaby and LongshotA and Bow"),
    "BottomOfTheWell": ("Item_GlassTruth", "child and Field and SongOfStorms", "KokiriSword",
                        "KokiriSword and LensM and BombBag and ZeldasLullaby"),
    "IceCavern": ("Item_HeavyBoot", "ZoraFountainAdult", "Bottle", "Bottle"),
    "ShadowTemple": ("Item_HoverBoot", "adult and NocturneOfShadow and DinsFire and Magic", "LensM",
                     "LensM and HoverBoots and HookshotA and BombBag and Bow"),
    # Its two vanilla items are on the Colossus hands (RULES below).
    "SpiritTemple": (None, "SpiritChildDone or SpiritAdultDone", "True", "SpiritChildDone and SpiritAdultDone"),
    "GerudoTrainingGround": (None, "GerudoValleyCross and GerudoCard", "True",
                             "Bow and LongshotA and Hammer and IronBoots and HoverBoots and Strength2 "
                             "and LensM and BombBag"),
    "InsideGanonCastle": ("Item_Gauntlet_Gold", f"adult and {ALL_MEDALLIONS}", "True",
                          "Bow and FireArrows and Magic and HookshotA and MirrorShield and BombBag and Hammer "
                          "and Bottle and LensM and HoverBoots and Strength3 and DinsFire"),
    # Two chests in the fortress (not a dungeon with a medallion).
    "GerudoFortress": (None, "GerudoValleyCross", "True", "HookshotA"),
}

# Entering a dungeon with room-by-room logic (fill.py): the way to its
# door, when DUNGEONS' access also asks for what is needed inside.
ROOM_ACCESS = {
    # The Desert Colossus: the child by the requiem, the adult also across
    # the desert.
    "SpiritTemple": "(Field and RequiemOfSpirit) or ColossusAdult",
}

# Locations outside the dungeon rules that may hold progression items.
RULES = {
    # Kokiri Forest: Kokiri Sword chest and the four Navi tutorial chests.
    "16757992849254467386": "child",
    "4555665598794293658": "child",
    "12786193094758345086": "child",
    "10831981390482426294": "child",
    "9725242744547055868": "child",
    # Graveyard: Dampe's race (1st goal chest: Hookshot, 2nd: heart piece),
    # shield grave (child, at night).
    "16041366920820397198": "adult and Field",
    "5534919361313859554": "adult and Field",
    "16912540161937823130": "child and Field",
    # Desert Colossus hands: reached from inside the Spirit Temple.
    "2490063409521505179": "SpiritChildEntry and Keys_SpiritTemple",
    "10012167258643363548": "SpiritMirror and Keys_SpiritTemple",

    # Songs (locations_events.py; the Serenade is in the Ice Cavern).
    "song.zeldas_lullaby": "child and Field",
    "song.eponas_song": "child and Field",
    "song.sarias_song": "child and LeaveForest and ZeldasLetter",
    "song.suns_song": "child and Field and ZeldasLullaby",
    "song.song_of_time": "child and Field and KokiriEmerald and GoronRuby and ZoraSapphire",
    "song.song_of_storms": "adult and Field",
    "song.minuet": "adult and Field",
    "song.bolero": "adult and DeathMountain",
    "song.nocturne": "adult and Field and ForestMedallion and FireMedallion and WaterMedallion",
    "song.prelude": "adult and ForestMedallion",
    "song.requiem": "ColossusAdult",
    # People.
    "npc.zeldas_letter": "child and Field",
    "npc.darunia_bracelet": "child and GoronCity and ZeldasLullaby and SariasSong",
    "npc.gerudo_card": "GerudoValleyCross",
    "npc.potions_bottle": "child and Field",
    "npc.poe_bottle": "adult and Field and Bow and EponasSong and Bottle",
    "npc.rooftop_heart": "adult and Field",
    "npc.dampe_heart": "child and Field",
    "npc.skull_kid_heart": "child and LeaveForest and SariasSong",
    "npc.forest_ocarina_heart": "child and LeaveForest",
    "npc.light_arrows": "adult and ShadowMedallion and SpiritMedallion",
    "npc.cucco_bottle": "child and Field",
    # Saria on the bridge, after the Deku Tree; Zelda at the moat, with the
    # three stones (as the Song of Time).
    "ocarina.fairy": "child and KokiriEmerald",
    "ocarina.time": "child and Field and KokiriEmerald and GoronRuby and ZoraSapphire",
    "tunic.goron": "adult and GoronCity and (BombBag or Bow or Strength1)",
    "tunic.zora": "ZoraFountainAdult and Bottle",
    # Adult trade: each step asks for the item before it.
    "trade.egg": "adult and Field",
    "trade.cojiro": "adult and Field and PocketEgg",
    "trade.mushroom": "adult and Field and Cojiro",
    "trade.potion": "adult and Field and OddMushroom",
    "trade.saw": "adult and Field and OddPotion",
    "trade.broken_sword": "GerudoValleyCross and PoacherSaw",
    "trade.prescription": "adult and DeathMountain and BrokenSword",
    "trade.frog": "adult and ZoraDomain and Prescription",
    "trade.eye_drops": "adult and Field and EyeballFrog",
    "trade.claim_check": "adult and DeathMountain and EyeDrops",
    "trade.biggoron_sword": "adult and DeathMountain and ClaimCheck",
    # Skulltula House (Kakariko): TokensN = N gold tokens found.
    **{f"npc.skulltulas_{n}": f"Field and Tokens{n}" for n in (10, 20, 30, 40, 50)},
    # One-time Deku scrubs (the Lost Woods ones need nothing).
    "scrub.heart_field": "Field and BlastOrSmash",
    "scrub.heart_crater": "DeathMountain and BlastOrSmash",
    # Shops (locations_shops.py), 4 slots each; prices stay under 100
    # rupees (shops.py), so no wallet is needed.
    **{f"shop.{shop}.{i}": rule for shop, rule in {
        "kokiri": "True",
        "market_bazaar": "child and Field", "market_potions": "child and Field", "bombchus": "child and Field",
        "kakariko_bazaar": "adult and Field", "kakariko_potions": "adult and Field",
        "goron": "GoronCity", "zora": "ZoraDomain"}.items() for i in range(4)},
    # Great fairies.
    "fairy.din": "child and Field and ZeldasLullaby and BombBag",
    "fairy.farore": "ZoraDomain and KingZoraMoved and ZeldasLullaby and BlastOrSmash",
    "fairy.nayru": "(SpiritChildEntry or ColossusAdult) and ZeldasLullaby and BombBag",
    "fairy.magic": "DeathMountain and ZeldasLullaby and BlastOrSmash",
    "fairy.double_magic": "adult and Field and ZeldasLullaby and Strength3",
    "fairy.double_defense": "adult and DeathMountain and ZeldasLullaby and Hammer",
    # Minigames.
    "minigame.diving": "child and ZoraDomain",
    "minigame.fishing_child": "child and Field",
    "minigame.fishing_adult": "adult and Field",
    "minigame.frogs": "child and ZoraRiver and ZeldasLullaby and EponasSong and SariasSong and SunsSong "
                       "and SongOfTime and SongOfStorms",
    "minigame.horseback_archery": "adult and GerudoCard and EponasSong and Bow",

    # Loose heart pieces, estimated (boss heart containers take the dungeon rule).
    "10331043360028932045": "adult and DeathMountain and GoronTunic and HoverBoots and BombBag",
    "744856631664786545": "adult and DeathMountain and GoronTunic and HoverBoots and BombBag",
    "715147239509454487": "DeathMountain and BlastOrSmash",
    "10592092054086534681": "ColossusAdult",
    "16129198288828948135": "adult and GerudoValleyCross and HookshotA",
    "2157466067026784951": "adult and Field and LongshotA",
    "13469300937852836203": "adult and Field and BlastOrSmash",
    "9814903750835309225": "child and Field and BombBag",
    "13389209437182306002": "adult and Field and HookshotA",
    "17926402522258180222": "adult and Field and HookshotA",
    "12406896586250888098": "ZoraFountainAdult and IronBoots",
    "8030885465575590602": "ZoraFountainAdult and IronBoots",
    "11455676800795329345": "child and ZoraRiver",
    "4189391771527808272": "child and ZoraRiver",
}

# Upgrade chains, lowest first. The mod's GetPouchContent turns any member
# into the lowest level not got yet (IsGet.<level>), so a longshot found
# first is a hookshot. Their items never go where the flow checks IsGet of
# the item it gives (logic.GATED, `isget` locations): that check would see
# the lower level already got.
PROGRESSIVE = [
    ["Item_Hookshot", "Item_Longshot"],
    ["Item_Gauntlet_Silver", "Item_Gauntlet_Gold"],
    ["Item_Scale_Silver", "Item_Scale_Gold"],
    ["Item_BombBag_Small", "Item_BombBag_Medium", "Item_BombBag_Large"],
    ["Item_BulletBag_Medium", "Item_BulletBag_Large"],
    ["Item_Quiver_Medium", "Item_Quiver_Large"],
    ["Item_StickBag_Medium", "Item_StickBag_Large"],
    ["Item_NutBag_Medium", "Item_NutBag_Large"],
    ["Item_Wallet_Medium", "Item_Wallet_Large"],
    # Chests and gifts hold the ocarinas' display actors (<ocarina>_Get).
    ["Item_Ocarina_Fairy", "Item_Ocarina_Time"],
]
# Display actors (ocarinas.py): the ocarinas themselves show nothing in a
# get-item demo.
SHOWN_AS = {"Item_Ocarina_Fairy": "Item_Ocarina_Fairy_Get", "Item_Ocarina_Time": "Item_Ocarina_Time_Get"}
# What a shop shelf sells (PouchContentParam.PouchActor) when it is not the
# item itself (shops.py); only Item_* and these go to shops.
# Gold Skulltulas out of dungeons (locations_skulltulas.py), by the ages of
# their scene: what usually reaches them (a boomerang or hookshot, bombs for
# the walls; the night is a wait). Those in dungeons follow the dungeon.
SKULLTULA_RULES = {
    "child": "child and Field and Boomerang and BlastOrSmash",
    "adult": "adult and Field and HookshotA and BlastOrSmash",
}
# Hidden pouch item: holding it, the minor loose items drop what the game
# drops (loose_items.py; the new-game menu gives it, extras.py).
MINOR_OFF = "Item_Rando_SueltosFijos"
SHOP_POUCH = {"Obj_Armor_Goron": "Armor_Adult_Goron", "Obj_Armor_Zora": "Armor_Adult_Zora"}

GOAL = "InsideGanonCastleClear and LightArrows and Bow and Magic"

# What can be left as in the game (fill.py --vanilla): group -> its
# locations. A vanilla group keeps its items where they are and the logic
# still counts them. The web version shows these as its options.
def _prefix(p):
    return lambda l: l["id"].startswith(p)


GROUPS = {
    "chests": lambda l: l["kind"] == "chest" and l["category"] not in ("small_key", "boss_key", "map_compass"),
    "songs": lambda l: l["category"] == "song",
    "npc": _prefix("npc."),
    "minigames": _prefix("minigame."),
    "fairies": _prefix("fairy."),
    "scrubs": _prefix("scrub."),
    "trade": _prefix("trade."),
    "ocarinas": _prefix("ocarina."),
    "tunics": _prefix("tunic."),
    "hearts": lambda l: l["kind"] == "loose",
    "rewards": lambda l: l["category"] == "reward",
    "shops": lambda l: l["kind"] == "shop",
    "skulltulas": lambda l: l["kind"] == "skulltula",
    "small_keys": lambda l: l["category"] == "small_key",
    "boss_keys": lambda l: l["category"] == "boss_key",
    "maps": lambda l: l["category"] == "map_compass",
}
# Gold Skulltula tokens stay on their Skulltulas unless asked (the user
# did not want enemy drops shuffled).
DEFAULT_VANILLA = ("skulltulas",)
# Shuffling the tokens needs the chests shuffled (fill.py).
REQUIRES = {"skulltulas": "chests"}


def fixed_ids(locs, vanilla):
    """The ids of the locations of the vanilla groups."""
    bad = set(vanilla) - set(GROUPS)
    assert not bad, f"unknown groups: {sorted(bad)}"
    return {l["id"] for l in locs if any(GROUPS[g](l) for g in vanilla)}

# Dungeon items: kind -> dungeons that have one (Banc census,
# codigo/scripts/llaves_mazmorras.py). KeyRing: the small keys the
# locations hold (KEY_RING); Gerudo Fortress keys are carried by the
# thieves and the loose keys of the Shadow Temple and the Well stay where
# they are.
WITH_MAP = ["InsideTheDekuTree", "DodongoCavern", "InsideJabuJabuBelly", "ForestTemple", "FireTemple",
            "WaterTemple", "ShadowTemple", "SpiritTemple", "BottomOfTheWell", "IceCavern"]
DUNGEON_KINDS = {
    "KeyRing": ["ForestTemple", "FireTemple", "WaterTemple", "ShadowTemple", "SpiritTemple", "BottomOfTheWell",
                "GerudoTrainingGround", "InsideGanonCastle"],
    "BossKey": ["ForestTemple", "FireTemple", "WaterTemple", "ShadowTemple", "SpiritTemple", "InsideGanonCastle"],
    "Map": WITH_MAP,
    "Compass": WITH_MAP,
}
# One small key of a dungeon (fill.py --keys loose/dungeon): the
# dungeons with key rings.
DUNGEON_KINDS["SmallKey"] = DUNGEON_KINDS["KeyRing"]
# Small keys a key ring gives (the shuffled chests' keys, per the census).
KEY_RING = {"ForestTemple": 5, "FireTemple": 8, "WaterTemple": 4, "ShadowTemple": 4, "SpiritTemple": 5,
            "BottomOfTheWell": 1, "GerudoTrainingGround": 9, "InsideGanonCastle": 1}
assert set(KEY_RING) == set(DUNGEON_KINDS["KeyRing"])
# The game's generic actors and their kind (the key ring is made from the
# small key).
DUNGEON_GENERIC = {f"Item_Dungeon_{k}": k for k in DUNGEON_KINDS}
TEMPLATE = {"KeyRing": "Item_Dungeon_SmallKey"}


def dungeon_actor(item, zone):
    """Item_Dungeon_Map found in ForestTemple -> Item_Dungeon_Map_ForestTemple."""
    assert zone in DUNGEON_KINDS[DUNGEON_GENERIC[item]], (item, zone)
    return f"{item}_{zone}"


def is_dungeon_actor(item):
    return any(item.startswith(g + "_") for g in DUNGEON_GENERIC)

# Event locations whose flows ask whether the player already has the
# vanilla item (IsGet.<item>) to decide whether to give it. The patcher
# points those checks, in the location's flow and in the flows listed here,
# at the new item, so the location must hold a unique item (one of ITEMS
# that is in the pool once).
GATED = {
    "fairy.din": ["Dm_FairyFountain_Din", "TriForcePoint"],
    "fairy.farore": ["Dm_FairyFountain_Din", "TriForcePoint"],
    "fairy.nayru": ["Dm_FairyFountain_Din", "TriForcePoint"],
    "fairy.magic": ["Dm_FairyFountain_Din", "TriForcePoint"],
    "fairy.double_magic": ["Dm_FairyFountain_Din", "TriForcePoint"],
    "fairy.double_defense": ["Dm_FairyFountain_Din", "TriForcePoint"],
    "song.song_of_storms": ["Npc_Hylia_009_Adult"],
    "song.minuet": ["Npc_Hylia_Sheik_Adult"],
    "song.bolero": ["AllSage"],
    "song.serenade": ["AllSage"],
    "song.requiem": ["AllSage"],
}
