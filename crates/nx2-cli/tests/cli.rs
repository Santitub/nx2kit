//! End-to-end tests of the `nx2` binary on synthetic NUP files and
//! fixtures.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use nx2_core::synth::{build, Package};
use nx2_formats::{msbt, sarc};

fn tmp(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn nx2(args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_nx2"))
        .args(args)
        .env(
            "NX2_CACHE",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("cache"),
        )
        .output()
        .unwrap();
    out
}

fn ok(args: &[&str]) -> String {
    let out = nx2(args);
    assert!(
        out.status.success(),
        "nx2 {args:?} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn text_archive() -> Vec<u8> {
    let a = msbt::build(&[("Hello", b"Hola"), ("Bye", b"Adi\xc3\xb3s")]);
    let b = msbt::build(&[("Title", b"Ocarina")]);
    let s = sarc::write(&[("Ev/A.msbt", &a), ("UI/B.msbt", &b)], 0);
    zstd::bulk::compress(&s, 3).unwrap()
}

fn game(dir: &Path) -> PathBuf {
    let nup = build(&[
        Package::new(0x0400_0000_0000_0000, 0)
            .exefs("main", b"\x7fNSO0")
            .romfs("Mals/EUes.Product.100.sarc.zs", &text_archive())
            .romfs("Data/thing.unknown", b"opaque")
            .romfs_zstd("Data/big.bin", &[7u8; 50_000]),
        Package::new(0x0400_0000_0000_0800, 1).romfs("Data/thing.unknown", b"patched"),
    ]);
    let p = dir.join("game.nup");
    fs::write(&p, nup).unwrap();
    p
}

#[test]
fn info_and_ls() {
    let d = tmp("info_and_ls");
    let g = game(&d);
    let g = g.to_str().unwrap();
    let info = ok(&["info", g]);
    assert!(info.contains("0400000000000000"), "{info}");
    let ls = ok(&["ls", "--json", g]);
    let v: serde_json::Value = serde_json::from_str(&ls).unwrap();
    let paths = v.to_string();
    assert!(paths.contains("Mals/EUes.Product.100.sarc.zs"));
    assert!(paths.contains("Data/big.bin"));
}

#[test]
fn extract_verifies_and_writes_files() {
    let d = tmp("extract");
    let g = game(&d);
    let out = d.join("out");
    ok(&["extract", g.to_str().unwrap(), "-o", out.to_str().unwrap()]);
    let mut found = Vec::new();
    walk(&out, &mut found);
    let big = found
        .iter()
        .find(|p| p.ends_with("Data/big.bin"))
        .expect("big.bin");
    assert_eq!(fs::read(big).unwrap(), vec![7u8; 50_000]);
    let things: Vec<_> = found
        .iter()
        .filter(|p| p.ends_with("thing.unknown"))
        .collect();
    assert!(!things.is_empty());
    assert!(found.iter().any(|p| p.ends_with("exefs/main")));
}

#[test]
fn text_writes_json_and_csv() {
    let d = tmp("text");
    let f = d.join("EUes.Product.100.sarc.zs");
    fs::write(&f, text_archive()).unwrap();
    ok(&["text", f.to_str().unwrap()]);
    let json = fs::read_to_string(d.join("EUes.Product.100.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["Ev/A"]["Bye"], "Adiós");
    assert_eq!(v["UI/B"]["Title"], "Ocarina");

    let csv = d.join("all.csv");
    ok(&["text", f.to_str().unwrap(), "--csv", csv.to_str().unwrap()]);
    let csv = fs::read_to_string(csv).unwrap();
    assert!(csv.starts_with("file,label,EUes\n"), "{csv}");
    assert!(csv.contains("Ev/A,Hello,Hola\n"));
}

#[test]
fn dump_converts_keeps_and_resumes() {
    let d = tmp("dump");
    let g = game(&d);
    let out = d.join("dump");
    let (g, o) = (g.to_str().unwrap(), out.to_str().unwrap());
    ok(&["dump", g, "-o", o]);
    let mut found = Vec::new();
    walk(&out, &mut found);
    let names: Vec<String> = found
        .iter()
        .map(|p| {
            p.strip_prefix(&out)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let text = names
        .iter()
        .find(|n| n.ends_with("EUes.Product.100.json"))
        .unwrap_or_else(|| panic!("no text JSON in {names:?}"));
    let v: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join(text)).unwrap()).unwrap();
    assert_eq!(v["Ev/A"]["Hello"], "Hola");
    // The update replaces the base file.
    let thing = found.iter().find(|p| p.ends_with("thing.unknown")).unwrap();
    assert_eq!(fs::read(thing).unwrap(), b"patched");
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("report.json")).unwrap()).unwrap();
    assert_eq!(report["failed"].as_array().unwrap().len(), 0);

    let again = nx2(&["dump", g, "-o", o]);
    assert!(again.status.success());
    let err = String::from_utf8_lossy(&again.stderr);
    assert!(err.contains("already done"), "{err}");
}

#[test]
fn crafted_names_stay_inside_the_output() {
    let d = tmp("traversal");
    let nup = build(&[Package::new(0x0400_0000_0000_0000, 0)
        .romfs("../../escaped.txt", b"x")
        .romfs("Movie/../../../escaped.webm", b"x")
        .romfs("Data/escaped\nline.bin", b"x")
        .romfs("Data/CON.escaped", b"x")
        .romfs("Data/kept.bin", b"kept")]);
    let g = d.join("game.nup");
    fs::write(&g, nup).unwrap();
    let out = d.join("a/b/out");
    for cmd in ["dump", "extract"] {
        let r = nx2(&[cmd, g.to_str().unwrap(), "-o", out.to_str().unwrap()]);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        assert!(String::from_utf8_lossy(&r.stderr).contains("not safe file names"));
    }
    let mut found = Vec::new();
    walk(&d, &mut found);
    assert!(
        found
            .iter()
            .all(|p| !p.to_string_lossy().contains("escaped")),
        "{found:?}"
    );
    assert!(found.iter().any(|p| p.ends_with("kept.bin")), "{found:?}");
}

#[test]
fn missing_dictionary_is_explained() {
    let d = tmp("zsdic");
    // A zstd frame whose header names dictionary 0x00C0FFEE.
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x03, 0x00];
    frame.extend_from_slice(&0x00C0_FFEEu32.to_le_bytes());
    frame.extend_from_slice(&[0x01, 0x00, 0x00]);
    let f = d.join("a.bgyml.zs");
    fs::write(&f, frame).unwrap();
    let out = nx2(&["unpack", f.to_str().unwrap()]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("ZsDic.pack.zs"), "{err}");
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn convert_loose_files() {
    let d = tmp("convert");
    let src = d.join("in");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("A.msbt"), msbt::build(&[("Hi", b"Hola")])).unwrap();
    fs::write(src.join("notes.unknown"), b"opaque").unwrap();
    let out = d.join("out");
    let log = nx2(&[
        "convert",
        src.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(
        log.status.success(),
        "{}",
        String::from_utf8_lossy(&log.stderr)
    );
    let mut files = Vec::new();
    walk(&out, &mut files);
    let json: Vec<_> = files
        .iter()
        .filter(|f| f.extension().is_some_and(|e| e == "json"))
        .collect();
    assert_eq!(json.len(), 1, "{files:?}");
    let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(json[0]).unwrap()).unwrap();
    assert_eq!(v["A"]["Hi"], "Hola", "{v}");
    assert!(!files.iter().any(|f| f.ends_with("notes.unknown")));
}

#[test]
fn pack_rebuilds_game_files() {
    use nx2_formats::{byml, restbl};
    let d = tmp("pack");
    let yb = |text: &str| byml::write(&byml::from_yaml(text).unwrap()).unwrap();
    // The game: a compressed pack, a loose BGYML and a size table.
    let g = d.join("game/romfs");
    fs::create_dir_all(g.join("Pack")).unwrap();
    fs::create_dir_all(g.join("Data")).unwrap();
    fs::create_dir_all(g.join("System/Resource")).unwrap();
    let pack = sarc::write(&[("X.bgyml", &yb("Hp: 3\n")), ("Y.bin", b"keep me")], 8);
    fs::write(
        g.join("Pack/A.pack.zs"),
        zstd::bulk::compress(&pack, 3).unwrap(),
    )
    .unwrap();
    fs::write(g.join("Data/C.bgyml"), yb("Name: old\n")).unwrap();
    let mut table = restbl::Restbl {
        version: 1,
        name_len: 0xA0,
        hashes: vec![
            (restbl::crc32("Pack/A.pack"), pack.len() as u32 + 312),
            (restbl::crc32("Data/C.bgyml"), 6000),
        ],
        names: Vec::new(),
    };
    table.hashes.sort();
    let tpath = "System/Resource/ResourceSizeTable.Product.100.rsizetable";
    fs::write(
        g.join(format!("{tpath}.zs")),
        zstd::bulk::compress(&table.write(), 3).unwrap(),
    )
    .unwrap();
    // The mod: one member edited (and grown), the BGYML, a converted PNG.
    let m = d.join("mod/romfs");
    fs::create_dir_all(m.join("Pack/A.pack.d")).unwrap();
    fs::create_dir_all(m.join("Data")).unwrap();
    let long = "x".repeat(3000);
    fs::write(
        m.join("Pack/A.pack.d/X.bgyml.yml"),
        format!("Hp: 30\nNote: {long}\n"),
    )
    .unwrap();
    fs::write(m.join("Pack/A.pack.d/X.png"), b"png").unwrap();
    fs::write(m.join("Data/C.yml"), "Name: new\n").unwrap();
    let out = d.join("out");
    let s = |p: &Path| p.to_str().unwrap().to_string();
    let log = nx2(&[
        "pack",
        &s(&d.join("mod")),
        "--game",
        &s(&d.join("game")),
        "-o",
        &s(&out),
    ]);
    assert!(
        log.status.success(),
        "{}",
        String::from_utf8_lossy(&log.stderr)
    );

    let o = out.join("romfs");
    let packed =
        zstd::stream::decode_all(&fs::read(o.join("Pack/A.pack.zs")).unwrap()[..]).unwrap();
    let members = sarc::entries(&packed).unwrap();
    assert_eq!(members.len(), 2);
    let x = members.iter().find(|e| e.name == "X.bgyml").unwrap();
    assert_eq!(
        byml::to_yaml(&byml::parse(x.data).unwrap()).lines().nth(1),
        Some("Hp: 30")
    );
    assert_eq!(
        members.iter().find(|e| e.name == "Y.bin").unwrap().data,
        b"keep me"
    );
    // `C.yml` found its original name; it stays uncompressed like the game's.
    let c = fs::read(o.join("Data/C.bgyml")).unwrap();
    assert!(byml::to_yaml(&byml::parse(&c).unwrap()).contains("Name: new"));
    assert!(!o.join("Pack/A.pack.d").exists());
    // The table grew for the pack and kept the BGYML's larger entry.
    let t =
        zstd::stream::decode_all(&fs::read(o.join(format!("{tpath}.zs"))).unwrap()[..]).unwrap();
    let t = restbl::parse(&t).unwrap();
    assert!(t.get("Pack/A.pack").unwrap() as usize >= packed.len() + 312);
    assert_eq!(t.get("Data/C.bgyml"), Some(6000));
}
