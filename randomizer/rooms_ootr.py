"""Remake dungeon rooms -> N64 randomizer (OoTR) regions, by hand.

Read by regions.py. The room numbers are the remake's (rooms.py: Banc
DefaultDungeonRoomIndex / DungeonRoomID). They are NOT always the N64 room
numbers: the pots and freestanding hearts per room (OoTR LocationList vs
Banc) only agree in a few rooms (Deku, Fire 1/2, Ice 2/6, Jabu 6/14, Forest
2, Ganon 4/7/11, Water 17), so every room was placed from its contents.

Evidence used per room (salidas/randomizer/rooms/<Dungeon>.json):
- unique chests (map, compass, boss key, the dungeon item) and their N64
  region;
- enemies and mini-bosses (the Poe sisters, Flare Dancers, Dark Link, Dead
  Hand, Iron Knuckles...), gimmicks (silver rupees, Song of Time blocks,
  eye switches, hookshot targets, fake walls) named by the region;
- the doorways (links) between rooms and the key doors, against the region
  exits.
A room whose region is uncertain gets the later (stricter) candidate, or
several regions: a location there then needs all of them (conservative).

Per dungeon:
  rooms     remake room -> region name or list (short names: without the
            OoTR dungeon prefix); -1 = locations without a room.
  passages  doorways the Banc does not mark (open passages, holes, water):
            (room, room, why). "N64:" = taken from the N64 exit, the remake
            shows no doorway there (to check in the game).
  key_doors lock -> rooms, for the small key doors whose Banc entrance
            boxes do not show the other side: (lock room, x, y, z rounded)
            -> (rooms, why).
  areas     regions with no room of their own (a ledge, a water level,
            the far side of a room) -> the rooms they are in. Only for the
            doorway check; locations follow `rooms`.
  locations (room, kind) -> (N64 location or None, rule or None, why):
            a match by hand where the automatic one is wrong.
  exits     rule changes where the remake differs from N64:
            (from, to) -> (rule in logic.py language, why). None removes
            the exit.
"""

DATA = {
    "InsideTheDekuTree": {
        "rooms": {
            0: "Lobby", 1: "Slingshot Room", 2: "Slingshot Room", 3: "Lobby",
            4: ["Basement", "Basement Ledge"],
            5: "Basement Back Room", 6: "Basement Back Room", 7: "Basement Back Room",
            8: "Basement Back Room", 11: "Basement Back Room",
            9: "Before Boss", 10: "Queen Gohma Boss Room",
        },
        "passages": [
            (0, 1, "lobby ledge -> slingshot room (no door)"),
            (0, 3, "lobby upper floor -> compass room (no door)"),
            (0, 4, "the web in the lobby floor drops to the basement"),
            (4, 9, "the burnt web in the basement floor drops to the boss antechamber"),
        ],
    },
    "DodongoCavern": {
        "rooms": {
            0: "Beginning", 1: "Lobby",
            2: "Lower Right Side", 3: "Lower Right Side", 4: "Lower Right Side",
            5: "Lower Right Side", 6: "Lower Right Side", 18: "Lower Right Side",
            7: "Torch Room", 8: "Torch Room", 9: "Torch Room",
            10: "Staircase Room", 11: "Staircase Room", 12: "Climb",
            14: "Before Upper Lizalfos", 15: "Before Upper Lizalfos", 17: "Before Upper Lizalfos",
            16: "Upper Lizalfos", 13: "Far Bridge",
            19: "Mouth", 20: "Mouth", 21: "Before Boss", 22: "King Dodongo Boss Room",
        },
        "passages": [
            (0, 1, "entrance -> lobby (the bombable wall)"),
            (21, 22, "the hole in the floor before the boss"),
            (12, 14, "N64: top of the staircase -> blade room"),
            (12, 13, "N64: the climb's ledge -> far bridge (adult jump)"),
            (16, 13, "N64: upper lizalfos -> far bridge"),
            (13, 19, "N64: far bridge -> the skull's mouth (bomb the eyes)"),
            (22, 19, "N64: the boss room's way back up"),
        ],
    },
    "InsideJabuJabuBelly": {
        "rooms": {
            0: "Beginning", 1: "Main", 18: "Main", 2: "Main", 3: "Main", 13: "Main",
            4: "Main", 5: "Main", 17: "Main", 9: "Main", 8: "Main",
            6: "Past Big Octo",
            7: "Depths", 10: "Depths", 11: "Depths", 12: "Depths",
            14: ["Depths", "Before Boss"],
            16: "Before Boss", 15: "Barinade Boss Room",
        },
        "passages": [
            (0, 1, "the mouth -> first room"),
            (8, 9, "the boomerang room is entered from the stinger room"),
            (1, 7, "N64: Jabu's flesh doors have no doorway boxes (main -> depths)"),
            (4, 7, "N64: main -> depths"),
            (12, 6, "N64: depths -> big octo"),
            (1, 16, "N64: main -> before boss (the floor lowered)"),
            (16, 15, "N64: before boss -> Barinade"),
        ],
    },
    "ForestTemple": {
        "rooms": {
            -1: "Straightened Hall",
            0: "Lobby", 1: "Central Area", 2: "Central Area", 3: "Central Area", 4: "Central Area",
            30: "Central Area",
            6: "NW Outdoors", 12: "NW Outdoors", 21: "NW Outdoors",
            # 14 (prefab 07) opens on the hub and the falling room (24):
            # the east courtyard; its map chest is a balcony one in N64.
            14: "NE Outdoors", 8: "NE Outdoors",
            7: "Outdoors High Balconies", 9: "Outdoors High Balconies", 15: "Outdoors High Balconies",
            5: "Block Push Room", 25: "Block Push Room", 26: "Block Push Room",
            22: "Outside Upper Ledge",
            10: "Bow Region", 11: "Bow Region", 16: "Bow Region", 17: "Bow Region",
            18: "Bow Region", 19: "Bow Region", 20: "Bow Region",
            23: "Frozen Eye Switch Room", 24: "Falling Room",
            27: ["Basement", "Before Boss"], 29: "Phantom Ganon Boss Room",
        },
        "passages": [
            (0, 1, "lobby -> hall: a key door in the remake (exits below)"),
            (2, 27, "the hub's lift down to the basement"),
            (12, 7, "N64: west courtyard -> balconies (the courtyards are one open area)"),
            (14, 8, "N64: east courtyard -> raised island"),
            (7, 9, "N64: the balconies"),
            (9, 14, "N64: balconies -> east courtyard"),
            (12, 14, "N64: the courtyards are joined by water (gold scale / iron boots)"),
            (26, 22, "N64: block push room -> outside upper ledge"),
            (25, 10, "N64: block push room -> twisted hall to the bow region"),
            (25, 22, "N64: straightened hall -> upper ledge"),
            (22, 7, "N64: upper ledge -> west courtyard"),
            (23, 24, "N64: frozen eye switch room -> falling ceiling room"),
            (9, 24, "N64: balcony -> falling ceiling room (hover boots + longshot)"),
            (22, 12, "N64: upper ledge -> west courtyard (drop down)"),
        ],
        "areas": {"NW Outdoors Freestandings": [7], "Straightened Hall": [25]},
        "exits": {
            # The remake locks the lobby: the lock pair sits between rooms 0
            # and 1 (rooms.py locked_doors), N64 has no door there.
            ("Lobby", "Central Area"): ("Keys_ForestTemple and (adult or KokiriSword)",
                                        "key door between rooms 0 and 1 (remake only)"),
        },
    },
    "FireTemple": {
        "rooms": {
            0: "Lower", 2: "Near Boss",
            1: "Big Lava Room", 19: "Big Lava Room", 22: "Big Lava Room",
            21: "Elevator Room",
            3: "Lower Locked Door", 15: "Lower Locked Door", 17: "Lower Locked Door",
            18: "Lower Locked Door",
            4: "Boulder Maze Lower", 5: ["Boulder Maze Lower", "Narrow Path Room"],
            6: "Narrow Path Room",
            7: "Boulder Maze Upper", 8: "Boulder Maze Upper", 16: "Boulder Maze Upper",
            10: "Flame Maze",
            9: "Upper", 11: "Upper", 12: "Upper", 13: "Upper", 14: "Upper", 24: "Upper",
            25: "Upper", 27: "Upper",
            -1: "Volvagia Boss Room", 33: "Volvagia Boss Room",
        },
        "passages": [
            (0, 1, "lobby -> big lava room: a key door (the lock is in room 0)"),
            (0, 15, "lobby -> boss key loop: the hammer key door"),
            (0, 2, "lobby -> near boss room"),
            (21, 4, "elevator room -> boulder maze"),
            (16, 7, "upper maze -> scarecrow climb"),
            (24, 13, "flare dancer -> hammer chest"),
            (2, 33, "N64: the boss door is across the lava of the near-boss room (2)"),
        ],
        "areas": {"Before Boss": [2, 27]},
        # Room 0 has no entrance boxes; each lock's other side is the N64
        # key door from the lobby / the elevator room.
        "key_doors": {
            (15, 7, 100, 4): ([0, 15], "next to the 0-1 lock (4 units): the lobby's second key door, "
                                       "N64 Lower -> Lower Locked Door"),
            (21, 112, 108, 0): ([4, 21], "22 units from room 4's entrance, 22 from room 21's centre: "
                                         "N64 Elevator Room -> Boulder Maze Lower"),
        },
    },
    "WaterTemple": {
        "rooms": {
            0: "Lobby", 10: "Lobby", 12: "Lobby",
            3: "Dive", 17: "Dive",
            2: "Lowered Water Levels", 18: "Lowered Water Levels",
            1: "South Basement", 4: "Middle Water Level", 20: "Central Bow Target",
            14: "North Basement", 15: "Boss Key Chest Room", 24: "Boss Key Chest Room",
            5: "Falling Platform Room", 6: "Falling Platform Room", 25: "Falling Platform Room",
            7: "Dark Link Region", 22: "Dark Link Region", 21: "River", 8: "Dragon Statue",
            11: "Before Boss", 23: "Morpha Boss Room",
        },
        "passages": [
            (0, 3, "the central lake room (water level)"),
            (0, 17, "the central lake room (water level)"),
            (0, 2, "the central lake room (water level)"),
            (0, 1, "the central lake room: key door (lock sides [0])"),
            (0, 4, "the central pillar"),
            (0, 20, "the central lake room (water level)"),
            (0, 14, "the central lake room (water level)"),
            (0, 5, "the central lake room: key door (lock sides [0])"),
            (0, 11, "the longshot target to the boss door"),
            (21, 8, "the river leads to the dragon statue room"),
            (3, 18, "east side under water"),
            (0, 8, "N64: west side, low water -> dragon statue room"),
        ],
        # The water levels are states of the central room (0).
        "areas": {"Dive": [0], "Lowered Water Levels": [0], "Middle Water Level": [0], "Cracked Wall": [0]},
    },
    "ShadowTemple": {
        "rooms": {
            0: "Entryway", 1: "Beginning", 30: "Beginning", 2: "Beginning", 26: "Beginning",
            3: "Beginning", 4: "Beginning",
            5: "First Beamos", 6: "First Beamos", 7: "First Beamos",
            8: "Huge Pit", 9: "Huge Pit", 28: "Huge Pit", 10: "Huge Pit", 31: "Huge Pit",
            11: "Falling Spikes",
            12: "Invisible Spikes", 13: "Invisible Spikes",
            14: "Wind Tunnel", 15: "Wind Tunnel", 16: "After Wind",
            29: "Boat", 17: "Boat", 27: "Boat",
            18: "Beyond Boat", 19: "Beyond Boat", 20: "Beyond Boat", 21: "Beyond Boat",
            22: "Before Boss", 23: "Before Boss", 24: "Bongo Bongo Boss Room",
        },
        "passages": [
            (0, 1, "the entrance's fake wall (lens)"),
            (9, 31, "the invisible blades room (lens)"),
            (23, 24, "the boss room's drop"),
        ],
        # The boat room (17): the far side is beyond the boat ride.
        "areas": {"Beyond Boat": [17], "Beyond Boat Scarecrow": [22], "Beyond Boat SoT Block": [22],
                  "3 Spinning Pots Rupees": [20]},
        "exits": {
            # Room 27 joins First Beamos (6) and the boat (17) with no door:
            # it is the boat room's shortcut, open only from the boat side
            # in N64 (shadow_temple_shortcuts). Kept closed.
        },
    },
    "SpiritTemple": {
        "rooms": {
            0: "Lobby",
            1: "Child Spirit Temple Beyond Metal Bridges", 2: "Child Spirit Temple Beyond Metal Bridges",
            3: "Child Spirit Temple Beyond Metal Bridges", 4: "Child Spirit Temple Beyond Metal Bridges",
            5: "Child Spirit Before Locked Door", 6: "Child Spirit Temple Climb",
            7: ["Central Chamber", "Adult Spirit Temple Climb"], 8: "Central Chamber",
            18: "Adult Spirit Temple Climb", 19: "Central Chamber",
            9: "Central Chamber", 10: "Central Chamber", 11: "Central Chamber", 12: "Central Chamber",
            13: "Early Adult Spirit Temple", 14: "Early Adult Spirit Temple",
            15: "Boulder Room", 16: "Boulder Room", 17: "Early Adult Spirit Temple",
            20: "Anubis Room", 21: "Anubis Room",
            22: "Beyond Anubis Room", 23: "Beyond Anubis Room", 24: "Beyond Anubis Room",
            25: "Beyond Anubis Room", 26: "Beyond Anubis Room",
            27: "Big Mirror Room", 28: "Big Mirror Room", 29: "Big Mirror Room",
            30: "Big Mirror Room", 31: "Big Mirror Room",
            32: "Before Boss", 33: "Twinrova Boss Room",
        },
        # Locations of another scene reached from a room of this one: the
        # Colossus hands. Their chests stand 5.1/5.2 units from the
        # Colossus arrival points FromSpiritTempleRightHand/LeftHand, whose
        # exits in this Banc are next to rooms 12 and 25 (15 units), the
        # rooms of N64's regions for those chests.
        "outside": {
            "2490063409521505179": (12, "Silver Gauntlets Chest", "right hand: exit next to rooms 11/12"),
            "10012167258643363548": (25, "Mirror Shield Chest", "left hand: exit next to rooms 24/25"),
        },
        "passages": [
            (0, 1, "lobby -> child side (crawlspace)"),
            (0, 13, "lobby -> adult side (silver block)"),
            (6, 7, "N64: child climb -> statue room (the bombable wall)"),
            (13, 18, "N64: early adult -> first mirror room"),
            (17, 7, "N64: early adult -> statue room (key door 13-17)"),
            (31, 7, "N64: the big mirror route ends on the statue's face (hookshot)"),
        ],
        # The statue room (7): the boss door is on the statue's face, the
        # top of the big mirror route.
        "areas": {"Before Boss": [7], "Child Spirit Before Locked Door": [1],
                  "Central Chamber": [0]},
    },
    "BottomOfTheWell": {
        "rooms": {
            0: "Bottom of the Well", 1: ["Main Area", "Behind Fake Walls"], 2: "Main Area",
            8: "Main Area", 9: "Main Area", 10: "Main Area", 11: "Main Area", 12: "Main Area",
            3: "Left Side",
            4: "Behind Locked Doors", 5: "Behind Locked Doors", 6: "Behind Locked Doors",
            7: "Behind Locked Doors",
        },
        "passages": [(0, 1, "the entrance crawlspace")],
    },
    "IceCavern": {
        "rooms": {
            0: "Beginning", 1: "Beginning", 2: "Spinning Scythe Room", 3: "Spinning Scythe Room",
            5: "Map Room", 4: "Behind Ice Walls", 6: "Behind Ice Walls", 7: "Behind Ice Walls",
            8: "Behind Ice Walls", 9: "End", 10: "End", 11: "End",
        },
        "passages": [
            (0, 1, "the entrance"),
            (7, 8, "the red ice wall to the push block room"),
        ],
    },
    "GerudoTrainingGround": {
        "rooms": {
            -1: "Lobby", 0: "Lobby", 1: "Lobby", 7: "Lobby",
            8: ["Lobby", "Central Maze Right"],
            2: "Boulder Room", 3: "Heavy Block Room", 4: "Eye Statue Upper",
            10: "Like Like Room", 5: "Hammer Room", 6: "Lava Room Front", 9: "Water Room",
        },
        "passages": [
            (0, 1, "lobby -> stalfos room"),
            (0, 7, "lobby -> beamos room"),
            (0, 2, "lobby -> boulder room"),
            (0, 8, "lobby -> central maze (key doors)"),
            (3, 10, "heavy block room -> like like room (Banc link; silver gauntlets block)"),
        ],
        "areas": {"Lava Room Back": [6], "Underwater": [9], "Eye Statue Lower": [4],
                  "Eye Statue Upper": [3]},
    },
    "InsideGanonCastle": {
        "rooms": {
            0: "Lobby", 1: "Main",
            2: "Forest Trial", 3: "Forest Trial Wind Room", 7: "Forest Trial Ending",
            5: "Water Trial", 6: "Water Trial", 4: "Water Trial Ending",
            8: ["Shadow Trial", "Shadow Trial Second Gap"], 9: "Shadow Trial Ending",
            10: "Fire Trial", 11: "Fire Trial Ending",
            12: "Light Trial", 13: "Light Trial", 14: "Light Trial Boulder Room", 15: "Light Trial Ending",
            16: "Spirit Trial", 17: ["Spirit Trial Second Room Front", "Spirit Trial Second Room Back"],
            18: "Spirit Trial Ending",
            19: "Ganons Castle Tower", 20: "Ganons Castle Tower", 21: "Ganons Castle Tower",
            22: "Ganons Castle Tower", 23: "Ganons Castle Tower", 24: "Ganons Castle Tower",
            25: "Ganons Castle Tower Below Boss", 26: "Ganons Castle Tower Below Boss",
            62: "Ganondorf Boss Room", 63: "Ganondorf Boss Room",
        },
        "passages": [
            (0, 1, "lobby -> main hall"),
            (3, 7, "forest trial wind room -> ending"),
            (6, 4, "water trial -> ending"),
            (1, 19, "the barrier -> tower"),
            (25, 26, "tower top"), (26, 63, "the boss door"),
        ],
        "areas": {"Deku Scrubs": [1], "Shadow Trial First Gap": [8]},
        "locations": {
            # The remake has one key: the chest past the room of invisible
            # enemies (13). Its door (12-13) has no lock (the lock pair is
            # on room 14's side), so it cannot need a key itself.
            (13, "key"): ("Light Trial Lullaby Chest", "Ocarina and ZeldasLullaby",
                          "the only key; N64's rule asks for the key it gives"),
        },
    },
}
