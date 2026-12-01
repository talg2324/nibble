//! Documents a reviewer sent back, in the window. A Word document (.docx) is a read-only tab of
//! its text, one line per paragraph — the lines `nib-doc` numbers — with insertions, deletions
//! and comment anchors marked; it shows its changes in CriticMarkup, accepted, or as it was
//! before them. A .docx or PDF tab can show its comments beside it; a comment clicked there is
//! jumped to.
//!
//! The document is read off the UI thread (`nib_doc`), from the bytes the tab was opened with,
//! and again when the file changes on disk (an agent replying with `nib-doc`).

use super::{App, Message, Tab};
use crate::editor_view::Mark;
use crate::media::Kind;
use helix_core::Rope;
use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Background, Border, Color, Element, Length, Task};
use nib_doc::critic::{self, Span, SpanKind};
use nib_doc::{Doc, Format, View};
use nib_editor::{Command, Document};
use nib_proto::Pos;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

const SIDEBAR_WIDTH: f32 = 300.0;

/// A tab's document as `nib_doc` reads it, and how it is shown.
pub struct Review {
    pub format: Format,
    pub doc: Arc<Doc>,
    /// A .docx: which text the tab shows.
    pub view: View,
    pub sidebar: bool,
    /// A .docx: per line of the text shown, its changes and comments (chars in the line).
    spans: Vec<Vec<Span>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Loaded(u64, Result<Arc<Doc>, String>),
    View(View),
    /// Comment `.0` (index in `Doc::comments`) clicked in the sidebar.
    Jump(usize),
}

fn read(format: Format, data: Vec<u8>) -> Result<Arc<Doc>, String> {
    std::panic::catch_unwind(|| nib_doc::read(format, data))
        .map_err(|_| "the document reader crashed on this file".to_string())?
        .map(Arc::new)
        .map_err(|e| format!("{e:#}"))
}

/// Read the document of tab `tab` in the background.
pub(super) fn load(tab: u64, format: Format, data: Vec<u8>) -> Task<Message> {
    Task::perform(async move { read(format, data) }, move |r| Message::Review(Msg::Loaded(tab, r)))
}

impl App {
    /// A Word document arrived: a read-only tab now, its text once read.
    pub(super) fn open_docx(&mut self, path: String, data: Vec<u8>, mtime_ns: u128, new_tab: bool) -> Task<Message> {
        let mut doc = Document::new_plain(Rope::from("Reading…"), Some(PathBuf::from(&path)));
        doc.read_only = true;
        doc.disk_mtime_ns = Some(mtime_ns);
        self.put_doc(doc, new_tab);
        let id = self.tabs[self.active].id;
        load(id, Format::Docx, data)
    }

    /// The file of a .docx tab changed on disk: read it again, keeping where it was being read.
    pub(super) fn reload_docx(&mut self, tab: u64, data: Vec<u8>, mtime_ns: u128) -> Task<Message> {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return Task::none() };
        t.doc.disk_mtime_ns = Some(mtime_ns);
        load(tab, Format::Docx, data)
    }

    pub(super) fn on_review(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Loaded(id, result) => {
                let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) else { return Task::none() };
                let format = if t.kind == Kind::Docx { Format::Docx } else { Format::Pdf };
                match result {
                    Ok(doc) => {
                        let (view, sidebar) = match &t.review {
                            Some(r) => (r.view, r.sidebar),
                            // Comments shown from the start when there are any.
                            None => (View::Markup, !doc.comments.is_empty()),
                        };
                        t.review = Some(Review { format, doc, view, sidebar, spans: Vec::new() });
                        if format == Format::Docx {
                            show_text(t);
                        }
                        Task::none()
                    }
                    Err(e) if format == Format::Docx => {
                        let mtime = t.doc.disk_mtime_ns;
                        let mut doc = Document::new_plain(Rope::from(format!("Could not read this Word document:\n{e}")), t.doc.path.clone());
                        doc.read_only = true;
                        doc.disk_mtime_ns = mtime;
                        t.doc = doc;
                        self.flash_warn(format!("not a readable Word document: {e}"))
                    }
                    // A PDF the review reader can't make out still shows; it just has no comments.
                    Err(_) => Task::none(),
                }
            }
            Msg::View(v) => {
                let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
                if let Some(r) = t.review.as_mut().filter(|r| r.format == Format::Docx) {
                    r.view = v;
                    show_text(t);
                }
                Task::none()
            }
            Msg::Jump(i) => self.jump_to_comment(i),
        }
    }

    pub(super) fn review_command(&mut self, c: Command) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
        let Some(r) = t.review.as_mut() else {
            return self.flash_info("comments are for Word (.docx) and PDF documents");
        };
        match c {
            Command::ToggleComments => r.sidebar = !r.sidebar,
            Command::DocView if r.format == Format::Docx => {
                let next = match r.view {
                    View::Markup => View::Accepted,
                    View::Accepted => View::Original,
                    View::Original => View::Markup,
                };
                return self.on_review(Msg::View(next));
            }
            Command::DocView => return self.flash_info("a PDF shows as it is printed"),
            _ => {}
        }
        Task::none()
    }

    fn jump_to_comment(&mut self, i: usize) -> Task<Message> {
        let Some(t) = self.tabs.get(self.active) else { return Task::none() };
        let Some(r) = &t.review else { return Task::none() };
        let Some(li) = r.doc.comments.get(i).and_then(|c| c.line) else {
            return self.flash_info("this comment is on no line");
        };
        match r.format {
            Format::Docx => {
                self.goto_in_active(Pos { line: li as u32, col: 0 });
                Task::none()
            }
            Format::Pdf => {
                let line = &r.doc.lines[li];
                let (page, y) = (line.page.unwrap_or(1) as usize - 1, line.y.map(|y| (y - 48.0).max(0.0)));
                self.pdf_go_to(page, y)
            }
        }
    }

    /// The marks of a .docx tab's changes and comments on the lines in sight.
    pub(super) fn review_marks(&self, tab: &Tab) -> Vec<Mark> {
        let Some(r) = tab.review.as_ref().filter(|r| r.format == Format::Docx) else { return Vec::new() };
        let th = &self.theme;
        let lines = tab.doc.text.len_lines();
        let (from, to) = (tab.top.min(lines), (tab.top + self.rows.max(1) + 2).min(lines).min(r.spans.len()));
        let mut out = Vec::new();
        for (li, spans) in r.spans.iter().enumerate().take(to).skip(from) {
            let start = tab.doc.text.line_to_char(li);
            for s in spans {
                let (color, strike) = match s.kind {
                    SpanKind::Ins => (Color { a: 0.22, ..th.diff_add }, false),
                    SpanKind::Del => (Color { a: 0.22, ..th.diff_del }, true),
                    SpanKind::Comment => (Color { a: 0.16, ..th.accent }, false),
                    SpanKind::Note => (Color { a: 0.10, ..th.dim }, false),
                };
                out.push(Mark { from: start + s.from, to: start + s.to, color, rows: false, strike });
            }
        }
        out
    }

    /// The comments beside a .docx or PDF tab, when shown.
    pub(super) fn review_sidebar<'a>(&'a self, tab: &'a Tab) -> Option<Element<'a, Message>> {
        let r = tab.review.as_ref().filter(|r| r.sidebar)?;
        let th = &self.theme;
        let doc = &r.doc;
        let threads: Vec<usize> = (0..doc.comments.len()).filter(|&i| doc.comments[i].parent.is_none()).collect();
        let open = threads.iter().filter(|&&i| !doc.comments[i].resolved).count();
        let head = format!(
            "{} · {open} open · {} change{}",
            match threads.len() {
                1 => "1 comment".to_string(),
                n => format!("{n} comments"),
            },
            doc.changes.len(),
            if doc.changes.len() == 1 { "" } else { "s" }
        );
        let mut list = column![text(head).size(11).color(th.dim)].spacing(8).padding([10, 10]);
        if threads.is_empty() {
            list = list.push(text("No comments.").size(12).color(th.dim));
        }
        for i in threads {
            let c = &doc.comments[i];
            let fg = if c.resolved { th.dim } else { th.foreground };
            let line = c.line.and_then(|l| doc.lines.get(l)).map(|l| format!("line {}", l.label)).unwrap_or_default();
            let state = if c.resolved { "resolved".to_string() } else { c.state.clone().map(|s| s.to_lowercase()).unwrap_or_default() };
            let mut card = column![row![
                text(c.id.clone()).size(11).color(th.accent),
                text(c.author.clone()).size(11).color(fg),
                space().width(Length::Fill),
                text(state).size(10).color(th.dim),
                text(line).size(10).color(th.dim),
            ]
            .spacing(6)]
            .spacing(4);
            if !c.anchor.is_empty() {
                card = card.push(text(format!("“{}”", clip(&c.anchor, 140))).size(11).color(th.dim));
            }
            if !c.text.is_empty() {
                card = card.push(text(c.text.clone()).size(12).color(fg));
            }
            for ri in doc.replies(i) {
                let rp = &doc.comments[ri];
                card = card.push(
                    column![
                        text(format!("↳ {} {} · {}", rp.id, rp.author, rp.date)).size(10).color(th.dim),
                        text(rp.text.clone()).size(12).color(fg),
                    ]
                    .spacing(2)
                    .padding(iced::Padding { left: 10.0, ..Default::default() }),
                );
            }
            let (bd, panel) = (th.divider, th.panel);
            list = list.push(
                button(card)
                    .on_press(Message::Review(Msg::Jump(i)))
                    .padding(8)
                    .width(Length::Fill)
                    .style(move |_, status| button::Style {
                        background: Some(Background::Color(if matches!(status, button::Status::Hovered) { panel } else { Color::TRANSPARENT })),
                        border: Border { color: bd, width: 1.0, radius: 6.0.into() },
                        ..Default::default()
                    }),
            );
        }
        Some(container(scrollable(list).height(Length::Fill)).width(SIDEBAR_WIDTH).height(Length::Fill).into())
    }

    /// The pills for a .docx / PDF tab: the .docx's view, and the comments.
    pub(super) fn review_pills<'a>(&'a self, pill: &dyn Fn(&'static str, bool, Message) -> Element<'a, Message>) -> Vec<Element<'a, Message>> {
        let Some(r) = self.tab().and_then(|t| t.review.as_ref()) else { return Vec::new() };
        let mut out = Vec::new();
        if r.format == Format::Docx {
            for (label, v) in [("Markup", View::Markup), ("Accepted", View::Accepted), ("Original", View::Original)] {
                out.push(pill(label, r.view == v, Message::Review(Msg::View(v))));
            }
        }
        out.push(pill("Comments", r.sidebar, Message::Control(Command::ToggleComments)));
        out
    }

    /// For `nib ctl state`: a document tab's review.
    pub(super) fn review_json(tab: &Tab) -> Value {
        let Some(r) = &tab.review else { return Value::Null };
        json!({
            "format": match r.format { Format::Docx => "docx", Format::Pdf => "pdf" },
            "view": match r.view { View::Markup => "markup", View::Accepted => "accepted", View::Original => "original" },
            "comments_shown": r.sidebar,
            "lines": r.doc.lines.len(),
            "comments": r.doc.comments.len(),
            "open": r.doc.comments.iter().filter(|c| c.parent.is_none() && !c.resolved).count(),
            "changes": r.doc.changes.len(),
        })
    }
}

/// Put the .docx's text, as its view says, in the tab, keeping the place it was read at.
fn show_text(t: &mut Tab) {
    let Some(r) = t.review.as_mut() else { return };
    let (text, spans) = critic::render_plain(&r.doc, r.view);
    r.spans = spans;
    let (mtime, path) = (t.doc.disk_mtime_ns, t.doc.path.clone());
    let cursor = t.doc.line_col_of(t.doc.selection.primary().head);
    let mut doc = Document::new_plain(Rope::from(text), path);
    doc.read_only = true;
    doc.disk_mtime_ns = mtime;
    let lines = doc.text.len_lines();
    let p = doc.char_at(cursor.0.min(lines.saturating_sub(1)), 0);
    doc.set_cursor(p, false);
    t.doc = doc;
    t.top = t.top.min(lines.saturating_sub(1));
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    /// A .docx with one paragraph: "Users are " + "ED" deleted + "clinicians" inserted, and a
    /// comment on the insertion.
    fn docx() -> Vec<u8> {
        use std::io::Write;
        let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        let by = r#"w:author="ada" w:date="2026-11-30T10:00:00Z""#;
        let body = format!(
            r#"<w:document {w}><w:body><w:p><w:r><w:t xml:space="preserve">Users are </w:t></w:r><w:del w:id="1" {by}><w:r><w:delText>ED</w:delText></w:r></w:del><w:commentRangeStart w:id="0"/><w:ins w:id="2" {by}><w:r><w:t>clinicians</w:t></w:r></w:ins><w:commentRangeEnd w:id="0"/></w:p><w:p><w:r><w:t>Second.</w:t></w:r></w:p></w:body></w:document>"#
        );
        let comments = format!(r#"<w:comments {w}><w:comment w:id="0" {by}><w:p><w:r><w:t>Broaden</w:t></w:r></w:p></w:comment></w:comments>"#);
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, part) in [("word/document.xml", body), ("word/comments.xml", comments)] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(part.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn a_word_document_is_its_text_with_its_changes_marked() {
        let mut a = app();
        let _ = a.open_docx("/tmp/review.docx".into(), docx(), 7, true);
        let id = a.tabs[a.active].id;
        assert!(a.tabs[a.active].doc.read_only);
        let _ = a.update(Message::Review(Msg::Loaded(id, read(Format::Docx, docx()))));
        let t = &a.tabs[a.active];
        assert_eq!(t.doc.text.to_string(), "Users are {--ED--}{=={++clinicians++}==}{>>c0 ada: Broaden<<}\nSecond.");
        assert_eq!(t.doc.disk_mtime_ns, Some(7));
        assert!(t.doc.read_only);
        let marks = a.review_marks(t);
        assert!(marks.iter().any(|m| m.strike), "the deletion is struck through");
        assert_eq!(App::review_json(t)["comments_shown"], true);

        let _ = a.update(Message::Control(Command::DocView));
        assert_eq!(a.tabs[a.active].doc.text.to_string(), "Users are clinicians\nSecond.");
        assert!(a.review_marks(&a.tabs[a.active]).is_empty());
        let _ = a.update(Message::Control(Command::DocView));
        assert_eq!(a.tabs[a.active].doc.text.to_string(), "Users are ED\nSecond.");
        let _ = a.update(Message::Control(Command::ToggleComments));
        assert_eq!(App::review_json(&a.tabs[a.active])["comments_shown"], false);
        assert!(a.review_sidebar(&a.tabs[a.active]).is_none());
    }
}
