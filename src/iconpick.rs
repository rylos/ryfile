//! The icon of a folder, chosen by hand (rynas's iconpick): a small panel beside the
//! folder's icon (the info panel, the context menu, the sidebar's menu) with a grid of
//! glyphs, the palette's colours, and whether it is for this folder or every folder of
//! that name. The choices live in the config (`folder_icons`); `set` hands them to the
//! drawing code (icons.rs), which shows them in the list, the grid, the sidebar, the tabs
//! and the path bar.

use crate::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use crate::i18n::{mark, tr, trf};
use crate::theme::Palette;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// An icon given by hand: `g` the glyph (empty: the automatic one), `c` a colour of the
/// palette (`COLORS`) or "" for the folder colour.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderIcon {
    #[serde(default)]
    pub g: String,
    #[serde(default)]
    pub c: String,
}

/// The rules: by full path (this folder only) and by name (every folder so called).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderIcons {
    pub paths: BTreeMap<String, FolderIcon>,
    pub names: BTreeMap<String, FolderIcon>,
}

fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl FolderIcons {
    /// The icon given to a folder, by its path first, then its name.
    pub fn get(&self, path: &Path, name: &str) -> Option<&FolderIcon> {
        self.paths.get(&key(path)).or_else(|| self.names.get(name))
    }

    /// Folders renamed or moved: the icons given to them, and below them, follow. All at
    /// once: two of them may have swapped their names.
    pub fn moved(&mut self, pairs: &[(PathBuf, PathBuf)]) -> bool {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(a, b)| (key(a), key(b))).collect();
        let new = |p: &str| {
            pairs.iter().find_map(|(from, to)| p.strip_prefix(from.as_str()).filter(|r| r.is_empty() || r.starts_with('/')).map(|r| format!("{to}{r}")))
        };
        let hit: Vec<(String, String)> = self.paths.keys().filter_map(|p| Some((p.clone(), new(p)?))).collect();
        let icons: Vec<_> = hit.iter().filter_map(|(p, to)| Some((to.clone(), self.paths.remove(p)?))).collect();
        self.paths.extend(icons);
        !hit.is_empty()
    }
}

static RULES: RwLock<FolderIcons> = RwLock::new(FolderIcons { paths: BTreeMap::new(), names: BTreeMap::new() });
static ANY: AtomicBool = AtomicBool::new(false);

/// The rules the drawing code uses: called when the config is loaded or changed.
pub fn set(rules: &FolderIcons) {
    ANY.store(!rules.paths.is_empty() || !rules.names.is_empty(), Ordering::Relaxed);
    if let Ok(mut r) = RULES.write() {
        *r = rules.clone();
    }
}

/// A glyph of the config as a `&'static str`, like the tables' (one copy per distinct glyph).
fn intern(s: &str) -> &'static str {
    static SEEN: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let set = g.get_or_insert_with(HashSet::new);
    if let Some(v) = set.get(s) {
        return v;
    }
    let v: &'static str = Box::leak(s.to_string().into_boxed_str());
    set.insert(v);
    v
}

/// The icon given by hand to the folder at `path` (named `name`): its glyph (None for the
/// automatic one) and its colour (None for the folder colour).
pub fn lookup(path: &Path, name: &str) -> Option<(Option<&'static str>, Option<IconColor>)> {
    if !ANY.load(Ordering::Relaxed) {
        return None;
    }
    let r = RULES.read().ok()?;
    let rule = r.get(path, name)?;
    let g = (!rule.g.is_empty()).then(|| intern(&rule.g));
    Some((g, IconColor::from_name(&rule.c)))
}

/// The colours of the palette a folder's icon can take (rynas's `.ic-*`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconColor {
    Red,
    Yellow,
    Green,
    Cyan,
    Purple,
    White,
    Gray,
}

/// The colour choices: the config's name and the label (translated where drawn).
pub const COLORS: &[(&str, &str)] = &[
    ("", mark("Default")),
    ("red", mark("Red")),
    ("yellow", mark("Yellow")),
    ("green", mark("Green")),
    ("cyan", mark("Cyan")),
    ("purple", mark("Pink")),
    ("white", mark("White")),
    ("gray", mark("Gray")),
];

impl IconColor {
    pub fn from_name(n: &str) -> Option<IconColor> {
        Some(match n {
            "red" => IconColor::Red,
            "yellow" => IconColor::Yellow,
            "green" => IconColor::Green,
            "cyan" => IconColor::Cyan,
            "purple" => IconColor::Purple,
            "white" => IconColor::White,
            "gray" => IconColor::Gray,
            _ => return None,
        })
    }

    pub fn color(self, pal: &Palette) -> Color32 {
        match self {
            IconColor::Red => pal.t_red,
            IconColor::Yellow => pal.t_yellow,
            IconColor::Green => pal.t_green,
            IconColor::Cyan => pal.t_cyan,
            IconColor::Purple => pal.t_purple,
            IconColor::White => pal.t_white,
            IconColor::Gray => pal.t_gray,
        }
    }
}

/// The colour of a choice by its config name: "" is the folder colour.
fn swatch(name: &str, pal: &Palette) -> Color32 {
    IconColor::from_name(name).map(|c| c.color(pal)).unwrap_or(pal.t_blue)
}

/// The glyphs a folder can be given (rynas's list, Material Design Icons of the Nerd
/// Font), with the words that find them, Italian and English like rynas's: they are
/// search keys, the same in both languages. Every glyph here is cut into the icon font by
/// tools/gen-icons.py.
pub const CHOICES: &[(&str, &str)] = &[
    ("\u{f024b}", "cartella folder"),
    ("\u{f069d}", "stella preferiti star favourite"),
    ("\u{f10ea}", "cuore amore heart love"),
    ("\u{f024c}", "persona utente account person user"),
    ("\u{f10b5}", "casa home"),
    ("\u{f0250}", "lucchetto privato lock private"),
    ("\u{f08ac}", "chiave password key"),
    ("\u{f024f}", "immagini foto image photo"),
    ("\u{f0254}", "album foto gallery photos"),
    ("\u{f1359}", "musica music"),
    ("\u{f19fa}", "video film movie play"),
    ("\u{f0c82}", "testo note text notes"),
    ("\u{f19f6}", "documenti file documents"),
    ("\u{f12e3}", "tabelle excel table sheet"),
    ("\u{f06eb}", "archivio zip archive"),
    ("\u{f024d}", "scaricati download"),
    ("\u{f0259}", "caricati upload"),
    ("\u{f0d0b}", "sincronizzati sync"),
    ("\u{f0870}", "rete condivisa network share"),
    ("\u{f024e}", "drive cloud google"),
    ("\u{f107f}", "impostazioni settings config"),
    ("\u{f19fc}", "strumenti attrezzi tools"),
    ("\u{f0aba}", "storico vecchio history old"),
    ("\u{f197e}", "fatto completato done check"),
    ("\u{f0dcc}", "importante attenzione important alert"),
    ("\u{f19ca}", "da vedere dubbio question"),
    ("\u{f178a}", "visto watch eye"),
    ("\u{f179e}", "nascosta hidden"),
    ("\u{f126d}", "luogo posto place location"),
    ("\u{f08de}", "in corso bozza draft edit"),
    ("\u{f10b7}", "informazioni info"),
    ("\u{f19f4}", "scartati annullati rejected cancel"),
    ("\u{f0968}", "ricerca search"),
    ("\u{f0fb6}", "scambio transfer swap"),
    ("\u{f00d6}", "lavoro ufficio work office"),
    ("\u{f0849}", "clienti gruppo team clients group"),
    ("\u{f0ce3}", "fornitori personale suppliers staff"),
    ("\u{f0449}", "fatture ricevute invoices receipts"),
    ("\u{f0114}", "soldi pagamenti money payments"),
    ("\u{f19c3}", "contratti firma contracts sign"),
    ("\u{f01d7}", "azienda edificio company building"),
    ("\u{f020f}", "produzione fabbrica production factory"),
    ("\u{f02dc}", "casa home"),
    ("\u{f010b}", "auto macchina car"),
    ("\u{f0474}", "scuola school"),
    ("\u{f02e0}", "salute medico health medical"),
    ("\u{f0070}", "banca bank"),
    ("\u{f0110}", "acquisti spesa shopping"),
    ("\u{f001d}", "viaggi vacanze travel holidays"),
    ("\u{f0297}", "giochi games"),
    ("\u{f14f7}", "libri manuali books manuals"),
    ("\u{f0100}", "fotocamera camera"),
    ("\u{f0fce}", "film cinema movies"),
    ("\u{f075a}", "musica music"),
    ("\u{f0567}", "video"),
    ("\u{f02e9}", "immagine image"),
    ("\u{f0219}", "documento document"),
    ("\u{f0226}", "pdf"),
    ("\u{f01ee}", "posta mail email"),
    ("\u{f03f2}", "telefono phone"),
    ("\u{f034e}", "mappa luogo map place"),
    ("\u{f01e7}", "mondo web world"),
    ("\u{f129e}", "usb chiavetta pennetta flash drive stick"),
    ("\u{f0553}", "usb"),
    ("\u{f02ca}", "disco hard disk drive esterno external"),
    ("\u{f0479}", "sd scheda card memoria memory"),
    ("\u{f048b}", "server"),
    ("\u{f01bc}", "database dati data"),
    ("\u{f015f}", "cloud nuvola"),
    ("\u{f0565}", "sicurezza backup security"),
    ("\u{f003c}", "archivio archive"),
    ("\u{f0e17}", "calendario anno calendar year"),
    ("\u{f04ce}", "stella star"),
    ("\u{f02d1}", "cuore heart"),
    ("\u{f033e}", "lucchetto lock"),
    ("\u{f042a}", "stampa printer"),
    ("\u{f1064}", "attrezzi tools"),
    ("\u{f1323}", "manutenzione maintenance"),
    ("\u{f05b7}", "chiave inglese wrench"),
    ("\u{f0ebe}", "cad disegni progetti drawings projects"),
    ("\u{f01a7}", "3d modelli models"),
    ("\u{f03d7}", "pacchetti software packages"),
    ("\u{f0093}", "esperimenti test lab"),
    ("\u{f03d8}", "grafica design art"),
    ("\u{f0335}", "idee ideas"),
    ("\u{f14de}", "progetti lancio projects launch"),
    ("\u{f0128}", "statistiche report charts"),
    ("\u{f0169}", "codice sviluppo code dev"),
    ("\u{f02a2}", "git"),
    ("\u{f033d}", "linux"),
    ("\u{f05b3}", "windows"),
    ("\u{f0035}", "apple mac"),
    ("\u{f0032}", "android"),
    ("\u{f03e9}", "animali cane gatto pets"),
    ("\u{f0531}", "natura giardino nature garden"),
    ("\u{f068f}", "bambini figli kids baby"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    /// this folder only
    Path,
    /// every folder of that name
    Name,
}

/// The open picker.
pub struct IconPick {
    pub path: PathBuf,
    name: String,
    scope: Scope,
    query: String,
    /// what it opens beside: the folder's icon, or the row it was asked from
    anchor: Rect,
    opened: Instant,
    focus: bool,
    /// a connection's: its name over the picker, no "every folder of the name", and the
    /// icon it shows when none is chosen
    conn: Option<(String, &'static str)>,
}

const WIDTH: f32 = 300.0;

impl IconPick {
    /// The picker for the folder at `path`, beside `anchor`.
    pub fn new(path: PathBuf, anchor: Rect, rules: &FolderIcons) -> Self {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| key(&path));
        let scope = if !rules.paths.contains_key(&key(&path)) && rules.names.contains_key(&name) { Scope::Name } else { Scope::Path };
        IconPick { path, name, scope, query: String::new(), anchor, opened: Instant::now(), focus: true, conn: None }
    }

    /// The picker for a connection, its root `path` (`/:<id>`) keying the rule.
    pub fn for_conn(path: PathBuf, title: String, fallback: &'static str, anchor: Rect) -> Self {
        let name = key(&path);
        IconPick { path, name, scope: Scope::Path, query: String::new(), anchor, opened: Instant::now(), focus: true, conn: Some((title, fallback)) }
    }

    fn rule_key(&self) -> String {
        match self.scope {
            Scope::Path => key(&self.path),
            Scope::Name => self.name.clone(),
        }
    }

    fn table<'a>(&self, rules: &'a mut FolderIcons) -> &'a mut BTreeMap<String, FolderIcon> {
        match self.scope {
            Scope::Path => &mut rules.paths,
            Scope::Name => &mut rules.names,
        }
    }

    /// Changes the rule of the chosen scope: `g` a glyph, `c` a colour.
    fn apply(&self, rules: &mut FolderIcons, g: Option<&str>, c: Option<&str>) {
        let shown = rules.get(&self.path, &self.name).cloned().unwrap_or_default();
        let k = self.rule_key();
        let now = self.table(rules).get(&k).cloned().unwrap_or_else(|| FolderIcon {
            g: if !shown.g.is_empty() {
                shown.g.clone()
            } else if let Some((_, fallback)) = &self.conn {
                fallback.to_string()
            } else {
                crate::icons::folder_glyph(&self.name).to_string()
            },
            c: shown.c.clone(),
        });
        let next = FolderIcon { g: g.map(str::to_string).unwrap_or(now.g), c: c.map(str::to_string).unwrap_or(now.c) };
        self.table(rules).insert(k, next);
        // a rule for the name shows on this folder too: its own icon would hide it
        if self.scope == Scope::Name {
            rules.paths.remove(&key(&self.path));
        }
    }

    /// Draws the picker; returns whether the rules changed and whether it stays open.
    pub fn draw(&mut self, ctx: &egui::Context, rules: &mut FolderIcons, pal: &Palette) -> (bool, bool) {
        let mut changed = false;
        let mut open = true;
        let screen = ctx.content_rect();
        let mut x = self.anchor.right() + 8.0;
        if x + WIDTH > screen.right() - 8.0 {
            x = (self.anchor.left() - WIDTH - 8.0).max(screen.left() + 8.0);
        }
        let y = self.anchor.top().max(screen.top() + 8.0);
        let shown = rules.get(&self.path, &self.name).cloned();
        let has_rule = self.table(rules).contains_key(&self.rule_key());
        let cur_g = shown.as_ref().map(|s| s.g.clone()).unwrap_or_default();
        let cur_c = shown.as_ref().map(|s| s.c.clone()).unwrap_or_default();
        let tint = swatch(&cur_c, pal);
        let icons = |s: f32| FontId::new(s, FontFamily::Name("icons".into()));
        let area = egui::Area::new(egui::Id::unique("icon-pick")).order(egui::Order::Foreground).fixed_pos(Pos2::new(x, y)).constrain(true).show(ctx, |ui| {
            egui::Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pal.border_strong))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::same(10))
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(90) })
                .show(ui, |ui| {
                    let w = WIDTH - 20.0;
                    ui.set_width(w);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, 8.0);
                    let title = self.conn.as_ref().map_or(self.name.as_str(), |(t, _)| t.as_str());
                    ui.add(egui::Label::new(RichText::new(title).font(crate::widgets::bold(14.0)).color(pal.text)).truncate());
                    // this folder / every folder of the name
                    let seg = if self.conn.is_none() { ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::hover()).0 } else { Rect::NOTHING };
                    if self.conn.is_none() {
                        ui.painter().rect_stroke(seg, CornerRadius::same(7), Stroke::new(1.0, pal.border), StrokeKind::Inside);
                    }
                    let every = trf("Every “{}”", &[&self.name]);
                    let scopes = if self.conn.is_none() { vec![(Scope::Path, tr("This folder only").to_string()), (Scope::Name, every)] } else { Vec::new() };
                    for (i, (s, label)) in scopes.into_iter().enumerate() {
                        let r = Rect::from_min_size(Pos2::new(seg.left() + i as f32 * w / 2.0, seg.top()), Vec2::new(w / 2.0, seg.height()));
                        let resp = ui.interact(r, ui.scope_id().with(("ip-scope", i)), Sense::click());
                        let on = self.scope == s;
                        let radius = if i == 0 { CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 } } else { CornerRadius { nw: 0, sw: 0, ne: 7, se: 7 } };
                        if on {
                            ui.painter().rect_filled(r.shrink(1.0), radius, pal.accent.gamma_multiply(0.18));
                        } else if resp.hovered() {
                            ui.painter().rect_filled(r.shrink(1.0), radius, pal.surface2);
                        }
                        if i > 0 {
                            ui.painter().vline(r.left(), r.y_range(), Stroke::new(1.0, pal.border));
                        }
                        let fg = if on { pal.accent } else { pal.muted };
                        let font = FontId::proportional(11.5);
                        let mut galley = ui.painter().layout_no_wrap(label.clone(), font.clone(), fg);
                        if galley.size().x > r.width() - 12.0 {
                            let mut t: Vec<char> = label.chars().collect();
                            while t.len() > 2 && galley.size().x > r.width() - 12.0 {
                                t.pop();
                                galley = ui.painter().layout_no_wrap(format!("{}…", t.iter().collect::<String>()), font.clone(), fg);
                            }
                        }
                        ui.painter().galley(r.center() - galley.size() / 2.0, galley, fg);
                        if resp.clicked() {
                            self.scope = s;
                        }
                    }
                    let search = ui.add(
                        egui::TextEdit::singleline(&mut self.query).hint_text(tr("Search for an icon…")).desired_width(w).font(FontId::proportional(12.5)),
                    );
                    if self.focus {
                        search.request_focus();
                        self.focus = false;
                    }
                    // the grid of glyphs
                    let words: Vec<String> = self.query.to_lowercase().split_whitespace().map(str::to_string).collect();
                    let list: Vec<&(&str, &str)> =
                        CHOICES.iter().filter(|(_, kw)| words.iter().all(|word| kw.to_lowercase().contains(word.as_str()))).collect();
                    egui::ScrollArea::vertical().max_height(176.0).auto_shrink([false, true]).show(ui, |ui| {
                        if list.is_empty() {
                            ui.label(RichText::new(tr("No icon found")).color(pal.subtle).size(12.0));
                            return;
                        }
                        let cell = Vec2::new((w - 8.0) / 8.0, 32.0);
                        let rows = list.len().div_ceil(8);
                        let (all, _) = ui.allocate_exact_size(Vec2::new(w - 8.0, rows as f32 * (cell.y + 2.0)), Sense::hover());
                        for (i, (g, kw)) in list.iter().enumerate() {
                            let r = Rect::from_min_size(all.min + Vec2::new((i % 8) as f32 * cell.x, (i / 8) as f32 * (cell.y + 2.0)), cell).shrink(1.0);
                            let resp = ui.interact(r, ui.scope_id().with(("ip-g", i)), Sense::click()).on_hover_text(*kw);
                            if *g == cur_g {
                                ui.painter().rect(r, CornerRadius::same(7), pal.accent.gamma_multiply(0.18), Stroke::new(1.0, pal.accent), StrokeKind::Inside);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(r, CornerRadius::same(7), pal.surface2);
                            }
                            ui.painter().text(r.center(), Align2::CENTER_CENTER, *g, icons(17.0), tint);
                            if resp.clicked() {
                                self.apply(rules, Some(g), None);
                                changed = true;
                            }
                        }
                    });
                    // the colours
                    let (row, _) = ui.allocate_exact_size(Vec2::new(w, 24.0), Sense::hover());
                    let step = (w - 22.0) / (COLORS.len() - 1) as f32;
                    for (i, (c, label)) in COLORS.iter().enumerate() {
                        let center = Pos2::new(row.left() + 11.0 + i as f32 * step, row.center().y);
                        let r = Rect::from_center_size(center, Vec2::splat(22.0));
                        let resp = ui.interact(r, ui.scope_id().with(("ip-c", i)), Sense::click()).on_hover_text(tr(label));
                        ui.painter().circle_filled(center, 11.0, swatch(c, pal));
                        if *c == cur_c {
                            ui.painter().circle_stroke(center, 9.5, Stroke::new(2.0, pal.surface));
                            ui.painter().circle_stroke(center, 11.0, Stroke::new(2.0, pal.text));
                        } else if resp.hovered() {
                            ui.painter().circle_stroke(center, 11.0, Stroke::new(1.0, pal.muted));
                        }
                        if resp.clicked() {
                            self.apply(rules, None, Some(c));
                            changed = true;
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui.add_enabled(has_rule, egui::Button::new(RichText::new(tr("Automatic icon")).size(12.5))).clicked() {
                            let k = self.rule_key();
                            self.table(rules).remove(&k);
                            changed = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(RichText::new(tr("Close")).size(12.5)).clicked() {
                                open = false;
                            }
                        });
                    });
                });
        });
        let outside = ctx.input(|i| i.pointer.any_pressed())
            && self.opened.elapsed() > Duration::from_millis(150)
            && !area.response.rect.contains(ctx.input(|i| i.pointer.interact_pos().unwrap_or_default()));
        if outside {
            open = false;
        }
        (changed, open)
    }
}

impl crate::app::App {
    /// Opens the picker for the folder at `path`, beside `anchor` (its icon, or the row
    /// it was asked from).
    pub fn pick_icon(&mut self, path: PathBuf, anchor: Rect) {
        self.icon_pick = Some(IconPick::new(path, anchor, &self.cfg.folder_icons));
    }

    /// Opens the picker for a connection's icon.
    pub fn pick_conn_icon(&mut self, id: &str, anchor: Rect) {
        let title = crate::vfs::connection(id).map(|c| c.name).unwrap_or_default();
        self.icon_pick = Some(IconPick::for_conn(crate::conns::join(id, &[]), title, crate::ui::G_NET, anchor));
    }

    pub fn draw_icon_pick(&mut self, ctx: &egui::Context) {
        let Some(ip) = &mut self.icon_pick else { return };
        let pal = self.pal;
        let (changed, open) = ip.draw(ctx, &mut self.cfg.folder_icons, &pal);
        if changed {
            set(&self.cfg.folder_icons);
            self.cfg.save();
        }
        if !open {
            self.icon_pick = None;
        }
    }

    /// Folders renamed or moved by ryfile: the icons given to them follow.
    pub fn folders_moved(&mut self, pairs: &[(PathBuf, PathBuf)]) {
        if self.cfg.folder_icons.moved(pairs) {
            set(&self.cfg.folder_icons);
            self.cfg.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_in_the_config() {
        let mut c = crate::config::Config::default();
        c.session.push(crate::config::SessionTab::default());
        c.folder_icons.paths.insert("/home/u/Lavoro".into(), FolderIcon { g: "\u{f00d6}".into(), c: "cyan".into() });
        c.folder_icons.names.insert("Fatture \"2026\"".into(), FolderIcon { g: "\u{f0449}".into(), c: String::new() });
        let text = toml::to_string_pretty(&c).unwrap();
        let back: crate::config::Config = toml::from_str(&text).unwrap();
        assert_eq!(back.folder_icons, c.folder_icons);
    }

    #[test]
    fn rules_by_path_then_name() {
        let mut r = FolderIcons::default();
        r.names.insert("Clienti".into(), FolderIcon { g: "\u{f0849}".into(), c: "red".into() });
        assert_eq!(r.get(Path::new("/a/Clienti"), "Clienti").unwrap().c, "red");
        r.paths.insert("/a/Clienti".into(), FolderIcon { g: "\u{f069d}".into(), c: String::new() });
        assert_eq!(r.get(Path::new("/a/Clienti"), "Clienti").unwrap().g, "\u{f069d}");
        assert_eq!(r.get(Path::new("/b/Clienti"), "Clienti").unwrap().c, "red");
        assert!(r.get(Path::new("/b/Altro"), "Altro").is_none());
    }

    #[test]
    fn rules_follow_a_moved_folder() {
        let mut r = FolderIcons::default();
        r.paths.insert("/a/x".into(), FolderIcon::default());
        r.paths.insert("/a/x/y".into(), FolderIcon::default());
        r.paths.insert("/a/xy".into(), FolderIcon::default());
        assert!(r.moved(&[("/a/x".into(), "/b/z".into())]));
        let keys: Vec<&str> = r.paths.keys().map(String::as_str).collect();
        assert_eq!(keys, ["/a/xy", "/b/z", "/b/z/y"]);
        // two folders that swap their names swap their icons
        r.paths.get_mut("/a/xy").unwrap().c = "red".into();
        assert!(r.moved(&[("/a/xy".into(), "/b/z".into()), ("/b/z".into(), "/a/xy".into())]));
        assert_eq!((r.paths["/b/z"].c.as_str(), r.paths["/a/xy"].c.as_str()), ("red", ""));
        assert!(r.paths.contains_key("/a/xy/y"));
    }

    #[test]
    fn choosing_a_colour_keeps_the_automatic_glyph() {
        let mut r = FolderIcons::default();
        let p = IconPick::new(PathBuf::from("/h/Musica"), Rect::NOTHING, &r);
        p.apply(&mut r, None, Some("green"));
        let rule = &r.paths["/h/Musica"];
        assert_eq!(rule.c, "green");
        assert_eq!(rule.g, crate::icons::folder_glyph("Musica"));
        // every folder of the name: the folder's own rule goes
        let mut p = IconPick::new(PathBuf::from("/h/Musica"), Rect::NOTHING, &r);
        p.scope = Scope::Name;
        p.apply(&mut r, Some("\u{f075a}"), None);
        assert!(r.paths.is_empty());
        assert_eq!(r.names["Musica"], FolderIcon { g: "\u{f075a}".into(), c: "green".into() });
    }

    #[test]
    fn the_choices_are_unique_and_in_the_font_range() {
        assert_eq!(CHOICES.len(), 96);
        for (g, kw) in CHOICES {
            assert_eq!(g.chars().count(), 1, "{kw}");
            assert!(g.chars().next().unwrap() as u32 >= 0xE000);
        }
    }
}
