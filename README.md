# nx2kit

nx2kit is a toolkit for the game files of Nintendo Switch 2 titles. It
reads game packages (`.nup`) and the formats inside them, converts them
to standard formats (PNG, glTF, WAV, MP4, YAML, JSON), and builds edited
files back into a mod the game loads.

It is made of a command-line tool (`nx2`), a desktop GUI (beta) and a set
of Rust libraries, one of which also runs in the browser as WebAssembly.

Most of the work was done on The Legend of Zelda: Ocarina of Time for
Nintendo Switch 2, and parts on Mario Kart World. Other games built on the
same formats should mostly work. Where a format or feature is
game-specific, the [reference](docs/reference.md) says so.

[Español](README_ES.md)

## Features

**Packages**
- List, extract and verify `.nup` packages, checking the SHA-256 of every
  file. Base game, updates and add-ons are merged in load order.
- Read packages from local files, from HTTP(S) servers that support range
  requests, or from RAR5 volumes. Only the bytes a command needs are read,
  so listing a 25 GB package or taking one texture out of it transfers a
  few megabytes.
- `nx2 dump` extracts and converts a whole package in one parallel,
  resumable pass and writes a report of what it could not convert.

**Conversion**
- Models (BFRES) to glTF with skeleton, skinning, textures, skeletal and
  UV animations and every LOD, or to OBJ.
- Textures (BNTX, including the Switch 2 swizzle and ASTC/BCn) to PNG or
  DDS.
- Audio (BWAV in PCM, DSP-ADPCM and Opus; BARS sound banks) to WAV.
- Cutscenes (WebM/AV1) to MP4 with their separate sound stream.
- Data (BYML, AINB, MSBT, BFEVFL, ASB, BAEV, UI layouts) to YAML or JSON,
  and fonts to TTF/OTF.
- Placements, terrain and collision to glTF: whole stages with every
  actor placed, height-map terrain with baked lighting, Havok collision
  and navmesh.

**Modding**
- `nx2 pack` turns a folder of edited files into game files. It handles:
  - BYML from YAML, and archives rebuilt from folders;
  - text from JSON, and textures from PNG;
  - audio from WAV, FLAC or OGG, and sound banks with new tracks;
  - cutscenes from any video, and event flows from JSON.
- Each file is compressed like the original, and the resource size tables
  are updated.
- `nx2 merge` combines several mods into one. Archives are merged member
  by member, BYML node by node and text label by label, and conflicts are
  reported.
- Model editing:
  - `import` puts meshes edited in Blender back into a game model;
  - `retarget` moves a character onto another skeleton;
  - `cloth` resizes Havok cloth and edits its collidables.

**Rendering and research**
- `nx2 cutscene` and the Blender script in `blender/` rebuild real-time
  cutscenes (camera cuts, depth of field, animated actors, sound) for
  offline rendering.
- Shader archives (BFSHA): material-to-program mapping, Ampere SASS
  disassembly and decompilation to pseudo-GLSL.
- Executables: NSO decompression (LZ4 and the Switch 2 ZBIC codec).
- The NDVE neural upscaler that ships with Switch 2 games, run on a PC GPU
  through wgpu.

## Installation

nx2kit is built from source. It needs Rust 1.87 or later.

```sh
git clone https://github.com/<owner>/nx2kit
cd nx2kit
cargo build --release
```

This builds the command-line tool (`target/release/nx2`) and the GUI
(`target/release/nx2-gui`). `cargo build --release -p nx2-cli` builds the
command-line tool alone.

Optional runtime dependencies:

| Dependency | Used for |
|------------|----------|
| ffmpeg (with libsvtav1) | Video conversion, and encoding replacement cutscenes |
| libopus | Encoding voices in Opus, as the game stores them |
| A Vulkan, Metal or DX12 GPU | `ndve` |
| nvdisasm (CUDA toolkit) | SASS disassembly in `shader` |
| Blender 4.2 or later | `blender/nx2_blender.py` |

## Quick start

```sh
nx2 info game.nup                          # packages, versions and titles
nx2 ls game.nup --summary                  # file count and size per category
nx2 ls game.nup --tree 2                   # directory tree, two levels deep
nx2 extract game.nup -i audio -o out/      # extract, verifying hashes
nx2 dump game.nup -o dump/                 # extract and convert everything
nx2 model --glb -t dump/romfs/Tex Model/Player_Adult.Player_Adult.bfres.zs
```

The input can also be a URL or a list of RAR volumes:

```sh
nx2 ls https://example.com/game.nup --summary
nx2 extract part1.rar part2.rar part3.rar -i Model -o out/
```

Every command accepts the same selection options: `-i/--include`,
`-x/--exclude` (a category such as `texture` or `audio`, or a regular
expression), `--dir`, `--limit` and `--sample`.

## Making a mod

A mod is a folder laid out like the game's romfs that holds only the
files you changed, in the formats `dump` writes them in. `pack` builds
it; `--game` points at the original package so each file can be
compressed like the game's and the size tables can be updated.

```sh
nx2 dump game.nup -i 'Mals/EUen' -i 'UI_Static' -o work/

mkdir -p mod/romfs/Mals/EUen.Product.110.sarc.d/LayoutMsg
echo '{"0000": "A new adventure"}' \
  > mod/romfs/Mals/EUen.Product.110.sarc.d/LayoutMsg/Title_00.msbt.json

mkdir -p mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d
cp click.wav mod/romfs/Sound/Resource/UI_Static.Product.111.bars.d/SE_Sys_PlusMenu_ItemSelect00.wav

nx2 pack mod --game game.nup -o build/MyMod
nx2 merge build/MyMod build/OtherMod --game game.nup -o build/Merged
```

The output folder (`build/MyMod/romfs/...`) goes in the emulator's or
mod loader's mod directory. The [reference](docs/reference.md#mods)
lists every supported input and how it is encoded.

## Rendering a cutscene in Blender

```sh
nx2 cutscene game.nup -e '^Dm_Kokiri_0030$' -o cutscenes/
nx2 scene game.nup -s 'KokiriForest/KokiriForest_Child$' -o scenes/
blender -b -P blender/nx2_blender.py -- \
  --glb scenes/KokiriForest_KokiriForest_Child.glb \
  --cutscene cutscenes/Dm_Kokiri_0030 \
  --engine eevee --frames 9000-9500 --video kokiri.mp4
```

Games place a cutscene relative to a point they set at run time, and that
point is not stored in the files. Use `--origin` or `--origin-placement`
to line the cutscene up with the stage. See
[Cutscenes and offline rendering](docs/reference.md#cutscenes-and-offline-rendering-blender).

## GUI

`nx2-gui` (beta) is a desktop front end built with egui:
- an asset browser with previews of textures, data files, text and
  archive members;
- a mod workshop that edits YAML and JSON in place, packs the mod and
  installs it into the emulator's mod folder after backing up the save.

```sh
target/release/nx2-gui game.nup --mod mymod/
```

## Documentation

- [Reference](docs/reference.md): every command, format and option in
  detail.
- [Ocarina of Time randomizer](docs/randomizer.md): a complete item
  randomizer built on nx2kit, with a web version that runs entirely in the
  browser.
- `nx2 <command> --help`: the options of each command.

## Project layout

| Path | Contents |
|------|----------|
| `crates/nx2-core` | Range-based sources (file, HTTP, RAR5), the NUP container, file selection and extraction |
| `crates/nx2-formats` | Readers and writers for the game formats |
| `crates/nx2-pack` | Mod building and merging, usable on disk or in memory |
| `crates/nx2-cli` | The `nx2` binary |
| `crates/nx2-gui` | The `nx2-gui` binary |
| `crates/nx2-ndve` | NDVE inference on the GPU (wgpu) |
| `crates/nx2-web` | WebAssembly bindings used by the web randomizer |
| `blender/` | Blender script for cutscene and stage rendering |
| `randomizer/`, `web/` | The Ocarina of Time randomizer and its web page |
| `tools/` | Code generators for the formats crate |

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

The tests build their own fixtures, including synthetic NUP packages, and
need no game data. `crates/nx2-cli/tests` runs the binary end to end. CI
runs the same checks on Linux, Windows and macOS.

Bug reports are welcome. Include the command, the full error and the
game and version it happened with. Do not attach game files. See
[CONTRIBUTING.md](CONTRIBUTING.md) for how to submit changes.

## Legal

nx2kit contains no game data, no encryption keys and no code from
Nintendo. It works on game files you supply, and the packages it reads are
not encrypted, so it decrypts nothing. Use it with games you own.

nx2kit is not affiliated with, endorsed by or sponsored by Nintendo.
Nintendo Switch 2 and the game titles mentioned here are trademarks of
their respective owners and are used only to describe compatibility.

## License

nx2kit is licensed under the GNU General Public License v3.0 or later. See
[LICENSE](LICENSE).

The randomizer's `fetch_ootr.sh` downloads data files from
[OoT Randomizer](https://github.com/OoTRandomizer/OoT-Randomizer) (MIT
License) when you run it; those files are not part of this repository.
