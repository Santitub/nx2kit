"""The N64 randomizer's (OoTR) dungeon regions as data, with its rules
translated into this randomizer's logic language (logic.py).

The files come from fetch_ootr.sh (pinned commit, MIT licence). They
are only parsed (json, ast), never run.

Translation:
- items -> logic.ITEMS names (progressive ones as the logica macros);
- helpers (LogicHelpers.json) expanded, tricks and glitches (logic_*,
  glitch_*) False: the remake is checked without tricks;
- settings take this randomizer's choices (SETTINGS);
- small keys -> Keys_<Zone>_<count> (N64's count; fill.py decides what
  the remake asks), boss keys -> BossKey_<Zone>;
- consumables the player can always get (sticks, nuts, shields,
  bombchus, deku seeds...) -> ASSUMED (True), listed in the report;
- here(x) -> x (the region is the place); at('Region', x) -> the region's
  event "At_<Region>" and x.
"""
import ast
import json
import os
import re

# OoTR item name -> logic expression. `child`/`adult` are added by can_use.
ITEM = {
    "Kokiri_Sword": "KokiriSword", "Slingshot": "Slingshot", "Boomerang": "Boomerang",
    "Bomb_Bag": "BombBag", "Bombs": "BombBag", "Bow": "Bow", "Megaton_Hammer": "Hammer",
    "Iron_Boots": "IronBoots", "Hover_Boots": "HoverBoots", "Lens_of_Truth": "Lens",
    "Mirror_Shield": "MirrorShield", "Zeldas_Letter": "ZeldasLetter", "Goron_Tunic": "GoronTunic",
    "Zora_Tunic": "ZoraTunic", "Dins_Fire": "DinsFire", "Farores_Wind": "FaroresWind",
    "Nayrus_Love": "NayrusLove", "Light_Arrows": "LightArrows", "Fire_Arrows": "FireArrows",
    "Ice_Arrows": "False", "Blue_Fire_Arrows": "False",
    "Magic_Meter": "Magic", "Bottle": "Bottle", "Gerudo_Membership_Card": "GerudoCard",
    "Ocarina": "Ocarina", "Hookshot": "(Hookshot or Longshot)", "Longshot": "(Hookshot and Longshot)",
    "Silver_Gauntlets": "(SilverGauntlets or GoldGauntlets)",
    "Golden_Gauntlets": "(SilverGauntlets and GoldGauntlets)",
    "Goron_Bracelet": "GoronBracelet", "Silver_Scale": "(SilverScale or GoldScale)",
    "Golden_Scale": "(SilverScale and GoldScale)",
    # Pierre is in the remake (flow AppearPierre_ByScarecrowSong: entry
    # points for Dodongo, Forest, Fire, Water, Shadow x2, Gerudo Training
    # Ground and Spirit; Obj_ScarecrowMarker in those Bancs) and the song is
    # recorded with Bonooru/Pierre at Lake Hylia (Dm_SY_Ocarina_Scarecrow):
    # an ocarina and the lake (Field), then the hookshot to reach him.
    "Scarecrow": "(Ocarina and Field and (Hookshot or Longshot))",
    "Distant_Scarecrow": "(Ocarina and Field and Hookshot and Longshot)",
    # Bombchus need no bomb bag in the remake (checked in game by the user);
    # they are sold at the child market's bombchu shop, whose shelves 01, 02,
    # 07 and 08 are never shuffled (locations_shops.py takes 03-06). Blue
    # fire and fairies: a bottle (Shop_Bottle_BlueFire).
    "Bombchus": "Field", "Buy_Bombchu_5": "Field", "Blue_Fire": "Bottle", "Fairy": "Bottle",
    "Zeldas_Lullaby": "ZeldasLullaby", "Eponas_Song": "EponasSong", "Sarias_Song": "SariasSong",
    "Suns_Song": "SunsSong", "Song_of_Time": "SongOfTime", "Song_of_Storms": "SongOfStorms",
    "Minuet_of_Forest": "MinuetOfForest", "Bolero_of_Fire": "BoleroOfFire",
    "Serenade_of_Water": "SerenadeOfWater", "Nocturne_of_Shadow": "NocturneOfShadow",
    "Requiem_of_Spirit": "RequiemOfSpirit", "Prelude_of_Light": "PreludeOfLight",
    "Kokiri_Emerald": "KokiriEmerald", "Goron_Ruby": "GoronRuby", "Zora_Sapphire": "ZoraSapphire",
    "Forest_Medallion": "ForestMedallion", "Fire_Medallion": "FireMedallion",
    "Water_Medallion": "WaterMedallion", "Shadow_Medallion": "ShadowMedallion",
    "Spirit_Medallion": "SpiritMedallion", "Light_Medallion": "True",
}
PROGRESSIVE = {  # (OoTR progressive item, count) -> logic
    ("Progressive_Hookshot", 1): "(Hookshot or Longshot)",
    ("Progressive_Hookshot", 2): "(Hookshot and Longshot)",
    ("Progressive_Strength_Upgrade", 1): "(GoronBracelet or SilverGauntlets or GoldGauntlets)",
    ("Progressive_Strength_Upgrade", 2): "(SilverGauntlets or GoldGauntlets)",
    ("Progressive_Strength_Upgrade", 3): "(SilverGauntlets and GoldGauntlets)",
    ("Progressive_Scale", 1): "(SilverScale or GoldScale)",
    ("Progressive_Scale", 2): "(SilverScale and GoldScale)",
    ("Progressive_Wallet", 1): "True", ("Progressive_Wallet", 2): "True", ("Progressive_Wallet", 3): "True",
    ("Magic_Meter", 1): "Magic", ("Magic_Meter", 2): "(Magic and DoubleMagic)",
}
ADULT = {"Bow", "Megaton_Hammer", "Iron_Boots", "Hover_Boots", "Hookshot", "Longshot", "Silver_Gauntlets",
         "Golden_Gauntlets", "Goron_Tunic", "Zora_Tunic", "Mirror_Shield", "Fire_Arrows", "Light_Arrows",
         "Ice_Arrows", "Blue_Fire_Arrows", "Scarecrow", "Distant_Scarecrow", "Hylian_Shield"}
CHILD = {"Slingshot", "Boomerang", "Kokiri_Sword", "Sticks", "Deku_Shield"}
MAGIC = {"Dins_Fire", "Farores_Wind", "Nayrus_Love", "Lens_of_Truth", "Fire_Arrows", "Light_Arrows"}
# Always at hand (shops, drops, grass): not tracked by this randomizer.
ASSUMED = {"Sticks", "Nuts", "Deku_Shield", "Hylian_Shield",
           "Buy_Deku_Shield", "Buy_Hylian_Shield", "Deku_Seeds", "Fish", "Bugs", "Big_Poe", "Buy_Deku_Nut_5", "Buy_Deku_Stick_1", "Deku_Stick_Drop", "Deku_Nut_Drop",
           "has_bottle_for_fairy"}
# This randomizer's choices for OoTR settings (names as OoTR writes them).
SETTINGS = {
    "open_forest": "'closed_deku'", "open_kakariko": "'zelda'", "open_door_of_time": "False",
    "zora_fountain": "'closed'", "gerudo_fortress": "'normal'", "dungeon_shortcuts": "[]",
    "shuffle_dungeon_entrances": "False", "entrance_shuffle": "False", "shuffle_scrubs": "'off'",
    "damage_multiplier": "'normal'", "deadly_bonks": "'none'", "free_bombchu_drops": "False",
    "bombchus_in_logic": "False", "shuffle_silver_rupees": "False", "skip_child_zelda": "False",
    "shuffle_ganon_bosskey": "'vanilla'", "trials": "6", "skipped_trials": "{}",
    "complete_mask_quest": "False", "shuffle_interior_entrances": "False", "plant_beans": "False",
    "warp_songs": "True", "logic_rules": "'glitchless'", "dungeon_mq": "{}", "shuffle_overworld_entrances": "False",
    "open_forest_closed": "True", "adult_trade_shuffle": "False", "shuffle_individual_ocarina_notes": "False",
    "blue_fire_arrows": "False", "shuffle_hideout_entrances": "False", "shuffle_bosses": "'off'",
    "keyring_give_bk": "False", "shuffle_smallkeys": "'keysanity'", "shuffle_bosskeys": "'keysanity'",
    "shuffle_pots": "'off'", "shuffle_crates": "'off'", "shuffle_beehives": "False", "shuffle_freestanding_items": "'off'",
    "shuffle_wonderitems": "False", "starting_age": "'child'", "spawn_positions": "[]",
    "chicken_count": "7", "big_poe_count": "10", "lacs_condition": "'vanilla'", "bridge": "'medallions'",
    "require_gohma": "True", "dungeon_shortcuts_choice": "'off'", "shuffle_child_trade": "[]",
    "fix_broken_drops": "False", "ruto_already_f1_jabu": "False", "logic_no_night_tokens_without_suns_song": "False",
    "shuffle_ganon_tower": "False", "triforce_hunt": "False",
}
ZONE = {"Deku Tree": "InsideTheDekuTree", "Dodongos Cavern": "DodongoCavern", "Jabu Jabus Belly": "InsideJabuJabuBelly",
        "Forest Temple": "ForestTemple", "Fire Temple": "FireTemple", "Water Temple": "WaterTemple",
        "Shadow Temple": "ShadowTemple", "Spirit Temple": "SpiritTemple", "Bottom of the Well": "BottomOfTheWell",
        "Ice Cavern": "IceCavern", "Gerudo Training Ground": "GerudoTrainingGround", "Ganons Castle": "InsideGanonCastle"}


def read_json(path):
    """OoTR's JSON with '#' comments and multi-line strings."""
    lines = [re.sub(r'(",?)\s*#.*$', r"\1", l) for l in open(path).read().split("\n")
             if not l.strip().startswith("#")]
    return json.loads("\n".join(lines), strict=False)


def read_locations(path):
    """LocationList.py (as text): name -> (type, scene, flag, vanilla item)."""
    out = {}
    pat = re.compile(r'\(\s*"([^"]+)",\s*\("([^"]+)",\s*(0x[0-9A-Fa-f]+|None),\s*(\([^)]*\)|0x[0-9A-Fa-f]+|None|\d+)'
                     r',\s*[^,]*,\s*(\'[^\']*\'|None)')
    for m in pat.finditer(open(path).read()):
        out[m.group(1)] = (m.group(2), m.group(3), m.group(4), m.group(5).strip("'"))
    return out


class Translator:
    def __init__(self, helpers, zone):
        self.helpers = {}
        self.zone = zone
        for k, v in helpers.items():
            m = re.fullmatch(r"(\w+)\((\w+)\)", k)
            self.helpers[m.group(1) if m else k] = ((m.group(2),) if m else (), v)
        self.unknown = set()
        self.assumed = set()

    def __call__(self, rule):
        return self.expr(ast.parse(" ".join(rule.split()), mode="eval").body, {})

    # ------------------------------------------------------------------
    def expr(self, n, env):
        if isinstance(n, ast.BoolOp):
            op = " and " if isinstance(n.op, ast.And) else " or "
            parts = [self.expr(v, env) for v in n.values]
            return "(" + op.join(parts) + ")"
        if isinstance(n, ast.UnaryOp) and isinstance(n.op, ast.Not):
            return f"(not {self.expr(n.operand, env)})"
        if isinstance(n, ast.Constant):
            if n.value is True or n.value is False:
                return str(n.value)
            if isinstance(n.value, str):  # 'Event name': an OoTR event
                return event(n.value)
            raise ValueError(f"constant {n.value!r}")
        if isinstance(n, ast.Name):
            return self.name(n.id, env)
        if isinstance(n, ast.Tuple):
            item, count = n.elts[0].id, n.elts[1]
            count = count.value if isinstance(count, ast.Constant) else count.id
            return self.count(item, count, env)
        if isinstance(n, ast.Call):
            return self.call(n.func.id, n.args, env)
        if isinstance(n, ast.Compare):
            return self.compare(n, env)
        if isinstance(n, ast.Subscript):
            return "True" if self.value(n, env) else "False"
        raise ValueError(f"unsupported: {ast.dump(n)}")

    def value(self, n, env):
        """A constant or a setting (no code from the data is run)."""
        if isinstance(n, ast.Constant):
            return n.value
        if isinstance(n, (ast.List, ast.Tuple, ast.Set)):
            return [self.value(e, env) for e in n.elts]
        if isinstance(n, ast.Name):
            if n.id in env:
                return env[n.id]
            if n.id in SETTINGS:
                return ast.literal_eval(SETTINGS[n.id])
            return n.id  # a bare word passed to a helper (adult, both, keysanity...)
        if isinstance(n, ast.Subscript):  # skipped_trials['Forest']...: none skipped
            container = self.value(n.value, env)
            key = self.value(n.slice, env)
            return container.get(key, False) if isinstance(container, dict) else False
        self.unknown.add(f"value {ast.dump(n)[:60]}")
        return None

    def compare(self, n, env):
        left = self.value(n.left, env)
        for op, right in zip(n.ops, n.comparators):
            r = self.value(right, env)
            try:
                ok = {ast.Eq: lambda a, b: a == b, ast.NotEq: lambda a, b: a != b,
                      ast.In: lambda a, b: a in b, ast.NotIn: lambda a, b: a not in b,
                      ast.Lt: lambda a, b: a < b, ast.LtE: lambda a, b: a <= b,
                      ast.Gt: lambda a, b: a > b, ast.GtE: lambda a, b: a >= b}[type(op)](left, r)
            except TypeError:
                ok = False
            if not ok:
                return "False"
            left = r
        return "True"

    def count(self, item, count, env):
        if item.startswith("Small_Key_") or item.startswith("Small_Key_Ring_"):
            return f"Keys_{self.zone}_{count}"
        if (item, count) in PROGRESSIVE:
            return PROGRESSIVE[(item, count)]
        if item.startswith("Silver_Rupee_"):
            # Not shuffled: all the puzzle's rupees, each with its own rule
            # (regions.py makes this event from the N64 rupee locations).
            return silver_event(item[len("Silver_Rupee_"):])
        if item in ("Gold_Skulltula_Token",):
            return f"Tokens{count}"
        if item in ("Triforce_Piece", "Ocarina_A_Button"):
            return "True"
        self.unknown.add(f"count {item} {count}")
        return "False"

    def call(self, f, args, env):
        if f in ("here",):
            return self.expr(args[0], env)
        if f == "at":
            return f"({at_event(args[0].value)} and {self.expr(args[1], env)})"
        if f == "can_use":
            return self.can_use(args[0].id)
        if f == "can_play":
            return f"(Ocarina and {self.name(args[0].id, env)})"
        if f in ("has", "has_all_of", "has_any_of"):
            return self.name(args[0].id, env)
        if f == "region_has_shortcuts":
            return "False"
        if f in self.helpers:
            params, body = self.helpers[f]
            sub = dict(env)
            for p, a in zip(params, args):
                sub[p] = a.id if isinstance(a, ast.Name) else ast.unparse(a)
            return self.expr(ast.parse(" ".join(body.split()), mode="eval").body, sub)
        self.unknown.add(f"call {f}")
        return "False"

    def can_use(self, item):
        if item in ASSUMED:
            self.assumed.add(item)
            age = " and adult" if item in ADULT else " and child" if item in CHILD else ""
            return f"(True{age})"
        base = self.name(item, {})
        if item in MAGIC:
            base = f"({base} and Magic)"
        if item in ("Fire_Arrows", "Light_Arrows"):
            base = f"({base} and Bow)"
        if item in ADULT:
            return f"({base} and adult)"
        if item in CHILD:
            return f"({base} and child)"
        return base

    def name(self, w, env):
        if w in env:
            v = env[w]
            return v if v in ("True", "False") or not re.fullmatch(r"\w+", v) else self.name(v, {})
        if w in ("True", "False"):
            return w
        if w == "is_adult":
            return "adult"
        if w == "is_child":
            return "child"
        if w.startswith(("logic_", "glitch_")):
            return "False"
        if w in SETTINGS:
            return "True" if ast.literal_eval(SETTINGS[w]) else "False"
        if w in ITEM:
            return ITEM[w]
        if (w, 1) in PROGRESSIVE:  # a bare progressive item: the first one
            return PROGRESSIVE[(w, 1)]
        if w == "has_bottle":
            return "Bottle"
        if w in ASSUMED:
            self.assumed.add(w)
            return "True"
        if w.startswith("Small_Key_"):
            return f"Keys_{self.zone}_1"
        if w.startswith("Boss_Key_"):
            return f"BossKey_{ZONE.get(w[9:].replace('_', ' '), self.zone)}"
        if w in self.helpers:
            params, body = self.helpers[w]
            if not params:
                return self.expr(ast.parse(" ".join(body.split()), mode="eval").body, env)
        if re.fullmatch(r"[A-Z]\w*", w):
            return event(w)  # an OoTR event (region "events")
        self.unknown.add(w)
        return "False"


def _ident(s):
    return re.sub(r"\W", "", s.replace(" ", "_"))


def silver_event(puzzle):
    """Silver rupee puzzle (OoTR item suffix) -> its event: all collected."""
    return "Ev_Silver_" + _ident(puzzle)


def event(name):
    return "Ev_" + _ident(name)


def at_event(region):
    return f"At_{_ident(region)}"


def load(ootr_dir, name):
    helpers = read_json(os.path.join(ootr_dir, "LogicHelpers.json"))
    regions = read_json(os.path.join(ootr_dir, name + ".json"))
    return helpers, regions
