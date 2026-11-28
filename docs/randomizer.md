# Ocarina of Time item randomizer

A worked example of what nx2kit can build: an item randomizer for The
Legend of Zelda: Ocarina of Time on Nintendo Switch 2, written in Python on
top of `nx2 pack`, and the same randomizer as a static web page.

`randomizer/` (Python, work in progress) holds the item randomizer for
Ocarina of Time: `locations_chests.py` lists the chests from the Banc
scenes (200, of which 181 can be randomized) and `locations_events.py`
the other locations (songs, NPC gifts, great fairies, minigames, loose heart
pieces, boss heart containers, the ocarinas, tunics, the adult trade
sequence, the one-time Deku scrubs and the dungeon rewards, which are only
shuffled among the bosses); `locations_shops.py` takes 4 shelves of
each shop and `locations_skulltulas.py` the 100 Gold Skulltulas (they
keep their tokens, enemy drops are not shuffled; the logic counts the
tokens for the Skulltula House rewards); `logic.py` says what each one needs
(items, age, events), and `fill.py` checks that the vanilla game can be
finished with that logic, then places the items with an assumed fill
(`--seed N -o spoiler.json`). `apply.py` turns the spoiler into a mod
folder for `nx2 pack --game`: chest contents and sizes, loose items turned
into chests, the item and the "already got it" checks in the event flows
(NPC rewards for doing something included: Skulltula house, minigames,
bag upgrades), songs given as items (no lesson where they were taught) and
a model for the song items.
Boss keys, maps and compasses are shuffled as one actor per dungeon, and
the small keys (`--keys`) as one key ring per dungeon (`ring`, the
default: all its keys), or one by one, anywhere (`loose`) or in their own
dungeon (`dungeon`); `dungeon_items.py` makes them count for their own dungeon
wherever they are found. The dungeons follow the remake's rooms (see below):
each key door asks for one key more than the other doors the player can
open first, so no order of opening them leaves the player stuck. `ocarinas.py` makes the
ocarinas' display actors (they show in a chest), `shops.py` a shop actor
for each item put on a shelf (model, price, what it sells) and `loose_items.py`
shuffles what pots, grass and crates drop (`--minor-loose`).
`extras.py` adds the rest of the OOTRemakeRandomizer mod: progressive
upgrades (a longshot found first is the hookshot; also gauntlets, scales,
bags, wallets and the ocarinas), questions when a new game starts (shuffle
the minor loose items or not, watch Navi's cutscene or not), a travel and debug menu on the ocarina (every item,
every song, sword and shield, hearts, upgrades, open routes, empty
inventory...) and skippable intro cutscenes. `build_mod.py --seed N
--romfs DUMP --game GAME.nup -o OUT` runs the whole chain and packs
`OUT/OOTRemakeRandomizer`.

Options: `--vanilla g1,g2,...` leaves groups of locations as in the game
(`logic.GROUPS`: `chests`, `songs`, `npc`, `minigames`, `fairies`,
`scrubs`, `trade`, `ocarinas`, `tunics`, `hearts`, `rewards`, `shops`,
`skulltulas`, `small_keys`, `boss_keys`, `maps`; default `skulltulas`,
empty for none). Their items stay put and the logic still counts them;
vanilla boss keys open their dungeons in the logic, vanilla songs keep
their lessons. Shuffling `skulltulas` needs `chests` shuffled (their
rupees). `small_keys` cannot stay vanilla: the fill asks that any order of
opening the key doors works, and the game's own key spots only pass with
some orders. A set that leaves too few spots fails with a message.
`--minor-loose ask|yes|no` decides the minor loose items: ask in the
new-game menu (default), always or never (the web page only offers yes or
no). `--keys loose|dungeon|ring` as above. The spoiler records the
options.

Room-by-room dungeon logic: `rooms.py` reads
each dungeon's rooms from the Banc (the room of every actor, the doorway
boxes between rooms and short gaps between them, key and boss doors and
what blocks a lock, gimmicks and enemies per room) into
`salidas/randomizer/rooms/`. `navmesh.py` (numpy, scipy) reads the
dungeons' navmesh (`nx2 collision`) and lists the rooms whose actors stand
on one walkable piece (`salidas/randomizer/navmesh/`): it tells the sides
of a key door whose entrance boxes touch three rooms. `fetch_ootr.sh` downloads the N64
randomizer's (OoTR, MIT) dungeon regions, helpers and location list at a
pinned commit; `ootr.py` reads them as data (never runs them) and
translates their rules into `logic.py` names (no tricks; the scarecrow
needs the ocarina, the lake and the hookshot, as Pierre is in the remake's
dungeons; bombchus need no bomb bag, they are sold at the market). `rooms_ootr.py` places every remake
room in an N64 region by hand (the remake renumbers and reshuffles many
rooms; the evidence is in its comments), with the passages the Banc does not
mark. `regions.py --ootr DIR --rooms DIR -o OUT` matches every remake
location with its N64 one, writes the regions, exits and per-location rules
per dungeon and `report.txt`, and checks that every N64 exit has a remake
passage, that the key doors match the keys and that each dungeon can be
finished in vanilla with that logic (all 12 can). It also lists the key
doors on the room graph (Banc doorways, hand passages in the direction of
their N64 exits, short gaps kept only where the N64 regions agree): the
keys each door asks and the rooms behind it. `fill.py --regions OUT`
uses all that for the dungeon locations (default
`salidas/randomizer/regions`); its vanilla check opens the key doors by a
search (some order must finish the game, as a player who knows it would),
the fill keeps the any-order rule.

`web/` is the same randomizer as a static page that needs no install:
the player picks their own NUP, a seed and what to shuffle (presets or
group by group, the Skulltula tokens apart, the small keys' mode and the
minor loose items yes or no: the same options as `build_mod.py`), and gets
the mod as a zip.
Everything runs in the browser, in a Web Worker: `nx2-web` reads only the
byte ranges it needs from the file (`File.slice`; the NUP is never loaded
whole or uploaded) and dumps the inputs `build_mod.py` reads, the Python
steps run in Pyodide (`build_mod.steps`, loaded from jsDelivr), and
`nx2-web` packs the mod like `nx2 pack --game`. No game file is hosted.
The zip matches the `build_mod.py` build of the same seed and options
byte for byte.

```sh
web/prepare.sh                       # WebAssembly + scripts + location lists into web/
python3 -m http.server -d web 8000    # then open http://localhost:8000
```

`prepare.sh` needs the `wasm32-unknown-unknown` target and the
`wasm-bindgen` CLI of the version pinned in `crates/nx2-web/Cargo.toml`.
The lists it copies (`salidas/randomizer/locations_*.json`,
`salidas/randomizer/regions/*.json` and the key census
`salidas/llaves/llaves.json`) are made from the game by the
`locations_*.py`, `rooms.py` and `regions.py` scripts.
