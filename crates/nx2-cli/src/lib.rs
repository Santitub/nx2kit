mod ainb;
mod asb;
mod audio;
mod banc;
mod byml;
mod cloth;
mod cmd;
mod collision;
mod cutscene;
mod dump;
mod export;
pub mod fmt;
mod import;
mod local_audio;
mod merge;
mod model;
mod ndve;
mod ndve_info;
mod nso;
mod opus_enc;
mod pack;
mod retarget;
mod romfs;
mod scene;
mod shader;
mod sound_mod;
mod terrain;
mod tex;
mod text;
mod unpack;
mod video;
mod zsdic;

use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// nx2kit: tools for Nintendo Switch 2 game packages (.nup) and the formats
/// inside them.
///
/// INPUT is a .nup file, an HTTP(S) URL that supports range requests, or a
/// list of RAR5 volumes (store method) in order. Remote inputs are read on
/// demand: nothing is downloaded beyond the bytes a command needs.
#[derive(Parser)]
#[command(name = "nx2", version, propagate_version = true, max_term_width = 100)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    #[command(flatten)]
    pub globals: Globals,
}

/// Options shared by every command.
#[derive(Args)]
pub struct Globals {
    /// zstd dictionaries for .zs files: a ZsDic.pack[.zs], a .zsdic, or a
    /// directory (repeatable). Not needed when the game's Pack/ZsDic.pack.zs
    /// is in the opened package or in the romfs tree of the inputs; every
    /// dictionary seen is cached in ~/.cache/nx2/zsdic
    #[arg(long, global = true, value_name = "PATH")]
    pub zsdic: Vec<std::path::PathBuf>,
}

impl Command {
    /// Local file inputs, to look for the game's dictionaries next to them.
    fn file_paths(&self) -> Vec<std::path::PathBuf> {
        match self {
            Command::Unpack { paths, .. }
            | Command::Convert { paths, .. }
            | Command::Byml { paths, .. }
            | Command::Tex { paths, .. }
            | Command::Ainb { paths, .. }
            | Command::Shader { paths, .. }
            | Command::Model { paths, .. }
            | Command::Audio { paths, .. }
            | Command::Text { paths, .. }
            | Command::Video { paths, .. } => paths.clone(),
            Command::NdveInfo { model, .. } => vec![model.clone()],
            Command::Pack { input, .. } => vec![input.clone()],
            Command::Retarget {
                model, skeleton, ..
            } => vec![model.clone(), skeleton.clone()],
            Command::Ndve { model, .. } => model.iter().cloned().collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Show the package header and per-package metadata
    Info {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// Print machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// List files, or summarise them by category
    Ls {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        #[command(flatten)]
        select: Select,
        /// Print a per-category summary instead of individual files
        #[arg(short, long, conflicts_with = "tree")]
        summary: bool,
        /// Print the directory tree with file counts and sizes, down to DEPTH
        #[arg(short, long, value_name = "DEPTH", num_args = 0..=1, default_missing_value = "3")]
        tree: Option<usize>,
        /// Print machine-readable JSON
        #[arg(long, conflicts_with_all = ["summary", "tree"])]
        json: bool,
    },
    /// Extract files to a directory
    #[command(alias = "x")]
    Extract {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        #[command(flatten)]
        select: Select,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "extracted")]
        output: std::path::PathBuf,
        /// Parallel workers [default: 8 for remote inputs, CPU count for local files]
        #[arg(short, long, value_name = "N")]
        jobs: Option<usize>,
        /// Skip SHA-256 verification
        #[arg(long)]
        no_verify: bool,
        /// Re-extract files that already exist with the expected size
        #[arg(long)]
        overwrite: bool,
        /// Show what would be extracted, without writing anything
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Export the selected files to one flat directory, decompressed
    ///
    /// `.zs` files are replaced by their contents and names are made unique;
    /// sources.txt records the origin of each file. With --convert only
    /// convertible files are written: BWAV as WAV and WebM as MP4.
    Export {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        #[command(flatten)]
        select: Select,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "exported")]
        output: std::path::PathBuf,
        /// Export every file when no selection is given
        #[arg(long)]
        all: bool,
        /// Convert audio to WAV and cutscenes to MP4 (needs ffmpeg for video)
        #[arg(short, long)]
        convert: bool,
        /// Convert cutscenes to MP4 with their paired audio track (implies --convert)
        #[arg(long)]
        with_audio: bool,
        /// Parallel workers [default: CPU count]
        #[arg(short, long, value_name = "N")]
        jobs: Option<usize>,
        /// List what would be exported, without writing anything
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Extract and convert everything in one pass, keeping the romfs tree
    ///
    /// Textures become PNG, models GLB (with their textures), BYML YAML,
    /// text (MSBT) JSON, BWAV and BARS WAV, AINB JSON, fonts TTF/OTF,
    /// cutscenes MP4 (needs ffmpeg) and archives (SARC, PACK, BLARC, ...)
    /// directories of converted files; everything else is written
    /// decompressed. Interrupted dumps resume where they stopped.
    /// report.json lists what was converted, kept as is, or failed.
    Dump {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        #[command(flatten)]
        select: Select,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "dump")]
        output: std::path::PathBuf,
        /// Only write converted files (skip formats nx2 cannot convert)
        #[arg(long)]
        converted_only: bool,
        /// Convert again files that an earlier run already did
        #[arg(long)]
        overwrite: bool,
        /// Parallel workers [default: CPU count]
        #[arg(short, long, value_name = "N")]
        jobs: Option<usize>,
        /// List what would be dumped, without writing anything
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Build a stage of the game as a glTF scene with every placed actor
    ///
    /// Reads `Banc/**/<Stage>_{Static,Dynamic}.bcett.byml` and resolves
    /// each actor to its model through `Pack/Actor/<name>.pack`. The input
    /// is a package (file or link) or extracted romfs directories. Writes
    /// `<stage>.glb` and `<stage>.json` (every placement, with or without a
    /// model, and its parameters). Without --stage, lists the stages.
    Scene {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// Stages to build (regex on names such as `DodongoCavern/DodongoCavern`)
        #[arg(short, long, value_name = "REGEX")]
        stage: Option<String>,
        /// List the stages and exit
        #[arg(short, long)]
        list: bool,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "scenes")]
        output: std::path::PathBuf,
        /// Leave textures out (much smaller and faster)
        #[arg(long)]
        no_textures: bool,
        /// Downscale textures to at most N pixels per side
        #[arg(long, value_name = "N")]
        texture_size: Option<u32>,
        /// Also add an empty node for each actor without a model
        #[arg(long)]
        markers: bool,
    },
    /// A real-time cutscene, ready to rebuild offline (Blender)
    ///
    /// For each event with camera animations: `<E>.cutscene.json` (camera
    /// shots, depth of field and the animation clips of each actor, from
    /// the event's timeline), `camera.glb`/`.json`, `actors/<A>.glb` (each
    /// animated actor's model with the animations it plays) and `<E>.wav`
    /// (its sound). `blender/nx2_blender.py` puts them together with a
    /// stage (`nx2 scene`) and terrain (`nx2 terrain`) and renders them.
    /// Without --event, lists the cutscenes.
    Cutscene {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// Cutscenes to build (regex on event names such as `Dm_Kokiri_0030`)
        #[arg(short, long, value_name = "REGEX")]
        event: Option<String>,
        /// List the cutscenes and exit
        #[arg(short, long)]
        list: bool,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "cutscenes")]
        output: std::path::PathBuf,
        /// Leave textures out
        #[arg(long)]
        no_textures: bool,
        /// Leave the sound out
        #[arg(long)]
        no_audio: bool,
    },
    /// Animation sequences (`AS/*.asb`) and animation events (`.baev`) to JSON
    ///
    /// Writes `AS/<name>.asb.json` (commands, the element graph with its
    /// parameters, blackboard, partials and bone blends) and
    /// `AnimationEvent/**/<name>.baev.json` (events and their frames). The
    /// animations of an `.anim.baev` are named from its
    /// `Model/<name>.anim.bfres` when the match is unambiguous. The input
    /// is a package (file or link) or extracted romfs directories. Without
    /// --name, lists the files.
    Asb {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// Files to convert (regex on names such as `Npc_Hylia_MU_Dampe_Adult.root`)
        #[arg(short, long, value_name = "REGEX")]
        name: Option<String>,
        /// List the files and exit
        #[arg(short, long)]
        list: bool,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "asb")]
        output: std::path::PathBuf,
    },
    /// Build the collision and navmesh of a scene (Phive) as glTF
    ///
    /// Joins `Phive/StaticCompoundBody/**/<Scene>[_X<i>_Z<j>].bphsc` (mesh,
    /// box, convex, cylinder and capsule shapes, one colour each) and the
    /// scene's navmesh. --shapes converts single `.bphsh` shapes instead.
    /// The input is a package (file or link) or extracted romfs directories.
    /// Without --scene or --shapes, lists the scenes.
    Collision {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// Scenes to build (regex on names such as `KokiriForest_Child`)
        #[arg(short, long, value_name = "REGEX")]
        scene: Option<String>,
        /// Convert the `.bphsh` shapes whose path matches (one GLB each)
        #[arg(long, value_name = "REGEX")]
        shapes: Option<String>,
        /// List the scenes and exit
        #[arg(short, long)]
        list: bool,
        /// Leave the navmesh out
        #[arg(long)]
        no_navmesh: bool,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "collision")]
        output: std::path::PathBuf,
    },
    /// Build game files from a mod folder (YAML -> BYML, `<name>.d/` -> SARC)
    ///
    /// The folder is a romfs tree of edited files, as `nx2 dump` writes
    /// them: `X.bgyml.yml` becomes `X.bgyml`, a `<name>.d/` directory a
    /// SARC (`X.bars.d/` a sound bank of its WAV tracks), other files are
    /// copied; converted files (PNG, GLB, WAV,
    /// JSON...) are skipped. With --game, each file is compressed like the
    /// original (same zstd dictionary), archive members missing from the
    /// folder are kept from the game, and the resource size tables are
    /// raised for files that grew. Output: `<OUT>/romfs/...`, ready to
    /// copy into a mod loader's romfs folder.
    Pack {
        /// Mod folder (a romfs tree, or a folder holding `romfs/`)
        #[arg(value_name = "MOD")]
        input: std::path::PathBuf,
        /// The game: a package (file or link) or extracted romfs directories
        #[arg(short, long, value_name = "INPUT")]
        game: Vec<String>,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "packed")]
        output: std::path::PathBuf,
        /// zstd level (1-22)
        #[arg(long, default_value_t = nx2_formats::zs::DEFAULT_LEVEL,
              value_parser = clap::value_parser!(i32).range(1..=22))]
        level: i32,
    },
    /// Merge several built mods into one, for loaders that take one table
    ///
    /// Each MOD is a romfs tree of game files (`nx2 pack` output, or an
    /// installed mod folder), in load order: on a clash the later one
    /// wins. Files several mods change are merged against the game: SARC
    /// archives member by member, BYML node by node (Banc actors by their
    /// Hash), MSBT message by message; other files take the last copy. The
    /// resource size tables are rebuilt once with every mod's entries and
    /// raised for whatever grew. Writes `<OUT>/romfs/...` and
    /// `<OUT>/merge.json` (where each file came from, and the clashes).
    Merge {
        #[arg(required = true, num_args = 2.., value_name = "MOD")]
        mods: Vec<std::path::PathBuf>,
        /// The game: a package (file or link) or extracted romfs directories
        #[arg(short, long, value_name = "INPUT", required = true)]
        game: Vec<String>,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "merged")]
        output: std::path::PathBuf,
        /// zstd level (1-22)
        #[arg(long, default_value_t = nx2_formats::zs::DEFAULT_LEVEL,
              value_parser = clap::value_parser!(i32).range(1..=22))]
        level: i32,
    },
    /// Put meshes from a glTF (.glb) into a game model (.bfres)
    ///
    /// Each mesh replaces the shape with its name (as `nx2 model --glb`
    /// names them; Blender's `.001` suffixes are ignored), in that shape's
    /// vertex format and material. Attributes the glTF lacks come from the
    /// nearest original vertex, skin weights included, so an added
    /// unskinned part follows the surface it sits on. Every LOD draws the
    /// new mesh. Unchanged meshes are left alone, so a whole model
    /// re-exported from Blender is fine. `--param` sets a material's shader
    /// parameter (e.g. `Mt_Eye_Inner:color2=0.24,0.4,0.33,0.44`) and
    /// `--texture` swaps a texture of a material for another of the game's.
    /// Textures go separately, as X.bntx.png in `nx2 pack`.
    Import {
        /// The game's model (.bfres[.zs])
        #[arg(value_name = "BFRES")]
        model: std::path::PathBuf,
        /// Meshes to put in (.glb)
        #[arg(long, value_name = "GLB")]
        glb: Option<std::path::PathBuf>,
        /// MATERIAL:PARAM=V[,V...] (colorN, scalarN, vectorN or a hash);
        /// repeatable
        #[arg(long, value_name = "SPEC")]
        param: Vec<String>,
        /// MATERIAL:OLD=NEW: use another texture (by name, from the game's
        /// Tex folder or the mod's) in place of OLD; repeatable
        #[arg(long, value_name = "SPEC")]
        texture: Vec<String>,
        /// Output .bfres
        #[arg(short, long, value_name = "FILE")]
        output: std::path::PathBuf,
    },
    /// Havok cloth files (.bphcl): list or edit their collidables
    ///
    /// Without options, lists each simulated mesh with its collidables.
    /// `--add-collidables FROM` copies the collidables of another cloth
    /// whose names match `--match` (default: the player's shields, swords
    /// and sheaths) into every mesh of this one, attached to the same bones
    /// (or their nearest ancestor this cloth has). `--scale F` resizes the
    /// cloth first, for a character made F times its size (`nx2 retarget`
    /// prints the factor), so the collidables copied fit the new body.
    Cloth {
        #[arg(value_name = "BPHCL")]
        input: std::path::PathBuf,
        /// Cloth to copy collidables from (.bphcl[.zs])
        #[arg(long, value_name = "BPHCL")]
        add_collidables: Option<std::path::PathBuf>,
        /// Regex of the collidable names to copy
        #[arg(long, value_name = "REGEX", default_value = "Shield|Sword|Sheath")]
        r#match: String,
        /// Output .bphcl
        #[arg(short, long, value_name = "FILE")]
        output: Option<std::path::PathBuf>,
        /// Print the bones the cloth uses, one per line
        #[arg(long)]
        bones: bool,
        /// Resize the cloth by this factor (rest poses, skeleton,
        /// collidables, constraint lengths, skinning)
        #[arg(long, value_name = "F")]
        scale: Option<f64>,
    },
    /// Put the meshes of a model (.bfres) on the skeleton of another
    ///
    /// For replacing a model whose skeleton the game expects (e.g. the
    /// player's) with one built on a different skeleton. Bones are matched
    /// by name; skinned bones missing from the new skeleton follow their
    /// nearest ancestor that exists. The meshes are scaled to the new
    /// skeleton's size and each part moved to its joint. The new skeleton
    /// cannot have more bones than the model's. The output keeps the
    /// model's name and materials; `nx2 pack --game` compresses it.
    Retarget {
        /// Model whose meshes are kept (.bfres[.zs])
        #[arg(value_name = "MODEL")]
        model: std::path::PathBuf,
        /// Model whose skeleton is used (.bfres[.zs])
        #[arg(short, long, value_name = "BFRES")]
        skeleton: std::path::PathBuf,
        /// Output .bfres
        #[arg(short, long, value_name = "FILE")]
        output: std::path::PathBuf,
        /// Size factor for the meshes (default: measured from the skeletons)
        #[arg(long)]
        scale: Option<f64>,
        /// Only scale the meshes, without moving each part to its new joint
        #[arg(long)]
        no_align: bool,
        /// Rename a material, OLD=NEW (repeatable): game code may look
        /// materials up by name, e.g. the player's hair is `Mt_Hairs`
        #[arg(long, value_name = "OLD=NEW", value_parser = parse_rename)]
        rename_material: Vec<(String, String)>,
        /// Bone whose subtree moves as one block, fitted to the new joints
        /// (repeatable; a name not in the model disables it)
        #[arg(long, value_name = "BONE", default_value = "Head")]
        part: Vec<String>,
        /// Drop the model's bones that the new skeleton lacks (they then
        /// follow an ancestor) instead of keeping them
        #[arg(long)]
        no_extra: bool,
        /// Rename the model: write it as NAME.NAME.bfres (and point the
        /// actor's ModelInfo at NAME), so the original stays for the
        /// characters that still use it
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Keep the bones this Havok cloth uses (.bphcl[.zs], repeatable),
        /// even the ones nothing is skinned to, so the cloth finds them all
        #[arg(long, value_name = "BPHCL")]
        keep_cloth_bones: Vec<std::path::PathBuf>,
        /// Also write the cloth given with --keep-cloth-bones (just one)
        /// fitted to the new model: resized like its parts (the head
        /// apart) and its skinning rebuilt for the new skeleton's rest
        /// pose, so it does not turn with bones that now point elsewhere
        #[arg(long, value_name = "FILE", requires = "keep_cloth_bones")]
        cloth_output: Option<std::path::PathBuf>,
        /// Add springs for the kept bones to this Phive BoneModifierParam
        /// (.yml from `nx2 byml`, or .bgyml), in place: the engine's
        /// inertial bones, so hair and cloth swing
        #[arg(long, value_name = "FILE")]
        bone_physics: Option<std::path::PathBuf>,
        /// Replace the output file if it exists
        #[arg(long)]
        overwrite: bool,
    },
    /// Build the height-map terrain of a scene (`TerrainArc/<Scene>/`) as glTF
    ///
    /// Uses the finest `.hght` tiles available, with the baked ambient
    /// occlusion as vertex colours. The input is a package (file or link)
    /// or extracted romfs directories. Without --scene, lists the scenes.
    Terrain {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// Scenes to build (regex on names such as `KokiriForest_01`)
        #[arg(short, long, value_name = "REGEX")]
        scene: Option<String>,
        /// List the scenes and exit
        #[arg(short, long)]
        list: bool,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "terrain")]
        output: std::path::PathBuf,
        /// Take every N-th height sample (1 = full resolution)
        #[arg(long, value_name = "N", default_value_t = 2)]
        step: usize,
        /// Ignore tiles deeper than this quadtree level
        #[arg(long, value_name = "L", default_value_t = 8)]
        max_level: u8,
        /// Ambient occlusion variant for vertex colours (`child`, `adult`, `none`)
        #[arg(long, value_name = "NAME", default_value = "child")]
        ao: String,
        /// Also write each tile's heights as a 16-bit PNG
        #[arg(long)]
        heightmaps: bool,
        /// Also write each tile's GI bake (`bake_gi.extm`, variant of --ao)
        /// as an OpenEXR file with 6 RGB layers (gi0..gi5)
        #[arg(long)]
        gi: bool,
        /// Bake the terrain materials (Tex/MaterialAlb.bntx) into an
        /// N x N texture per patch; without it the vertex colours carry
        /// each material's average colour
        #[arg(long, value_name = "N", default_value_t = 0)]
        bake: usize,
    },
    /// Decompress NSO executables (`exefs/main`, LZ4 or Switch 2 ZBIC)
    ///
    /// Writes `<name>.nso` with uncompressed segments (loadable by
    /// disassemblers without ZBIC support) and checks each segment
    /// against the SHA-256 in the header. --image writes the flat memory
    /// image instead (`<name>.bin`).
    Nso {
        #[arg(required = true, value_name = "FILE")]
        files: Vec<std::path::PathBuf>,
        /// Destination directory (default: next to each input)
        #[arg(short, long, value_name = "DIR")]
        output: Option<std::path::PathBuf>,
        /// Write the flat memory image instead of an NSO
        #[arg(long)]
        image: bool,
    },
    /// Convert loose files with the conversions of `dump` (textures, models,
    /// BYML, AINB, MSBT, BFEVFL, audio, fonts, video, archives)
    ///
    /// Results are written next to each input, or under --output keeping
    /// the layout relative to each given directory. Files nx2 cannot
    /// convert are left alone.
    Convert {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Texture directories for models (later ones take precedence)
        #[arg(short, long = "textures", value_name = "DIR")]
        textures: Vec<std::path::PathBuf>,
        /// Destination directory
        #[arg(short, long, value_name = "DIR")]
        output: Option<std::path::PathBuf>,
        /// Replace existing results
        #[arg(long)]
        overwrite: bool,
    },
    /// Check the size and SHA-256 of every selected file, without writing
    Verify {
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        #[command(flatten)]
        select: Select,
        /// Parallel workers [default: 8 for remote inputs, CPU count for local files]
        #[arg(short, long, value_name = "N")]
        jobs: Option<usize>,
    },
    /// Expand .zs, SARC archives and BFTTF fonts in extracted files
    Unpack {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Keep the original container files
        #[arg(long)]
        keep: bool,
    },
    /// Convert BYML files (.byml, .bgyml, also .zs) to YAML next to each file, or `X.yml` back to `X`
    Byml {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Print to standard output instead of writing .yml files
        #[arg(long)]
        stdout: bool,
    },
    /// Decode textures (.bntx, .bfres, .bffnt) to PNG, written next to each file
    Tex {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Mip levels to export per texture
        #[arg(long, value_name = "N", default_value_t = 1)]
        mips: u32,
        /// List the textures instead of converting them
        #[arg(short, long)]
        list: bool,
        /// Smallest PNG files (much slower)
        #[arg(long)]
        best: bool,
        /// Replace PNG files that already exist
        #[arg(long)]
        overwrite: bool,
        /// Write one DDS per texture with every mip level and layer (BCn
        /// and HDR data as stored; ASTC decoded to RGBA8)
        #[arg(long)]
        dds: bool,
    },
    /// Convert AINB AI graphs to JSON, a node tree or Graphviz DOT
    ///
    /// JSON and DOT are written next to each file (`<file>.ainb.json`,
    /// `<file>.ainb.dot`); `tree` and `exb` print to the terminal.
    Ainb {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// What to produce
        #[arg(short, long, value_enum, default_value_t = ainb::Format::Json)]
        format: ainb::Format,
        /// Print JSON or DOT instead of writing files
        #[arg(long)]
        stdout: bool,
        /// Colour the node tree
        #[arg(long, value_enum, value_name = "WHEN", default_value_t = ColorChoice::Auto)]
        color: ColorChoice,
    },
    /// Inspect BFSHA / SHARCB shader archives
    ///
    /// By default writes `<file>.json` next to each archive, with the
    /// string table, the BNSH blocks and the NVN2 command census of each.
    Shader {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Print the NVN2 census of each BNSH instead of writing JSON
        #[arg(long)]
        census: bool,
        /// Print the string table (uniforms, buffers, programs)
        #[arg(long)]
        strings: bool,
        /// Extract the shader binaries (with .sha256 files) to DIR; with
        /// --materials or --program, the code of each stage of the
        /// selected programs instead
        #[arg(short = 'x', long, value_name = "DIR", conflicts_with_all = ["census", "strings"])]
        extract: Option<std::path::PathBuf>,
        /// Find the programs that draw the materials of this model
        /// (.bfres[.zs]); option names come from ExternalBinaryString.bfres
        /// next to the archive (or --names)
        #[arg(long, value_name = "BFRES", conflicts_with_all = ["census", "strings"])]
        materials: Option<std::path::PathBuf>,
        /// With --materials, only the materials whose name contains TEXT
        #[arg(long, value_name = "TEXT", requires = "materials")]
        material: Option<String>,
        /// Show (or with -x extract) these program indices (repeatable)
        #[arg(long, value_name = "N", conflicts_with_all = ["census", "strings"])]
        program: Vec<usize>,
        /// Shader model of --program [default: the first one]
        #[arg(long, value_name = "NAME")]
        model: Option<String>,
        /// The ExternalBinaryString.bfres[.zs] that names the material options
        #[arg(long, value_name = "FILE")]
        names: Option<std::path::PathBuf>,
        /// With -x, also disassemble each stage to `.sass` and decompile it
        /// to pseudo-GLSL `.glsl` (needs nvdisasm from the CUDA toolkit in
        /// PATH, /usr/local/cuda/bin or $NVDISASM)
        #[arg(long, requires = "extract")]
        sass: bool,
    },
    /// Convert BFRES models to OBJ or glTF (GLB), written next to each file
    Model {
        /// Files or directories to process (.bfres, .bfres.zs)
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Level of detail to export: a number, or `all`
        #[arg(long, value_name = "N|all", default_value = "0", value_parser = parse_lod)]
        lod: nx2_formats::fmdl::LodSelection,
        /// Also write a .mtl file with the material textures
        #[arg(long)]
        mtl: bool,
        /// Show shapes, materials and texture slots (or the animations of
        /// .anim.bfres files) instead of converting
        #[arg(short, long)]
        info: bool,
        /// Replace output files that already exist
        #[arg(long)]
        overwrite: bool,
        /// Write binary glTF (.glb) with skeleton, skinning and embedded
        /// textures instead of OBJ
        #[arg(long)]
        glb: bool,
        /// Directory with the game's textures (.bntx[.zs], e.g. romfs/Tex),
        /// searched recursively; enables textures and composed materials
        /// (eyes, eyeshadow, eyebrows, eyelashes). Repeatable
        #[arg(short, long, value_name = "DIR")]
        textures: Vec<std::path::PathBuf>,
        /// Animation file (.anim.bfres[.zs]) to add to the GLB: skeletal
        /// animations, and the UV scroll of material animations;
        /// bones are matched by name. Repeatable
        #[arg(short, long, value_name = "FILE", requires = "glb")]
        anim: Vec<std::path::PathBuf>,
        /// Only add the animations whose name matches this regex
        #[arg(long, value_name = "REGEX", requires = "anim")]
        anim_filter: Option<regex::Regex>,
    },
    /// Game text (MSBT, or the per-language SARCs of Mals/) to JSON
    ///
    /// Writes `<file>.json` next to each input: {"file": {"label": "text"}}.
    /// Control tags show as {group.type:params} and {/group.type}.
    Text {
        /// Files or directories to process (.msbt, .sarc, also .zs)
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Write one CSV table instead: a row per message, a column per
        /// language (from the file name: EUes, USen, JPja, ...)
        #[arg(long, value_name = "FILE", conflicts_with = "stdout")]
        csv: Option<std::path::PathBuf>,
        /// Print the JSON instead of writing files
        #[arg(long)]
        stdout: bool,
    },
    /// Convert BWAV audio and BARS sound banks (also .zs) to WAV, written
    /// next to each file: `A.bwav` -> `A.wav`, `B.bars` -> `B/<track>.wav`
    Audio {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Replace WAV files that already exist
        #[arg(long)]
        overwrite: bool,
    },
    /// Remux WebM cutscenes to MP4, without re-encoding
    ///
    /// Each output is checked with ffprobe (codec, size and duration) and
    /// written next to its source. Requires ffmpeg.
    Video {
        /// Files or directories to process
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<std::path::PathBuf>,
        /// Replace MP4 files that already exist
        #[arg(long)]
        overwrite: bool,
        /// Remove each WebM once its MP4 has been verified
        #[arg(long)]
        delete_source: bool,
        /// Do not add the cutscene's audio stream. By default a video
        /// inside an extracted romfs tree gets the BWAV stream that belongs
        /// to it (found under Sound/ in the same tree)
        #[arg(long)]
        no_audio: bool,
    },
    /// Replace the audio track of a video with a WAV or BWAV file
    ///
    /// The video stream is copied and keeps its length: a shorter track is
    /// padded with silence and a longer one is cut. The audio is encoded to
    /// AAC (Opus for WebM outputs). Requires ffmpeg.
    Mux {
        /// MP4 or WebM video
        video: std::path::PathBuf,
        /// WAV or BWAV audio
        audio: std::path::PathBuf,
        /// Output file [default: <video>.mux.<ext>]
        #[arg(short, long, value_name = "FILE")]
        output: Option<std::path::PathBuf>,
        /// Delay the audio by MS milliseconds
        #[arg(long, value_name = "MS", default_value_t = 0.0)]
        delay: f64,
    },
    /// Analyse an NDVE model: layers, SPIR-V modules and command buffers
    NdveInfo {
        /// NDVE model (.dat or .dat.zs)
        #[arg(value_name = "MODEL")]
        model: std::path::PathBuf,
        /// Print the full report as JSON
        #[arg(long)]
        json: bool,
        /// Write the SPIR-V modules, blob headers and the JSON report to DIR
        #[arg(short = 'x', long, value_name = "DIR", conflicts_with = "json")]
        extract: Option<std::path::PathBuf>,
    },
    /// Upscale cutscenes to 2560x1440 with the game's NDVE network (GPU)
    ///
    /// With a NUP, the model and every .webm cutscene are taken from the
    /// package, each cutscene gets its paired audio stream, and outputs keep
    /// their romfs path. Video files need --model.
    /// Requires ffmpeg and a Vulkan, Metal or DX12 GPU.
    Ndve {
        /// A NUP (as for other commands), or 1920x1080 video files
        #[arg(required = true, value_name = "INPUT")]
        inputs: Vec<String>,
        /// NDVE model (.dat or .dat.zs) [default: Movie/Ndve/*.dat in the NUP]
        #[arg(short, long, value_name = "FILE")]
        model: Option<std::path::PathBuf>,
        /// Destination directory
        #[arg(short, long, value_name = "DIR", default_value = "upscaled")]
        output: std::path::PathBuf,
        /// Only cutscenes whose romfs path matches REGEX (case-insensitive)
        #[arg(long, value_name = "REGEX")]
        only: Option<String>,
        /// Start at SECONDS into each video
        #[arg(long, value_name = "SECONDS", default_value_t = 0.0)]
        start: f64,
        /// Process at most SECONDS of each video
        #[arg(short = 't', long, value_name = "SECONDS")]
        duration: Option<f64>,
        /// x264 quality (lower is better)
        #[arg(long, value_name = "N", default_value_t = 17)]
        crf: u32,
        /// x264 preset
        #[arg(long, value_name = "NAME", default_value = "slow")]
        preset: String,
        /// Audio track to mux into the result (single video input only)
        #[arg(long, value_name = "FILE", conflicts_with = "no_audio")]
        audio: Option<std::path::PathBuf>,
        /// Do not add the paired audio stream to cutscenes from a NUP
        #[arg(long)]
        no_audio: bool,
        /// Redo videos whose output already exists
        #[arg(long)]
        overwrite: bool,
        /// Show what would be processed, without doing it
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
}

/// File selection shared by `ls` and `extract`.
#[derive(Args, Clone, Default)]
pub struct Select {
    /// Only package N (see `nx2 info`)
    #[arg(short, long, value_name = "N", help_heading = "Selection")]
    pub package: Option<usize>,
    /// Only packages of this kind
    #[arg(short, long, value_enum, help_heading = "Selection")]
    pub kind: Option<Kind>,
    /// Include files matching a category or regex (repeatable, comma-separated)
    #[arg(
        short = 'i',
        long = "include",
        value_name = "TERM",
        value_delimiter = ',',
        help_heading = "Selection"
    )]
    pub include: Vec<String>,
    /// Exclude files matching a category or regex (repeatable, comma-separated)
    #[arg(
        short = 'x',
        long,
        value_name = "TERM",
        value_delimiter = ',',
        help_heading = "Selection"
    )]
    pub exclude: Vec<String>,
    /// Restrict to romfs directories, e.g. `Model` or `Tex/UI` (repeatable)
    #[arg(
        long = "dir",
        value_name = "PATH",
        value_delimiter = ',',
        help_heading = "Selection"
    )]
    pub dirs: Vec<String>,
    /// Skip files larger than SIZE (e.g. 50M)
    #[arg(long, value_name = "SIZE", value_parser = fmt::parse_size, help_heading = "Limits")]
    pub max_file_size: Option<u64>,
    /// Stop selecting once SIZE bytes are selected (e.g. 2G)
    #[arg(long, value_name = "SIZE", value_parser = fmt::parse_size, help_heading = "Limits")]
    pub limit: Option<u64>,
    /// Keep N evenly spaced files of the selection
    #[arg(long, value_name = "N", help_heading = "Limits")]
    pub sample: Option<usize>,
}

#[derive(ValueEnum, Clone, Copy)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

#[derive(ValueEnum, Clone, Copy)]
pub enum Kind {
    Base,
    Update,
    Addon,
}

/// The `nx2` program: parses the command line and runs the command.
pub fn main() -> ExitCode {
    setup();
    let cli = Cli::parse();
    init(&cli.globals, &cli.command);
    finish(run(cli.command))
}

/// Process setup to do before anything else.
pub fn setup() {
    // Die quietly on a closed pipe (`nx2 ls ... | head`), like other Unix
    // tools, instead of panicking in println!.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Applies the global options for `command`.
pub fn init(globals: &Globals, command: &Command) {
    zsdic::init(&globals.zsdic);
    zsdic::near(&command.file_paths());
}

/// Prints the error of a command, if any, and gives the exit code.
pub fn finish(result: anyhow::Result<ExitCode>) -> ExitCode {
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// Runs one command.
pub fn run(command: Command) -> anyhow::Result<ExitCode> {
    match command {
        Command::Info { inputs, json } => cmd::info(&inputs, json),
        Command::Ls {
            inputs,
            select,
            summary,
            tree,
            json,
        } => match tree {
            Some(depth) => cmd::tree(&inputs, &select, depth),
            None => cmd::ls(&inputs, &select, summary, json),
        },
        Command::Extract {
            inputs,
            select,
            output,
            jobs,
            no_verify,
            overwrite,
            dry_run,
        } => cmd::extract(
            &inputs,
            &select,
            cmd::ExtractArgs {
                output,
                jobs,
                verify: !no_verify,
                overwrite,
                dry_run,
            },
        ),
        Command::Export {
            inputs,
            select,
            output,
            all,
            convert,
            with_audio,
            jobs,
            dry_run,
        } => export::run(
            &inputs,
            &select,
            export::Options {
                output,
                all,
                convert,
                with_audio,
                jobs,
                dry_run,
            },
        ),
        Command::Verify {
            inputs,
            select,
            jobs,
        } => cmd::verify(&inputs, &select, jobs),
        Command::Unpack { paths, keep } => unpack::run(&paths, keep),
        Command::Byml { paths, stdout } => byml::run(&paths, stdout),
        Command::Tex {
            paths,
            mips,
            list,
            best,
            overwrite,
            dds,
        } => tex::run(
            &paths,
            tex::Options {
                mips,
                list,
                best,
                overwrite,
                dds,
            },
        ),
        Command::Ainb {
            paths,
            format,
            stdout,
            color,
        } => ainb::run(
            &paths,
            ainb::Options {
                format,
                stdout,
                color: ainb::use_color(color),
            },
        ),
        Command::Dump {
            inputs,
            select,
            output,
            converted_only,
            overwrite,
            jobs,
            dry_run,
        } => dump::run(
            &inputs,
            &select,
            dump::Options {
                output,
                jobs,
                converted_only,
                overwrite,
                dry_run,
            },
        ),
        Command::Scene {
            inputs,
            stage,
            list,
            output,
            no_textures,
            texture_size,
            markers,
        } => {
            let opts = banc::Options {
                stages: stage,
                list,
                output,
                textures: !no_textures,
                texture_size,
                markers,
            };
            if inputs.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = inputs.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| banc::run(&r, &opts))
            } else {
                cmd::open_inputs(&inputs)
                    .and_then(|opened| banc::run(&romfs::Romfs::package(&opened), &opts))
            }
        }
        Command::Cutscene {
            inputs,
            event,
            list,
            output,
            no_textures,
            no_audio,
        } => {
            let opts = cutscene::Options {
                events: event,
                list,
                output,
                textures: !no_textures,
                audio: !no_audio,
            };
            if inputs.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = inputs.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| cutscene::run(&r, &opts))
            } else {
                cmd::open_inputs(&inputs)
                    .and_then(|opened| cutscene::run(&romfs::Romfs::package(&opened), &opts))
            }
        }
        Command::Asb {
            inputs,
            name,
            list,
            output,
        } => {
            let opts = asb::Options {
                names: name,
                list,
                output,
            };
            if inputs.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = inputs.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| asb::run(&r, &opts))
            } else {
                cmd::open_inputs(&inputs)
                    .and_then(|opened| asb::run(&romfs::Romfs::package(&opened), &opts))
            }
        }
        Command::Collision {
            inputs,
            scene,
            shapes,
            list,
            no_navmesh,
            output,
        } => {
            let opts = collision::Options {
                scenes: scene,
                shapes,
                list,
                output,
                navmesh: !no_navmesh,
            };
            if inputs.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = inputs.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| collision::run(&r, &opts))
            } else {
                cmd::open_inputs(&inputs)
                    .and_then(|opened| collision::run(&romfs::Romfs::package(&opened), &opts))
            }
        }
        Command::Pack {
            input,
            game,
            output,
            level,
        } => {
            let opts = pack::Options {
                input,
                output,
                level,
            };
            if game.is_empty() {
                pack::run(None, &opts)
            } else if game.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = game.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| pack::run(Some(&r), &opts))
            } else {
                cmd::open_inputs(&game)
                    .and_then(|opened| pack::run(Some(&romfs::Romfs::package(&opened)), &opts))
            }
        }
        Command::Merge {
            mods,
            game,
            output,
            level,
        } => {
            let opts = merge::Options {
                mods,
                output,
                level,
            };
            if game.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = game.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| merge::run(&r, &opts))
            } else {
                cmd::open_inputs(&game)
                    .and_then(|opened| merge::run(&romfs::Romfs::package(&opened), &opts))
            }
        }
        Command::Import {
            model,
            glb,
            param,
            texture,
            output,
        } => import::run(&model, glb.as_deref(), &param, &texture, &output),
        Command::Cloth {
            input,
            add_collidables,
            r#match,
            output,
            bones,
            scale,
        } => cloth::run(&cloth::Options {
            input,
            add_from: add_collidables,
            matching: r#match,
            output,
            bones,
            scale,
        }),
        Command::Retarget {
            model,
            skeleton,
            output,
            scale,
            no_align,
            rename_material,
            part,
            no_extra,
            name,
            keep_cloth_bones,
            cloth_output,
            bone_physics,
            overwrite,
        } => retarget::run(&retarget::Options {
            keep_cloth_bones,
            cloth_output,
            model,
            skeleton,
            output,
            scale,
            align: !no_align,
            rename_materials: rename_material,
            parts: part,
            keep_extra: !no_extra,
            name,
            bone_physics,
            overwrite,
        }),
        Command::Terrain {
            inputs,
            scene,
            list,
            output,
            step,
            max_level,
            ao,
            heightmaps,
            gi,
            bake,
        } => {
            let opts = terrain::Options {
                scenes: scene,
                list,
                output,
                step,
                max_level,
                ao: (ao != "none").then_some(ao),
                heightmaps,
                gi,
                bake,
            };
            if inputs.iter().all(|i| romfs::is_dir_input(i)) {
                let dirs: Vec<std::path::PathBuf> = inputs.iter().map(Into::into).collect();
                crate::zsdic::near(&dirs);
                romfs::Romfs::dirs(&dirs).and_then(|r| terrain::run(&r, &opts))
            } else {
                cmd::open_inputs(&inputs)
                    .and_then(|opened| terrain::run(&romfs::Romfs::package(&opened), &opts))
            }
        }
        Command::Nso {
            files,
            output,
            image,
        } => nso::run(&files, output.as_deref(), image),
        Command::Convert {
            paths,
            textures,
            output,
            overwrite,
        } => dump::convert_paths(&paths, &textures, output.as_deref(), overwrite),
        Command::Text { paths, csv, stdout } => text::run(&paths, csv.as_deref(), stdout),
        Command::Shader {
            paths,
            census,
            strings,
            extract,
            materials,
            material,
            program,
            model,
            names,
            sass,
        } => shader::run(
            &paths,
            shader::Options {
                census,
                strings,
                extract,
                materials,
                material,
                programs: program,
                model,
                names,
                sass,
            },
        ),
        Command::Model {
            paths,
            lod,
            mtl,
            info,
            overwrite,
            glb,
            textures,
            anim,
            anim_filter,
        } => model::run(
            &paths,
            model::Options {
                lods: lod,
                materials: mtl,
                info,
                overwrite,
                glb,
                textures,
                anims: anim,
                anim_filter,
            },
        ),
        Command::Audio { paths, overwrite } => audio::run(&paths, overwrite),
        Command::Video {
            paths,
            overwrite,
            delete_source,
            no_audio,
        } => video::run_video(&paths, overwrite, delete_source, no_audio),
        Command::Mux {
            video,
            audio,
            output,
            delay,
        } => video::run_mux(
            &video,
            &audio,
            video::MuxOptions {
                output,
                delay_ms: delay,
            },
        ),
        Command::NdveInfo {
            model,
            json,
            extract,
        } => ndve_info::run(&model, json, extract).map(|()| ExitCode::SUCCESS),
        Command::Ndve {
            inputs,
            model,
            output,
            only,
            start,
            duration,
            crf,
            preset,
            audio,
            no_audio,
            overwrite,
            dry_run,
        } => ndve::run(
            &inputs,
            ndve::Options {
                model,
                output,
                only,
                start,
                duration,
                crf,
                preset,
                audio,
                no_audio,
                overwrite,
                dry_run,
            },
        ),
    }
}

fn parse_lod(s: &str) -> Result<nx2_formats::fmdl::LodSelection, String> {
    use nx2_formats::fmdl::LodSelection;
    if s.eq_ignore_ascii_case("all") {
        return Ok(LodSelection::All);
    }
    s.parse()
        .map(LodSelection::One)
        .map_err(|_| format!("expected a number or `all`, got `{s}`"))
}

fn parse_rename(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((a, b)) if !a.is_empty() && !b.is_empty() => Ok((a.to_string(), b.to_string())),
        _ => Err("expected OLD=NEW".to_string()),
    }
}
