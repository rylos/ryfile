//! The actions of the context menu rows rynas has (menus.js) that need more than one call:
//! open in the other pane, compute the size of folders, choose the folder of a copy, copy
//! the folder's path; and the labels with counts ("Paste (3)", "Extract to «x»").

use crate::app::{App, Dialog};
use crate::i18n::trf;
use crate::jobs::Op;
use crate::pane::Loc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

impl App {
    /// The folder `path` in the other pane of the tab.
    pub fn open_in_other_pane(&mut self, path: PathBuf) {
        let ctx = self.ctx.clone();
        let tab = self.tab_mut();
        if tab.panes.len() < 2 {
            return;
        }
        let other = 1 - tab.focus.min(1);
        tab.panes[other].go(Loc::Dir(path), &ctx);
        tab.focus = other;
    }

    /// The size of the folders (and files) of `paths`, counted in the info panel: one
    /// folder's next to its facts, several items' as their total.
    pub fn compute_size_of(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.cfg.info_panel = true;
        let ctx = self.ctx.clone();
        if paths.len() == 1 {
            let path = paths[0].clone();
            let mime = crate::open::mime_of(&path, true);
            self.info = Default::default();
            self.info.path = Some(path);
            self.info.mime = mime;
        } else {
            self.info = Default::default();
            self.info.sel_key = crate::info::selection_key(self.pane());
        }
        self.info.compute_size(paths, &ctx);
    }

    /// Copy (or move) the selection to a folder typed in a dialog, even with a second pane open.
    pub fn choose_folder(&mut self, op: Op) {
        let paths = self.pane().targets();
        if paths.is_empty() {
            return;
        }
        let dest = self.other_pane_dir().or_else(|| self.pane().dir().map(Path::to_path_buf)).map(|p| crate::vfs::display(&p)).unwrap_or_default();
        self.dialog = Dialog::CopyTo { op, paths, dest, verify: false, fresh: true };
    }

    /// The path of the folder shown, as text on the clipboard.
    pub fn copy_folder_path(&mut self) {
        let Some(d) = self.pane().dir().map(Path::to_path_buf) else { return };
        let text = crate::vfs::display(&d);
        self.ctx.copy_text(text.clone());
        crate::clip::offer_text(text);
        self.toast(trf("Copied {} as text", &[&crate::app::plural(1, "path", "paths")]), false);
    }

    /// The labels of the context menu rows that carry a value, by the row's English name
    /// (the name keeps the row's icon and colour): what the clipboard holds, the folder an
    /// archive is extracted into.
    pub fn menu_labels(&self, single_archive: Option<&str>) -> HashMap<&'static str, String> {
        let mut out = HashMap::new();
        if let Some(c) = &self.clip {
            let n = c.paths.len();
            if c.cut {
                out.insert("Paste", trf("Paste (move {})", &[&n]));
                out.insert("Paste with verification", trf("Paste with verification (move {})", &[&n]));
            } else {
                out.insert("Paste", trf("Paste ({})", &[&n]));
                out.insert("Paste with verification", trf("Paste with verification ({})", &[&n]));
            }
        }
        if let Some(name) = single_archive {
            out.insert("Extract to folder", trf("Extract to “{}”", &[&crate::fsx::split_ext(name).0]));
        }
        out
    }
}
