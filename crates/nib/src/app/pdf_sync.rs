//! Source ↔ PDF jumps for compiled files: Show in PDF (Alt+click in the source) scrolls the
//! preview to the cursor's spot and marks it; ⌘/Ctrl+click in the PDF puts the cursor on the
//! line it came from. LaTeX: from `<stem>.synctex.gz` beside the PDF. Typst (and LaTeX without
//! SyncTeX): by matching words (`crate::synctex`).

use super::{async_sleep, App, Focus, Message, Pending, Tab};
use crate::pdf::{self, PdfDoc};
use crate::synctex::{self, Synctex};
use iced::widget::operation::{scroll_to, AbsoluteOffset};
use iced::Task;
use nib_proto::{Pos, Request, Response, RpcError};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long the marker of a jump stays.
const MARK: Duration = Duration::from_millis(1500);
/// Source lines around the cursor's whose words are looked for in the PDF.
const AROUND: usize = 1;
/// PDF words either side of the clicked one looked for in the source.
const PROBE: usize = 6;

/// What a `.synctex.gz` is being read for.
#[derive(Debug, Clone)]
pub enum Ask {
    /// The tab's source, line (0-based) → its PDF.
    Forward { line: usize },
    /// The PDF the tab shows, a spot on it → the source.
    Inverse { page: usize, x: f32, y: f32 },
}

fn synctex_path(pdf: &str) -> String {
    let stem = pdf.strip_suffix(".pdf").or_else(|| pdf.strip_suffix(".PDF")).unwrap_or(pdf);
    format!("{stem}.synctex.gz")
}

fn dir_of(p: &str) -> &str {
    p.rfind(['/', '\\']).map_or(".", |i| &p[..i])
}

fn ext_of(t: &Tab) -> String {
    t.doc.path.as_deref().and_then(Path::extension).and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// At most this many included files are read for one click.
const MAX_INCLUDES: usize = 200;

/// The files the open sources include, read for one ⌘/Ctrl+click in the PDF.
#[derive(Default)]
pub struct Sources {
    /// Path → text ("" when it could not be read).
    files: HashMap<String, String>,
    /// Reads still out.
    waiting: usize,
    /// The click they are for: tab, page, x, y.
    click: Option<(u64, usize, f32, f32)>,
    /// Bumped per click: replies for an earlier one are dropped.
    pub(super) gen: u64,
}

impl Sources {
    /// The included files, followed from `open` (path, text) through those already read, that
    /// are neither open nor read yet.
    fn unread<'a>(&self, open: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<String> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut queue: Vec<(String, String)> = Vec::new(); // (path, root folder)
        let mut missing = Vec::new();
        let mut open_seen = Vec::new();
        for (path, text) in open {
            seen.insert(path.to_string());
            open_seen.push((path.to_string(), text.to_string()));
        }
        for (path, text) in &open_seen {
            let root = dir_of(path).to_string();
            queue.extend(includes(path, text, &root).into_iter().map(|p| (p, root.clone())));
        }
        while let Some((path, root)) = queue.pop() {
            if seen.len() > MAX_INCLUDES || !seen.insert(path.clone()) {
                continue;
            }
            match self.files.get(&path) {
                Some(text) => queue.extend(includes(&path, text, &root).into_iter().map(|p| (p, root.clone()))),
                None => missing.push(path),
            }
        }
        missing
    }
}

/// The files `text` (at `path`) includes, as normalized paths: Typst `#include "x.typ"` relative
/// to `path`'s folder; LaTeX `\input{x}` / `\include{x}` / `\subfile{x}` relative to `root`
/// (where the main file is compiled), `.tex` added when there is no extension.
fn includes(path: &str, text: &str, root: &str) -> Vec<String> {
    let tex = !path.to_ascii_lowercase().ends_with(".typ");
    let mut out = Vec::new();
    for line in text.lines() {
        if tex {
            // Up to an unescaped `%`.
            let mut end = line.len();
            let b = line.as_bytes();
            for i in 0..b.len() {
                if b[i] == b'%' && (i == 0 || b[i - 1] != b'\\') {
                    end = i;
                    break;
                }
            }
            let mut rest = &line[..end];
            while let Some(i) = rest.find('\\') {
                rest = &rest[i + 1..];
                let Some(cmd) = ["input", "include", "subfile"].into_iter().find(|c| rest.starts_with(c) && rest[c.len()..].trim_start().starts_with('{')) else { continue };
                let arg = rest[cmd.len()..].trim_start();
                let Some(close) = arg.find('}') else { continue };
                let name = arg[1..close].trim();
                if name.is_empty() {
                    continue;
                }
                let has_ext = name.rsplit('/').next().is_some_and(|f| f.contains('.'));
                let name = if has_ext { name.to_string() } else { format!("{name}.tex") };
                out.push(join(root, &name));
            }
        } else {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            let mut rest = line;
            while let Some(i) = rest.find("#include") {
                rest = &rest[i + "#include".len()..];
                let arg = rest.trim_start();
                let Some(arg) = arg.strip_prefix('"') else { continue };
                let Some(close) = arg.find('"') else { continue };
                out.push(join(dir_of(path), &arg[..close]));
            }
        }
    }
    out
}

/// `name` from folder `dir`, normalized (absolute names kept).
fn join(dir: &str, name: &str) -> String {
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.get(1..2) == Some(":") {
        synctex::normalize(&name)
    } else {
        synctex::normalize(&format!("{dir}/{name}"))
    }
}

/// Line and column (0-based) of char `pos` in `text`.
fn line_col_in(text: &str, pos: usize) -> (usize, usize) {
    let (mut line, mut col) = (0, 0);
    for c in text.chars().take(pos) {
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

impl App {
    /// The PDF the active tab shows or compiles to, its path, and its document.
    fn sync_pdf(&self) -> Option<(String, Arc<PdfDoc>)> {
        let t = self.tab()?;
        if let Some(v) = t.media.as_ref().and_then(|m| m.pdf()) {
            return Some((t.doc.path.as_ref()?.to_string_lossy().into_owned(), v.doc.clone()));
        }
        let o = t.out.as_ref()?;
        Some((o.pdf.clone(), o.view.as_ref()?.doc.clone()))
    }

    /// Show in PDF: the cursor's spot in the compiled PDF, in the preview next to the source.
    pub(super) fn show_in_pdf(&mut self) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
        let Some(o) = t.out.as_ref() else { return self.flash_info("no compiled PDF for this file (Typst and LaTeX files have one)") };
        if o.view.is_none() {
            return self.flash_info("no PDF yet: save to compile");
        }
        // The preview, shown if it was hidden.
        t.rendered = true;
        let line = t.doc.cursor_line_col().0;
        let (tab, pdf) = (t.id, o.pdf.clone());
        if ext_of(t) == "tex" {
            return self.request(Request::ReadFile { path: synctex_path(&pdf) }, Pending::Synctex { tab, ask: Ask::Forward { line } });
        }
        self.forward_by_words(tab)
    }

    /// ⌘/Ctrl+click on the PDF at (`x`, `y`) of `page` (points): to the source.
    pub(super) fn pdf_to_source(&mut self, page: usize, x: f32, y: f32) -> Task<Message> {
        let Some((pdf, _)) = self.sync_pdf() else { return Task::none() };
        let tab = self.tab().map_or(0, |t| t.id);
        // Included files are read afresh for each click: they may have changed on disk.
        self.sync_src = Sources { gen: self.sync_src.gen + 1, ..Default::default() };
        self.request(Request::ReadFile { path: synctex_path(&pdf) }, Pending::Synctex { tab, ask: Ask::Inverse { page, x, y } })
    }

    pub(super) fn on_synctex(&mut self, tab: u64, ask: Ask, result: Result<Response, RpcError>) -> Task<Message> {
        if self.tab().map(|t| t.id) != Some(tab) {
            return Task::none();
        }
        let sync = match result {
            Ok(Response::File { data, .. }) => Synctex::parse(&data),
            _ => None,
        };
        let Some((pdf, _)) = self.sync_pdf() else { return Task::none() };
        let dir = dir_of(&pdf).to_string();
        match (ask, sync) {
            (Ask::Forward { line }, Some(s)) => {
                let Some(path) = self.tab().and_then(|t| t.doc.path.as_ref()).map(|p| p.to_string_lossy().into_owned()) else { return Task::none() };
                match s.forward(&|w| synctex::same_path(w, &path, &dir), line) {
                    Some(spot) => self.reveal_in_pdf(spot),
                    None => self.forward_by_words(tab),
                }
            }
            (Ask::Forward { .. }, None) => self.forward_by_words(tab),
            (Ask::Inverse { page, x, y }, Some(s)) => match s.inverse(page, x, y) {
                Some(spot) => {
                    let w = spot.path.replace('\\', "/");
                    let full = if w.starts_with('/') || w.get(1..2) == Some(":") { w } else { format!("{dir}/{w}") };
                    self.go_to_source(synctex::normalize(&full), spot.line, 0)
                }
                None => self.flash_info("nothing in the source for that spot"),
            },
            (Ask::Inverse { page, x, y }, None) => self.inverse_by_words(page, x, y),
        }
    }

    /// Scroll the PDF the active tab shows to `spot`, marked for a moment.
    fn reveal_in_pdf(&mut self, spot: synctex::PdfSpot) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
        let v = match t.media.as_mut() {
            Some(m) => m.pdf_mut(),
            None => t.out.as_mut().and_then(|o| o.view.as_deref_mut()),
        };
        let Some(v) = v else { return Task::none() };
        let to = v.reveal(spot.page, spot.x, spot.y);
        let unmark = Task::perform(async_sleep(MARK), |_| Message::Pdf(pdf::Msg::Unmark));
        Task::batch([scroll_to(pdf::scroll_id(), AbsoluteOffset { x: Some(to.x), y: Some(to.y) }), unmark])
    }

    /// Show in PDF without SyncTeX: the words around the cursor, found on the pages.
    fn forward_by_words(&mut self, tab: u64) -> Task<Message> {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return Task::none() };
        let Some(doc) = t.out.as_ref().and_then(|o| o.view.as_ref()).map(|v| v.doc.clone()) else { return Task::none() };
        let text = t.doc.text.slice(..);
        let head = t.doc.selection.primary().head;
        let line = text.char_to_line(head);
        let mut found = None;
        // Widen the window until it holds enough words.
        for around in [AROUND, AROUND + 2, AROUND + 5] {
            let a = line.saturating_sub(around);
            let b = (line + around + 1).min(text.len_lines());
            let (from, to) = (text.line_to_char(a), text.line_to_char(b));
            let chunk: String = text.slice(from..to).chars().collect();
            let words = synctex::words_of(&chunk);
            if words.len() < 2 && around < AROUND + 5 {
                continue;
            }
            let cursor = head - from;
            // The word the cursor is in (or the last one before it).
            let at = words.iter().rposition(|(_, o)| *o <= cursor).unwrap_or(0);
            let probe: Vec<String> = words.into_iter().map(|(w, _)| w).collect();
            found = synctex::forward_text(&probe, at, doc.all_words());
            if found.is_some() {
                break;
            }
        }
        match found {
            Some(spot) => self.reveal_in_pdf(spot),
            None => self.flash_info("couldn't find this spot in the PDF (no matching words there)"),
        }
    }

    /// ⌘/Ctrl+click without SyncTeX: the clicked word and its neighbours, found in the open
    /// sources (Typst / LaTeX tabs) and the files they `#include` / `\input` / `\include`
    /// (read through nibd first, recursively).
    fn inverse_by_words(&mut self, page: usize, x: f32, y: f32) -> Task<Message> {
        let Some((_, doc)) = self.sync_pdf() else { return Task::none() };
        let Some(words) = doc.all_words().get(page) else { return Task::none() };
        // The clicked word: the one under the pointer, else the nearest (rows count more).
        let Some(hit) = words
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let d = |w: &pdf::Word| {
                    let dx = if x < w.x { w.x - x } else if x > w.x + w.w { x - w.x - w.w } else { 0.0 };
                    let dy = if y < w.y { w.y - y } else if y > w.y + w.h { y - w.y - w.h } else { 0.0 };
                    dy * 4.0 + dx
                };
                d(a).total_cmp(&d(b))
            })
            .map(|(i, _)| i)
        else {
            return self.flash_info("no text on this page");
        };
        let lo = hit.saturating_sub(PROBE);
        let hi = (hit + PROBE + 1).min(words.len());
        let probe: Vec<String> = words[lo..hi].iter().map(|w| w.text.clone()).collect();
        let at = hit - lo;

        // The open sources, then what they include: files not yet read are read first.
        let open: Vec<(usize, String, String)> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.media.is_none() && matches!(ext_of(t).as_str(), "typ" | "tex"))
            .filter_map(|(i, t)| Some((i, synctex::normalize(&t.doc.path.as_ref()?.to_string_lossy()), t.doc.text.to_string())))
            .collect();
        let missing = self.sync_src.unread(open.iter().map(|(_, p, t)| (p.as_str(), t.as_str())));
        if !missing.is_empty() {
            let tab = self.tab().map_or(0, |t| t.id);
            self.sync_src.waiting = missing.len();
            self.sync_src.click = Some((tab, page, x, y));
            let gen = self.sync_src.gen;
            let reads: Vec<_> = missing.into_iter().map(|path| self.request(Request::ReadFile { path: path.clone() }, Pending::SyncFile { path, gen })).collect();
            return Task::batch(reads);
        }

        // The best match over them all.
        let mut best: Option<(usize, String, usize, usize)> = None; // (count, path, line, col)
        let open_paths: Vec<&str> = open.iter().map(|(_, p, _)| p.as_str()).collect();
        let read = self.sync_src.files.iter().filter(|(p, _)| !open_paths.contains(&p.as_str()));
        for (i, path, text) in open.iter().map(|(i, p, t)| (Some(*i), p, t)).chain(read.map(|(p, t)| (None, p, t))) {
            let src = synctex::words_of(text);
            if let Some((k, n)) = synctex::inverse_text(&probe, at, &src) {
                if best.as_ref().is_none_or(|b| n > b.0) {
                    let (line, col) = match i {
                        Some(i) => self.tabs[i].doc.line_col_of(src[k].1),
                        None => line_col_in(text, src[k].1),
                    };
                    best = Some((n, path.clone(), line, col));
                }
            }
        }
        let Some((_, path, line, col)) = best else {
            return self.flash_info("couldn't find this text in the open sources or the files they include");
        };
        self.go_to_source(path, line, col)
    }

    /// A file read for a ⌘/Ctrl+click in the PDF: kept; the click is tried again once the last
    /// one is in.
    pub(super) fn on_sync_file(&mut self, path: String, gen: u64, result: Result<Response, RpcError>) -> Task<Message> {
        if gen != self.sync_src.gen {
            return Task::none();
        }
        let text = match result {
            Ok(Response::File { data, .. }) => String::from_utf8_lossy(&data).into_owned(),
            _ => String::new(),
        };
        self.sync_src.files.insert(path, text);
        self.sync_src.waiting = self.sync_src.waiting.saturating_sub(1);
        if self.sync_src.waiting > 0 {
            return Task::none();
        }
        let Some((tab, page, x, y)) = self.sync_src.click.take() else { return Task::none() };
        if self.tab().map(|t| t.id) != Some(tab) {
            return Task::none();
        }
        self.inverse_by_words(page, x, y)
    }

    /// The cursor to (`line`, `col`) of `path`: in this tab when it is that file, else opened.
    fn go_to_source(&mut self, path: String, line: usize, col: usize) -> Task<Message> {
        let here = self.tabs.get(self.active).is_some_and(|t| t.doc.path.as_deref().is_some_and(|p| synctex::normalize(&p.to_string_lossy()) == path));
        if here {
            let t = &mut self.tabs[self.active];
            let p = t.doc.char_at(line, col);
            t.doc.set_cursor(p, false);
            self.focus = Focus::Main;
            self.follow_cursor();
            return Task::none();
        }
        self.open_path_at(path, true, Some(Pos { line: line as u32, col: col as u32 }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_synctex_file_sits_beside_the_pdf() {
        assert_eq!(synctex_path("/d/out/paper.pdf"), "/d/out/paper.synctex.gz");
        assert_eq!(dir_of("/d/out/paper.pdf"), "/d/out");
    }
    #[test]
    fn included_files_are_found_relative_to_the_right_folder() {
        let typ = "#import \"x.typ\": *\n#include \"chapters/intro.typ\"\n// #include \"old.typ\"\n  #include  \"../b.typ\"\n";
        assert_eq!(includes("/p/main.typ", typ, "/p"), ["/p/chapters/intro.typ", "/b.typ"]);
        let tex = "\\input{sections/one}\\include{two.tex} % \\input{gone}\n\\subfile{a/b}\\inputenc 50\\% \\input{c}\n";
        assert_eq!(includes("/p/sec/x.tex", tex, "/p"), ["/p/sections/one.tex", "/p/two.tex", "/p/a/b.tex", "/p/c.tex"]);
        assert_eq!(line_col_in("ab\ncd\nef", 4), (1, 1));
    }

    #[test]
    fn unread_includes_are_followed_through_what_was_read() {
        let mut s = Sources::default();
        assert_eq!(s.unread([("/p/main.typ", "#include \"a.typ\"")].into_iter()), ["/p/a.typ"]);
        s.files.insert("/p/a.typ".into(), "#include \"b.typ\"\n#include \"main.typ\"".into());
        assert_eq!(s.unread([("/p/main.typ", "#include \"a.typ\"")].into_iter()), ["/p/b.typ"]);
        s.files.insert("/p/b.typ".into(), String::new());
        assert!(s.unread([("/p/main.typ", "#include \"a.typ\"")].into_iter()).is_empty());
    }
}
