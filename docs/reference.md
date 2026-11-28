# nx2kit reference

Detailed documentation of every `nx2` command. For an overview, see the
[README](../README.md); `nx2 <command> --help` lists every option.

Contents: [Commands](#commands) · [Mods](#mods) · [Terrain](#terrain) ·
[Animation sequences and events](#animation-sequences-and-events) ·
[Cutscenes and offline rendering](#cutscenes-and-offline-rendering-blender) ·
[Collision and navmesh](#collision-and-navmesh) · [GUI](#gui-beta)

## Commands

**Package**

| Command   | Purpose |
|-----------|---------|
| `info`    | Package header and per-package metadata |
| `ls`      | List files; `--summary` by category, `--tree` as a tree, `--json` |
| `extract` | Write files in their romfs layout, checking every SHA-256 |
| `export`  | Write the selection to one flat directory, decompressed; `--convert` turns BWAV into WAV and WebM into MP4 |
| `dump`    | Extract and convert everything supported in one pass (see below) |
| `scene`   | Build a glTF of a stage with every actor placed (see below) |
| `verify`  | Check sizes and hashes without writing anything |
| `pack`    | Build game files from a mod folder: YAML to BYML, `<name>.d/` to SARC, `X.bars.d/` to a sound bank, `.zs` recompression, resource size table update (see below) |
| `merge`   | Merge several built mods into one (see below) |
| `cutscene`| A real-time cutscene (cameras, animated actors, sound) for offline rendering (see below) |

Selection options are shared: `-p/--package`, `-k/--kind`,
`-i/--include` and `-x/--exclude` (a category or a regex), `--dir`,
`--max-file-size`, `--limit` and `--sample`. Categories: `video`,
`audio`, `archive`, `texture`, `font`, `shader`, `exefs`, `other`.

**`dump`** writes the romfs tree with each file converted: textures to
PNG, models to GLB (with their textures), BYML to YAML (`X.bgyml` ->
`X.bgyml.yml`), AINB and MSBT to
JSON, BFEVFL (event flows and timelines) to JSON, BFLYT/BFLAN
(UI layouts: pane tree, texts, materials, groups; animations: tags and
curves) to JSON with the archive's textures as PNG, camera animations
(`*.camera.bfres`: one animated glTF camera per cut, plus bookmarks) to
GLB and JSON, material animations (FMAA in `*.anim.bfres`: shader
parameter curves named from `ExternalBinaryString.bfres`, and texture
patterns such as eye blinks, with the texture names) to
`<name>.matanim.json` next to the kept file, BWAV to WAV and BARS sound banks
to `X.bars.d/<track>.wav` (tracks whose audio is a stream are left out), fonts to TTF/OTF, WebM to MP4 (with ffmpeg)
and other SARC archives into `<name>.d/`. When packages overlap (base and
update) the later one wins; add-ons go to `addon_<title id>/`. Files it
cannot convert are written as they are, so the tree is always complete
(`--converted-only` skips them). It runs in parallel, resumes where it
stopped (`.nx2-dump.jsonl`, keyed by SHA-256) and writes `report.json`:
what was converted, what was kept as is by extension, and every failure.

### Mods

`nx2 pack MOD --game GAME -o OUT` turns a folder of edited files (a romfs
tree like the one `dump` writes, keeping only what changed) into files the
game loads, under `OUT/romfs/` for a mod loader:

- `X.bgyml.yml` / `X.byml.yml` -> BYML (typed YAML: `!u`, `!l`, `!ul`,
  `!f64`, `!!binary`, `!file`, `!h32`/`!h64` keep every BYML type; flow
  `[...]`/`{...}`, quotes and comments are accepted);
- `X.pack.d/` -> SARC `X.pack`: with the game, the members not in the
  folder are copied from the original, so the folder only needs the
  edited ones;
- `X.bwav.wav` (or `.flac`, `.ogg`, `.mp3`, `.opus`, `.m4a`, through
  ffmpeg) -> `X.bwav`, encoded like the game's file (DSP-ADPCM, or PCM16
  if the original is; converted to its rate and channel count). Voices
  (`Voice/Resource/Stream`) are Opus in the game and stay Opus when the
  system's libopus can be loaded (20 ms CELT frames, pre-skip 120,
  ~48 kbit/s and the per-packet final range, as the game's); without it
  they become DSP-ADPCM. The loop is the WAV's `smpl` chunk (as `nx2 audio`
  writes it); a track that looped in the game loops whole otherwise. The
  stubs of the stream in the banks of `Sound/` and `Voice/` are rewritten.
  Needs `--game`;
- `X.webm.mp4` (or `.mkv`, `.mov`, `.webm`, `.avi`, `.m4v`) -> `X.webm`, a
  cutscene encoded like the game's: AV1 with ffmpeg's libsvtav1 (what the
  game's own files were made with), its size (scaled to fit, black bars)
  and frame rate, 4:2:0, BT.709 with the sRGB transfer, a key frame every
  321 frames and no audio track. The sound of a cutscene is a separate
  stream (`Sound/Resource/Stream/X.bwav`; replace it as `X.bwav.wav`).
  `NX2_AV1_CRF` (default 27) and `NX2_AV1_PRESET` (default 6) tune the
  encoder. Needs `--game` and ffmpeg;
- `X.msbt.json` -> `X.msbt` with the messages it lists changed
  (`{"label": "text"}`, or the file `nx2 text` writes, with or without the
  labels that stay the same). Tags are written as `nx2 text` shows them
  (`{0.3:ffff}`, `{4.0:AngryM}`, `{{` for a literal `{`); the other
  messages and sections keep their bytes. A whole text archive takes
  `Mals/<lang>.Product.110.sarc.json` (`{"Folder/File": {"label":
  "text"}}`); with `--game`, the `X.json` that `nx2 text` writes finds its
  `X.msbt` / `X.sarc`. Needs `--game`. Labels the file does not have are
  an error (messages cannot be added);
- other files are copied; converted files (PNG, GLB, WAV, JSON...) are
  skipped.

With `--game` (a package or extracted romfs), every file is compressed
like the original (same zstd dictionary, members inside archives too) and
`System/Resource/ResourceSizeTable.*.rsizetable` is rewritten with larger
entries for the files that grew (entry = size rounded up to 32 plus the
original's overhead; new files get the overhead measured for their type).
Without it, compression follows the type (`.bgyml`, `.ainb`, `.bwav`... stay
uncompressed; `.bcett.byml`, `.pack` and the rest use the dictionary of the
same name from the game's ZsDic pack), the size tables are left alone, and
an archive holds only the folder's members.

```sh
nx2 dump game.nup -i Pack/Actor/Animal_Cow -o work/      # edit work/romfs/...
mkdir -p mod/romfs/Pack/Actor/Animal_Cow.pack.d/Actor
cp work/romfs/Pack/Actor/Animal_Cow.pack.d/Actor/Animal_Cow.engine__actor__ActorParam.bgyml.yml \
   mod/romfs/Pack/Actor/Animal_Cow.pack.d/Actor/
nx2 pack mod --game game.nup -o packed/                  # packed/romfs/...
```

Text: export the language archive, copy the messages to change, pack:

```sh
nx2 extract game.nup -i 'Mals/EUes\.Product' -o work/ && nx2 unpack work/
nx2 text work/.../Mals/EUes.Product.110.sarc.d/LayoutMsg/Title_00.msbt
mkdir -p mod/romfs/Mals/EUes.Product.110.sarc.d/LayoutMsg
echo '{"0000": "Nueva aventura"}' \
  > mod/romfs/Mals/EUes.Product.110.sarc.d/LayoutMsg/Title_00.msbt.json
nx2 pack mod --game game.nup -o packed/
```

Streamed audio (`Sound/Resource/Stream/X.bwav`: music, voices, cutscene
sound) is announced by a copy of its header, a stub, in a sound bank
(`BGM_Static.bars`, ...), sometimes with the first samples of each channel.
The game takes the length, the channel offsets and the loop from that stub,
so a longer or shorter stream with the old stub plays its second channel
from inside the first one. `pack` finds every bank listing the stream and
rewrites its stub (the bank is written too, without any other change):

```sh
nx2 extract game.nup -i 'Stream/BGM_ShrineOfTime_Adult\.bwav$' -o work/
nx2 audio work/                           # the original as WAV, with its loop
mkdir -p mod/romfs/Sound/Resource/Stream
cp new_song.wav mod/romfs/Sound/Resource/Stream/BGM_ShrineOfTime_Adult.bwav.wav
nx2 pack mod --game game.nup -o packed/   # Stream/...bwav + Sound/Resource/BGM_Static.bars.zs
```

Sound banks (`X.bars`: sound effects, UI sounds, short voices) hold each
track's metadata (AMTA: name, flags, loudness) and its audio (a whole BWAV,
or the stub of a stream). A `X.bars.d/` folder rebuilds the bank: `T.wav`
(or FLAC, OGG...) replaces track `T` encoded like the game's, `+T.wav` adds
a track `T` (in the format of the bank's other tracks; DSP-ADPCM at 48 kHz
in a new bank), and `T.bwav` is taken as it is. Tracks not in the folder
are kept; the loudness values are computed again (ITU-R BS.1770, as the
game's). A track that plays a stream is replaced through that stream
(above). Without a game bank of that name, the bank is built from scratch.

```sh
nx2 dump game.nup -i 'UI_Static.Product.111.bars' -o work/   # work/romfs/Sound/Resource/UI_Static.Product.111.bars.d/*.wav
mkdir -p mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d
cp click.wav mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d/SE_Sys_MinusMenu_FloorSelect.wav
cp new.wav   mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d/+SE_MyMod_New00.wav
nx2 pack mod --game game.nup -o packed/
```

Loose files work too: `nx2 byml X.bgyml.yml` writes `X.bgyml` (and `nx2
byml X.byml.zs` writes `X.byml.yml`).

#### Merging mods

Mod loaders read one resource size table, and two mods that change the
same archive overwrite each other. `nx2 merge` takes built mods (folders
with `romfs/`, as `pack` writes them) in load order and writes one:
files only one mod has are copied, files several mods change are merged
against the game's version (SARC member by member, BYML node by node, with
actor lists matched by `Hash`/`InstanceId`, MSBT label by label) and, when
two mods change the same value, the later mod wins and the clash is
listed. The size tables are rebuilt from the game's with every entry the
mods raised. `merge.json` tells, per file, which mods had it and how it
was merged.

```sh
nx2 merge ModA ModB ModC --game game.nup -o Merged/
```

#### Model swaps

A model can only replace one whose skeleton the game expects: the player
on another skeleton loads to a black screen. `nx2 retarget MODEL -s
SKELETON -o OUT.bfres` puts the meshes of `MODEL` on the bones of
`SKELETON` (another BFRES): bones are matched by name, skinned bones the new
skeleton lacks follow their nearest ancestor that has one, the meshes are
scaled to the new skeleton's height (`--scale` to override) and each part is
moved to its joint (`--no-align` to only scale). The file is patched in
place, keeping the relocation table valid; the new skeleton cannot have more
bones than the model's. Game code may also look materials up by name:
`--rename-material OLD=NEW` (the player's code needs a `Mt_Hairs`).

Ganondorf (child) as Link (child), in Ocarina of Time:

```sh
nx2 retarget Npc_Gerudo_GEU_Ganondorf_Child.Npc_Gerudo_GEU_Ganondorf_Child.bfres \
    -s Player_Child.Player_Child.bfres --rename-material Mt_Hair=Mt_Hairs \
    -o mod/romfs/Model/Npc_Gerudo_GEU_Ganondorf_Child.Npc_Gerudo_GEU_Ganondorf_Child.bfres
# and in mod/romfs/Pack/Actor/Player_Child.pack.d/Component/ModelInfo/
# Player_Child.engine__component__ModelInfo.bgyml.yml: FmdbName and
# ModelProjectName -> Npc_Gerudo_GEU_Ganondorf_Child
nx2 pack mod --game game.nup -o packed/
```

The model file is replaced for every actor that uses it (here the
Ganondorf NPC too, whose own animations no longer fit).

Hair and cloth: `--bone-physics FILE` adds springs for the kept bones to a
Phive BoneModifierParam, or the character keeps its own Havok cloth
(`.bphcl`), which binds to bones by name: `--keep-cloth-bones X.bphcl`
keeps every bone it uses, even unskinned chain tips, and
`--cloth-output FILE` writes that cloth fitted to the new model. Each
simulated mesh is resized like the part it hangs from (hair with the
head, which can be scaled apart), and its skinning, bone-space positions,
collidable offsets and skeleton are rebuilt for the new skeleton's rest
pose. Bones shared with the new skeleton take its orientation (Link's arms
rest in a T, Ganondorf's in an A), and animations drive them from there,
so a cloth still bound to the old rest pose would turn with them:
shoulder pads skinned to the arm rose 45°. The rest data then follows the
skinning at the new rest pose: particles' rest poses, link lengths
(standard, stretch and bend links, by how far their ends moved apart) and
the frames of triangle-driven bones; left scaled, the hair's rest pose sat
0.65 m from the head and back-hair bones were 42° off. `retarget` prints,
per mesh, how far the rest data still is from the skinning (0 when fitted).

**`cloth`** lists the simulated meshes of a Havok cloth file with their
bones and collidables, and copies collidables between cloths:
`--add-collidables FROM` adds those of `FROM` whose names match `--match`
(default `Shield|Sword|Sheath`) to every mesh, on the same bone or its
nearest ancestor the cloth has, with the collision mask bits and
transform trackers they need. That way an NPC's hair worn by the player
collides with the shield and sword on its back. The file is rewritten
through a general Havok tagfile writer: new objects go at the end of
`DATA` with their `ITEM` and `PTCH` entries, so nothing else moves (all
171 cloth files of Ocarina of Time round-trip byte for byte).

`--scale F` first resizes the cloth uniformly for a character made `F`
times its size (`retarget --cloth-output` also follows its new joints): rest poses, skeleton, collidable shapes and offsets, constraint
lengths, radii, skinning (including packed positions) and the matrices
that turn simulated triangles into bones. Those use a frame with the
triangle's centroid as origin and two corner offsets and their
unnormalised cross product as axes, so their rows scale by 1/F, 1/F and
1/F². Masses, stiffnesses, damping and gravity stay, so a smaller cloth
swings faster, like a real one.

```sh
nx2 cloth Npc_Hylia_WU_Sheik.Nin_Ounce_NVN2.bphcl --scale 0.9615 --add-collidables \
    Player_Adult.Nin_Ounce_NVN2.bphcl -o Player_Adult_Sheik.Nin_Ounce_NVN2.bphcl
```

#### Editing models and textures

**`import`** puts edited meshes back into a model. Export it with
`nx2 model --glb`, edit it in Blender (sculpt, add parts, paint UVs; keep
the mesh names and the armature), export the meshes you changed as GLB
with skinning, and:

```sh
nx2 import Player_Adult.Player_Adult.bfres --glb edited.glb -o mod/romfs/Model/Player_Adult.Player_Adult.bfres
```

Meshes are matched to shapes by name (Blender's `.001` suffixes are
ignored); unchanged ones are left as they are. Each changed shape gets new
vertex and index buffers at the end of the GPU block, with the attributes
of the original (other attributes are copied from the nearest original
vertex) and every LOD pointing at the new mesh. Bones are matched by name;
weights on bones the shape cannot use go to the nearest ancestor it can.
New parts join a mesh (e.g. glasses joined to the face mesh, with their
UVs on a plain patch of its texture, skinned to `Head`).

`--param MATERIAL:PARAM=v,...` sets a material parameter (`color2`,
`scalar5`, a hash...), and `--texture MATERIAL:OLD=NEW` makes a material use
another texture of the game (the name is added to the string pool):

```sh
nx2 import Player_Adult.Player_Adult.bfres \
    --texture 'Mt_Eye_Inner:Eye_Inner_Iris_CmnTex_Chara_Eye_Alb=Eye_Inner_Iris_Npc_Gerudo_GEU_Ganondorf_Child_Alb' \
    --param 'Mt_Eyebrow:color3=0.13,0.075,0.04,1' -o out.bfres
```

Textures: in a mod folder, `Tex/X.bntx.png` (a PNG as `nx2 tex` writes it)
becomes `Tex/X.bntx` with `nx2 pack --game`: same name, channel layout
and mip count as the game's file, encoded as BC7 (or BC1/BC4/RGBA8 when
the game's is one of those; ASTC becomes BC7), resized to the original
size when needed.

UVs: FMDL V = 0 is the first row of the texture (the top of the PNG), as
in glTF, so GLB UVs are written as they are; OBJ `vt` lines use `1 - v`.

**`scene`** reads the placement files (`Banc/**/*.bcett.byml`) of a
package or an extracted romfs and writes one GLB per stage: a node per
actor with its translation, rotation and scale (`extras` hold its gyaml
and hash) sharing the meshes of each model, plus a JSON with every
placement and its raw data. Actors are resolved through their
`Pack/Actor/<name>.pack` (ActorParam -> ModelInfo -> `Model/*.bfres`);
games without actor packs (Mario Kart World) fall back to the model named
after the actor, and the course model (`Stage_<course>_<variant>`) is
added in world space. Logic actors (areas, anchors) have no model and are
listed in the JSON; `--markers` adds them as empty nodes.

```sh
nx2 scene game.nup --list                         # stages
nx2 scene game.nup -s '^DodongoCavern/' --texture-size 512 -o scenes/
```

### Terrain

`nx2 terrain` turns the height-map terrain of `TerrainArc/<Scene>/` into
one GLB per scene: the finest `.hght` tiles available (a quadtree, tiles
named by level and Morton index), at world scale, with the baked ambient
occlusion (`<tile>.child|adult.bake_ao.extm`) as vertex colours.
Vertex colours also carry the blend of terrain materials (`.mate`: up to
four indices and weights per sample, coloured with the average albedo the
`.tscb` stores for each material). `--bake N` instead bakes an N x N
texture per patch from the material albedos (`Tex/MaterialAlb.bntx`,
one array layer per material, tiled at the scene's UV scale).
`--heightmaps` also writes each tile's heights as a 16-bit PNG. Border
vertices of patches of different levels are stitched, so there are no
cracks. `--gi` writes each tile's GI bake (`bake_gi.extm`, BC6H) as an
OpenEXR file with 18 half-float channels (`gi0.R` .. `gi5.B`): layers 0,
2 and 4 are light colours, 1, 3 and 5 their directions (signed).

```sh
nx2 terrain game.nup --list
nx2 terrain game.nup -s '^KokiriForest_01$' --step 1 --heightmaps -o terrain/
nx2 terrain game.nup -s '^KokiriForest_01$' --step 1 --bake 1024 -o terrain/
nx2 terrain game.nup -s '^KokiriForest_01$' --gi -o terrain/
```

### Animation sequences and events

`nx2 asb` converts the animation sequences of `AS/*.asb` (version 0x41B)
and the animation events of `AnimationEvent/**/*.baev` to JSON. For a
sequence, it writes the AS commands, every element of the graph (selectors,
blenders, sequences, skeletal/material/bone animations, frame controllers)
with its parameters and children, the blackboard, the partial skeletons,
the bone blends, the transitions (property set when going from one node to
another, e.g. `__FADE_IN_FRAME_AT_COMMAND_SET__`), the state records and
float-property-ex entries (raw fields, meaning partly unknown) and the EXB
expressions (disassembled, as for AINB). Parameters fed from the blackboard, an expression or the
command data say so instead of giving a value. For events, it writes each
event's name, trigger/hold frames and parameters. The nodes of an
`.anim.baev` are named from `Model/<name>.anim.bfres` only when their
length identifies one animation; otherwise they list the candidates.
OoT's event hashes are not the FNV-1a used by Tears of the Kingdom, so the
link from `AsNode` events to the elements of the `.asb` is not resolved
yet. `dump` and `convert` apply the same conversions (without the
animation names).

```sh
nx2 asb game.nup --list
nx2 asb game.nup -n 'Npc_Hylia_MU_Dampe' -o asb/
```

### Cutscenes and offline rendering (Blender)

`nx2 cutscene` gathers a real-time cutscene from its event: the camera
shots of the timeline (which camera of `CameraAnimation/<E>.camera.bfres`
plays from which frame), its depth of field, each animated actor (the
model of its actor pack with the animations it plays, from
`Model/<E>_<project>.anim.bfres`, and when) and its sound
(`Sound/Resource/Stream/<E>.bwav`). It writes `<E>.cutscene.json`,
`camera.glb`, `actors/*.glb` and `<E>.wav`.

`blender/nx2_blender.py` (Blender 4.2 or later) puts a cutscene together
with stages and terrain at 30 fps: the cameras switch at each shot
(timeline markers bound to cameras), the field of view and depth of field
are keyed, every animation clip is an NLA strip at its frame, and the
sound is a sound strip. It renders PNG frames or a video, or saves a
`.blend` to work on:

```sh
nx2 cutscene game.nup --list
nx2 cutscene game.nup -e '^Dm_Kokiri_0030$' -o cutscenes/
nx2 scene game.nup -s 'KokiriForest/KokiriForest_Child$' -o scenes/
nx2 terrain game.nup -s '^KokiriForest_01$' -o terrain/
blender -b -P blender/nx2_blender.py -- \
  --glb scenes/KokiriForest_KokiriForest_Child.glb terrain/KokiriForest_01/KokiriForest_01.glb \
  --cutscene cutscenes/Dm_Kokiri_0030 --origin-placement Land_Kokiri_House_Inside_A_05 \
  --engine eevee --frames 9000-9500 --video kokiri.mp4
```

The camera and the actors of a cutscene are relative to the event's root,
which the game sets when the event plays and does not store with it (it
can change during the event); actors the event places in the world (the
Deku Tree, props) carry their own position. `--origin X Y Z [YAW]` or
`--origin-placement NAME` (a placement in the stage's JSON) sets the root;
`--shot C27-0` renders one camera on its own, to line up each part. Every
option is described at the top of the script.

### Collision and navmesh

`nx2 collision` turns a scene's Havok physics (Phive, Havok tagfiles of SDK
2025) into one GLB: every `Phive/StaticCompoundBody/**/<Scene>[_X<i>_Z<j>].bphsc`
cell (mesh, box, convex, cylinder and capsule shapes, one colour per class,
in world space) and the scene's navmesh (`Phive/NavMesh` or the
`StitchedNavMesh/<Scene>/` cells, translucent cyan). `--shapes REGEX`
converts single `.bphsh` shapes to one GLB each. Mesh triangles with a
known surface material (from the `Phive` header's material table) get
their own node `<file>_MeshShape_<Material>_<variant>_<flags>`, a glTF
material named after the game's material enum (`Stone`, `Wood`, `Grass`,
`AirWall`... read from OoT's executable) and the raw entry in the node's
`extras`. The cloth (`.bphcl`) and volume (`.bpvsts`) files are not read
yet.

```sh
nx2 collision game.nup --list
nx2 collision game.nup -s '^KokiriForest_Child$' -o collision/
nx2 collision game.nup --shapes 'Shape/Obj_' -o collision/
```

Clustered meshes: 264 OoT shapes (the `Displaced_Model_*` cliffs, ivy,
rooms...) declare no vertices and keep their geometry in a block of
bit-packed clusters with 10 levels of detail; `model` decodes them
(positions, normals, tangents, up to 3 UV sets and 2 color sets) and
`--lod N|all` picks the levels. The 5 `.bfres.mc` files (MeshCodec
compression) are not read: each has a plain `.bfres` sibling.

Ocarina of Time's UI uses a newer layout format (`.buil`, Layout2 in a
`BFFH` container, in `UI/Layout2Archive/*.blarc`): `dump` and `convert`
write each one as JSON with the pane tree (type, transform, size,
visibility), materials and their textures, texts (font, size, default
text), part layouts and the state names. Pane origins and state
tracks are not decoded yet.

Known gaps: Mario Kart World's open-world ground is terrain (`TerrainArc`), not a
model.

**Formats** (applied to extracted files; results are written next to each one)

| Command  | Input | Output |
|----------|-------|--------|
| `convert` | any file `dump` converts (models, textures, BYML, MSBT, BFEVFL, BLARC/BFLYT/BFLAN, BUIL, ASB, BAEV, ...) | the same conversions on loose files (`-o DIR`, or next to each) |
| `unpack` | `.zs`, SARC, BFTTF | contents, in place |
| `byml`   | BYML (also `.zs`), or `X.yml` given by name | typed YAML, or BYML `X` from the YAML |
| `tex`    | BNTX, BFRES, BFFNT | PNG (R16 shadow/height maps and R16 index textures as 16-bit grey PNG; R16G16 keeps the high byte of each channel), or with `--dds` one DDS per texture with every mip, layer and cube face (BCn and BC6H HDR data as stored; ASTC decoded to RGBA8) |
| `model`  | BFRES (+ `.anim.bfres`) | Wavefront OBJ + MTL, or glTF (`--glb`) with skeleton, skinning, textures and animations |
| `ainb`   | AINB | JSON, node tree or Graphviz DOT |
| `shader` | BFSHA, SHARCB | JSON report (models, options, uniforms), NVN2 census, `.bnsh` binaries, per-program stage code, SASS and pseudo-GLSL |
| `text`   | MSBT, or a SARC of MSBTs (`Mals/<lang>.Product.*.sarc.zs`) | JSON per input, or one CSV with a column per language (`--csv`) |
| `audio`  | BWAV (PCM, DSP-ADPCM, Opus), BARS banks | WAV (one per track for BARS, named from AMTA) |
| `video`  | WebM | MP4 (no re-encoding), with the paired stream when the WebM sits in an extracted romfs (`--no-audio`) |
| `mux`    | video + WAV/BWAV | video with that audio track |
| `nso`    | NSO executables (`exefs/main`, `sdk`...), LZ4 or Switch 2 ZBIC segments | uncompressed NSO (for disassemblers without ZBIC support) or flat memory image (`--image`); segments checked against their SHA-256 |

Message control tags are kept as `{group.type:params}` (a closing tag is
`{/group.type}`, a literal brace `{{`). Bank tracks that only hold a
stream header or a prefetch copy are skipped: their full audio is the
matching `.bwav` in `Sound/Resource/Stream` or `Voice/`.

**zstd dictionaries.** Most `.zs` files use dictionaries from the game's
own `Pack/ZsDic.pack.zs`; none ship with `nx2`. They are picked up when a
package is opened, or from a `Pack/ZsDic.pack(.zs)` above the given
paths (an extracted romfs tree), and cached in `~/.cache/nx2/zsdic`
(`$NX2_CACHE/zsdic`). `--zsdic PATH` (a `.zsdic`, a ZsDic pack or a
directory) and `$NX2_ZSDIC` add others.

**Models, textures and animations**

```sh
# GLB with the skeleton, skinning and embedded textures. Textures are looked
# up by name in the given directories (later ones take precedence).
nx2 model --glb -t romfs-base/Tex -t romfs-update/Tex Model/Player_Adult.Player_Adult.bfres.zs

# Add skeletal animations (bones are matched by name; 30 fps)
nx2 model --glb -t romfs/Tex -a Model/Player_Adult_01_Animation.anim.bfres.zs \
    --anim-filter '^(BackFlip|Damage_.*)$' Model/Player_Adult.Player_Adult.bfres.zs

# Blinks and facial expressions are skeletal (Face_Blink, Face_* on the
# face bones of Player_*_01_Animation)
nx2 model --glb -t romfs/Tex -a Model/Player_Child_01_Animation.anim.bfres.zs \
    --anim-filter '^Face_' Model/Player_Child.Player_Child.bfres.zs

# UV scroll (water, lava...): material animations in the same --anim files
# become KHR_texture_transform + KHR_animation_pointer animations; every LOD
# goes under its own LOD<n> node
nx2 model --glb --lod all -t romfs/Tex -a Model/Land_Zora_WaterFall_C.anim.bfres.zs \
    Model/Land_Zora_WaterFall_C.Land_Zora_WaterFall_C_03.bfres.zs

# List the animations of a file
nx2 model -i Model/Player_Adult_01_Animation.anim.bfres.zs

# OBJ with the textures as PNG in <model>.textures/
nx2 model --mtl -t romfs/Tex Model/Player_Adult.Player_Adult.bfres.zs
```

Materials the game composes in its shaders are baked into plain textures,
following the formulas recovered from the game's own fragment shaders and
the material's stored parameters (`ns_param_scalar*`, `ns_param_color*`):
eyes (iris scaled by `scalar2 + scalar3` inside the mask scaled by
`scalar3`, sclera gain and iris HSV shift from `color2`), eyebrows and
eyelashes (root-to-tip gradient `color2` -> `color3` along vertex colour
`_c0.x`, exported as glTF `COLOR_0`, shaded by `scalar5`), eyeshadow
overlays and the transparent cornea. Two-channel normal maps get their Z
reconstructed. Not reproduced: iris parallax, the eyeshadow tint (it comes
from the scene lighting), dirt and other effect layers. OBJ output gets
the middle of the strand gradient as `Kd`.

Material animations: the GLB gets the UV scroll of the first UV set
(`ns_tex_mtx0`: scale, rotation, translation), applied to the base colour
and normal textures. A model uses only the animation named like it when
there is one (models of a pack share material names), and looping
animations end at their last scroll key so that they loop seamlessly
(the game repeats the curves). Blender imports them as keyframes of the
material's Mapping node. Other animated parameters (emission, colours,
`ns_tex_mtx1+`) stay in `matanim.json`: they feed the game's shaders, not
glTF properties. Ocarina of Time has no texture pattern animations.

**Shaders**

```sh
# Which program of the archive draws each material (option names come from
# ExternalBinaryString.bfres next to the archive, or --names)
nx2 shader Shader/Model.Product.110.product.Nin_Ounce_NVN2.bfsha \
    --materials Model/Player_Adult.Player_Adult.bfres.zs

# Extract the code of each stage of the eye program, disassembled to Ampere
# SASS with uniform and sampler names and decompiled to pseudo-GLSL
# (`.glsl`: expressions, texture fetches, if/else; needs nvdisasm from the
# CUDA toolkit)
nx2 shader Shader/Model.Product…bfsha --materials Player_Adult.bfres.zs \
    --material Eye_Inner -x eye/ --sass

# A program by index, in a given shader model
nx2 shader Shader/Model.Product…bfsha --model model --program 1125 -x out/
```

**NDVE**

| Command     | Purpose |
|-------------|---------|
| `ndve-info` | Model report: container layout, layers, SPIR-V modules, command buffers |
| `ndve`      | Upscale cutscenes from 1080p to 1440p with the game's own network |

With a package as input, `ndve` takes the model and every cutscene from
it and muxes each result with its paired audio stream. Cutscenes already
extracted (`.../romfs/Event/Movie/X.webm`) are paired the same way with
the streams under the `Sound/` of the same romfs tree, as `video` does
(`--no-audio` to skip).

`nx2 <command> --help` documents every option.

## GUI (beta)

```sh
cargo build --release -p nx2-gui -p nx2-cli
target/release/nx2-gui [GAME.nup] [--mod DIR] [--open ROMFS_PATH[::MEMBER]] [--section extract|mod]
```

Two sections, picked in the animated menu on the left:

- **Asset extraction**: the package tree (search by name or path; only the
  visible rows are drawn, so the whole romfs stays smooth) and a viewer for
  textures (BNTX, BFRES, BFFNT), BYML as YAML, flows (BFEVFL) and AI trees
  (AINB) as JSON, messages (MSBT), archive members (SARC, PACK...) and hex.
  Right click: export converted (PNG/YAML/JSON), decompressed or original,
  `nx2 dump` / `nx2 extract` a folder, or add the file to the open mod.
- **Modding**: a mod folder (romfs tree as `nx2 pack` reads it) with YAML
  and JSON edited in place (Ctrl+S), *Pack* (`nx2 pack --game`) and
  *Install* into the emulator's `load/<title id>/<name>/romfs` after a copy
  of the save. Installed mods are listed, flagging those with their own
  RESTBL.

The output panel at the bottom logs every action and the streamed output of
`nx2` (taken from next to `nx2-gui`, from PATH, or from Settings). The GUI
never writes to the game: exports go to the output folder, edits to the mod.

NUP packages are not encrypted: nx2kit uses no keys and decrypts nothing.
