//! Window layout and the actions behind every button.
//!
//! ```text
//! ┌ menu bar · toolbar (load ROM, open mod, export, pack, install, settings)
//! ├──────────────┬──────────────────────────────────────────
//! │ animated nav │ viewer
//! │ file tree    │
//! ├──────────────┴──────────────────────────────────────────
//! └ output (log of everything the app and nx2 do)
//! ```

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use egui::{Color32, Id, RichText, Ui};
use serde::{Deserialize, Serialize};

use nx2_core::extract;
use nx2_core::nup::{Nup, Section as NupSection};
use nx2_core::open::DynSource;
use nx2_formats::zs;

use crate::jobs::{Level, Log};
use crate::preview::Preview;
use crate::tree::{Action, Source, Tree};
use crate::util;
use crate::viewer::{Event, Viewer};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Section {
    Extract,
    Modding,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub rom: String,
    pub output: String,
    pub nx2: String,
    pub mods: String,
    pub last_mod: String,
    pub lichii: String,
    pub backups: String,
    pub dark: bool,
    pub scale: f32,
    pub reopen: bool,
    pub section: Section,
}

impl Default for Settings {
    fn default() -> Self {
        let home = util::home();
        Settings {
            rom: String::new(),
            output: home.join("nx2_salida").display().to_string(),
            nx2: String::new(),
            mods: home.join("nx2_mods").display().to_string(),
            last_mod: String::new(),
            lichii: home.join(".local/share/lichii").display().to_string(),
            backups: home.join("nx2_mods/copias_partida").display().to_string(),
            dark: true,
            scale: 1.0,
            reopen: true,
            section: Section::Extract,
        }
    }
}

/// What to open at start-up (command line).
#[derive(Default)]
pub struct Start {
    pub rom: Option<String>,
    pub mod_dir: Option<PathBuf>,
    /// A romfs path to open once the ROM is loaded.
    pub open: Option<String>,
    pub modding: bool,
}

pub struct Rom {
    pub nup: Nup<DynSource>,
    pub path: String,
    pub title: String,
    pub title_id: String,
}

enum Msg {
    Rom(Result<(Arc<Rom>, Tree), String>),
    Preview {
        section: Section,
        id: u64,
        push: bool,
        preview: Preview,
    },
    ModTree {
        root: PathBuf,
        tree: Tree,
        reveal: Option<String>,
    },
    Lichii(Vec<Installed>),
    InstallPacked,
}

#[derive(Clone)]
struct Installed {
    name: String,
    files: usize,
    restbl: bool,
}

enum Confirm {
    DeleteFromMod(PathBuf),
    Install { src: PathBuf, dst: PathBuf },
    DumpPackage { pkg: usize },
}

struct NewMod {
    name: String,
    parent: String,
}

pub struct App {
    s: Settings,
    log: Log,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    section: Section,
    switched_at: f64,
    nav_open: bool,
    out_open: bool,
    rom: Option<Arc<Rom>>,
    rom_tree: Option<Tree>,
    rom_loading: bool,
    mod_dir: Option<PathBuf>,
    mod_tree: Option<Tree>,
    ex_view: Viewer,
    mod_view: Viewer,
    req: u64,
    show_settings: bool,
    show_about: bool,
    confirm: Option<Confirm>,
    new_mod: Option<NewMod>,
    install_name: String,
    installed: Vec<Installed>,
    log_filter: bool,
    pending_open: Option<String>,
    pending_member: Option<String>,
}

const KEY: &str = "nx2-gui-settings";

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Start) -> Self {
        let s: Settings = cc
            .storage
            .and_then(|st| eframe::get_value(st, KEY))
            .unwrap_or_default();
        let (tx, rx) = channel();
        let log = Log::new(cc.egui_ctx.clone());
        log.info(format!("nx2 GUI {} (beta)", env!("CARGO_PKG_VERSION")));
        crate::zsdic::init(&[]);
        let mut app = App {
            section: s.section,
            s,
            log,
            tx,
            rx,
            switched_at: 0.0,
            nav_open: true,
            out_open: true,
            rom: None,
            rom_tree: None,
            rom_loading: false,
            mod_dir: None,
            mod_tree: None,
            ex_view: Viewer::default(),
            mod_view: Viewer::default(),
            req: 0,
            show_settings: false,
            show_about: false,
            confirm: None,
            new_mod: None,
            install_name: String::new(),
            installed: Vec::new(),
            log_filter: false,
            pending_open: start
                .open
                .as_ref()
                .map(|o| o.split("::").next().unwrap_or(o).to_string()),
            pending_member: start
                .open
                .as_ref()
                .and_then(|o| o.split_once("::"))
                .map(|(_, m)| m.to_string()),
        };
        app.apply_style(&cc.egui_ctx);
        let rom = start.rom.or_else(|| {
            (app.s.reopen && Path::new(&app.s.rom).is_file()).then(|| app.s.rom.clone())
        });
        if let Some(rom) = rom {
            app.load_rom(rom);
        }
        let last = PathBuf::from(&app.s.last_mod);
        let m = start.mod_dir.or_else(|| {
            (app.s.reopen && !app.s.last_mod.is_empty() && last.is_dir()).then_some(last)
        });
        if let Some(m) = m {
            app.open_mod(m, None);
        }
        if start.modding {
            app.section = Section::Modding;
        }
        app.refresh_lichii();
        app
    }

    fn apply_style(&self, ctx: &egui::Context) {
        ctx.set_theme(if self.s.dark {
            egui::ThemePreference::Dark
        } else {
            egui::ThemePreference::Light
        });
        ctx.set_zoom_factor(self.s.scale.clamp(0.6, 2.5));
        let accent = Color32::from_rgb(46, 160, 120);
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            ctx.style_mut_of(theme, |st| {
                st.visuals.selection.bg_fill =
                    accent.gamma_multiply(if theme == egui::Theme::Dark {
                        0.6
                    } else {
                        0.35
                    });
                st.visuals.hyperlink_color = accent;
                st.spacing.item_spacing = egui::vec2(8.0, 6.0);
                st.spacing.button_padding = egui::vec2(8.0, 4.0);
                for w in [
                    &mut st.visuals.widgets.inactive,
                    &mut st.visuals.widgets.hovered,
                    &mut st.visuals.widgets.active,
                ] {
                    w.corner_radius = 6.0.into();
                }
                st.visuals.window_corner_radius = 10.0.into();
            });
        }
    }

    fn accent(ui: &Ui) -> Color32 {
        let _ = ui;
        Color32::from_rgb(46, 160, 120)
    }

    // ── ROM ───────────────────────────────────────────────────────────

    fn pick_rom(&mut self) {
        let mut d = rfd::FileDialog::new()
            .set_title("Cargar ROM de Switch 2")
            .add_filter("Paquete NUP", &["nup"])
            .add_filter("Todos", &["*"]);
        if let Some(dir) = Path::new(&self.s.rom).parent().filter(|p| p.is_dir()) {
            d = d.set_directory(dir);
        }
        if let Some(p) = d.pick_file() {
            self.load_rom(p.display().to_string());
        }
    }

    fn load_rom(&mut self, path: String) {
        self.rom_loading = true;
        self.s.rom = path.clone();
        let tx = self.tx.clone();
        self.log.spawn(move |log| {
            log.info(format!("Abriendo {path}…"));
            let t0 = std::time::Instant::now();
            let r = (|| -> Result<(Arc<Rom>, Tree), String> {
                let opened =
                    nx2_core::open::open(std::slice::from_ref(&path)).map_err(|e| e.to_string())?;
                let nup = opened.nup;
                let before = zs::registered().len();
                crate::zsdic::from_nup(&nup);
                let dicts = zs::registered().len();
                if dicts > before {
                    log.info(format!(
                        "{} diccionarios zstd cargados del juego",
                        dicts - before
                    ));
                }
                let tree = Tree::from_nup(&nup);
                let first = nup.packages.first();
                let rom = Rom {
                    title: first.map(|p| p.display_name()).unwrap_or_default(),
                    title_id: first.map(|p| p.title_id_hex()).unwrap_or_default(),
                    path: path.clone(),
                    nup,
                };
                log.ok(format!(
                    "ROM cargada: {} [{}] · {} paquetes · {} archivos · {} ({:.1} s)",
                    rom.title,
                    rom.title_id,
                    rom.nup.packages.len(),
                    tree.file_count(),
                    util::size(tree.nodes[0].size),
                    t0.elapsed().as_secs_f32()
                ));
                Ok((Arc::new(rom), tree))
            })();
            if let Err(e) = &r {
                log.error(format!("No se pudo abrir la ROM: {e}"));
            }
            let _ = tx.send(Msg::Rom(r));
        });
    }

    fn rom_file_bytes(rom: &Rom, file: usize) -> Result<(Vec<u8>, Option<String>), String> {
        let f = &rom.nup.files[file];
        const BIG: u64 = 256 << 20;
        if f.size > BIG {
            let head = extract::read_head(&rom.nup, f, 4 << 20).map_err(|e| e.to_string())?;
            Ok((
                head,
                Some(format!(
                    "archivo de {}: solo se muestran los primeros 4 MiB",
                    util::size(f.size)
                )),
            ))
        } else {
            extract::read_file(&rom.nup, f)
                .map(|d| (d, None))
                .map_err(|e| e.to_string())
        }
    }

    fn open_rom_file(&mut self, node: usize) {
        let (Some(rom), Some(tree)) = (&self.rom, &self.rom_tree) else {
            return;
        };
        let n = &tree.nodes[node];
        let Source::Nup(file) = n.source else {
            return;
        };
        let (name, rel) = (n.name.clone(), n.rel.clone());
        let mod_dir = parent_rel(&rel);
        self.req += 1;
        let id = self.req;
        self.ex_view.loading = Some(name.clone());
        let (rom, tx) = (rom.clone(), self.tx.clone());
        self.log.spawn(move |_| {
            let preview = match Self::rom_file_bytes(&rom, file) {
                Ok((d, note)) => {
                    let mut p = Preview::build(&name, &rel, d, None);
                    if note.is_some() {
                        p.note = note;
                    }
                    p.mod_dir = mod_dir;
                    p
                }
                Err(e) => Preview::error(&name, &rel, e),
            };
            let _ = tx.send(Msg::Preview {
                section: Section::Extract,
                id,
                push: false,
                preview,
            });
        });
    }

    fn open_member(&mut self, section: Section, i: usize) {
        let view = match section {
            Section::Extract => &mut self.ex_view,
            Section::Modding => &mut self.mod_view,
        };
        let Some(p) = view.current() else { return };
        let crate::preview::Content::Archive(members) = &p.content else {
            return;
        };
        let m = &members[i];
        let data = p.data[m.offset..m.offset + m.len].to_vec();
        let base = p.name.strip_suffix(".zs").unwrap_or(&p.name);
        let mod_dir = join_rel(&p.mod_dir, &format!("{base}.d"));
        let (name, path) = (m.name.clone(), m.name.clone());
        self.req += 1;
        let id = self.req;
        view.loading = Some(name.clone());
        let tx = self.tx.clone();
        self.log.spawn(move |_| {
            let mut preview = Preview::build(&name, &path, data, None);
            preview.mod_dir = mod_dir;
            let _ = tx.send(Msg::Preview {
                section,
                id,
                push: true,
                preview,
            });
        });
    }

    fn output_dir(&self) -> PathBuf {
        util::expand(&self.s.output)
    }

    fn rom_action(&mut self, node: usize, a: Action, ctx: &egui::Context) {
        let (Some(rom), Some(tree)) = (self.rom.clone(), &self.rom_tree) else {
            return;
        };
        let n = &tree.nodes[node];
        let rel = n.rel.clone();
        match a {
            Action::Open => self.open_rom_file(node),
            Action::CopyPath => {
                ctx.copy_text(rel.clone());
                self.log.info(format!("Ruta copiada: {rel}"));
            }
            Action::ExportRaw
            | Action::ExportPlain
            | Action::ExportConverted
            | Action::AddToMod => {
                let Source::Nup(file) = n.source else { return };
                let name = n.name.clone();
                let out = self.output_dir();
                let mod_dir = self.mod_dir.clone();
                let tx = self.tx.clone();
                let mod_root = self.mod_dir.clone();
                self.log.spawn(move |log| {
                    let data = match extract::read_file(&rom.nup, &rom.nup.files[file]) {
                        Ok(d) => d,
                        Err(e) => return log.error(format!("{rel}: {e}")),
                    };
                    let dir = parent_rel(&rel);
                    let written = match a {
                        Action::ExportRaw => write_out(log, &out, &rel, &data).map(|_| ()),
                        Action::ExportPlain => {
                            let plain = if zs::is_frame(&data) {
                                match zs::decompress(&data) {
                                    Ok(d) => d,
                                    Err(e) => return log.error(format!("{rel}: {e}")),
                                }
                            } else {
                                data
                            };
                            write_out(log, &out, rel.strip_suffix(".zs").unwrap_or(&rel), &plain)
                                .map(|_| ())
                        }
                        Action::ExportConverted => {
                            let p = Preview::build(&name, &rel, data, None);
                            export_converted(log, &out, &dir, &p)
                        }
                        _ => {
                            let Some(root) = mod_root else { return };
                            let mut p = Preview::build(&name, &rel, data, None);
                            p.mod_dir = dir;
                            if let Some(r) = add_to_mod(log, &root, &p) {
                                let tree = Tree::from_dir(&romfs_of(&root));
                                let _ = tx.send(Msg::ModTree {
                                    root,
                                    tree,
                                    reveal: Some(r),
                                });
                            }
                            let _ = mod_dir;
                            Some(())
                        }
                    };
                    let _ = written;
                });
            }
            Action::DumpDir | Action::ExtractDir => {
                let Some((pkg, sec)) = n.pkg else { return };
                if sec != NupSection::Romfs {
                    self.log.warn("Solo se pueden volcar carpetas del romfs");
                    return;
                }
                if rel.is_empty() && a == Action::DumpDir {
                    self.confirm = Some(Confirm::DumpPackage { pkg });
                    return;
                }
                let out = self.output_dir();
                let (cmd, sub) = if a == Action::DumpDir {
                    ("dump", "volcado")
                } else {
                    ("extract", "extraido")
                };
                let mut args = vec![
                    cmd.to_string(),
                    rom.path.clone(),
                    "-p".into(),
                    pkg.to_string(),
                ];
                if !rel.is_empty() {
                    args.extend(["--dir".to_string(), rel.clone()]);
                }
                args.extend(["-o".to_string(), out.join(sub).display().to_string()]);
                self.log
                    .command(util::nx2_binary(&self.s.nx2), args, |_, _| {});
            }
            Action::ShowInFiles | Action::Delete => {}
        }
    }

    fn viewer_event(&mut self, section: Section, e: Event) {
        match e {
            Event::OpenMember(i) => self.open_member(section, i),
            Event::Save(text) => {
                let Some(path) = self.mod_view.current().and_then(|p| p.disk.clone()) else {
                    return;
                };
                match std::fs::write(&path, text.as_bytes()) {
                    Ok(()) => {
                        self.log.ok(format!("Guardado {}", path.display()));
                        self.mod_view.saved();
                    }
                    Err(e) => self
                        .log
                        .error(format!("No se pudo guardar {}: {e}", path.display())),
                }
            }
            Event::ExportConverted | Event::ExportPlain => {
                let view = if section == Section::Extract {
                    &self.ex_view
                } else {
                    &self.mod_view
                };
                let Some(p) = view.current() else { return };
                let out = self.output_dir();
                let dir = p.mod_dir.clone();
                if matches!(e, Event::ExportConverted) {
                    export_converted(&self.log, &out, &dir, p);
                } else {
                    let base = p.name.strip_suffix(".zs").unwrap_or(&p.name);
                    write_out(&self.log, &out, &join_rel(&dir, base), &p.data);
                }
            }
            Event::AddToMod => {
                let Some(root) = self.mod_dir.clone() else {
                    return;
                };
                let Some(p) = self.ex_view.current() else {
                    return;
                };
                if let Some(r) = add_to_mod(&self.log, &root, p) {
                    let tree = Tree::from_dir(&romfs_of(&root));
                    self.set_mod_tree(root, tree, Some(r));
                }
            }
        }
    }

    // ── Mod ───────────────────────────────────────────────────────────

    fn pick_mod(&mut self) {
        let mut d =
            rfd::FileDialog::new().set_title("Abrir carpeta de mod (romfs o carpeta con romfs/)");
        let base = util::expand(&self.s.mods);
        if base.is_dir() {
            d = d.set_directory(base);
        }
        if let Some(p) = d.pick_folder() {
            let p = if p.file_name().is_some_and(|n| n == "romfs") {
                p.parent().map(Path::to_path_buf).unwrap_or(p)
            } else {
                p
            };
            self.open_mod(p, None);
        }
    }

    fn open_mod(&mut self, root: PathBuf, reveal: Option<String>) {
        crate::zsdic::near(std::slice::from_ref(&root));
        let tree = Tree::from_dir(&romfs_of(&root));
        self.set_mod_tree(root, tree, reveal);
    }

    fn set_mod_tree(&mut self, root: PathBuf, mut tree: Tree, reveal: Option<String>) {
        let changed = self.mod_dir.as_ref() != Some(&root);
        if changed {
            self.log.info(format!(
                "Mod abierto: {} ({} archivos)",
                root.display(),
                tree.file_count()
            ));
            self.install_name = mod_name(&root);
            self.mod_view = Viewer::default();
        } else if let Some(old) = &self.mod_tree {
            tree.expanded = old
                .expanded
                .iter()
                .filter_map(|&i| old.nodes.get(i).map(|n| n.rel.clone()))
                .filter_map(|rel| tree.nodes.iter().position(|n| n.is_dir() && n.rel == rel))
                .collect();
            tree.filter = old.filter.clone();
        }
        if let Some(r) = reveal {
            tree.reveal(&r);
        }
        self.s.last_mod = root.display().to_string();
        self.mod_dir = Some(root);
        self.mod_tree = Some(tree);
    }

    fn refresh_mod(&mut self) {
        if let Some(root) = self.mod_dir.clone() {
            let tree = Tree::from_dir(&romfs_of(&root));
            self.set_mod_tree(root, tree, None);
        }
    }

    fn create_mod(&mut self, name: &str, parent: &str) {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
            self.log.error("Nombre de mod no válido");
            return;
        }
        let root = util::expand(parent).join(name);
        if root.exists() {
            self.log
                .warn(format!("{} ya existe; lo abro", root.display()));
        } else if let Err(e) = std::fs::create_dir_all(root.join("romfs")) {
            self.log
                .error(format!("No se pudo crear {}: {e}", root.display()));
            return;
        } else {
            self.log.ok(format!("Mod creado en {}", root.display()));
        }
        self.open_mod(root, None);
        self.switch(Section::Modding);
    }

    fn mod_action(&mut self, node: usize, a: Action, ctx: &egui::Context) {
        let Some(tree) = &self.mod_tree else { return };
        let n = &tree.nodes[node];
        let root = self
            .mod_dir
            .clone()
            .map(|r| romfs_of(&r))
            .unwrap_or_default();
        let path = match &n.source {
            Source::Disk(p) => p.clone(),
            _ => root.join(&n.rel),
        };
        match a {
            Action::Open => {
                let (name, rel) = (n.name.clone(), n.rel.clone());
                self.req += 1;
                let id = self.req;
                self.mod_view.loading = Some(name.clone());
                let tx = self.tx.clone();
                self.log.spawn(move |log| {
                    let preview = match std::fs::read(&path) {
                        Ok(d) => {
                            let mut p = Preview::build(&name, &rel, d, Some(path));
                            p.mod_dir = parent_rel(&rel);
                            p
                        }
                        Err(e) => {
                            log.error(format!("{}: {e}", path.display()));
                            Preview::error(&name, &rel, e.to_string())
                        }
                    };
                    let _ = tx.send(Msg::Preview {
                        section: Section::Modding,
                        id,
                        push: false,
                        preview,
                    });
                });
            }
            Action::CopyPath => ctx.copy_text(path.display().to_string()),
            Action::ShowInFiles => {
                let dir = if path.is_dir() {
                    path
                } else {
                    path.parent().map(Path::to_path_buf).unwrap_or(path)
                };
                if let Err(e) = util::open_external(&dir) {
                    self.log
                        .error(format!("No se pudo abrir {}: {e}", dir.display()));
                }
            }
            Action::Delete => self.confirm = Some(Confirm::DeleteFromMod(path)),
            _ => {}
        }
    }

    fn packed_dir(&self) -> Option<PathBuf> {
        let root = self.mod_dir.as_ref()?;
        let name = root.file_name()?.to_string_lossy().into_owned();
        Some(root.with_file_name(format!("{name}_listo")))
    }

    fn pack(&mut self, then_install: bool) {
        let (Some(root), Some(out)) = (self.mod_dir.clone(), self.packed_dir()) else {
            self.log
                .warn("Abre o crea un mod primero (sección Modding)");
            return;
        };
        if self.mod_view.is_dirty() {
            self.log
                .warn("Hay cambios sin guardar en el archivo abierto; se empaqueta lo guardado");
        }
        let mut args = vec!["pack".to_string(), root.display().to_string()];
        match &self.rom {
            Some(r) => args.extend(["-g".to_string(), r.path.clone()]),
            None => self.log.warn(
                "Sin ROM cargada: se empaqueta sin el juego (sin comprimir como el original ni ajustar la RESTBL)",
            ),
        }
        args.extend(["-o".to_string(), out.display().to_string()]);
        self.log.info(format!(
            "Empaquetando {} › {}",
            root.display(),
            out.display()
        ));
        let tx = self.tx.clone();
        self.log
            .command(util::nx2_binary(&self.s.nx2), args, move |_, ok| {
                if ok && then_install {
                    let _ = tx.send(Msg::InstallPacked);
                }
            });
    }

    fn lichii_load(&self) -> Option<PathBuf> {
        let tid = self.rom.as_ref().map(|r| r.title_id.clone())?;
        Some(util::expand(&self.s.lichii).join("load").join(tid))
    }

    fn install_target(&self) -> Option<PathBuf> {
        let name = self.install_name.trim();
        if name.is_empty() || name.contains(['/', '\\']) {
            return None;
        }
        Some(self.lichii_load()?.join(name).join("romfs"))
    }

    fn save_dir(&self) -> Option<PathBuf> {
        let tid = self.rom.as_ref()?.title_id.clone();
        let base = util::expand(&self.s.lichii).join("nand/user/save/0000000000000000");
        std::fs::read_dir(base)
            .ok()?
            .flatten()
            .map(|e| e.path().join(&tid))
            .find(|p| p.is_dir())
    }

    fn start_install(&mut self) {
        let Some(out) = self.packed_dir() else {
            self.log.warn("Abre un mod primero");
            return;
        };
        let src = out.join("romfs");
        if !src.is_dir() {
            self.log.warn(format!(
                "No hay mod empaquetado en {}: pulsa «Empaquetar» antes",
                out.display()
            ));
            return;
        }
        let Some(dst) = self.install_target() else {
            self.log.warn(
                "Carga la ROM (para saber el title ID) y pon un nombre de instalación válido",
            );
            return;
        };
        if dst.exists() {
            self.confirm = Some(Confirm::Install { src, dst });
        } else {
            self.do_install(src, dst);
        }
    }

    fn do_install(&mut self, src: PathBuf, dst: PathBuf) {
        let save = self.save_dir();
        let backups = util::expand(&self.s.backups);
        let others: Vec<String> = self
            .installed
            .iter()
            .filter(|m| {
                m.restbl
                    && Some(m.name.as_str())
                        != dst
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
            })
            .map(|m| m.name.clone())
            .collect();
        let tx = self.tx.clone();
        let load = self.lichii_load();
        self.log.spawn(move |log| {
            if let Some(save) = &save {
                let b = backups.join(format!("save_backup_{}", util::stamp()));
                match util::copy_tree(save, &b) {
                    Ok(n) => log.ok(format!(
                        "Copia de la partida ({n} archivos) en {}",
                        b.display()
                    )),
                    Err(e) => {
                        return log.error(format!("No se pudo copiar la partida, no instalo: {e}"))
                    }
                }
            } else {
                log.warn("No encontré la partida de este juego en Lichii; instalo sin copia");
            }
            install(log, &src, &dst, Some(&others));
            if let Some(l) = load {
                let _ = tx.send(Msg::Lichii(scan_lichii(&l)));
            }
        });
    }

    fn refresh_lichii(&mut self) {
        let load = self.lichii_load().or_else(|| {
            // Without a ROM, list the only game folder if there is one.
            let base = util::expand(&self.s.lichii).join("load");
            let dirs: Vec<_> = std::fs::read_dir(base)
                .ok()?
                .flatten()
                .filter(|e| e.path().is_dir())
                .collect();
            (dirs.len() == 1).then(|| dirs[0].path())
        });
        self.installed = load.map(|l| scan_lichii(&l)).unwrap_or_default();
    }

    fn switch(&mut self, s: Section) {
        if self.section != s {
            self.section = s;
            self.s.section = s;
            self.switched_at = -1.0;
        }
    }

    // ── UI ────────────────────────────────────────────────────────────

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Rom(r) => {
                    self.rom_loading = false;
                    if let Ok((rom, tree)) = r {
                        self.rom = Some(rom);
                        self.rom_tree = Some(tree);
                        self.ex_view = Viewer::default();
                        self.refresh_lichii();
                        if let Some(rel) = self.pending_open.take() {
                            match self.rom_tree.as_mut().and_then(|t| t.reveal(&rel)) {
                                Some(n) => self.open_rom_file(n),
                                None => self.log.warn(format!("{rel} no está en la ROM")),
                            }
                        }
                    }
                }
                Msg::Preview {
                    section,
                    id,
                    push,
                    preview,
                } => {
                    if id == self.req {
                        let v = if section == Section::Extract {
                            &mut self.ex_view
                        } else {
                            &mut self.mod_view
                        };
                        let member = match (&preview.content, &self.pending_member) {
                            (crate::preview::Content::Archive(m), Some(want)) => {
                                m.iter().position(|m| &m.name == want)
                            }
                            _ => None,
                        };
                        v.show(preview, push);
                        if let Some(i) = member {
                            self.pending_member = None;
                            self.open_member(section, i);
                        }
                    }
                }
                Msg::ModTree { root, tree, reveal } => self.set_mod_tree(root, tree, reveal),
                Msg::Lichii(list) => self.installed = list,
                Msg::InstallPacked => self.start_install(),
            }
        }
        let _ = ctx;
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        let (o, m, p, b) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::O),
                i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::O),
                i.consume_key(Modifiers::COMMAND, Key::P),
                i.consume_key(Modifiers::COMMAND, Key::B),
            )
        });
        if o {
            self.pick_rom();
        }
        if m {
            self.pick_mod();
        }
        if p {
            self.pack(false);
        }
        if b {
            self.nav_open = !self.nav_open;
        }
    }

    fn menu_bar(&mut self, ui: &mut Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Archivo", |ui| {
                if ui
                    .add(egui::Button::new("📀 Cargar ROM (.nup)…").shortcut_text("Ctrl+O"))
                    .clicked()
                {
                    self.pick_rom();
                    ui.close();
                }
                if ui
                    .add_enabled(self.rom.is_some(), egui::Button::new("🔁 Recargar ROM"))
                    .clicked()
                {
                    let p = self.s.rom.clone();
                    self.load_rom(p);
                    ui.close();
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("📂 Abrir mod…").shortcut_text("Ctrl+Shift+O"))
                    .clicked()
                {
                    self.pick_mod();
                    ui.close();
                }
                if ui.button("✨ Nuevo mod…").clicked() {
                    self.new_mod = Some(NewMod {
                        name: String::new(),
                        parent: self.s.mods.clone(),
                    });
                    ui.close();
                }
                ui.separator();
                if ui.button("⚙ Configuración…").clicked() {
                    self.show_settings = true;
                    ui.close();
                }
                if ui.button("🚪 Salir").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Exportar", |ui| {
                let has = self.ex_view.current().is_some();
                if ui
                    .add_enabled(has, egui::Button::new("🔄 Archivo abierto, convertido"))
                    .clicked()
                {
                    self.viewer_event(Section::Extract, Event::ExportConverted);
                    ui.close();
                }
                if ui
                    .add_enabled(has, egui::Button::new("📄 Archivo abierto, descomprimido"))
                    .clicked()
                {
                    self.viewer_event(Section::Extract, Event::ExportPlain);
                    ui.close();
                }
                ui.separator();
                let pkgs: Vec<(usize, String)> = self
                    .rom
                    .as_ref()
                    .map(|r| {
                        r.nup
                            .packages
                            .iter()
                            .map(|p| {
                                (
                                    p.index,
                                    format!(
                                        "[{}] {} {}",
                                        p.index,
                                        p.display_name(),
                                        p.kind.as_str()
                                    ),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                ui.add_enabled_ui(!pkgs.is_empty(), |ui| {
                    ui.menu_button("🗃 Volcar paquete completo (convertido)", |ui| {
                        for (i, n) in pkgs {
                            if ui.button(n).clicked() {
                                self.confirm = Some(Confirm::DumpPackage { pkg: i });
                                ui.close();
                            }
                        }
                    });
                });
                ui.separator();
                if ui.button("📂 Abrir carpeta de salida").clicked() {
                    let out = self.output_dir();
                    let _ = std::fs::create_dir_all(&out);
                    if let Err(e) = util::open_external(&out) {
                        self.log.error(e.to_string());
                    }
                    ui.close();
                }
            });
            ui.menu_button("Mod", |ui| {
                let has = self.mod_dir.is_some();
                if ui
                    .add_enabled(
                        has,
                        egui::Button::new("📦 Empaquetar").shortcut_text("Ctrl+P"),
                    )
                    .clicked()
                {
                    self.pack(false);
                    ui.close();
                }
                if ui
                    .add_enabled(has, egui::Button::new("▶ Instalar en Lichii"))
                    .clicked()
                {
                    self.start_install();
                    ui.close();
                }
                if ui
                    .add_enabled(has, egui::Button::new("⏩ Empaquetar e instalar"))
                    .clicked()
                {
                    self.pack(true);
                    ui.close();
                }
                ui.separator();
                if ui
                    .add_enabled(has, egui::Button::new("🔁 Refrescar archivos"))
                    .clicked()
                {
                    self.refresh_mod();
                    ui.close();
                }
                if ui
                    .add_enabled(has, egui::Button::new("📂 Abrir carpeta del mod"))
                    .clicked()
                {
                    if let Some(d) = &self.mod_dir {
                        let _ = util::open_external(d);
                    }
                    ui.close();
                }
            });
            ui.menu_button("Ver", |ui| {
                ui.checkbox(&mut self.nav_open, "Panel lateral (Ctrl+B)");
                ui.checkbox(&mut self.out_open, "Salida");
                ui.separator();
                if ui.checkbox(&mut self.s.dark, "Tema oscuro").changed() {
                    self.apply_style(ui.ctx());
                }
                ui.horizontal(|ui| {
                    ui.label("Tamaño");
                    if ui
                        .add(egui::Slider::new(&mut self.s.scale, 0.6..=2.0).step_by(0.05))
                        .changed()
                    {
                        self.apply_style(ui.ctx());
                    }
                });
            });
            ui.menu_button("Ayuda", |ui| {
                if ui.button("ℹ Acerca de").clicked() {
                    self.show_about = true;
                    ui.close();
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let burger = if self.nav_open { "◀" } else { "☰" };
            if ui
                .add(egui::Button::new(burger).min_size(egui::vec2(30.0, 26.0)))
                .on_hover_text("Mostrar u ocultar el panel lateral (Ctrl+B)")
                .clicked()
            {
                self.nav_open = !self.nav_open;
            }
            ui.separator();
            if ui
                .button("📀 Cargar ROM")
                .on_hover_text("Abrir un .nup de Switch 2 (Ctrl+O)")
                .clicked()
            {
                self.pick_rom();
            }
            if ui
                .button("📂 Abrir mod")
                .on_hover_text("Abrir una carpeta de mod (Ctrl+Shift+O)")
                .clicked()
            {
                self.pick_mod();
                self.switch(Section::Modding);
            }
            ui.separator();
            let has_file = self.ex_view.current().is_some() && self.section == Section::Extract;
            if ui
                .add_enabled(has_file, egui::Button::new("📤 Exportar"))
                .on_hover_text(
                    "Exportar el archivo abierto convertido (PNG/YAML/JSON) a la carpeta de salida",
                )
                .clicked()
            {
                self.viewer_event(Section::Extract, Event::ExportConverted);
            }
            let has_mod = self.mod_dir.is_some();
            if ui
                .add_enabled(has_mod, egui::Button::new("📦 Empaquetar"))
                .on_hover_text("nx2 pack del mod con la ROM cargada (Ctrl+P)")
                .clicked()
            {
                self.pack(false);
            }
            if ui
                .add_enabled(has_mod, egui::Button::new("▶ Instalar"))
                .on_hover_text("Copiar el mod empaquetado a Lichii (con copia de la partida)")
                .clicked()
            {
                self.start_install();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙").on_hover_text("Configuración").clicked() {
                    self.show_settings = true;
                }
                let icon = if self.s.dark { "☀" } else { "🌙" };
                if ui.button(icon).on_hover_text("Cambiar tema").clicked() {
                    self.s.dark = !self.s.dark;
                    self.apply_style(ui.ctx());
                }
                ui.separator();
                if self.rom_loading {
                    ui.spinner();
                    ui.weak("cargando ROM…");
                } else if let Some(r) = &self.rom {
                    ui.label(RichText::new(&r.title).strong())
                        .on_hover_text(&r.path);
                    ui.weak(&r.title_id);
                } else {
                    ui.weak("sin ROM");
                }
            });
        });
    }

    /// Section menu with a highlight that slides between items.
    fn nav(&mut self, ui: &mut Ui) {
        let items = [
            (Section::Extract, "📦", "Extracción de assets"),
            (Section::Modding, "🛠", "Modding"),
        ];
        let h = 38.0;
        let w = ui.available_width();
        let rects: Vec<_> = items
            .iter()
            .map(|(s, _, _)| {
                let (r, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
                (r, resp, *s)
            })
            .collect();
        let target = rects
            .iter()
            .find(|(_, _, s)| *s == self.section)
            .map(|(r, _, _)| r.top())
            .unwrap_or(0.0);
        let y = ui
            .ctx()
            .animate_value_with_time(Id::new("nav-pill"), target, 0.25);
        let left = rects[0].0.left();
        let pill = egui::Rect::from_min_size(egui::pos2(left, y), egui::vec2(w, h));
        let accent = Self::accent(ui);
        ui.painter()
            .rect_filled(pill, 8.0, accent.gamma_multiply(0.25));
        ui.painter().rect_filled(
            egui::Rect::from_min_size(pill.min + egui::vec2(0.0, 7.0), egui::vec2(4.0, h - 14.0)),
            2.0,
            accent,
        );
        let mut clicked = None;
        for ((rect, resp, s), (_, icon, text)) in rects.iter().zip(items) {
            let hover = ui.ctx().animate_bool_with_time(
                Id::new(("nav-hover", *s as u8)),
                resp.hovered(),
                0.15,
            );
            if hover > 0.0 && *s != self.section {
                ui.painter().rect_filled(
                    *rect,
                    8.0,
                    ui.visuals()
                        .widgets
                        .hovered
                        .weak_bg_fill
                        .gamma_multiply(hover * 0.8),
                );
            }
            let sel = *s == self.section;
            let color = if sel {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            };
            let shift = hover * 3.0;
            ui.painter().text(
                rect.left_center() + egui::vec2(16.0 + shift, 0.0),
                egui::Align2::LEFT_CENTER,
                icon,
                egui::FontId::proportional(17.0),
                color,
            );
            ui.painter().text(
                rect.left_center() + egui::vec2(44.0 + shift, 0.0),
                egui::Align2::LEFT_CENTER,
                text,
                egui::FontId::proportional(15.0),
                color,
            );
            if resp.clicked() {
                clicked = Some(*s);
            }
        }
        if let Some(s) = clicked {
            self.switch(s);
        }
    }

    fn side_panel(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        self.nav(ui);
        ui.add_space(4.0);
        ui.separator();
        match self.section {
            Section::Extract => self.side_extract(ui),
            Section::Modding => self.side_mod(ui),
        }
    }

    fn side_extract(&mut self, ui: &mut Ui) {
        if self.rom_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Leyendo el índice de la ROM…");
            });
            return;
        }
        let can_add = self.mod_dir.is_some();
        let actions = match &mut self.rom_tree {
            Some(t) => {
                ui.horizontal(|ui| {
                    ui.strong("Archivos de la ROM");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("⊟").on_hover_text("Plegar todo").clicked() {
                            t.collapse_all();
                        }
                    });
                });
                t.ui(ui, can_add)
            }
            None => {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    ui.label("No hay ninguna ROM cargada.");
                    if ui.button("📀 Cargar ROM (.nup)…").clicked() {
                        self.pick_rom();
                    }
                });
                Vec::new()
            }
        };
        let ctx = ui.ctx().clone();
        for (n, a) in actions {
            self.rom_action(n, a, &ctx);
        }
    }

    fn side_mod(&mut self, ui: &mut Ui) {
        let Some(root) = self.mod_dir.clone() else {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label("No hay ningún mod abierto.");
                if ui.button("📂 Abrir mod…").clicked() {
                    self.pick_mod();
                }
                if ui.button("✨ Nuevo mod…").clicked() {
                    self.new_mod = Some(NewMod {
                        name: String::new(),
                        parent: self.s.mods.clone(),
                    });
                }
            });
            self.lichii_list(ui);
            return;
        };
        ui.horizontal(|ui| {
            ui.strong(format!("🛠 {}", mod_name(&root)))
                .on_hover_text(root.display().to_string());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("🔁").on_hover_text("Refrescar").clicked() {
                    self.refresh_mod();
                }
            });
        });
        ui.horizontal(|ui| {
            if ui.button("📦 Empaquetar").clicked() {
                self.pack(false);
            }
            if ui.button("▶ Instalar").clicked() {
                self.start_install();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Nombre en Lichii:");
            ui.add(egui::TextEdit::singleline(&mut self.install_name).desired_width(f32::INFINITY));
        });
        ui.separator();
        let bottom = 60.0
            + if self.installed.is_empty() {
                0.0
            } else {
                120.0
            };
        let actions = egui::Frame::new()
            .show(ui, |ui| {
                ui.set_max_height((ui.available_height() - bottom).max(120.0));
                match &mut self.mod_tree {
                    Some(t) if t.file_count() == 0 => {
                        ui.weak("El mod está vacío. Añade archivos desde «Extracción de assets» con clic derecho › «Añadir al mod».");
                        Vec::new()
                    }
                    Some(t) => t.ui(ui, false),
                    None => Vec::new(),
                }
            })
            .inner;
        let ctx = ui.ctx().clone();
        for (n, a) in actions {
            self.mod_action(n, a, &ctx);
        }
        self.lichii_list(ui);
    }

    fn lichii_list(&mut self, ui: &mut Ui) {
        ui.separator();
        egui::CollapsingHeader::new(format!("🎮 Mods en Lichii ({})", self.installed.len()))
            .default_open(true)
            .show(ui, |ui| {
                if self.installed.is_empty() {
                    ui.weak("Ninguno (o carga la ROM para ver los de este juego).");
                }
                egui::ScrollArea::vertical().id_salt("lichii").max_height(120.0).show(ui, |ui| {
                    for m in &self.installed {
                        ui.horizontal(|ui| {
                            ui.label(&m.name);
                            ui.weak(format!("{} archivos", m.files));
                            if m.restbl {
                                ui.colored_label(ui.visuals().warn_fg_color, "RESTBL")
                                    .on_hover_text("Lleva su propia tabla de tamaños: dos mods con RESTBL a la vez pueden pisarse");
                            }
                        });
                    }
                });
                if ui.small_button("🔁 Refrescar").clicked() {
                    self.refresh_lichii();
                }
            });
    }

    fn output(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.strong("Salida");
            let busy = self.log.busy();
            if busy > 0 {
                ui.spinner();
                ui.weak(format!("{busy} tarea(s) en curso"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("🗑 Limpiar").clicked() {
                    self.log.clear();
                }
                if ui.small_button("📋 Copiar").clicked() {
                    let text = self.log.with_lines(|l| {
                        l.iter()
                            .map(|l| format!("[{}] {}", l.time, l.text))
                            .collect::<Vec<_>>()
                            .join("\n")
                    });
                    ui.ctx().copy_text(text);
                }
                ui.checkbox(&mut self.log_filter, "solo avisos y errores");
            });
        });
        let dark = ui.visuals().dark_mode;
        let only = self.log_filter;
        let font = egui::FontId::monospace(12.0);
        let row_h = ui.fonts_mut(|f| f.row_height(&font)) + 2.0;
        self.log.with_lines(|lines| {
            let idx: Vec<usize> = (0..lines.len())
                .filter(|&i| !only || matches!(lines[i].level, Level::Warn | Level::Error))
                .collect();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show_rows(ui, row_h, idx.len(), |ui, range| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for &i in &idx[range] {
                        let l = &lines[i];
                        let (c, tag) = match l.level {
                            Level::Info => (ui.visuals().text_color(), " "),
                            Level::Ok => (
                                if dark {
                                    Color32::from_rgb(110, 210, 140)
                                } else {
                                    Color32::from_rgb(20, 130, 60)
                                },
                                "✔",
                            ),
                            Level::Warn => (ui.visuals().warn_fg_color, "⚠"),
                            Level::Error => (ui.visuals().error_fg_color, "✖"),
                            Level::Cmd => (
                                if dark {
                                    Color32::from_rgb(130, 180, 255)
                                } else {
                                    Color32::from_rgb(30, 80, 170)
                                },
                                "▶",
                            ),
                        };
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&l.time).font(font.clone()).weak());
                            ui.label(RichText::new(tag).font(font.clone()).color(c));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&l.text).font(font.clone()).color(c),
                                )
                                .extend(),
                            );
                        });
                    }
                });
        });
    }

    fn central(&mut self, ui: &mut Ui) {
        // Fade the content in after switching sections.
        let now = ui.input(|i| i.time);
        if self.switched_at < 0.0 {
            self.switched_at = now;
        }
        let t = ((now - self.switched_at) / 0.25).clamp(0.0, 1.0) as f32;
        if t < 1.0 {
            ui.ctx().request_repaint();
        }
        ui.multiply_opacity(egui::emath::easing::cubic_out(t));
        let offset = (1.0 - egui::emath::easing::cubic_out(t)) * 12.0;
        ui.add_space(offset);
        let can_add = self.mod_dir.is_some();
        let section = self.section;
        let events = match section {
            Section::Extract => {
                let has_rom = self.rom.is_some();
                let mut pick = false;
                let ev = self.ex_view.ui(ui, can_add, |ui| {
                    pick = welcome(
                        ui,
                        "📦 Extracción de assets",
                        if has_rom {
                            "Elige un archivo en el panel de la izquierda para verlo.\nClic derecho: exportar convertido, descomprimido u original, volcar carpetas o añadirlo al mod."
                        } else {
                            "Carga una ROM de Switch 2 (.nup) para explorar sus archivos: texturas, textos, datos BYML, eventos, IA, archivos SARC…"
                        },
                        (!has_rom).then_some("📀 Cargar ROM (.nup)…"),
                    );
                });
                if pick {
                    self.pick_rom();
                }
                ev
            }
            Section::Modding => {
                let has_mod = self.mod_dir.is_some();
                let mut pick = false;
                let ev = self.mod_view.ui(ui, false, |ui| {
                    pick = welcome(
                        ui,
                        "🛠 Modding",
                        if has_mod {
                            "Elige un archivo del mod para verlo o editarlo (YAML/JSON se editan aquí; Ctrl+S guarda).\nLuego «Empaquetar» y «Instalar» en Lichii."
                        } else {
                            "Un mod es una carpeta romfs con los archivos cambiados en forma editable (X.yml, X.bfevfl.json, X.bntx.png…).\nÁbrelo o crea uno nuevo."
                        },
                        (!has_mod).then_some("📂 Abrir mod…"),
                    );
                });
                if pick {
                    self.pick_mod();
                }
                ev
            }
        };
        for e in events {
            self.viewer_event(section, e);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.show_settings {
            let mut open = true;
            let mut changed = false;
            egui::Window::new("⚙ Configuración")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(560.0)
                .show(ctx, |ui| {
                    egui::Grid::new("settings").num_columns(3).spacing([10.0, 8.0]).show(ui, |ui| {
                        path_row(ui, "ROM (.nup)", &mut self.s.rom, false);
                        path_row(ui, "Carpeta de salida", &mut self.s.output, true);
                        path_row(ui, "Carpeta de mods", &mut self.s.mods, true);
                        path_row(ui, "Binario nx2", &mut self.s.nx2, false);
                        path_row(ui, "Datos de Lichii", &mut self.s.lichii, true);
                        path_row(ui, "Copias de partida", &mut self.s.backups, true);
                    });
                    ui.weak(format!("nx2 en uso: {}", util::nx2_binary(&self.s.nx2).display()));
                    ui.separator();
                    changed |= ui.checkbox(&mut self.s.dark, "Tema oscuro").changed();
                    ui.horizontal(|ui| {
                        ui.label("Tamaño de la interfaz");
                        changed |= ui.add(egui::Slider::new(&mut self.s.scale, 0.6..=2.0).step_by(0.05)).changed();
                    });
                    ui.checkbox(&mut self.s.reopen, "Reabrir la última ROM y el último mod al arrancar");
                    ui.separator();
                    ui.weak("Se guarda al salir. La GUI nunca escribe en la ROM: todo va a la carpeta de salida o al mod.");
                });
            self.show_settings = open;
            if changed {
                self.apply_style(ctx);
            }
        }
        if self.show_about {
            egui::Window::new("Acerca de nx2")
                .open(&mut self.show_about)
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.heading("nx2kit GUI · beta");
                    ui.label("Explorador de assets y taller de mods para volcados de Switch 2 (.nup).");
                    ui.label("Usa las librerías de nx2 para leer y convertir, y el binario nx2 para volcar y empaquetar.");
                    ui.separator();
                    ui.label("Atajos: Ctrl+O cargar ROM · Ctrl+Shift+O abrir mod · Ctrl+P empaquetar · Ctrl+B panel lateral · Ctrl+S guardar");
                });
        }
        if let Some(nm) = &mut self.new_mod {
            let mut create = false;
            let mut cancel = false;
            egui::Window::new("✨ Nuevo mod")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    egui::Grid::new("newmod").num_columns(3).show(ui, |ui| {
                        ui.label("Nombre");
                        ui.text_edit_singleline(&mut nm.name);
                        ui.end_row();
                        path_row(ui, "Dentro de", &mut nm.parent, true);
                    });
                    ui.horizontal(|ui| {
                        create = ui
                            .add_enabled(!nm.name.trim().is_empty(), egui::Button::new("Crear"))
                            .clicked();
                        cancel = ui.button("Cancelar").clicked();
                    });
                });
            if create {
                let (n, p) = (nm.name.clone(), nm.parent.clone());
                self.new_mod = None;
                self.create_mod(&n, &p);
            } else if cancel {
                self.new_mod = None;
            }
        }
        if let Some(c) = &self.confirm {
            let (title, text) = match c {
                Confirm::DeleteFromMod(p) => ("🗑 Borrar del mod", format!("¿Borrar {} del mod?\nEl juego original no se toca.", p.display())),
                Confirm::Install { dst, .. } => ("▶ Reemplazar instalación", format!("{} ya existe.\n¿Reemplazarlo por el mod empaquetado? (antes se copia la partida)", dst.display())),
                Confirm::DumpPackage { pkg } => ("🗃 Volcar paquete", format!("Volcar y convertir todo el paquete {pkg} puede tardar mucho y ocupar decenas de GB en\n{}.\n¿Seguir?", self.output_dir().join("volcado").display())),
            };
            let mut yes = false;
            let mut no = false;
            egui::Modal::new(Id::new("confirm")).show(ctx, |ui| {
                ui.heading(title);
                ui.label(text);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    yes = ui.button("Sí").clicked();
                    no = ui.button("Cancelar").clicked();
                });
            });
            if yes {
                match self.confirm.take() {
                    Some(Confirm::DeleteFromMod(p)) => {
                        let r = if p.is_dir() {
                            std::fs::remove_dir_all(&p)
                        } else {
                            std::fs::remove_file(&p)
                        };
                        match r {
                            Ok(()) => self.log.ok(format!("Borrado {}", p.display())),
                            Err(e) => self
                                .log
                                .error(format!("No se pudo borrar {}: {e}", p.display())),
                        }
                        if self.mod_view.current().and_then(|c| c.disk.as_ref()) == Some(&p) {
                            self.mod_view = Viewer::default();
                        }
                        self.refresh_mod();
                    }
                    Some(Confirm::Install { src, dst }) => match std::fs::remove_dir_all(&dst) {
                        Ok(()) => self.do_install(src, dst),
                        Err(e) => self
                            .log
                            .error(format!("No se pudo quitar la instalación anterior: {e}")),
                    },
                    Some(Confirm::DumpPackage { pkg }) => {
                        if let Some(r) = &self.rom {
                            let out = self.output_dir().join("volcado");
                            let args = vec![
                                "dump".into(),
                                r.path.clone(),
                                "-p".into(),
                                pkg.to_string(),
                                "-o".into(),
                                out.display().to_string(),
                            ];
                            self.log
                                .command(util::nx2_binary(&self.s.nx2), args, |_, _| {});
                        }
                    }
                    None => {}
                }
            } else if no {
                self.confirm = None;
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.shortcuts(&ctx);
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar")
            .frame(
                egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(8, 6)),
            )
            .show(ui, |ui| self.toolbar(ui));
        let mut out_open = self.out_open;
        egui::Panel::bottom("output")
            .resizable(true)
            .default_size(170.0)
            .min_size(60.0)
            .show_collapsible(ui, &mut out_open, |ui| self.output(ui));
        self.out_open = out_open;
        let mut nav_open = self.nav_open;
        egui::Panel::left("nav")
            .resizable(true)
            .default_size(380.0)
            .min_size(220.0)
            .show_collapsible(ui, &mut nav_open, |ui| self.side_panel(ui));
        self.nav_open = nav_open;
        egui::CentralPanel::default().show(ui, |ui| self.central(ui));
        self.dialogs(&ctx);
        if self.log.busy() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, KEY, &self.s);
    }
}

fn welcome(ui: &mut Ui, title: &str, text: &str, button: Option<&str>) -> bool {
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.25).max(20.0));
        ui.label(RichText::new(title).size(26.0).strong());
        ui.add_space(8.0);
        for l in text.lines() {
            ui.label(RichText::new(l).size(14.0).weak());
        }
        if let Some(b) = button {
            ui.add_space(14.0);
            clicked = ui
                .add(
                    egui::Button::new(RichText::new(b).size(15.0))
                        .min_size(egui::vec2(220.0, 34.0)),
                )
                .clicked();
        }
    });
    clicked
}

fn path_row(ui: &mut Ui, label: &str, value: &mut String, folder: bool) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(340.0));
    if ui.button("…").on_hover_text("Examinar").clicked() {
        let start = util::expand(value);
        let mut d = rfd::FileDialog::new();
        let dir = if start.is_dir() {
            Some(start.clone())
        } else {
            start.parent().map(Path::to_path_buf)
        };
        if let Some(dir) = dir.filter(|d| d.is_dir()) {
            d = d.set_directory(dir);
        }
        let picked = if folder {
            d.pick_folder()
        } else {
            d.pick_file()
        };
        if let Some(p) = picked {
            *value = p.display().to_string();
        }
    }
    ui.end_row();
}

/// `a/b/c.ext` -> `a/b`.
fn parent_rel(rel: &str) -> String {
    rel.rsplit_once('/')
        .map(|(d, _)| d.to_string())
        .unwrap_or_default()
}

fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// The romfs folder of a mod: `<root>/romfs` when it exists.
fn romfs_of(root: &Path) -> PathBuf {
    let r = root.join("romfs");
    if r.is_dir() {
        r
    } else {
        root.to_path_buf()
    }
}

fn mod_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn write_out(log: &Log, out: &Path, rel: &str, data: &[u8]) -> Option<PathBuf> {
    if !nx2_formats::unpack::safe_rel_path(rel) {
        log.error(format!("Ruta no segura, no se exporta: {rel}"));
        return None;
    }
    let p = out.join(rel);
    let r = p
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| std::fs::write(&p, data));
    match r {
        Ok(()) => {
            log.ok(format!(
                "Exportado {} ({})",
                p.display(),
                util::size(data.len() as u64)
            ));
            Some(p)
        }
        Err(e) => {
            log.error(format!("No se pudo escribir {}: {e}", p.display()));
            None
        }
    }
}

fn export_converted(log: &Log, out: &Path, dir: &str, p: &Preview) -> Option<()> {
    match p.converted() {
        Some(files) => {
            for (name, bytes) in files {
                write_out(log, out, &join_rel(dir, &name), &bytes);
            }
        }
        None => {
            log.info(format!(
                "{}: sin conversión para {}; se exporta descomprimido",
                p.name, p.format
            ));
            let base = p.name.strip_suffix(".zs").unwrap_or(&p.name);
            write_out(log, out, &join_rel(dir, base), &p.data);
        }
    }
    Some(())
}

/// Writes the editable form of `p` into the mod; returns its path in the
/// mod's romfs.
fn add_to_mod(log: &Log, root: &Path, p: &Preview) -> Option<String> {
    let (name, bytes) = p.for_mod();
    let rel = join_rel(&p.mod_dir, &name);
    let dst = romfs_of(root).join(&rel);
    if dst.exists() {
        log.warn(format!("{rel} ya está en el mod; no lo sobrescribo"));
        return Some(rel);
    }
    let r = dst
        .parent()
        .map(std::fs::create_dir_all)
        .unwrap_or(Ok(()))
        .and_then(|_| std::fs::write(&dst, &bytes));
    match r {
        Ok(()) => {
            log.ok(format!("Añadido al mod: {rel}"));
            Some(rel)
        }
        Err(e) => {
            log.error(format!("No se pudo añadir {rel}: {e}"));
            None
        }
    }
}

fn install(log: &Log, src: &Path, dst: &Path, others_with_restbl: Option<&[String]>) {
    match util::copy_tree(src, dst) {
        Ok(n) => {
            log.ok(format!("Instalado en {} ({n} archivos)", dst.display()));
            let mine = dst.join("System/Resource").is_dir();
            if let Some(o) = others_with_restbl.filter(|o| mine && !o.is_empty()) {
                log.warn(format!(
                    "Este mod lleva RESTBL y también {}: la última que cargue Lichii gana; fusiónalas o desactiva los otros",
                    o.join(", ")
                ));
            }
        }
        Err(e) => log.error(format!("No se pudo instalar en {}: {e}", dst.display())),
    }
}

fn count_files(p: &Path) -> usize {
    std::fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    if e.path().is_dir() {
                        count_files(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
        })
        .unwrap_or(0)
}

fn scan_lichii(load: &Path) -> Vec<Installed> {
    let mut v: Vec<Installed> = std::fs::read_dir(load)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| {
                    let romfs = e.path().join("romfs");
                    Installed {
                        name: e.file_name().to_string_lossy().into_owned(),
                        files: count_files(&romfs),
                        restbl: romfs.join("System/Resource").is_dir(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(parent_rel("Banc/Zone/a.yml"), "Banc/Zone");
        assert_eq!(parent_rel("a.yml"), "");
        assert_eq!(join_rel("", "a"), "a");
        assert_eq!(
            join_rel("Pack/X.pack.d", "Actor/y"),
            "Pack/X.pack.d/Actor/y"
        );
    }
}
