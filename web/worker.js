// The whole build, off the page's thread: nx2 (WebAssembly) reads the
// user's NUP through File.slice, the randomizer runs in Pyodide, nx2 packs
// the mod and a zip comes back. Nothing leaves the browser.

const PYODIDE = "https://cdn.jsdelivr.net/pyodide/v0.26.4/full/";

importScripts("pkg/nx2_web.js", PYODIDE + "pyodide.js", "zip.js");

const log = (text) => postMessage({ log: text });
// phase: index into the page's list of phases; frac: progress inside it.
const step = (phase, text, frac = 0) => postMessage({ step: text, phase, frac });

let file = null;
const reader = new FileReaderSync();
// Called by nx2 for every byte range it needs.
self.nx2ReadAt = (offset, buf) => {
  const ab = reader.readAsArrayBuffer(file.slice(offset, offset + buf.length));
  if (ab.byteLength !== buf.length) throw new Error("short read at " + offset);
  buf.set(new Uint8Array(ab));
};

function* unbundle(b) {
  const v = new DataView(b.buffer, b.byteOffset, b.byteLength);
  const dec = new TextDecoder();
  let p = 0;
  while (p < b.length) {
    const n = v.getUint32(p, true);
    const name = dec.decode(b.subarray(p + 4, p + 4 + n));
    p += 4 + n;
    const m = v.getUint32(p, true);
    yield [name, b.subarray(p + 4, p + 4 + m)];
    p += 4 + m;
  }
}

function bundle(files) {
  const enc = new TextEncoder();
  const parts = [];
  let len = 0;
  for (const [name, data] of files) {
    const n = enc.encode(name);
    const h = new Uint8Array(4);
    new DataView(h.buffer).setUint32(0, n.length, true);
    const d = new Uint8Array(4);
    new DataView(d.buffer).setUint32(0, data.length, true);
    parts.push(h, n, d, data);
    len += 8 + n.length + data.length;
  }
  const out = new Uint8Array(len);
  let p = 0;
  for (const x of parts) {
    out.set(x, p);
    p += x.length;
  }
  return out;
}

// What the randomizer reads from the game (as `nx2 dump -p 1` writes it:
// the update's files).
const GAME = [
  /^Banc\//,
  /^Event\/EventFlow\//,
  /^Event\/EventSetting\/EventSettingComponent\/SkipSetting\//,
  /^GameData\//,
  /^RSDB\//,
  /^Pack\/Actor\/(Item_Melody_[A-Za-z]+|Item_DinFire|Item_FairyBless_MP|Item_Hookshot|Item_Ocarina_(Fairy|Time)|Obj_Heart_(Container|Piece))\.pack$/,
];
const ORIGINALS = [
  /^Pack\/Actor\/(Item_Dungeon_(BossKey|Compass|Map|SmallKey)|Item_Token_Gold|Shop_Armor_Goron|Npc_(Kokiri_001_Shop_(Adult|Child|Child_ShortStock)|Hylia_018_Shop_(Adult|Child)|Hylia_020_Shop_(Adult|Child)|Hylia_021_Shop_Child|Goron_011_Shop_(Adult|Child)|Zora_011_Shop_(Adult|Child)))\.pack$/,
  /^UI\/Tex\/Icon(Sh)?\/Item_(Ocarina_(Fairy|Time)|Dungeon_(BossKey|Compass|Map|SmallKey))(_Sh)?\.bntx$/,
];
const OCARINA_TEXTS = ["Fairy", "Time"].flatMap((o) =>
  ["Name", "Caption", "GetMessage", "GetCaption"].map((k) => `Item_Ocarina_${o}_${k}`));

function writeTree(py, root, b) {
  let n = 0;
  for (const [name, data] of unbundle(b)) {
    const path = root + "/" + name;
    py.FS.mkdirTree(path.slice(0, path.lastIndexOf("/")));
    py.FS.writeFile(path, data);
    n++;
  }
  return n;
}

function extract(py, all, patterns, root) {
  const picked = all.filter((p) => patterns.some((re) => re.test(p)));
  let n = 0;
  for (const p of picked) n += writeTree(py, root, wasm_bindgen.dump(p));
  log(`  ${root}: ${picked.length} game files → ${n}`);
}

function readTree(py, dir, prefix = "", out = []) {
  for (const name of py.FS.readdir(dir)) {
    if (name === "." || name === "..") continue;
    const path = dir + "/" + name;
    if (py.FS.isDir(py.FS.stat(path).mode)) readTree(py, path, prefix + name + "/", out);
    else out.push([prefix + name, py.FS.readFile(path)]);
  }
  return out;
}

async function fetchText(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`${url}: ${r.status}`);
  return r.text();
}

let py = null;
let nx2Ready = null;

// What each randomizer step does (build_mod.steps).
const SCRIPTS = {
  "fill.py": "Placing the items",
  "apply.py": "Changing chests and events",
  "extras.py": "Menus and shortcuts",
  "dungeon_items.py": "Dungeon items",
  "shops.py": "Shops",
  "ocarinas.py": "Ocarinas",
  "loose_items.py": "Minor items",
};

async function run({ nup, seed, vanilla, minorLoose, keys }) {
  const t0 = performance.now();
  file = nup;
  step(0, "Loading nx2 (WebAssembly)…");
  nx2Ready ??= wasm_bindgen("pkg/nx2_web_bg.wasm");
  await nx2Ready;
  log("Package: " + wasm_bindgen.open(file.size));

  step(0, "Loading Python (Pyodide)…", 0.3);
  py ??= await loadPyodide({ indexURL: PYODIDE });
  py.setStdout({ batched: (s) => log(s) });
  py.setStderr({ batched: (s) => log(s) });
  // A second run starts clean.
  py.runPython(`import shutil
for d in ("/game", "/rando", "/data", "/out"):
    shutil.rmtree(d, ignore_errors=True)`);

  step(1, "Reading the game files…");
  const all = wasm_bindgen.paths("", true).split("\n");
  extract(py, all, GAME, "/game/game_romfs");
  extract(py, all, ORIGINALS, "/game/originals");
  const texts = JSON.parse(wasm_bindgen.texts("Mals/EUes.Product.110.sarc"));
  const oc = {};
  for (const labels of Object.values(texts))
    for (const k of OCARINA_TEXTS) if (k in labels) oc[k] = labels[k];
  py.FS.mkdirTree("/game/originals/Mals");
  py.FS.writeFile("/game/originals/Mals/ocarinas.json",
    JSON.stringify(Object.fromEntries(OCARINA_TEXTS.map((k) => [k, oc[k]])), null, 1));

  step(1, "Loading the randomizer…", 0.8);
  py.FS.mkdirTree("/rando");
  py.FS.mkdirTree("/data");
  for (const name of (await fetchText("rando/LIST")).trim().split("\n"))
    py.FS.writeFile("/rando/" + name, await fetchText("rando/" + name));
  py.FS.writeFile("/rando/web_build.py", await fetchText("build.py"));
  for (const name of ["locations_chests", "locations_events", "locations_shops", "locations_skulltulas", "key_census"])
    py.FS.writeFile(`/data/${name}.json`, await fetchText(`data/${name}.json`));
  py.FS.mkdirTree("/data/regions");
  for (const name of (await fetchText("data/regions/LIST")).trim().split("\n"))
    py.FS.writeFile("/data/regions/" + name, await fetchText("data/regions/" + name));

  step(2, `Generating seed ${seed}…`);
  py.globals.set("js_progress", (i, n, script) =>
    step(2, (SCRIPTS[script] || script) + "…", i / n));
  py.globals.set("js_options", JSON.stringify({ vanilla: vanilla ?? null, minor_loose: minorLoose === "yes" ? "yes" : "no",
                                               keys: keys || "ring" }));
  const refused = py.runPython(`
import sys, importlib, json
sys.path.insert(0, "/rando")
import web_build
importlib.reload(web_build)
_o = json.loads(js_options)
try:
    web_build.build(${Number(seed)}, _o["vanilla"], _o["minor_loose"], _o["keys"], js_progress)
    _r = None
except web_build.OptionError as e:
    _r = str(e)
_r
`);
  if (refused) {
    postMessage({ refused });
    return;
  }

  step(3, "Packing the mod (nx2 pack)…");
  // Like `nx2 pack`: a folder holding romfs/ is taken as that romfs.
  const root = py.FS.analyzePath("/out/mod/romfs").exists ? "/out/mod/romfs" : "/out/mod";
  const mod = readTree(py, root);
  const packed = wasm_bindgen.pack(bundle(mod), 19);
  log(packed.log.trimEnd());
  if (packed.failed > 0) throw new Error(`${packed.failed} files failed to pack`);

  step(3, "Making the zip…", 0.9);
  const files = [];
  for (const [name, data] of unbundle(packed.files))
    files.push(["OOTRemakeRandomizer/romfs/" + name, data.slice()]);
  files.push(["spoiler.json", py.FS.readFile("/out/spoiler.json")]);
  const zip = makeZip(files);
  const secs = ((performance.now() - t0) / 1000).toFixed(0);
  log(`Done in ${secs} s: ${files.length - 1} mod files.`);
  postMessage({ done: true, zip, seed, secs }, [zip.buffer]);
}

onmessage = (e) => {
  run(e.data).catch((err) => postMessage({ error: String(err && err.stack || err) }));
};
