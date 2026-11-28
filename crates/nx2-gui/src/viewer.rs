//! The right-hand viewer: a stack of previews (archives open their members
//! on top) drawn according to their content.

use egui::text::LayoutJob;
use egui::{Color32, FontId, RichText, TextFormat, Ui};

use crate::preview::{Content, Preview, Syntax};

pub enum Event {
    OpenMember(usize),
    Save(String),
    ExportConverted,
    ExportPlain,
    AddToMod,
}

#[derive(Default)]
pub struct Viewer {
    pub stack: Vec<Preview>,
    pub loading: Option<String>,
    textures: Vec<Option<egui::TextureHandle>>,
    tex_for: usize,
    sel_tex: usize,
    zoom: f32,
    fit: bool,
    msg_filter: String,
    edit: Option<String>,
    dirty: bool,
}

const MONO: f32 = 13.0;
const MAX_EDIT: usize = 2 << 20;

impl Viewer {
    pub fn show(&mut self, p: Preview, push: bool) {
        if !push {
            self.stack.clear();
        }
        self.stack.push(p);
        self.reset();
    }

    fn reset(&mut self) {
        self.loading = None;
        self.textures.clear();
        self.tex_for = usize::MAX;
        self.sel_tex = 0;
        self.zoom = 1.0;
        self.fit = true;
        self.msg_filter.clear();
        self.edit = None;
        self.dirty = false;
    }

    pub fn current(&self) -> Option<&Preview> {
        self.stack.last()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn saved(&mut self) {
        self.dirty = false;
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        can_add_to_mod: bool,
        empty: impl FnOnce(&mut Ui),
    ) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(what) = &self.loading {
            ui.centered_and_justified(|ui| {
                ui.horizontal_centered(|ui| {
                    ui.spinner();
                    ui.label(format!("Cargando {what}…"));
                });
            });
            return events;
        }
        if self.stack.is_empty() {
            empty(ui);
            return events;
        }
        self.header(ui, can_add_to_mod, &mut events);
        ui.separator();
        let depth = self.stack.len();
        let p = self.stack.last().expect("not empty");
        let editable = p.disk.is_some();
        match &p.content {
            Content::Text {
                text,
                lines,
                syntax,
                ..
            } => {
                if editable && text.len() <= MAX_EDIT {
                    let buf = self.edit.get_or_insert_with(|| text.clone());
                    let r = egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(buf)
                                    .code_editor()
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(40)
                                    .lock_focus(true),
                            )
                        });
                    if r.inner.changed() {
                        self.dirty = true;
                    }
                    if self.dirty
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
                    {
                        events.push(Event::Save(buf.clone()));
                    }
                } else {
                    text_view(ui, text, lines, *syntax);
                }
            }
            Content::Images(imgs) => {
                if self.tex_for != depth {
                    self.textures = imgs.iter().map(|_| None).collect();
                    self.tex_for = depth;
                }
                self.images_ui(ui, depth);
            }
            Content::Messages(m) => messages_view(ui, m, &mut self.msg_filter),
            Content::Archive(members) => {
                if let Some(i) = archive_view(ui, members) {
                    events.push(Event::OpenMember(i));
                }
            }
            Content::Hex => hex_view(ui, &p.data),
        }
        events
    }

    fn header(&mut self, ui: &mut Ui, can_add: bool, events: &mut Vec<Event>) {
        let p = self.stack.last().expect("not empty");
        let editable = p.disk.is_some();
        let mut pop = false;
        ui.horizontal_wrapped(|ui| {
            if self.stack.len() > 1
                && ui
                    .button("⬅ Volver")
                    .on_hover_text("Volver al archivo contenedor")
                    .clicked()
            {
                pop = true;
            }
            let crumbs: Vec<String> = self.stack.iter().map(|p| p.path.clone()).collect();
            ui.label(RichText::new(crumbs.join("  ›  ")).strong().size(15.0));
        });
        ui.horizontal_wrapped(|ui| {
            badge(ui, &p.format, ui.visuals().selection.bg_fill);
            let mut sz = crate::util::size(p.stored_size);
            if p.compressed {
                sz = format!("{sz} zstd » {}", crate::util::size(p.data.len() as u64));
            }
            ui.weak(sz);
            if let Some(n) = &p.note {
                ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {n}"));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if editable {
                    if let Some(buf) = &self.edit {
                        let save = ui.add_enabled(self.dirty, egui::Button::new("💾 Guardar"));
                        if save.on_hover_text("Ctrl+S").clicked() {
                            events.push(Event::Save(buf.clone()));
                        }
                        if self.dirty {
                            ui.colored_label(ui.visuals().warn_fg_color, "● sin guardar");
                        }
                    }
                } else {
                    let add = ui.add_enabled(can_add, egui::Button::new("➕ Añadir al mod"));
                    if add
                        .on_hover_text(
                            "Copia el archivo al mod abierto en forma editable (YAML/JSON)",
                        )
                        .on_disabled_hover_text("Abre o crea un mod en la sección Modding")
                        .clicked()
                    {
                        events.push(Event::AddToMod);
                    }
                    ui.menu_button("📤 Exportar", |ui| {
                        if ui.button("🔄 Convertido (PNG/YAML/JSON)").clicked() {
                            events.push(Event::ExportConverted);
                            ui.close();
                        }
                        if ui.button("📄 Descomprimido").clicked() {
                            events.push(Event::ExportPlain);
                            ui.close();
                        }
                    });
                }
            });
        });
        if pop {
            self.stack.pop();
            self.reset();
        }
    }

    fn images_ui(&mut self, ui: &mut Ui, depth: usize) {
        let Some(Preview {
            content: Content::Images(imgs),
            ..
        }) = self.stack.get(depth - 1)
        else {
            return;
        };
        self.sel_tex = self.sel_tex.min(imgs.len().saturating_sub(1));
        ui.horizontal(|ui| {
            if imgs.len() > 1 {
                egui::ComboBox::from_id_salt("tex-pick")
                    .selected_text(&imgs[self.sel_tex].name)
                    .height(400.0)
                    .show_ui(ui, |ui| {
                        for (i, t) in imgs.iter().enumerate() {
                            ui.selectable_value(&mut self.sel_tex, i, &t.name);
                        }
                    });
                ui.weak(format!("{} texturas", imgs.len()));
            }
            ui.label(&imgs[self.sel_tex].info);
            ui.separator();
            ui.checkbox(&mut self.fit, "Ajustar");
            ui.add_enabled(
                !self.fit,
                egui::Slider::new(&mut self.zoom, 0.1..=8.0)
                    .logarithmic(true)
                    .text("zoom"),
            );
        });
        let t = &imgs[self.sel_tex];
        let px = match &t.rgba {
            Ok(px) => px,
            Err(e) => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    format!("No se pudo decodificar: {e}"),
                );
                return;
            }
        };
        let handle = self.textures[self.sel_tex].get_or_insert_with(|| {
            let img = egui::ColorImage::from_rgba_unmultiplied([t.width, t.height], px);
            ui.ctx().load_texture(
                format!("tex-{depth}-{}", t.name),
                img,
                egui::TextureOptions::NEAREST,
            )
        });
        let size = egui::vec2(t.width as f32, t.height as f32);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail = ui.available_size();
                let scale = if self.fit {
                    (avail.x / size.x).min(avail.y / size.y).min(4.0)
                } else {
                    self.zoom
                };
                let (rect, _) = ui.allocate_exact_size(size * scale, egui::Sense::hover());
                checker(ui, rect);
                ui.painter().image(
                    handle.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            });
    }
}

fn badge(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.35))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| ui.label(RichText::new(text).small().strong()));
}

fn checker(ui: &Ui, rect: egui::Rect) {
    let p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let s = 12.0;
    let (a, b) = if ui.visuals().dark_mode {
        (Color32::from_gray(40), Color32::from_gray(56))
    } else {
        (Color32::from_gray(220), Color32::from_gray(245))
    };
    p.rect_filled(rect, 0.0, a);
    let clip = ui.clip_rect().intersect(rect);
    let x0 = ((clip.left() - rect.left()) / s).floor() as i32;
    let y0 = ((clip.top() - rect.top()) / s).floor() as i32;
    let x1 = ((clip.right() - rect.left()) / s).ceil() as i32;
    let y1 = ((clip.bottom() - rect.top()) / s).ceil() as i32;
    for y in y0.max(0)..y1 {
        for x in x0.max(0)..x1 {
            if (x + y) % 2 == 0 {
                let min = rect.min + egui::vec2(x as f32 * s, y as f32 * s);
                p.rect_filled(egui::Rect::from_min_size(min, egui::vec2(s, s)), 0.0, b);
            }
        }
    }
}

struct Palette {
    key: Color32,
    string: Color32,
    number: Color32,
    tag: Color32,
    comment: Color32,
    text: Color32,
    gutter: Color32,
}

fn palette(ui: &Ui) -> Palette {
    if ui.visuals().dark_mode {
        Palette {
            key: Color32::from_rgb(120, 190, 255),
            string: Color32::from_rgb(150, 215, 140),
            number: Color32::from_rgb(240, 170, 100),
            tag: Color32::from_rgb(200, 150, 240),
            comment: Color32::from_gray(120),
            text: Color32::from_gray(215),
            gutter: Color32::from_gray(100),
        }
    } else {
        Palette {
            key: Color32::from_rgb(20, 90, 170),
            string: Color32::from_rgb(30, 120, 40),
            number: Color32::from_rgb(170, 90, 0),
            tag: Color32::from_rgb(120, 50, 170),
            comment: Color32::from_gray(130),
            text: Color32::from_gray(30),
            gutter: Color32::from_gray(150),
        }
    }
}

/// One highlighted line of YAML or JSON.
fn highlight(line: &str, syntax: Syntax, pal: &Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let font = FontId::monospace(MONO);
    let mut put = |s: &str, c: Color32| {
        if !s.is_empty() {
            job.append(s, 0.0, TextFormat::simple(font.clone(), c));
        }
    };
    if syntax == Syntax::Plain {
        put(line, pal.text);
        return job;
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        put(line, pal.comment);
        return job;
    }
    let indent = line.len() - trimmed.len();
    put(&line[..indent], pal.text);
    let mut rest = trimmed;
    if let Some(r) = rest.strip_prefix("- ") {
        put("- ", pal.comment);
        rest = r;
    }
    // key: value
    let key_end = match syntax {
        Syntax::Json if rest.starts_with('"') => rest[1..].find("\":").map(|i| i + 2),
        Syntax::Yaml => rest
            .find(": ")
            .or_else(|| rest.ends_with(':').then(|| rest.len() - 1)),
        _ => None,
    };
    if let Some(k) = key_end {
        if !rest[..k].contains(['{', '[']) || syntax == Syntax::Json {
            put(&rest[..k], pal.key);
            put(":", pal.comment);
            rest = &rest[k + 1..];
        }
    }
    value(rest, pal, &mut put);
    job
}

fn value(v: &str, pal: &Palette, put: &mut impl FnMut(&str, Color32)) {
    let lead = v.len() - v.trim_start().len();
    put(&v[..lead], pal.text);
    let v = &v[lead..];
    let (body, tail) = match v.strip_suffix(',') {
        Some(b) => (b, ","),
        None => (v, ""),
    };
    let c = if body.starts_with('"') || body.starts_with('\'') {
        pal.string
    } else if body.starts_with('!') {
        let (tag, after) = body.split_once(' ').unwrap_or((body, ""));
        put(tag, pal.tag);
        if !after.is_empty() {
            put(" ", pal.text);
            value(after, pal, put);
        }
        put(tail, pal.comment);
        return;
    } else if body.parse::<f64>().is_ok() || body.starts_with("0x") {
        pal.number
    } else if matches!(body, "true" | "false" | "null" | "~") {
        pal.tag
    } else if matches!(body, "{" | "}" | "[" | "]" | "{}" | "[]") {
        pal.comment
    } else {
        pal.text
    };
    put(body, c);
    put(tail, pal.comment);
}

fn text_view(ui: &mut Ui, text: &str, lines: &[(usize, usize)], syntax: Syntax) {
    let pal = palette(ui);
    let row_h = ui.fonts_mut(|f| f.row_height(&FontId::monospace(MONO)));
    let digits = lines.len().to_string().len();
    ui.horizontal(|ui| {
        ui.weak(format!("{} líneas", lines.len()));
        if ui.small_button("📋 Copiar todo").clicked() {
            ui.ctx().copy_text(text.to_string());
        }
    });
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show_rows(ui, row_h, lines.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let (a, b) = lines[i];
                let line = text[a..b].trim_end_matches('\r');
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(
                        RichText::new(format!("{:>digits$}", i + 1))
                            .font(FontId::monospace(MONO))
                            .color(pal.gutter),
                    );
                    ui.add(egui::Label::new(highlight(line, syntax, &pal)).extend());
                });
            }
        });
}

fn messages_view(ui: &mut Ui, m: &[(String, String)], filter: &mut String) {
    ui.horizontal(|ui| {
        ui.label("🔍");
        ui.add(
            egui::TextEdit::singleline(filter)
                .hint_text("Filtrar etiquetas o textos…")
                .desired_width(260.0),
        );
        ui.weak(format!("{} mensajes", m.len()));
    });
    let f = filter.to_lowercase();
    let rows: Vec<&(String, String)> = m
        .iter()
        .filter(|(k, v)| {
            f.is_empty() || k.to_lowercase().contains(&f) || v.to_lowercase().contains(&f)
        })
        .collect();
    let pal = palette(ui);
    let row_h = 24.0;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, row_h, rows.len(), |ui, range| {
            for (k, v) in &rows[range] {
                ui.horizontal(|ui| {
                    ui.set_height(row_h);
                    ui.allocate_ui_with_layout(
                        egui::vec2(260.0, row_h),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(260.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(k)
                                        .font(FontId::monospace(12.0))
                                        .color(pal.key),
                                )
                                .truncate(),
                            )
                            .on_hover_text(k.as_str());
                        },
                    );
                    let one = v.replace('\n', " ¶ ");
                    ui.add(egui::Label::new(one).truncate()).on_hover_text(v);
                });
            }
        });
}

fn archive_view(ui: &mut Ui, members: &[crate::preview::Member]) -> Option<usize> {
    let mut open = None;
    ui.weak("Haz clic en un miembro para verlo.");
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, 22.0, members.len(), |ui, range| {
            for i in range {
                let m = &members[i];
                let w = ui.available_width();
                let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 22.0), egui::Sense::click());
                if r.hovered() {
                    ui.painter()
                        .rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
                }
                let c = ui.visuals().text_color();
                let y = rect.center().y;
                let p = ui.painter();
                p.text(
                    egui::pos2(rect.left() + 6.0, y),
                    egui::Align2::LEFT_CENTER,
                    crate::tree::file_icon(&m.name),
                    FontId::proportional(14.0),
                    c,
                );
                p.text(
                    egui::pos2(rect.left() + 28.0, y),
                    egui::Align2::LEFT_CENTER,
                    &m.name,
                    FontId::proportional(13.5),
                    c,
                );
                p.text(
                    egui::pos2(rect.right() - 6.0, y),
                    egui::Align2::RIGHT_CENTER,
                    crate::util::size(m.len as u64),
                    FontId::proportional(11.0),
                    ui.visuals().weak_text_color(),
                );
                if r.clicked() {
                    open = Some(i);
                }
            }
        });
    open
}

fn hex_view(ui: &mut Ui, data: &[u8]) {
    const MAX: usize = 32 << 20;
    let shown = data.len().min(MAX);
    let rows = shown.div_ceil(16);
    let font = FontId::monospace(MONO);
    let row_h = ui.fonts_mut(|f| f.row_height(&font));
    let pal = palette(ui);
    if data.len() > MAX {
        ui.weak(format!(
            "Mostrando los primeros {}",
            crate::util::size(MAX as u64)
        ));
    }
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show_rows(ui, row_h, rows, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for r in range {
                let chunk = &data[r * 16..(r * 16 + 16).min(shown)];
                let mut hex = String::with_capacity(50);
                for (i, b) in chunk.iter().enumerate() {
                    if i == 8 {
                        hex.push(' ');
                    }
                    hex += &format!("{b:02x} ");
                }
                let ascii: String = chunk
                    .iter()
                    .map(|&b| {
                        if (0x20..0x7f).contains(&b) {
                            b as char
                        } else {
                            '·'
                        }
                    })
                    .collect();
                let mut job = LayoutJob::default();
                job.append(
                    &format!("{:08x}  ", r * 16),
                    0.0,
                    TextFormat::simple(font.clone(), pal.gutter),
                );
                job.append(
                    &format!("{hex:<50}"),
                    0.0,
                    TextFormat::simple(font.clone(), pal.text),
                );
                job.append(&ascii, 0.0, TextFormat::simple(font.clone(), pal.string));
                ui.add(egui::Label::new(job).extend());
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(job: &LayoutJob) -> Vec<&str> {
        job.sections
            .iter()
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect()
    }

    #[test]
    fn highlights_yaml_keys_tags_and_values() {
        let pal = Palette {
            key: Color32::RED,
            string: Color32::GREEN,
            number: Color32::BLUE,
            tag: Color32::YELLOW,
            comment: Color32::GRAY,
            text: Color32::WHITE,
            gutter: Color32::BLACK,
        };
        let j = highlight("  - Hash: !ul 123", Syntax::Yaml, &pal);
        assert_eq!(texts(&j), ["  ", "- ", "Hash", ":", " ", "!ul", " ", "123"]);
        assert_eq!(j.sections[2].format.color, Color32::RED);
        assert_eq!(j.sections[7].format.color, Color32::BLUE);
        let j = highlight("\"name\": \"x\",", Syntax::Json, &pal);
        assert_eq!(texts(&j), ["\"name\"", ":", " ", "\"x\"", ","]);
    }
}
