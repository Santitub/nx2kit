//! File trees for the side panel: the packages of an opened NUP, or a mod
//! folder on disk. Only visible rows are laid out (`show_rows`), so trees
//! with hundreds of thousands of files stay smooth.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use egui::{Id, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};

use nx2_core::nup::{Nup, Section};
use nx2_core::ReadAt;

#[derive(Clone)]
pub enum Source {
    Dir,
    /// File index in the NUP.
    Nup(usize),
    Disk(PathBuf),
}

pub struct Node {
    pub name: String,
    pub children: Vec<usize>,
    pub source: Source,
    pub size: u64,
    pub files: usize,
    /// Path inside the romfs (or the mod folder), `/`-separated.
    pub rel: String,
    /// Package index and section, for NUP nodes below a section.
    pub pkg: Option<(usize, Section)>,
    pub depth: u16,
    pub parent: usize,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        matches!(self.source, Source::Dir)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    ExportRaw,
    ExportPlain,
    ExportConverted,
    AddToMod,
    DumpDir,
    ExtractDir,
    CopyPath,
    ShowInFiles,
    Delete,
}

pub struct Tree {
    pub nodes: Vec<Node>,
    pub expanded: HashSet<usize>,
    pub selected: Option<usize>,
    pub filter: String,
    rows: Vec<usize>,
    rows_dirty: bool,
    matches: Vec<usize>,
    matched_filter: Option<String>,
    pub disk: bool,
    id: Id,
    scroll_to: Option<usize>,
}

const ROW_H: f32 = 22.0;
const MAX_MATCHES: usize = 20_000;

impl Tree {
    fn new(id: &str, disk: bool) -> Self {
        Tree {
            nodes: vec![Node {
                name: String::new(),
                children: Vec::new(),
                source: Source::Dir,
                size: 0,
                files: 0,
                rel: String::new(),
                pkg: None,
                depth: 0,
                parent: usize::MAX,
            }],
            expanded: HashSet::new(),
            selected: None,
            filter: String::new(),
            rows: Vec::new(),
            rows_dirty: true,
            matches: Vec::new(),
            matched_filter: None,
            disk,
            id: Id::new(id),
            scroll_to: None,
        }
    }

    fn add(&mut self, parent: usize, mut node: Node) -> usize {
        let i = self.nodes.len();
        node.parent = parent;
        self.nodes.push(node);
        self.nodes[parent].children.push(i);
        i
    }

    /// Children sorted (folders first, then by name) and sizes summed up.
    fn finish(&mut self) {
        for i in 0..self.nodes.len() {
            let mut c = std::mem::take(&mut self.nodes[i].children);
            c.sort_by(|&a, &b| {
                let (a, b) = (&self.nodes[a], &self.nodes[b]);
                b.is_dir()
                    .cmp(&a.is_dir())
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            self.nodes[i].children = c;
        }
        // Children always come after their parent.
        for i in (1..self.nodes.len()).rev() {
            if !self.nodes[i].is_dir() {
                self.nodes[i].files = 1;
            }
            let (size, files) = (self.nodes[i].size, self.nodes[i].files);
            let p = self.nodes[i].parent;
            self.nodes[p].size += size;
            self.nodes[p].files += files;
        }
        self.rows_dirty = true;
    }

    pub fn from_nup<S: ReadAt>(nup: &Nup<S>) -> Tree {
        let mut t = Tree::new("rom-tree", false);
        let mut dirs: HashMap<(usize, String), usize> = HashMap::new();
        for pkg in &nup.packages {
            let ver = pkg.version_string();
            let name = format!(
                "[{}] {} · {}{}",
                pkg.index,
                pkg.display_name(),
                pkg.kind.as_str(),
                if ver.is_empty() {
                    String::new()
                } else {
                    format!(" v{ver}")
                }
            );
            let pn = t.add(0, dir_node(name, String::new(), None, 1));
            let mut sections: HashMap<Section, usize> = HashMap::new();
            for w in nup.walk(pkg) {
                let sec = *sections.entry(w.section).or_insert_with(|| {
                    t.add(
                        pn,
                        dir_node(
                            w.section.as_str().into(),
                            String::new(),
                            Some((pkg.index, w.section)),
                            2,
                        ),
                    )
                });
                let mut cur = sec;
                let mut rel = String::new();
                let parts: Vec<&str> = w.path.split('/').collect();
                for (d, part) in parts.iter().enumerate() {
                    if !rel.is_empty() {
                        rel.push('/');
                    }
                    rel.push_str(part);
                    let depth = 3 + d as u16;
                    if d + 1 == parts.len() {
                        let f = &nup.files[w.file];
                        t.add(
                            cur,
                            Node {
                                name: part.to_string(),
                                children: Vec::new(),
                                source: Source::Nup(w.file),
                                size: f.size,
                                files: 1,
                                rel: rel.clone(),
                                pkg: Some((pkg.index, w.section)),
                                depth,
                                parent: 0,
                            },
                        );
                    } else {
                        cur = *dirs.entry((sec, rel.clone())).or_insert_with(|| {
                            t.add(
                                cur,
                                dir_node(
                                    part.to_string(),
                                    rel.clone(),
                                    Some((pkg.index, w.section)),
                                    depth,
                                ),
                            )
                        });
                    }
                }
            }
            if let Some(&s) = sections.get(&Section::Romfs) {
                t.expanded.insert(s);
            }
            t.expanded.insert(pn);
        }
        t.finish();
        t
    }

    pub fn from_dir(root: &Path) -> Tree {
        let mut t = Tree::new("mod-tree", true);
        fn walk(t: &mut Tree, dir: &Path, node: usize, rel: &str, depth: u16) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let r = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                let p = e.path();
                let is_dir = e.file_type().map(|f| f.is_dir()).unwrap_or(false);
                let n = t.add(
                    node,
                    Node {
                        name,
                        children: Vec::new(),
                        source: if is_dir {
                            Source::Dir
                        } else {
                            Source::Disk(p.clone())
                        },
                        size: if is_dir {
                            0
                        } else {
                            e.metadata().map(|m| m.len()).unwrap_or(0)
                        },
                        files: 0,
                        rel: r.clone(),
                        pkg: None,
                        depth,
                        parent: 0,
                    },
                );
                if is_dir {
                    walk(t, &p, n, &r, depth + 1);
                }
            }
        }
        walk(&mut t, root, 0, "", 1);
        t.finish();
        t
    }

    pub fn file_count(&self) -> usize {
        self.nodes[0].files
    }

    /// Expands the folders down to `rel` and selects it, if present.
    pub fn reveal(&mut self, rel: &str) -> Option<usize> {
        let i = self
            .nodes
            .iter()
            .position(|n| n.rel == rel && !n.is_dir())?;
        let mut p = self.nodes[i].parent;
        while p != 0 && p != usize::MAX {
            self.expanded.insert(p);
            p = self.nodes[p].parent;
        }
        self.selected = Some(i);
        self.rows_dirty = true;
        self.scroll_to = Some(i);
        Some(i)
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let mut stack: Vec<usize> = self.nodes[0].children.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            self.rows.push(n);
            if self.expanded.contains(&n) {
                stack.extend(self.nodes[n].children.iter().rev());
            }
        }
        self.rows_dirty = false;
    }

    fn refilter(&mut self) {
        let f = self.filter.trim().to_lowercase();
        if self.matched_filter.as_deref() == Some(f.as_str()) {
            return;
        }
        self.matches.clear();
        if !f.is_empty() {
            let terms: Vec<&str> = f.split_whitespace().collect();
            for (i, n) in self.nodes.iter().enumerate() {
                if n.is_dir() {
                    continue;
                }
                let r = n.rel.to_lowercase();
                if terms.iter().all(|t| r.contains(t)) {
                    self.matches.push(i);
                    if self.matches.len() >= MAX_MATCHES {
                        break;
                    }
                }
            }
        }
        self.matched_filter = Some(f);
    }

    pub fn toggle(&mut self, n: usize) {
        if !self.expanded.remove(&n) {
            self.expanded.insert(n);
        }
        self.rows_dirty = true;
    }

    pub fn collapse_all(&mut self) {
        self.expanded.retain(|&n| self.nodes[n].depth <= 2);
        self.rows_dirty = true;
    }

    /// Search box plus rows. Returns the actions picked this frame.
    pub fn ui(&mut self, ui: &mut Ui, can_add_to_mod: bool) -> Vec<(usize, Action)> {
        let mut out = Vec::new();
        ui.horizontal(|ui| {
            ui.label("🔍");
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Buscar por nombre o ruta…")
                    .desired_width(ui.available_width() - 28.0),
            );
            if r.changed() {
                self.matched_filter = None;
            }
            if ui
                .add_enabled(!self.filter.is_empty(), egui::Button::new("✖").frame(false))
                .on_hover_text("Borrar búsqueda")
                .clicked()
            {
                self.filter.clear();
                self.matched_filter = None;
            }
        });
        self.refilter();
        let searching = !self.filter.trim().is_empty();
        if self.rows_dirty {
            self.rebuild_rows();
        }
        if searching {
            let n = self.matches.len();
            ui.weak(if n >= MAX_MATCHES {
                format!("{MAX_MATCHES}+ resultados (afina la búsqueda)")
            } else {
                format!("{n} resultados")
            });
        }
        ui.add_space(2.0);
        let rows = if searching {
            self.matches.clone()
        } else {
            std::mem::take(&mut self.rows)
        };
        let mut area = egui::ScrollArea::both().id_salt(self.id.with("scroll"));
        if let Some(target) = self.scroll_to.take() {
            if let Some(pos) = rows.iter().position(|&r| r == target) {
                let h = ROW_H + ui.spacing().item_spacing.y;
                area = area.vertical_scroll_offset((pos as f32 * h - 120.0).max(0.0));
            }
        }
        area.auto_shrink([false, false])
            .show_rows(ui, ROW_H, rows.len(), |ui, range| {
                for &n in &rows[range] {
                    self.row(ui, n, searching, can_add_to_mod, &mut out);
                }
            });
        if !searching {
            self.rows = rows;
        }
        out
    }

    fn row(
        &mut self,
        ui: &mut Ui,
        n: usize,
        flat: bool,
        can_add: bool,
        out: &mut Vec<(usize, Action)>,
    ) {
        let node = &self.nodes[n];
        let is_dir = node.is_dir();
        let indent = if flat {
            4.0
        } else {
            4.0 + 14.0 * (node.depth.saturating_sub(1)) as f32
        };
        let label = if flat {
            node.rel.clone()
        } else {
            node.name.clone()
        };
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(ui.available_width().max(200.0), ROW_H),
            Sense::click(),
        );
        let resp = resp.on_hover_text_at_pointer(if node.rel.is_empty() {
            node.name.clone()
        } else {
            node.rel.clone()
        });
        let visuals = ui.visuals().clone();
        let selected = self.selected == Some(n);
        let hover =
            ui.ctx()
                .animate_bool_with_time(self.id.with(("hover", n)), resp.hovered(), 0.12);
        if selected {
            ui.painter()
                .rect_filled(rect, 4.0, visuals.selection.bg_fill);
        } else if hover > 0.0 {
            let c = visuals.widgets.hovered.weak_bg_fill.gamma_multiply(hover);
            ui.painter().rect_filled(rect, 4.0, c);
        }
        let mut x = rect.left() + indent;
        let cy = rect.center().y;
        let text_color = if selected {
            visuals.selection.stroke.color
        } else {
            visuals.text_color()
        };
        if is_dir && !flat {
            // Chevron that turns when the folder opens.
            let open = ui.ctx().animate_bool_with_time(
                self.id.with(("open", n)),
                self.expanded.contains(&n),
                0.15,
            );
            let angle = open * std::f32::consts::FRAC_PI_2;
            let c = Pos2::new(x + 6.0, cy);
            let pts = [
                Vec2::new(-2.5, -4.0),
                Vec2::new(3.5, 0.0),
                Vec2::new(-2.5, 4.0),
            ]
            .map(|v| c + egui::emath::Rot2::from_angle(angle) * v);
            ui.painter().add(Shape::convex_polygon(
                pts.to_vec(),
                text_color.gamma_multiply(0.8),
                Stroke::NONE,
            ));
        }
        x += 16.0;
        let icon = icon(node, self.expanded.contains(&n));
        ui.painter().text(
            Pos2::new(x, cy),
            egui::Align2::LEFT_CENTER,
            icon,
            egui::FontId::proportional(14.0),
            text_color,
        );
        x += 20.0;
        let size_text = if is_dir {
            format!("{} · {}", node.files, crate::util::size(node.size))
        } else {
            crate::util::size(node.size)
        };
        let size_w = 90.0;
        let name_rect = Rect::from_min_max(
            Pos2::new(x, rect.top()),
            Pos2::new(rect.right() - size_w, rect.bottom()),
        );
        let galley =
            ui.painter()
                .layout_no_wrap(label, egui::FontId::proportional(13.5), text_color);
        ui.painter().with_clip_rect(name_rect).galley(
            Pos2::new(x, cy - galley.size().y / 2.0),
            galley,
            text_color,
        );
        ui.painter().text(
            Pos2::new(rect.right() - 6.0, cy),
            egui::Align2::RIGHT_CENTER,
            size_text,
            egui::FontId::proportional(11.0),
            visuals.weak_text_color(),
        );
        if resp.clicked() {
            self.selected = Some(n);
            if is_dir {
                if !flat {
                    self.toggle(n);
                }
            } else {
                out.push((n, Action::Open));
            }
        }
        let disk = self.disk;
        let node = &self.nodes[n];
        resp.context_menu(|ui| {
            let mut pick = |ui: &mut Ui, a: Action, text: &str| {
                if ui.button(text).clicked() {
                    out.push((n, a));
                    ui.close();
                }
            };
            if disk {
                if !node.is_dir() {
                    pick(ui, Action::Open, "👁  Ver");
                }
                pick(ui, Action::ShowInFiles, "📂  Abrir en el explorador");
                pick(ui, Action::CopyPath, "📋  Copiar ruta");
                ui.separator();
                pick(ui, Action::Delete, "🗑  Borrar del mod…");
            } else if node.is_dir() {
                if node.pkg.is_some() {
                    pick(ui, Action::DumpDir, "🔄  Volcar convertido (nx2 dump)");
                    pick(ui, Action::ExtractDir, "📤  Extraer original (nx2 extract)");
                }
                pick(ui, Action::CopyPath, "📋  Copiar ruta");
            } else {
                pick(ui, Action::Open, "👁  Ver");
                ui.separator();
                pick(ui, Action::ExportConverted, "🔄  Exportar convertido");
                pick(ui, Action::ExportPlain, "📄  Exportar descomprimido");
                pick(ui, Action::ExportRaw, "📦  Exportar original");
                ui.separator();
                ui.add_enabled_ui(can_add, |ui| {
                    pick(ui, Action::AddToMod, "➕  Añadir al mod")
                })
                .response
                .on_disabled_hover_text("Abre o crea un mod en la sección Modding");
                pick(ui, Action::CopyPath, "📋  Copiar ruta");
            }
        });
    }
}

fn dir_node(name: String, rel: String, pkg: Option<(usize, Section)>, depth: u16) -> Node {
    Node {
        name,
        children: Vec::new(),
        source: Source::Dir,
        size: 0,
        files: 0,
        rel,
        pkg,
        depth,
        parent: usize::MAX,
    }
}

pub fn icon(n: &Node, open: bool) -> &'static str {
    if n.is_dir() {
        return if open { "🗁" } else { "🗀" };
    }
    file_icon(&n.name)
}

pub fn file_icon(name: &str) -> &'static str {
    let name = name.strip_suffix(".zs").unwrap_or(name);
    let ext = name.rsplit('.').next().unwrap_or("");
    match ext {
        "bntx" | "png" => "🖼",
        "bfres" | "glb" => "🧊",
        "bwav" | "bars" | "wav" => "🎵",
        "webm" | "mp4" => "🎬",
        "msbt" | "sarc" if name.contains("Mals") || ext == "msbt" => "💬",
        "pack" | "sarc" | "blarc" | "bfarc" => "📦",
        "byml" | "bgyml" | "yml" | "yaml" => "📋",
        "bfevfl" | "json" => "🎭",
        "ainb" => "🧠",
        _ => "📄",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_tree_counts_and_sorts() {
        let d = std::env::temp_dir().join(format!("nx2-gui-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Banc/Zone")).unwrap();
        std::fs::write(d.join("Banc/Zone/a.yml"), b"abc").unwrap();
        std::fs::write(d.join("z.txt"), b"12345").unwrap();
        let mut t = Tree::from_dir(&d);
        assert_eq!(t.file_count(), 2);
        assert_eq!(t.nodes[0].size, 8);
        let first = t.nodes[0].children[0];
        assert_eq!(t.nodes[first].name, "Banc");
        let a = t.reveal("Banc/Zone/a.yml").unwrap();
        assert_eq!(t.nodes[a].name, "a.yml");
        t.rebuild_rows();
        assert_eq!(t.rows.len(), 4);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
