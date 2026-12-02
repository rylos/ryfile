//! A plain text editor in micro's manner, as the one of rynas: the whole window, line
//! numbers in a gutter of their own with the lines changed since the last save marked
//! beside them, a status line and a message line at the bottom, micro's keys (Ctrl+S,
//! Ctrl+Q, Ctrl+F, F3, Ctrl+L, Ctrl+D, Ctrl+K, Alt+↑↓…). Syntax colours are kept per line and
//! worked out again only from the first line that changed. Files on servers are edited the
//! same way; a save writes a new copy and puts it in place in one step.

use crate::egui::{self, Color32, FontId, Key, Modifiers, RichText, TextFormat, Vec2, text::LayoutJob};
use crate::i18n::{tr, trf};
use crate::theme::Palette;
use std::path::{Path, PathBuf};

/// Bigger files are not opened in the editor.
pub const MAX_SIZE: u64 = 16 << 20;
/// Lines coloured at most: past them, plain text (a huge log stays fast to edit).
const COLOR_LINES: usize = 3000;
const COLOR_LINE_LEN: usize = 2000;

#[derive(PartialEq)]
enum Ask {
    None,
    Find,
    Line,
    /// closing with unsaved changes: y, n or Esc
    SaveFirst,
}

/// A line, its coloured pieces, and the parser's state after it.
type ColoredLine = (String, Vec<(Color32, std::ops::Range<usize>)>, syntect::parsing::ParseState, syntect::highlighting::HighlightState);

struct Colors {
    syntax: Option<&'static syntect::parsing::SyntaxReference>,
    dark: bool,
    /// per line: its text, its coloured pieces, the parser's state after it
    lines: Vec<ColoredLine>,
}

pub struct Editor {
    pub path: PathBuf,
    label: String,
    text: String,
    saved: String,
    crlf: bool,
    pub read_only: bool,
    message: (String, bool),
    ask: Ask,
    input: String,
    find: String,
    help: bool,
    colors: Colors,
    file_type: String,
    /// a cursor to put in place at the next frame (char index)
    put_cursor: Option<(usize, usize)>,
    scroll_to_cursor: bool,
    pub closed: bool,
    pub saved_once: bool,
    focus_once: bool,
}

fn syntax_set() -> &'static syntect::parsing::SyntaxSet {
    crate::preview::syntax_set()
}

impl Editor {
    /// Opens a file read beforehand (`bytes`); Err when it is not text.
    pub fn new(path: PathBuf, bytes: Vec<u8>, read_only: bool, dark: bool) -> Result<Self, String> {
        if bytes.iter().take(8192).any(|b| *b == 0) {
            return Err(tr("This is not a text file").into());
        }
        let text = String::from_utf8(bytes).map_err(|_| tr("The file is not UTF-8 text").to_string())?;
        let crlf = text.contains("\r\n");
        let text = if crlf { text.replace("\r\n", "\n") } else { text };
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let ss = syntax_set();
        let ext = crate::fsx::ext(&name);
        let syntax = ss
            .find_syntax_by_extension(&ext)
            .or_else(|| ss.find_syntax_by_extension(&name))
            .or_else(|| text.lines().next().and_then(|l| ss.find_syntax_by_first_line(l)))
            .filter(|s| s.name != "Plain Text");
        let file_type = syntax.map(|s| s.name.clone()).unwrap_or_else(|| tr("Plain text").into());
        let label = if crate::vfs::is_remote(&path) { crate::vfs::display(&path) } else { crate::fsx::tilde(&path) };
        Ok(Editor {
            label,
            saved: text.clone(),
            text,
            crlf,
            read_only,
            message: (if read_only { tr("Read-only: you have no permission to change this file").into() } else { tr("Ctrl+G: the editor's keys").into() }, false),
            ask: Ask::None,
            input: String::new(),
            find: String::new(),
            help: false,
            colors: Colors { syntax, dark, lines: Vec::new() },
            file_type,
            put_cursor: Some((0, 0)),
            scroll_to_cursor: false,
            closed: false,
            saved_once: false,
            focus_once: true,
            path,
        })
    }

    pub fn modified(&self) -> bool {
        self.text != self.saved
    }

    fn say(&mut self, text: impl Into<String>, error: bool) {
        self.message = (text.into(), error);
    }

    fn save(&mut self) {
        if self.read_only {
            self.say(tr("Read-only: the file cannot be saved"), true);
            return;
        }
        let data = if self.crlf { self.text.replace('\n', "\r\n") } else { self.text.clone() };
        match write_file(&self.path, data.as_bytes()) {
            Ok(()) => {
                self.saved = self.text.clone();
                self.saved_once = true;
                self.say(trf("Saved {}", &[&self.label]), false);
            }
            Err(e) => self.say(trf("Cannot save: {}", &[&crate::vfs::describe(&e)]), true),
        }
    }

    fn close(&mut self) {
        if self.modified() {
            self.ask = Ask::SaveFirst;
            self.say(tr("Save the changes? (y: yes, n: no, Esc: stay)"), false);
        } else {
            self.closed = true;
        }
    }

    // ---- the gutter's marks: the lines changed since the last save ----

    /// The lines that differ from the saved text: same lines at the top and at the bottom
    /// stay unmarked, what is between them is changed.
    fn changed(&self) -> (usize, usize) {
        let a: Vec<&str> = self.saved.split('\n').collect();
        let b: Vec<&str> = self.text.split('\n').collect();
        let mut top = 0;
        while top < a.len() && top < b.len() && a[top] == b[top] {
            top += 1;
        }
        if top == a.len() && top == b.len() {
            return (0, 0);
        }
        let mut bottom = 0;
        while bottom < a.len() - top && bottom < b.len() - top && a[a.len() - 1 - bottom] == b[b.len() - 1 - bottom] {
            bottom += 1;
        }
        (top, b.len() - bottom)
    }

    // ---- colours ----

    fn layout(&mut self, text: &str, font: &FontId, plain: Color32) -> LayoutJob {
        let mut job = LayoutJob::default();
        let fmt = |c: Color32| TextFormat { font_id: font.clone(), color: c, ..Default::default() };
        let Some(syntax) = self.colors.syntax else {
            job.append(text, 0.0, fmt(plain));
            return job;
        };
        let ts = crate::preview::theme_set();
        let theme = &ts.themes[if self.colors.dark { "base16-ocean.dark" } else { "InspiredGitHub" }];
        let highlighter = syntect::highlighting::Highlighter::new(theme);
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        // the lines unchanged from the top keep their colours and states
        let keep = self.colors.lines.iter().zip(lines.iter()).take_while(|((t, ..), l)| t == *l).count();
        self.colors.lines.truncate(keep);
        let (mut ps, mut hs) = match self.colors.lines.last() {
            Some((_, _, p, h)) => (p.clone(), h.clone()),
            None => (syntect::parsing::ParseState::new(syntax), syntect::highlighting::HighlightState::new(&highlighter, syntect::parsing::ScopeStack::new())),
        };
        for line in lines.iter().skip(keep).take(COLOR_LINES.saturating_sub(keep)) {
            let mut pieces = Vec::new();
            if line.len() <= COLOR_LINE_LEN
                && let Ok(ops) = ps.parse_line(line, syntax_set())
            {
                let mut at = 0;
                for (style, s) in syntect::highlighting::HighlightIterator::new(&mut hs, &ops, line, &highlighter) {
                    pieces.push((Color32::from_rgb(style.foreground.r, style.foreground.g, style.foreground.b), at..at + s.len()));
                    at += s.len();
                }
            } else {
                pieces.push((plain, 0..line.len()));
            }
            self.colors.lines.push((line.to_string(), pieces, ps.clone(), hs.clone()));
        }
        let mut done = 0;
        for (i, line) in lines.iter().enumerate() {
            match self.colors.lines.get(i) {
                Some((_, pieces, ..)) => {
                    for (c, r) in pieces {
                        job.append(&line[r.clone()], 0.0, fmt(*c));
                    }
                }
                None => {
                    job.append(&text[done..], 0.0, fmt(plain));
                    return job;
                }
            }
            done += line.len();
        }
        job
    }

    // ---- line operations ----

    /// The byte range of the lines the cursor or selection touch, with their final \n.
    fn line_span(&self, a: usize, b: usize) -> (usize, usize) {
        let (a, b) = (char_to_byte(&self.text, a.min(b)), char_to_byte(&self.text, a.max(b)));
        let start = self.text[..a].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let end = self.text[b..].find('\n').map(|i| b + i + 1).unwrap_or(self.text.len());
        (start, end)
    }

    fn duplicate_line(&mut self, a: usize, b: usize) {
        let (s, e) = self.line_span(a, b);
        let mut piece = self.text[s..e].to_string();
        if !piece.ends_with('\n') {
            piece.insert(0, '\n');
            self.text.insert_str(e, &piece);
        } else {
            self.text.insert_str(e, &piece);
        }
        let shift = piece.chars().count();
        self.put_cursor = Some((a + shift, b + shift));
    }

    fn cut_line(&mut self, ctx: &egui::Context, a: usize, b: usize) {
        let (s, e) = self.line_span(a, b);
        ctx.copy_text(self.text[s..e].to_string());
        self.text.replace_range(s..e, "");
        let c = self.text[..s.min(self.text.len())].chars().count();
        self.put_cursor = Some((c, c));
    }

    fn move_line(&mut self, a: usize, b: usize, up: bool) {
        let (s, e) = self.line_span(a, b);
        let block = self.text[s..e].to_string();
        let block_nl = if block.ends_with('\n') { block.clone() } else { format!("{block}\n") };
        if up {
            if s == 0 {
                return;
            }
            let ps = self.text[..s - 1].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let prev = self.text[ps..s].to_string();
            let moved = format!("{block_nl}{prev}");
            let moved = if block.ends_with('\n') { moved } else { moved.trim_end_matches('\n').to_string() };
            self.text.replace_range(ps..e, &moved);
            let shift = prev.chars().count();
            self.put_cursor = Some((a.saturating_sub(shift), b.saturating_sub(shift)));
        } else {
            if e >= self.text.len() {
                return;
            }
            let ne = self.text[e..].find('\n').map(|i| e + i + 1).unwrap_or(self.text.len());
            let next = self.text[e..ne].to_string();
            let next_nl = if next.ends_with('\n') { next.clone() } else { format!("{next}\n") };
            let moved = format!("{next_nl}{block}");
            let moved = if next.ends_with('\n') { moved } else { moved.trim_end_matches('\n').to_string() };
            self.text.replace_range(s..ne, &moved);
            let shift = next_nl.chars().count();
            self.put_cursor = Some((a + shift, b + shift));
        }
    }

    fn find_next(&mut self, from: usize, back: bool) {
        if self.find.is_empty() {
            return;
        }
        let q = self.find.to_lowercase();
        let hay = self.text.to_lowercase();
        // lower-casing may change byte lengths: search char-wise positions
        let at = char_to_byte(&hay, from);
        let found = if back {
            hay[..at.min(hay.len())].rfind(&q).or_else(|| hay.rfind(&q))
        } else {
            hay[at.min(hay.len())..].find(&q).map(|i| i + at).or_else(|| hay.find(&q))
        };
        match found {
            Some(i) => {
                let s = hay[..i].chars().count();
                let e = s + q.chars().count();
                self.put_cursor = Some((s, e));
                self.scroll_to_cursor = true;
                self.say("", false);
            }
            None => self.say(trf("“{}” not found", &[&self.find]), true),
        }
    }

    fn go_line(&mut self, n: usize) {
        let n = n.max(1);
        let mut c = 0;
        for (i, l) in self.text.split('\n').enumerate() {
            if i + 1 == n {
                break;
            }
            c += l.chars().count() + 1;
        }
        let c = c.min(self.text.chars().count());
        self.put_cursor = Some((c, c));
        self.scroll_to_cursor = true;
    }

    // ---- drawing ----

    pub fn draw(&mut self, ui: &mut egui::Ui, pal: &Palette) {
        let ctx = ui.ctx().clone();
        let id = egui::Id::unique("ryfile-editor");
        let cursor = egui::TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range()).map(|r| (r.primary.index.0, r.secondary.index.0)).unwrap_or((0, 0));
        let (ca, cb) = cursor;
        let editing = self.ask == Ask::None && !self.help;
        // keys of the editor, before the text field takes them
        if editing {
            let mut acts: Vec<&str> = Vec::new();
            ctx.input_mut(|i| {
                let ctrl = Modifiers::COMMAND;
                if i.consume_key(ctrl, Key::S) {
                    acts.push("save");
                }
                if i.consume_key(ctrl, Key::Q) || i.consume_key(Modifiers::NONE, Key::Escape) {
                    acts.push("close");
                }
                if i.consume_key(ctrl, Key::F) {
                    acts.push("find");
                }
                if i.consume_key(Modifiers::SHIFT, Key::F3) || i.consume_key(ctrl, Key::P) {
                    acts.push("prev");
                }
                if i.consume_key(Modifiers::NONE, Key::F3) || i.consume_key(ctrl, Key::N) {
                    acts.push("next");
                }
                if i.consume_key(ctrl, Key::L) {
                    acts.push("line");
                }
                if i.consume_key(ctrl, Key::G) {
                    acts.push("help");
                }
                if !self.read_only {
                    if i.consume_key(ctrl, Key::D) {
                        acts.push("dup");
                    }
                    if i.consume_key(ctrl, Key::K) {
                        acts.push("cutline");
                    }
                    if i.consume_key(Modifiers::ALT, Key::ArrowUp) {
                        acts.push("up");
                    }
                    if i.consume_key(Modifiers::ALT, Key::ArrowDown) {
                        acts.push("down");
                    }
                }
                // Ctrl+C and Ctrl+X without a selection: the whole line
                if ca == cb {
                    let mut line_act = None;
                    i.events.retain(|e| match e {
                        egui::Event::Copy => {
                            line_act = Some("copyline");
                            false
                        }
                        egui::Event::Cut if !self.read_only => {
                            line_act = Some("cutline");
                            false
                        }
                        _ => true,
                    });
                    if let Some(a) = line_act {
                        acts.push(a);
                    }
                }
            });
            for a in acts {
                match a {
                    "save" => self.save(),
                    "close" => self.close(),
                    "find" => {
                        self.ask = Ask::Find;
                        self.input = self.find.clone();
                    }
                    "next" => self.find_next(ca.max(cb), false),
                    "prev" => self.find_next(ca.min(cb), true),
                    "line" => {
                        self.ask = Ask::Line;
                        self.input.clear();
                    }
                    "help" => self.help = true,
                    "dup" => self.duplicate_line(ca, cb),
                    "cutline" => self.cut_line(&ctx, ca, cb),
                    "copyline" => {
                        let (s, e) = self.line_span(ca, cb);
                        ctx.copy_text(self.text[s..e].to_string());
                        self.say(tr("Line copied"), false);
                    }
                    "up" => self.move_line(ca, cb, true),
                    "down" => self.move_line(ca, cb, false),
                    _ => {}
                }
            }
        } else if self.ask == Ask::SaveFirst {
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::NONE, Key::Y) {
                    self.ask = Ask::None;
                    self.save();
                    if !self.modified() {
                        self.closed = true;
                    }
                } else if i.consume_key(Modifiers::NONE, Key::N) {
                    self.closed = true;
                } else if i.consume_key(Modifiers::NONE, Key::Escape) {
                    self.ask = Ask::None;
                    self.say("", false);
                }
            });
        } else if self.help && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape) || i.consume_key(Modifiers::COMMAND, Key::G)) {
            self.help = false;
        }

        // a prompt or the help opened by a key of this frame takes the keys from now on
        let editing = self.ask == Ask::None && !self.help;
        let mono = FontId::monospace(13.0);
        let row_h = ui.fonts_mut(|f| f.row_height(&mono));
        // the bars at the bottom: status, then the message line
        egui::Panel::bottom("editor-message").exact_size(24.0).frame(egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| {
            self.message_line(ui, pal, ca.max(cb));
        });
        egui::Panel::bottom("editor-status").exact_size(22.0).frame(egui::Frame::NONE.fill(pal.surface2).inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| {
            let (line, col) = line_col(&self.text, ca);
            ui.horizontal(|ui| {
                let left = format!("{}{}{}", self.label, if self.modified() { " +" } else { "" }, if self.read_only { tr("  [read-only]") } else { "" });
                ui.label(RichText::new(left).font(FontId::monospace(12.5)).color(pal.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let enc = if self.crlf { "UTF-8 CRLF" } else { "UTF-8" };
                    ui.label(RichText::new(format!("{line}:{col}  │  {}  │  {enc}", self.file_type)).font(FontId::monospace(12.5)).color(pal.muted));
                });
            });
        });
        let (top, bottom) = self.changed();
        let n_lines = self.text.split('\n').count();
        egui::CentralPanel::default().frame(egui::Frame::NONE.fill(pal.bg_sunken)).show(ui, |ui| {
            let mut scroll = egui::ScrollArea::both().auto_shrink([false, false]).id_salt("editor-scroll");
            if self.scroll_to_cursor {
                let (line, _) = line_col(&self.text, self.put_cursor.map(|c| c.0).unwrap_or(ca));
                let y = (line as f32 - 5.0).max(0.0) * row_h;
                scroll = scroll.vertical_scroll_offset(y);
                self.scroll_to_cursor = false;
            }
            scroll.show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    // the gutter: a mark for changed lines, the numbers
                    let digits = n_lines.to_string().len().max(3);
                    let mut gutter = LayoutJob::default();
                    for i in 0..n_lines {
                        let changed = i >= top && i < bottom;
                        let mark = if changed { "▎" } else { " " };
                        gutter.append(mark, 0.0, TextFormat { font_id: mono.clone(), color: pal.warn, ..Default::default() });
                        let cur = line_col(&self.text, ca).0 == i + 1;
                        gutter.append(&format!("{:>digits$} \n", i + 1), 0.0, TextFormat { font_id: mono.clone(), color: if cur { pal.text } else { pal.subtle }, ..Default::default() });
                    }
                    let g = ui.painter().layout_job(gutter);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(g.size().x + 6.0, g.size().y.max(ui.available_height())), egui::Sense::hover());
                    ui.painter().rect_filled(r, 0.0, pal.surface);
                    ui.painter().galley(r.min + Vec2::new(0.0, 2.0), g, pal.subtle);
                    let plain = pal.text;
                    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, _wrap: f32| {
                        let job = self_layout(ui, text.as_str(), &mono, plain);
                        ui.fonts_mut(|f| f.layout_job(job))
                    };
                    // the colours need &mut self: worked out here, then handed to the layouter
                    let job = self.layout(&self.text.clone(), &mono, plain);
                    LAST_JOB.with(|j| *j.borrow_mut() = Some((self.text.clone(), job)));
                    let mut edit = egui::TextEdit::multiline(&mut self.text)
                        .id(id)
                        .font(mono.clone())
                        .code_editor()
                        .lock_focus(true)
                        .frame(egui::Frame::NONE)
                        .desired_width(f32::INFINITY)
                        .desired_rows(n_lines.max(30))
                        .interactive(editing)
                        .layouter(&mut layouter);
                    if self.read_only {
                        edit = edit.interactive(false);
                    }
                    let out = edit.show(ui);
                    if self.focus_once || (editing && !out.response.has_focus() && self.put_cursor.is_some()) {
                        out.response.request_focus();
                        self.focus_once = false;
                    }
                    if let Some((a, b)) = self.put_cursor.take() {
                        let mut st = out.state.clone();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(b), egui::text::CCursor::new(a))));
                        st.store(&ctx, id);
                        ctx.request_repaint();
                    }
                    if out.response.changed() {
                        // the colours of the new text come at the next frame
                        ctx.request_repaint();
                    }
                    if out.response.changed() && self.ask == Ask::None {
                        self.message = (String::new(), false);
                    }
                });
            });
        });
        if self.help {
            self.help_window(&ctx, pal);
        }
    }

    fn message_line(&mut self, ui: &mut egui::Ui, pal: &Palette, cursor: usize) {
        ui.horizontal(|ui| match self.ask {
            Ask::Find | Ask::Line => {
                ui.label(RichText::new(if self.ask == Ask::Find { tr("Find: ") } else { tr("Line: ") }).font(FontId::monospace(12.5)).color(pal.accent));
                let r = ui.add(egui::TextEdit::singleline(&mut self.input).font(FontId::monospace(12.5)).frame(egui::Frame::NONE).desired_width(ui.available_width()));
                r.request_focus();
                let (enter, esc, shift) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape), i.modifiers.shift));
                if esc {
                    self.ask = Ask::None;
                    self.put_cursor = Some((cursor, cursor));
                } else if enter {
                    let text = std::mem::take(&mut self.input);
                    let was = std::mem::replace(&mut self.ask, Ask::None);
                    if was == Ask::Find {
                        self.find = text;
                        self.find_next(cursor, shift);
                    } else {
                        match text.trim().parse::<usize>() {
                            Ok(n) => self.go_line(n),
                            Err(_) => self.say(tr("Type a line number"), true),
                        }
                    }
                    if self.put_cursor.is_none() {
                        self.put_cursor = Some((cursor, cursor));
                    }
                }
            }
            _ => {
                let (t, err) = &self.message;
                ui.label(RichText::new(t).font(FontId::monospace(12.5)).color(if *err { pal.crit } else { pal.muted }));
            }
        });
    }

    fn help_window(&mut self, ctx: &egui::Context, pal: &Palette) {
        let rows = [
            ("Ctrl+S", tr("save")),
            ("Ctrl+Q, Esc", tr("close")),
            ("Ctrl+F", tr("find")),
            ("F3, Shift+F3", tr("next, previous match")),
            ("Ctrl+L", tr("go to line")),
            ("Ctrl+Z, Ctrl+Y", tr("undo, redo")),
            ("Ctrl+C, Ctrl+X", tr("copy, cut (the line, without a selection)")),
            ("Ctrl+V", tr("paste")),
            ("Ctrl+D", tr("duplicate the line")),
            ("Ctrl+K", tr("cut the line")),
            ("Alt+↑, Alt+↓", tr("move the line")),
            ("Tab, Shift+Tab", tr("indent, unindent")),
            ("Ctrl+A", tr("select all")),
        ];
        // rynas's `.ed-help`: under the bar on the right, 10 px corners, the keys in monospace
        let frame = egui::Frame::NONE
            .fill(pal.surface2)
            .stroke(egui::Stroke::new(1.0, pal.border))
            .corner_radius(10)
            .inner_margin(egui::Margin { left: 14, right: 14, top: 10, bottom: 12 })
            .shadow(egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: Color32::from_black_alpha(90) });
        egui::Window::new(tr("Editor keys")).id(egui::Id::unique("editor-keys")).title_bar(false).frame(frame).collapsible(false).resizable(false).anchor(egui::Align2::RIGHT_TOP, [-10.0, 44.0]).show(ctx, |ui| {
            ui.label(RichText::new(tr("Editor keys")).font(crate::widgets::bold(12.5)).color(pal.text));
            ui.add_space(6.0);
            egui::Grid::new("ed-keys").num_columns(2).spacing([18.0, 4.0]).show(ui, |ui| {
                for (k, v) in rows {
                    ui.label(RichText::new(k).font(FontId::monospace(12.5)).color(pal.subtle));
                    ui.label(RichText::new(v).size(12.5).color(pal.text));
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(tr("Esc or Ctrl+G closes this")).small().color(pal.subtle));
        });
    }
}

thread_local! {
    /// The coloured layout of the text as it was before this frame's typing: the layouter
    /// takes it when the text is the same, else lays the new text out plain (one frame).
    static LAST_JOB: std::cell::RefCell<Option<(String, LayoutJob)>> = const { std::cell::RefCell::new(None) };
}

fn self_layout(_ui: &egui::Ui, text: &str, font: &FontId, plain: Color32) -> LayoutJob {
    let cached = LAST_JOB.with(|j| j.borrow().as_ref().filter(|(t, _)| t == text).map(|(_, job)| job.clone()));
    let mut job = cached.unwrap_or_else(|| LayoutJob::simple(text.to_string(), font.clone(), plain, f32::INFINITY));
    job.wrap.max_width = f32::INFINITY;
    job
}

fn char_to_byte(s: &str, c: usize) -> usize {
    s.char_indices().nth(c).map(|(i, _)| i).unwrap_or(s.len())
}

/// Line and column (from 1) of a char index.
fn line_col(text: &str, c: usize) -> (usize, usize) {
    let b = char_to_byte(text, c);
    let before = &text[..b];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map(|l| l.chars().count()).unwrap_or(0) + 1;
    (line, col)
}

/// Writes a file whole: a new copy next to it, put in its place in one step, with the old
/// one's permissions. On a server through the connection.
pub fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some((id, parts)) = crate::vfs::split(path) {
        let (name, dir) = parts.split_last().ok_or_else(|| std::io::Error::from_raw_os_error(libc::EINVAL))?;
        let mut part = dir.to_vec();
        part.push(format!(".{name}.ryfile-save"));
        return crate::vfs::with(&id, |fs| {
            let _ = fs.remove(&part, false);
            let mut w = fs.writer(&part, None)?;
            w.write_all(data)?;
            w.finish()?;
            let keep = std::cell::Cell::new(false);
            if fs.stat(&parts).is_ok() { crate::remote::replace_file(fs, &part, &parts, &keep) } else { fs.rename(&part, &parts) }
        });
    }
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mode = std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.ryfile-save-{}", std::process::id()));
    let r = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> Editor {
        Editor::new(PathBuf::from("/tmp/x.rs"), text.as_bytes().to_vec(), false, true).unwrap()
    }

    #[test]
    fn line_operations() {
        let mut e = ed("a\nb\nc");
        e.duplicate_line(2, 2);
        assert_eq!(e.text, "a\nb\nb\nc");
        let mut e = ed("a\nb\nc");
        e.move_line(2, 2, true);
        assert_eq!(e.text, "b\na\nc");
        let mut e = ed("a\nb\nc");
        e.move_line(2, 2, false);
        assert_eq!(e.text, "a\nc\nb");
        let mut e = ed("a\nb\nc");
        e.move_line(4, 4, true);
        assert_eq!(e.text, "a\nc\nb");
        let mut e = ed("a\nb");
        e.duplicate_line(2, 2);
        assert_eq!(e.text, "a\nb\nb");
    }

    #[test]
    fn changed_lines_and_crlf() {
        let mut e = ed("one\r\ntwo\r\nthree\r\n");
        assert!(e.crlf && e.text == "one\ntwo\nthree\n");
        assert_eq!(e.changed(), (0, 0));
        e.text = "one\nTWO\nthree\n".into();
        assert_eq!(e.changed(), (1, 2));
        e.text = "one\ntwo\nnew\nthree\n".into();
        assert_eq!(e.changed(), (2, 3));
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
        assert!(Editor::new(PathBuf::from("/x"), vec![0, 1, 2], false, true).is_err());
    }

    #[test]
    fn saves_in_place_keeping_the_mode() {
        use std::os::unix::fs::PermissionsExt;
        let p = std::env::temp_dir().join(format!("ryfile-ed-{}.txt", std::process::id()));
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        write_file(&p, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o640);
        std::fs::remove_file(&p).unwrap();
    }
}
