//! Reading a .docx: its paragraphs as numbered lines (table rows as one line each, footnotes,
//! endnotes, headers and footers after the body), with Word's tracked changes and comment
//! anchors inside them, and its comments with their replies and resolved state.
//!
//! Ids stay put while the file changes: a comment is `c` + its `w:id`, a change `t` + the
//! `w:id` of its first element. A change is found again for writing by its place among the
//! part's tracked-change elements (`tracked`).

use crate::model::{squash, Change, ChangeKind, Comment, Doc, Key, Line, Seg};
use crate::package::Package;
use crate::xml::{unescape, Elem, Node, Tree};
use anyhow::{Context, Result};
use std::collections::{BTreeSet, HashMap};

/// The elements that are tracked changes, counted in pre-order to find one again.
pub(crate) const TRACKED: [&str; 6] = ["w:ins", "w:del", "w:moveFrom", "w:moveTo", "w:rPrChange", "w:pPrChange"];

pub fn read(data: Vec<u8>) -> Result<Doc> {
    let pkg = Package::open(data)?;
    read_package(&pkg)
}

pub(crate) fn read_package(pkg: &Package) -> Result<Doc> {
    let mut w = Walk::default();
    w.read_comments(pkg)?;
    let body = parse(pkg, "word/document.xml")?.context("no word/document.xml")?;
    w.part("word/document.xml", &body, None, true);
    if let Some(t) = parse(pkg, "word/footnotes.xml")? {
        w.notes("word/footnotes.xml", &t, "w:footnote", "footnote");
    }
    if let Some(t) = parse(pkg, "word/endnotes.xml")? {
        w.notes("word/endnotes.xml", &t, "w:endnote", "endnote");
    }
    let mut hf: Vec<String> = pkg
        .names()
        .filter(|n| n.starts_with("word/header") || n.starts_with("word/footer"))
        .filter(|n| n.ends_with(".xml") && !n[5..].contains('/'))
        .map(String::from)
        .collect();
    hf.sort_by_key(|n| (n.starts_with("word/footer"), n.len(), n.clone()));
    for name in hf {
        if let Some(t) = parse(pkg, &name)? {
            let label = if name.starts_with("word/header") { "header" } else { "footer" };
            w.part(&name, &t, Some(label.to_string()), false);
        }
    }
    let mut doc = w.doc;
    doc.finish();
    info(pkg, &mut doc)?;
    Ok(doc)
}

pub(crate) fn parse(pkg: &Package, name: &str) -> Result<Option<Tree>> {
    match pkg.get(name)? {
        Some(d) => Ok(Some(Tree::parse(&d).with_context(|| format!("reading {name}"))?)),
        None => Ok(None),
    }
}

/// The places of a part's elements in pre-order, by address: among the tracked-change elements
/// (first map), and among all (second).
fn ordinals(root: &Elem) -> (HashMap<usize, usize>, HashMap<usize, usize>) {
    fn go(e: &Elem, tracked: &mut HashMap<usize, usize>, all: &mut HashMap<usize, usize>) {
        let addr = e as *const Elem as usize;
        if TRACKED.contains(&e.name.as_str()) {
            tracked.insert(addr, tracked.len());
        }
        all.insert(addr, all.len());
        for c in e.elems() {
            go(c, tracked, all);
        }
    }
    let (mut tracked, mut all) = (HashMap::new(), HashMap::new());
    go(root, &mut tracked, &mut all);
    (tracked, all)
}

/// `2026-11-30T10:21:00Z` → `2026-11-30 10:21`.
pub(crate) fn short_date(d: &str) -> String {
    let d = d.trim_end_matches('Z');
    match d.split_once('T') {
        Some((day, time)) => format!("{day} {}", time.get(..5).unwrap_or(time)),
        None => d.to_string(),
    }
}

#[derive(Default)]
struct Walk {
    doc: Doc,
    ords: HashMap<usize, usize>,
    all: HashMap<usize, usize>,
    part: String,
    /// The element the line being read is (a paragraph, a table row).
    line_at: Key,
    line_part: Option<String>,
    keep_empty: bool,
    cur: Vec<Seg>,
    para_depth: usize,
    row_depth: usize,
    /// A nested paragraph (in a table cell, a text box) needs ` / ` before it.
    need_sep: bool,
    first_cell: bool,
    /// The insertion / deletion being read: (change, is a deletion).
    ctx: Vec<(usize, bool)>,
    /// Notes for the end of the paragraph (its break inserted / deleted).
    pending: Vec<usize>,
    comment_ids: HashMap<String, usize>,
    started: BTreeSet<usize>,
}

impl Walk {
    fn read_comments(&mut self, pkg: &Package) -> Result<()> {
        let Some(t) = parse(pkg, "word/comments.xml")? else { return Ok(()) };
        let Some(root) = t.root() else { return Ok(()) };
        let mut by_para: HashMap<String, usize> = HashMap::new();
        for c in root.elems().filter(|e| e.name == "w:comment") {
            let id = c.attr("w:id").unwrap_or("").to_string();
            let paras: Vec<&Elem> = c.elems().filter(|e| e.name == "w:p").collect();
            let text = paras.iter().map(|p| squash(&p.text_of(&["w:t"]))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
            let i = self.doc.comments.len();
            if let Some(pid) = paras.last().and_then(|p| p.attr("w14:paraId")) {
                by_para.insert(pid.to_string(), i);
            }
            self.comment_ids.insert(id.clone(), i);
            self.doc.comments.push(Comment {
                id: format!("c{id}"),
                author: c.attr("w:author").unwrap_or("").to_string(),
                date: short_date(c.attr("w:date").unwrap_or("")),
                text,
                key: Key::DocxComment(id),
                ..Default::default()
            });
        }
        if let Some(t) = parse(pkg, "word/commentsExtended.xml")? {
            for ex in t.root().into_iter().flat_map(|r| r.elems()).filter(|e| e.name == "w15:commentEx") {
                let Some(&i) = ex.attr("w15:paraId").and_then(|p| by_para.get(p)) else { continue };
                if ex.attr("w15:done") == Some("1") {
                    self.doc.comments[i].resolved = true;
                }
                if let Some(&p) = ex.attr("w15:paraIdParent").and_then(|p| by_para.get(p)) {
                    if p != i {
                        self.doc.comments[i].parent = Some(p);
                    }
                }
            }
        }
        // A thread is resolved as a whole.
        for i in 0..self.doc.comments.len() {
            let r = self.doc.root_of(i);
            if self.doc.comments[r].resolved {
                self.doc.comments[i].resolved = true;
            }
        }
        Ok(())
    }

    fn part(&mut self, name: &str, tree: &Tree, label: Option<String>, keep_empty: bool) {
        let Some(root) = tree.root() else { return };
        (self.ords, self.all) = ordinals(root);
        self.part = name.to_string();
        self.line_part = label;
        self.keep_empty = keep_empty;
        self.walk(root);
        if !self.cur.is_empty() || !self.pending.is_empty() {
            self.flush();
        }
    }

    fn notes(&mut self, name: &str, tree: &Tree, tag: &str, label: &str) {
        let Some(root) = tree.root() else { return };
        (self.ords, self.all) = ordinals(root);
        self.part = name.to_string();
        self.keep_empty = false;
        for n in root.elems().filter(|e| e.name == tag) {
            if matches!(n.attr("w:type"), Some("separator" | "continuationSeparator" | "continuationNotice")) {
                continue;
            }
            self.line_part = Some(format!("{label} {}", n.attr("w:id").unwrap_or("?")));
            self.walk(n);
            self.flush();
        }
    }

    fn change(&mut self, kind: ChangeKind, e: &Elem) -> usize {
        let ord = self.ords.get(&(e as *const Elem as usize)).copied().unwrap_or(usize::MAX);
        let main = self.part == "word/document.xml";
        let id = match e.attr("w:id") {
            Some(id) if main => format!("t{id}"),
            Some(id) => format!("t{id}{}", part_tag(&self.part)),
            None => String::new(),
        };
        self.doc.changes.push(Change {
            id,
            kind,
            author: e.attr("w:author").unwrap_or("").to_string(),
            date: short_date(e.attr("w:date").unwrap_or("")),
            old: String::new(),
            new: String::new(),
            line: None,
            state: None,
            keys: vec![Key::DocxElem(self.part.clone(), ord)],
        });
        self.doc.changes.len() - 1
    }

    fn text(&mut self, t: &str) {
        if t.is_empty() {
            return;
        }
        let seg = match self.ctx.last() {
            Some(&(c, false)) => Seg::Ins(c, t.to_string()),
            Some(&(c, true)) => Seg::Del(c, t.to_string()),
            None => Seg::Text(t.to_string()),
        };
        match (self.cur.last_mut(), seg) {
            (Some(Seg::Text(a)), Seg::Text(b)) => a.push_str(&b),
            (Some(Seg::Ins(c1, a)), Seg::Ins(c2, b)) if *c1 == c2 => a.push_str(&b),
            (Some(Seg::Del(c1, a)), Seg::Del(c2, b)) if *c1 == c2 => a.push_str(&b),
            (_, seg) => self.cur.push(seg),
        }
    }

    fn plain(&mut self, t: &str) {
        let ctx = std::mem::take(&mut self.ctx);
        self.text(t);
        self.ctx = ctx;
    }

    fn flush(&mut self) {
        let mut segs = std::mem::take(&mut self.cur);
        segs.extend(self.pending.drain(..).map(Seg::Note));
        let empty = segs.iter().all(|s| matches!(s, Seg::Text(t) if t.trim().is_empty()));
        if empty && (!self.keep_empty || self.line_part.is_some()) {
            return;
        }
        self.merge(&mut segs);
        let label = (self.doc.lines.len() + 1).to_string();
        let at = std::mem::take(&mut self.line_at);
        self.doc.lines.push(Line { label, page: None, part: self.line_part.clone(), y: None, segs, at });
    }

    /// Next to each other, from one author: insertions are one change, deletions too, and a
    /// deletion then an insertion is a replacement. Then each change's text.
    fn merge(&mut self, segs: &mut Vec<Seg>) {
        let ch = &mut self.doc.changes;
        let mut i = 1;
        while i < segs.len() {
            let (a, b) = (&segs[i - 1], &segs[i]);
            let same = |x: usize, y: usize, ch: &Vec<Change>| x != y && ch[x].author == ch[y].author;
            match (a, b) {
                (Seg::Ins(x, _), Seg::Ins(y, _)) | (Seg::Del(x, _), Seg::Del(y, _)) if same(*x, *y, ch) && ch[*x].kind == ch[*y].kind => {
                    let (x, y) = (*x, *y);
                    let keys = std::mem::take(&mut ch[y].keys);
                    ch[x].keys.extend(keys);
                    let (Seg::Ins(_, t) | Seg::Del(_, t)) = segs.remove(i) else { unreachable!() };
                    if let Seg::Ins(_, s) | Seg::Del(_, s) = &mut segs[i - 1] {
                        s.push_str(&t);
                    }
                    let _ = x;
                    continue;
                }
                (Seg::Del(x, _), Seg::Ins(y, _)) if same(*x, *y, ch) && ch[*x].kind == ChangeKind::Delete && ch[*y].kind == ChangeKind::Insert => {
                    let (x, y) = (*x, *y);
                    let keys = std::mem::take(&mut ch[y].keys);
                    ch[x].keys.extend(keys);
                    ch[x].kind = ChangeKind::Replace;
                    if let Seg::Ins(c, _) = &mut segs[i] {
                        *c = x;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        for s in segs.iter() {
            match s {
                Seg::Ins(c, t) => ch[*c].new.push_str(t),
                Seg::Del(c, t) => ch[*c].old.push_str(t),
                _ => {}
            }
        }
    }

    fn walk(&mut self, e: &Elem) {
        match e.name.as_str() {
            "w:p" => {
                let nested = self.para_depth > 0 || self.row_depth > 0;
                if nested && self.need_sep {
                    self.plain(" / ");
                }
                if !nested {
                    self.line_at = self.here(e);
                }
                self.para_depth += 1;
                self.kids(e);
                self.para_depth -= 1;
                if nested {
                    self.need_sep = true;
                } else {
                    self.flush();
                }
            }
            "w:pPr" => {
                for c in e.elems() {
                    match c.name.as_str() {
                        "w:rPr" => {
                            for m in c.elems() {
                                let kind = match m.name.as_str() {
                                    "w:ins" => ChangeKind::BreakInsert,
                                    "w:del" => ChangeKind::BreakDelete,
                                    _ => continue,
                                };
                                let n = self.change(kind, m);
                                self.pending.push(n);
                            }
                        }
                        "w:pPrChange" => {
                            let n = self.change(ChangeKind::ParagraphFormat, c);
                            self.cur.push(Seg::Note(n));
                        }
                        _ => {}
                    }
                }
            }
            "w:tr" => {
                if self.row_depth == 0 {
                    self.line_at = self.here(e);
                }
                self.row_depth += 1;
                let first = std::mem::replace(&mut self.first_cell, true);
                self.kids(e);
                self.first_cell = first;
                self.row_depth -= 1;
                if self.row_depth == 0 {
                    self.flush();
                }
            }
            "w:trPr" => {
                for m in e.elems() {
                    let kind = match m.name.as_str() {
                        "w:ins" => ChangeKind::RowInsert,
                        "w:del" => ChangeKind::RowDelete,
                        _ => continue,
                    };
                    let n = self.change(kind, m);
                    self.cur.push(Seg::Note(n));
                }
            }
            "w:tc" => {
                if self.row_depth == 1 {
                    if !self.first_cell {
                        self.plain(" | ");
                    }
                    self.first_cell = false;
                    self.need_sep = false;
                }
                self.kids(e);
            }
            "w:ins" | "w:moveTo" | "w:del" | "w:moveFrom" => {
                if e.children.is_empty() {
                    return;
                }
                let (kind, del) = match e.name.as_str() {
                    "w:ins" => (ChangeKind::Insert, false),
                    "w:moveTo" => (ChangeKind::MoveTo, false),
                    "w:del" => (ChangeKind::Delete, true),
                    _ => (ChangeKind::MoveFrom, true),
                };
                let n = self.change(kind, e);
                self.ctx.push((n, del));
                self.kids(e);
                self.ctx.pop();
            }
            "w:r" => {
                let fmt = e.child("w:rPr").and_then(|p| p.child("w:rPrChange")).map(|c| self.change(ChangeKind::Format, c));
                for c in e.elems() {
                    match c.name.as_str() {
                        "w:rPr" => {}
                        "w:tab" | "w:ptab" => self.text("\t"),
                        "w:br" | "w:cr" => self.text(" "),
                        "w:noBreakHyphen" => self.text("-"),
                        _ => self.walk(c),
                    }
                }
                if let Some(n) = fmt {
                    self.doc.changes[n].new = squash(&e.text_of(&["w:t"]));
                    self.cur.push(Seg::Note(n));
                }
            }
            "w:t" | "w:delText" => {
                let mut t = String::new();
                for n in &e.children {
                    if let Node::Text(raw) = n {
                        t.push_str(&unescape(raw));
                    }
                }
                self.text(&t);
            }
            "w:instrText" | "w:delInstrText" | "w:rPr" | "w:sectPr" | "w:tblPr" | "w:tblGrid" | "w:tcPr" | "w:rPrChange" => {}
            "mc:AlternateContent" => {
                // The same content twice (new form, then the old one): read the first.
                if let Some(c) = e.elems().next() {
                    self.walk(c);
                }
            }
            "w:drawing" | "w:pict" | "w:object" => {
                if let Some(t) = e.find("w:txbxContent") {
                    self.need_sep = !self.cur.is_empty();
                    self.walk(t);
                } else {
                    self.text("[image]");
                }
            }
            "w:commentRangeStart" => {
                if let Some(&c) = e.attr("w:id").and_then(|id| self.comment_ids.get(id)) {
                    self.started.insert(c);
                    self.cur.push(Seg::Start(c));
                }
            }
            "w:commentRangeEnd" => {
                if let Some(&c) = e.attr("w:id").and_then(|id| self.comment_ids.get(id)) {
                    self.cur.push(Seg::End(c));
                }
            }
            "w:commentReference" => {
                if let Some(&c) = e.attr("w:id").and_then(|id| self.comment_ids.get(id)) {
                    if self.started.insert(c) {
                        self.cur.push(Seg::Start(c));
                        self.cur.push(Seg::End(c));
                    }
                }
            }
            "w:footnoteReference" => {
                let id = e.attr("w:id").unwrap_or("?").to_string();
                self.text(&format!("[^{id}]"));
            }
            "w:endnoteReference" => {
                let id = e.attr("w:id").unwrap_or("?").to_string();
                self.text(&format!("[^e{id}]"));
            }
            _ => self.kids(e),
        }
    }

    fn here(&self, e: &Elem) -> Key {
        match self.all.get(&(e as *const Elem as usize)) {
            Some(&n) => Key::DocxNode(self.part.clone(), n),
            None => Key::None,
        }
    }

    fn kids(&mut self, e: &Elem) {
        for c in e.elems() {
            self.walk(c);
        }
    }
}

/// `word/footnotes.xml` → `fn`: changes outside the body carry where they are in their id.
fn part_tag(part: &str) -> String {
    let base = part.trim_start_matches("word/").trim_end_matches(".xml");
    match base {
        "footnotes" => "fn".into(),
        "endnotes" => "en".into(),
        _ => base.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().replace("header", "h").replace("footer", "f"),
    }
}

fn info(pkg: &Package, doc: &mut Doc) -> Result<()> {
    let body = doc.lines.iter().filter(|l| l.part.is_none()).count();
    let mut info = vec![("format".to_string(), "Word (.docx)".to_string()), ("lines".into(), format!("{} ({body} in the body)", doc.lines.len()))];
    if let Some(t) = parse(pkg, "docProps/core.xml")? {
        if let Some(root) = t.root() {
            for (tag, name) in [("dc:title", "title"), ("dc:creator", "created by"), ("cp:lastModifiedBy", "last saved by"), ("dcterms:created", "created"), ("dcterms:modified", "modified")] {
                if let Some(e) = root.child(tag) {
                    let v = e.children.iter().filter_map(|n| if let Node::Text(t) = n { Some(unescape(t)) } else { None }).collect::<String>();
                    if !v.trim().is_empty() {
                        let v = if name == "created" || name == "modified" { short_date(v.trim()) } else { v.trim().to_string() };
                        info.push((name.into(), v));
                    }
                }
            }
        }
    }
    let threads = doc.comments.iter().filter(|c| c.parent.is_none()).count();
    let open = doc.comments.iter().filter(|c| c.parent.is_none() && !c.resolved).count();
    info.push(("comments".into(), format!("{} in {threads} threads ({open} open)", doc.comments.len())));
    info.push(("changes".into(), doc.changes.len().to_string()));
    let mut authors: BTreeSet<&str> = BTreeSet::new();
    authors.extend(doc.comments.iter().map(|c| c.author.as_str()));
    authors.extend(doc.changes.iter().map(|c| c.author.as_str()));
    authors.remove("");
    if !authors.is_empty() {
        info.push(("reviewers".into(), authors.into_iter().collect::<Vec<_>>().join(", ")));
    }
    doc.info = info;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::critic::{render_text, View};
    use crate::fixtures;

    #[test]
    fn sample_reads() {
        let doc = read(fixtures::sample()).unwrap();
        let text = render_text(&doc, View::Markup, 0..doc.lines.len());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1], " 2  Target users are {=={~~ED physicians~>clinicians~~}==}{>>c0 ada: Broaden: MD, APP, nurses | c1 tidepool: Agreed<<}.");
        assert_eq!(lines[2], " 3  The device supports {++handheld and cart-based ++}{==systems==}{>>c2 ada (resolved): Which systems?<<} today{>>t15 ada: formatting<<}.");
        assert_eq!(lines[3], " 4  First half{--¶--}");
        assert_eq!(lines[5], " 6  Name | Value");
        assert_eq!(lines[6], " 7  {>>t17 ada: table row inserted<<}{++Depth++} | {++12 m++} / approx");
        assert_eq!(lines[7], " 8  Tested at dawn[^2]\t& dusk.");
        assert_eq!(lines[8], " 9");
        assert_eq!(lines[10], "11  [footnote 2]  Measured at {--high--} low tide.");
        assert_eq!(lines.len(), 11);
        let ids: Vec<&str> = doc.changes.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["t11", "t13", "t15", "t16", "t17", "t18", "t19", "t30fn"]);
        let t11 = doc.change("t11").unwrap();
        assert_eq!((t11.kind, t11.old.as_str(), t11.new.as_str(), t11.keys.len()), (ChangeKind::Replace, "ED physicians", "clinicians", 2));
        assert_eq!(doc.change("t13").unwrap().keys.len(), 2);
        let c1 = doc.comment("c1").unwrap();
        assert_eq!((c1.parent, c1.line, c1.anchor.as_str()), (Some(0), Some(1), "clinicians"));
        assert!(doc.comment("c2").unwrap().resolved && !doc.comment("c0").unwrap().resolved);
        assert_eq!(render_text(&doc, View::Accepted, 1..2), " 2  Target users are clinicians.\n");
        assert_eq!(render_text(&doc, View::Original, 2..3), " 3  The device supports systems today.\n");
        assert!(doc.info.iter().any(|(k, v)| k == "comments" && v == "3 in 2 threads (1 open)"));
    }

    #[test]
    fn refuses_what_is_not_a_docx() {
        assert!(read(b"\xD0\xCF\x11\xE0rest".to_vec()).unwrap_err().to_string().contains(".doc"));
        assert!(read(b"hello".to_vec()).is_err());
        let evil = fixtures::zip(&[("../evil.xml", "x".into()), ("word/document.xml", fixtures::document(""))]);
        assert!(read(evil).unwrap_err().to_string().contains("unsafe"));
    }
}
