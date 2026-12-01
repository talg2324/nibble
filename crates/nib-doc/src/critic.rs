//! A document as text: CriticMarkup for its changes and comments (`{++ ++}`, `{-- --}`,
//! `{~~old~>new~~}`, `{== ==}{>> <<}`), or the text with every change accepted, or as it was
//! before any.

use crate::model::{ChangeKind, Doc, Seg};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum View {
    /// Changes and comments in CriticMarkup.
    #[default]
    Markup,
    /// Every change accepted; no comments.
    Accepted,
    /// As it was before any change; no comments.
    Original,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Ins,
    Del,
    /// A comment's anchor, and its note.
    Comment,
    /// A change with no text (formatting, a paragraph break).
    Note,
}

/// A stretch of a rendered line, in chars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub from: usize,
    pub to: usize,
    pub kind: SpanKind,
    /// The comment or change it belongs to (index in `Doc::comments` / `Doc::changes`).
    pub index: usize,
}

/// Line `li` as text, and where its changes and comments are in it.
pub fn render_line(doc: &Doc, li: usize, view: View) -> (String, Vec<Span>) {
    let mut out = Out::default();
    let segs = &doc.lines[li].segs;
    let mut i = 0;
    while i < segs.len() {
        match (&segs[i], view) {
            (Seg::Text(t), _) => out.push(t),
            (Seg::Ins(_, t), View::Accepted) | (Seg::Del(_, t), View::Original) => out.push(t),
            (Seg::Ins(..) | Seg::Del(..) | Seg::Note(_) | Seg::Start(_) | Seg::End(_), View::Accepted | View::Original) => {}
            (Seg::Del(c, old), View::Markup) => {
                if let Some(Seg::Ins(c2, new)) = segs.get(i + 1).filter(|s| matches!(s, Seg::Ins(c2, _) if c2 == c)) {
                    out.push("{~~");
                    let d = out.len();
                    out.push(old);
                    out.span(d, SpanKind::Del, *c);
                    out.push("~>");
                    let n = out.len();
                    out.push(new);
                    out.span(n, SpanKind::Ins, *c2);
                    out.push("~~}");
                    i += 2;
                    continue;
                }
                let from = out.len();
                out.push("{--");
                out.push(old);
                out.push("--}");
                out.span(from, SpanKind::Del, *c);
            }
            (Seg::Ins(c, t), View::Markup) => {
                let from = out.len();
                out.push("{++");
                out.push(t);
                out.push("++}");
                out.span(from, SpanKind::Ins, *c);
            }
            (Seg::Note(c), View::Markup) => {
                let ch = &doc.changes[*c];
                let from = out.len();
                match ch.kind {
                    ChangeKind::BreakDelete => {
                        out.push("{--¶--}");
                        out.span(from, SpanKind::Del, *c);
                    }
                    ChangeKind::BreakInsert => {
                        out.push("{++¶++}");
                        out.span(from, SpanKind::Ins, *c);
                    }
                    _ => {
                        out.push(&format!("{{>>{} {}: {}<<}}", ch.id, ch.author, ch.kind.name()));
                        out.span(from, SpanKind::Note, *c);
                    }
                }
            }
            (Seg::Start(c), View::Markup) => {
                if doc.comments[*c].parent.is_none() {
                    // An anchor with no text: the note alone, at the End.
                    if !matches!(segs.get(i + 1), Some(Seg::End(e)) if e == c) {
                        out.open.push((*c, out.len()));
                        out.push("{==");
                    }
                }
            }
            (Seg::End(c), View::Markup) => {
                if doc.comments[*c].parent.is_none() {
                    let from = match out.open.iter().position(|(o, _)| o == c) {
                        Some(k) => {
                            out.push("==}");
                            out.open.remove(k).1
                        }
                        // Opened on an earlier line, or a point comment.
                        None => {
                            let was = out.len();
                            if !matches!(i.checked_sub(1).and_then(|p| segs.get(p)), Some(Seg::Start(s)) if s == c) {
                                out.text.insert_str(0, "{==");
                                out.chars += 3;
                                for s in &mut out.spans {
                                    s.from += 3;
                                    s.to += 3;
                                }
                                out.push("==}");
                                0
                            } else {
                                was
                            }
                        }
                    };
                    out.push(&note(doc, *c));
                    out.span(from, SpanKind::Comment, *c);
                }
            }
        }
        i += 1;
    }
    // Anchors that go on past this line: closed here, opened again on the line they end on.
    while let Some((c, from)) = out.open.pop() {
        out.push("==}");
        let to = out.len();
        out.spans.push(Span { from, to, kind: SpanKind::Comment, index: c });
    }
    out.spans.sort_by_key(|s| (s.from, s.to));
    (out.text, out.spans)
}

/// `{>>c3 ada: text | c4 tidepool: reply<<}`
pub fn note(doc: &Doc, c: usize) -> String {
    let mut parts = vec![one(doc, c)];
    parts.extend(doc.replies(c).into_iter().map(|r| one(doc, r)));
    format!("{{>>{}<<}}", parts.join(" | "))
}

fn one(doc: &Doc, c: usize) -> String {
    let cm = &doc.comments[c];
    let mut who = format!("{} {}", cm.id, cm.author);
    if cm.resolved {
        who.push_str(" (resolved)");
    } else if let Some(s) = &cm.state {
        who.push_str(&format!(" ({})", s.to_lowercase()));
    }
    let text = cm.text.replace('\n', " / ");
    if text.is_empty() {
        who
    } else {
        format!("{who}: {text}")
    }
}

/// Every line, numbered: `  42  text`. `range`: indices into `Doc::lines`.
pub fn render_text(doc: &Doc, view: View, range: std::ops::Range<usize>) -> String {
    let width = doc.lines.iter().map(|l| l.label.len()).max().unwrap_or(1);
    let mut out = String::new();
    for li in range {
        let line = &doc.lines[li];
        let (text, _) = render_line(doc, li, view);
        let part = line.part.as_ref().map(|p| format!("[{p}] ")).unwrap_or_default();
        let body = format!("{part}{text}");
        out.push_str(format!("{:>width$}  {}", line.label, body).trim_end());
        out.push('\n');
    }
    out
}

/// The document's text alone, one line per line (what the window's tab shows), and the spans
/// of each line.
pub fn render_plain(doc: &Doc, view: View) -> (String, Vec<Vec<Span>>) {
    let mut text = String::new();
    let mut spans = Vec::with_capacity(doc.lines.len());
    for li in 0..doc.lines.len() {
        let line = &doc.lines[li];
        let part = line.part.as_ref().map(|p| format!("[{p}] ")).unwrap_or_default();
        let (t, mut s) = render_line(doc, li, view);
        let shift = part.chars().count();
        for sp in &mut s {
            sp.from += shift;
            sp.to += shift;
        }
        if li > 0 {
            text.push('\n');
        }
        text.push_str(&part);
        text.push_str(&t);
        spans.push(s);
    }
    (text, spans)
}

#[derive(Default)]
struct Out {
    text: String,
    chars: usize,
    spans: Vec<Span>,
    /// Comments opened on this line: (comment, char offset of `{==`).
    open: Vec<(usize, usize)>,
}

impl Out {
    fn push(&mut self, s: &str) {
        self.text.push_str(s);
        self.chars += s.chars().count();
    }

    fn len(&self) -> usize {
        self.chars
    }

    fn span(&mut self, from: usize, kind: SpanKind, index: usize) {
        self.spans.push(Span { from, to: self.chars, kind, index });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Change, Comment, Key, Line};

    fn change(kind: ChangeKind) -> Change {
        Change { id: String::new(), kind, author: "ada".into(), date: String::new(), old: String::new(), new: String::new(), line: None, state: None, keys: vec![Key::None] }
    }

    #[test]
    fn markup_accepted_original() {
        let mut doc = Doc { changes: vec![change(ChangeKind::Replace), change(ChangeKind::Insert)], ..Default::default() };
        doc.comments = vec![
            Comment { id: "c1".into(), author: "ada".into(), text: "broaden".into(), ..Default::default() },
            Comment { id: "c2".into(), author: "tidepool".into(), text: "agreed".into(), parent: Some(0), ..Default::default() },
        ];
        doc.lines = vec![Line {
            label: "1".into(),
            segs: vec![
                Seg::Text("Users are ".into()),
                Seg::Start(0),
                Seg::Start(1),
                Seg::Del(0, "ED physicians".into()),
                Seg::Ins(0, "clinicians".into()),
                Seg::End(0),
                Seg::End(1),
                Seg::Ins(1, ", always".into()),
                Seg::Text(".".into()),
            ],
            ..Default::default()
        }];
        doc.finish();
        let (m, spans) = render_line(&doc, 0, View::Markup);
        assert_eq!(m, "Users are {=={~~ED physicians~>clinicians~~}==}{>>c1 ada: broaden | c2 tidepool: agreed<<}{++, always++}.");
        assert_eq!(spans.iter().filter(|s| s.kind == SpanKind::Comment).count(), 1);
        assert_eq!(render_line(&doc, 0, View::Accepted).0, "Users are clinicians, always.");
        assert_eq!(render_line(&doc, 0, View::Original).0, "Users are ED physicians.");
        assert_eq!(doc.comments[0].anchor, "clinicians");
        assert_eq!(doc.changes[0].id, "t1x");
    }
}
