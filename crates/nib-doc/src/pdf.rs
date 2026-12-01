//! Reading a PDF for review: each page's text as printed lines (`3:12` is page 3, line 12),
//! and its annotations as comments and changes — sticky notes, typed text, highlights and other
//! marks are comments; struck-out text is a deletion, a caret an insertion, the two grouped a
//! replacement; replies and review states hang off the comment they point to (`/IRT`).
//!
//! Ids stay put while the file changes: a comment or change is named after its annotation's
//! object number (`c14`, `t15`), which an incremental update keeps.

use crate::model::{squash, Change, ChangeKind, Comment, Doc, Key, Line, Seg};
use anyhow::{anyhow, Result};
use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjRef, ObjectIdentifier};
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::hayro_syntax::Pdf;
use hayro_interpret::kurbo::{Affine, BezPath, Point, Rect};
use hayro_interpret::{
    interpret_page, BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache, InterpreterSettings, RenderContent,
    RectExt, SoftMask,
};
use std::collections::HashMap;

/// One printed character: its text and box, in the page's user space (y up).
#[derive(Debug, Clone)]
pub struct Glyf {
    pub text: String,
    pub rect: Rect,
}

/// A printed line: its characters, left to right.
#[derive(Debug, Clone, Default)]
pub struct PrintedLine {
    pub glyphs: Vec<Glyf>,
}

impl PrintedLine {
    pub fn rect(&self) -> Rect {
        self.glyphs.iter().map(|g| g.rect).reduce(|a, b| a.union(b)).unwrap_or_default()
    }
}

pub fn read(data: Vec<u8>) -> Result<Doc> {
    let pdf = load(data)?;
    read_pdf(&pdf)
}

pub(crate) fn load(data: Vec<u8>) -> Result<Pdf> {
    Pdf::new(data).map_err(|e| match e {
        hayro_interpret::hayro_syntax::LoadPdfError::Decryption(_) => anyhow!("an encrypted PDF that needs a password: can't read it"),
        other => anyhow!("not a readable PDF ({other:?})"),
    })
}

pub(crate) fn read_pdf(pdf: &Pdf) -> Result<Doc> {
    let mut doc = Doc::default();
    let mut printed: Vec<Vec<PrintedLine>> = Vec::new();
    let mut tops: Vec<f64> = Vec::new();
    for page in pdf.pages().iter() {
        printed.push(page_lines(page));
        tops.push(page.intersected_crop_box().to_kurbo().y1);
    }
    let mut r = Reader { doc: &mut doc, by_obj: HashMap::new(), marks: Vec::new() };
    for (pi, page) in pdf.pages().iter().enumerate() {
        r.annotations(pi, page, &printed[pi]);
    }
    let marks = std::mem::take(&mut r.marks);
    build_lines(&mut doc, &printed, &tops, &marks);
    doc.finish();
    info(pdf, &mut doc, printed.iter().map(Vec::len).sum());
    Ok(doc)
}

/// The text of one page, as printed lines.
pub fn page_lines(page: &Page) -> Vec<PrintedLine> {
    let mut dev = TextDevice::default();
    let settings = InterpreterSettings { render_content: RenderContent::PAGE, ..Default::default() };
    let cache = InterpreterCache::new();
    let bbox = page.intersected_crop_box().to_kurbo();
    let mut ctx = Context::new(Affine::IDENTITY, bbox, &cache, page.xref(), settings);
    // A page that can't be read (a damaged stream) gives what was read before it.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| interpret_page(page, &mut ctx, &mut dev)));
    group(dev.glyphs)
}

#[derive(Default)]
struct TextDevice {
    glyphs: Vec<(Glyf, f64)>,
}

impl<'a> Device<'a> for TextDevice {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for g in run.glyphs() {
            let t = props.transform * g.transform();
            let advance = match &**g {
                Glyph::Outline(o) => o.advance_width(),
                Glyph::Type3(o) => o.advance_width(),
            }
            .unwrap_or(500.0) as f64;
            let text = match g.as_unicode() {
                Some(hayro_interpret::hayro_cmap::BfString::Char(c)) => c.to_string(),
                Some(hayro_interpret::hayro_cmap::BfString::String(s)) => s,
                None => continue,
            };
            // Glyph space is 1000 units to the em: the box from the baseline, one em high.
            let o = t * Point::ZERO;
            let x = t * Point::new(advance, 0.0);
            let up = t * Point::new(0.0, 1000.0);
            let size = (up - o).hypot();
            let rect = Rect::new(o.x.min(x.x), o.y.min(up.y) - size * 0.2, o.x.max(x.x), o.y.max(up.y) - size * 0.2);
            self.glyphs.push((Glyf { text, rect }, size));
        }
    }
}

/// Glyphs in drawing order to lines: a new line where the baseline moves by more than half a
/// glyph's size or the text goes back to the left; a space where there is a gap.
fn group(glyphs: Vec<(Glyf, f64)>) -> Vec<PrintedLine> {
    let mut lines: Vec<(PrintedLine, f64, f64)> = Vec::new(); // line, baseline, size
    for (g, size) in glyphs {
        if g.text.chars().all(char::is_control) {
            continue;
        }
        let base = g.rect.y0 + size * 0.2;
        let place = lines.iter().rposition(|(l, b, s)| {
            let last = l.glyphs.last().map(|x| x.rect.x1).unwrap_or(0.0);
            (base - b).abs() < s.max(size) * 0.5 && g.rect.x0 > last - s.max(size) * 0.5
        });
        // Only the newest lines can take more: text is drawn in reading order, mostly.
        let place = place.filter(|&i| i + 3 >= lines.len());
        match place {
            Some(i) => {
                let (l, b, s) = &mut lines[i];
                if let Some(prev) = l.glyphs.last() {
                    let gap = g.rect.x0 - prev.rect.x1;
                    if gap > s.max(size) * 0.15 && !prev.text.ends_with(' ') && !g.text.starts_with(' ') {
                        l.glyphs.push(Glyf { text: " ".into(), rect: Rect::new(prev.rect.x1, prev.rect.y0, g.rect.x0, prev.rect.y1) });
                    }
                }
                // The main text's baseline wins over a raised footnote mark.
                if size > *s {
                    *b = base;
                    *s = size;
                }
                l.glyphs.push(g);
            }
            None => lines.push((PrintedLine { glyphs: vec![g] }, base, size)),
        }
    }
    lines.into_iter().map(|(l, ..)| l).filter(|l| l.glyphs.iter().any(|g| !g.text.trim().is_empty())).collect()
}

/// What an annotation marks in the text: characters struck out or highlighted, or a place.
#[derive(Debug, Clone)]
struct Mark {
    page: usize,
    /// For each printed line it touches: the line and the chars it covers (`from..to`).
    spans: Vec<(usize, usize, usize)>,
    what: MarkKind,
}

#[derive(Debug, Clone, Copy)]
enum MarkKind {
    /// Struck-out characters: change n.
    Del(usize),
    /// Inserted at the start of the span: change n.
    Ins(usize),
    /// A comment's anchor.
    Comment(usize),
}

struct Reader<'d> {
    doc: &'d mut Doc,
    /// Comments by annotation object, for replies and states.
    by_obj: HashMap<ObjectIdentifier, Target>,
    marks: Vec<Mark>,
}

#[derive(Clone, Copy)]
enum Target {
    Comment(usize),
    Change(usize),
}

/// An object's number and generation.
pub(crate) fn num(id: ObjectIdentifier) -> (u32, i32) {
    let r: ObjRef = id.into();
    (r.obj_number, r.gen_number)
}

fn name_of(d: &Dict, key: &[u8]) -> Option<String> {
    d.get::<Name>(key).map(|n| String::from_utf8_lossy(n.as_ref()).into_owned())
}

/// A PDF text string: UTF-16 with a BOM, UTF-8 with one, else PDFDocEncoding (≈ Latin-1).
pub(crate) fn text_of(d: &Dict, key: &[u8]) -> Option<String> {
    let s = d.get::<hayro_interpret::hayro_syntax::object::String>(key)?;
    Some(decode_text(s.as_bytes()))
}

pub(crate) fn decode_text(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = b[2..].as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if b.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = b[2..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    b.iter().map(|&c| char::from(c)).collect::<String>().replace('\r', "\n")
}

/// `D:20261130102100Z` / `D:20261130102100+02'00'` → `2026-11-30 10:21`.
pub(crate) fn pdf_date(s: &str) -> String {
    let d = s.trim_start_matches("D:");
    let dig: String = d.chars().take_while(char::is_ascii_digit).collect();
    match dig.len() {
        n if n >= 12 => format!("{}-{}-{} {}:{}", &dig[0..4], &dig[4..6], &dig[6..8], &dig[8..10], &dig[10..12]),
        n if n >= 8 => format!("{}-{}-{}", &dig[0..4], &dig[4..6], &dig[6..8]),
        _ => d.to_string(),
    }
}

fn rect_of(d: &Dict) -> Option<Rect> {
    let a = d.get::<Array>(b"Rect")?;
    let v: Vec<f64> = a.iter::<f64>().collect();
    (v.len() == 4).then(|| Rect::new(v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])))
}

/// The boxes an annotation marks: its quads, else its rectangle.
fn quads_of(d: &Dict) -> Vec<Rect> {
    if let Some(q) = d.get::<Array>(b"QuadPoints") {
        let v: Vec<f64> = q.iter::<f64>().collect();
        let out: Vec<Rect> = v
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                let xs = [c[0], c[2], c[4], c[6]];
                let ys = [c[1], c[3], c[5], c[7]];
                Rect::new(xs.iter().cloned().fold(f64::MAX, f64::min), ys.iter().cloned().fold(f64::MAX, f64::min), xs.iter().cloned().fold(f64::MIN, f64::max), ys.iter().cloned().fold(f64::MIN, f64::max))
            })
            .collect();
        if !out.is_empty() {
            return out;
        }
    }
    rect_of(d).into_iter().collect()
}

/// The characters of `lines` inside `boxes`: (line, from, to) for each line touched.
fn covered(lines: &[PrintedLine], boxes: &[Rect]) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    for (li, l) in lines.iter().enumerate() {
        let inside: Vec<usize> = l
            .glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                let c = g.rect.center();
                boxes.iter().any(|b| b.contains(c) || (c.x >= b.x0 && c.x <= b.x1 && g.rect.y0 < b.y1 && g.rect.y1 > b.y0 && overlap_y(g.rect, *b) > 0.5))
            })
            .map(|(i, _)| i)
            .collect();
        // Marks tend to take in the spaces around a word: not those.
        let blank = |i: &usize| l.glyphs[*i].text.trim().is_empty();
        let first = inside.iter().position(|i| !blank(i));
        let last = inside.iter().rposition(|i| !blank(i));
        let inside: Vec<usize> = match (first, last) {
            (Some(a), Some(b)) => inside[a..=b].to_vec(),
            _ => inside,
        };
        if let (Some(&a), Some(&b)) = (inside.first(), inside.last()) {
            out.push((li, a, b + 1));
        }
    }
    out
}

fn overlap_y(g: Rect, b: Rect) -> f64 {
    let h = g.height().max(1e-6);
    ((g.y1.min(b.y1) - g.y0.max(b.y0)) / h).max(0.0)
}

/// The place (line, char) nearest a point: a caret's, a sticky note's.
fn place_of(lines: &[PrintedLine], p: Point) -> Option<(usize, usize)> {
    let li = lines.iter().enumerate().min_by(|(_, a), (_, b)| dist(a.rect(), p).total_cmp(&dist(b.rect(), p)))?.0;
    let l = &lines[li];
    let ci = l.glyphs.iter().position(|g| g.rect.center().x > p.x).unwrap_or(l.glyphs.len());
    Some((li, ci))
}

fn dist(r: Rect, p: Point) -> f64 {
    let dx = (r.x0 - p.x).max(0.0).max(p.x - r.x1);
    let dy = (r.y0 - p.y).max(0.0).max(p.y - r.y1);
    dx * dx + dy * dy * 4.0
}

impl Reader<'_> {
    fn annotations(&mut self, pi: usize, page: &Page, lines: &[PrintedLine]) {
        let Some(annots) = page.raw().get::<Array>(b"Annots") else { return };
        let mut items: Vec<(ObjectIdentifier, Dict)> = Vec::new();
        for item in annots.raw_iter() {
            let MaybeRef::Ref(r) = item else { continue };
            let id: ObjectIdentifier = r.into();
            let Some(d) = page.xref().get::<Dict>(id) else { continue };
            items.push((id, d));
        }
        // Comments first, then what points to them (replies, states, a caret's strike-out).
        let pointing = |d: &Dict| d.get_ref(b"IRT").is_some();
        for (id, d) in items.iter().filter(|(_, d)| !pointing(d)) {
            self.annotation(pi, *id, d, lines);
        }
        // Replies to replies: until nothing more attaches.
        let mut left: Vec<&(ObjectIdentifier, Dict)> = items.iter().filter(|(_, d)| pointing(d)).collect();
        for _ in 0..8 {
            let before = left.len();
            left.retain(|(id, d)| !self.answer(pi, *id, d, lines));
            if left.is_empty() || left.len() == before {
                break;
            }
        }
    }

    fn base_comment(&self, id: ObjectIdentifier, d: &Dict) -> Comment {
        Comment {
            id: format!("c{}", num(id).0),
            author: text_of(d, b"T").unwrap_or_default(),
            date: text_of(d, b"M").or_else(|| text_of(d, b"CreationDate")).map(|s| pdf_date(&s)).unwrap_or_default(),
            text: text_of(d, b"Contents").map(|s| s.trim().to_string()).unwrap_or_default(),
            key: Key::PdfObj(num(id).0, num(id).1),
            ..Default::default()
        }
    }

    fn base_change(&self, id: ObjectIdentifier, d: &Dict, kind: ChangeKind) -> Change {
        Change {
            id: format!("t{}", num(id).0),
            kind,
            author: text_of(d, b"T").unwrap_or_default(),
            date: text_of(d, b"M").or_else(|| text_of(d, b"CreationDate")).map(|s| pdf_date(&s)).unwrap_or_default(),
            old: String::new(),
            new: String::new(),
            line: None,
            state: None,
            keys: vec![Key::PdfObj(num(id).0, num(id).1)],
        }
    }

    fn annotation(&mut self, pi: usize, id: ObjectIdentifier, d: &Dict, lines: &[PrintedLine]) {
        let sub = name_of(d, b"Subtype").unwrap_or_default();
        match sub.as_str() {
            "Popup" | "Link" | "Widget" | "PrinterMark" | "TrapNet" | "Watermark" | "3D" | "Screen" | "Movie" | "Sound" | "FileAttachment" | "Redact" => {}
            "StrikeOut" => {
                let n = self.doc.changes.len();
                self.doc.changes.push(self.base_change(id, d, ChangeKind::Delete));
                self.by_obj.insert(id, Target::Change(n));
                self.marks.push(Mark { page: pi, spans: covered(lines, &quads_of(d)), what: MarkKind::Del(n) });
            }
            "Caret" => {
                let n = self.doc.changes.len();
                let mut ch = self.base_change(id, d, ChangeKind::Insert);
                ch.new = text_of(d, b"Contents").unwrap_or_default();
                self.doc.changes.push(ch);
                self.by_obj.insert(id, Target::Change(n));
                if let Some((li, ci)) = rect_of(d).and_then(|r| place_of(lines, r.center())) {
                    self.marks.push(Mark { page: pi, spans: vec![(li, ci, ci)], what: MarkKind::Ins(n) });
                }
            }
            _ => {
                let n = self.doc.comments.len();
                self.doc.comments.push(self.base_comment(id, d));
                self.by_obj.insert(id, Target::Comment(n));
                let spans = match sub.as_str() {
                    "Highlight" | "Underline" | "Squiggly" | "Square" | "Circle" | "Polygon" | "PolyLine" | "Ink" => covered(lines, &quads_of(d)),
                    _ => vec![],
                };
                let spans = if spans.is_empty() {
                    // A note, typed text, a stamp: at the place nearest its top-left corner.
                    rect_of(d).and_then(|r| place_of(lines, Point::new(r.x0, r.y1))).map(|(li, ci)| vec![(li, ci, ci)]).unwrap_or_default()
                } else {
                    spans
                };
                self.marks.push(Mark { page: pi, spans, what: MarkKind::Comment(n) });
            }
        }
    }

    /// An annotation pointing at another; whether it attached.
    fn answer(&mut self, pi: usize, id: ObjectIdentifier, d: &Dict, lines: &[PrintedLine]) -> bool {
        let Some(to) = d.get_ref(b"IRT").map(ObjectIdentifier::from) else { return true };
        let Some(&target) = self.by_obj.get(&to) else { return false };
        let sub = name_of(d, b"Subtype").unwrap_or_default();
        let grouped = name_of(d, b"RT").as_deref() == Some("Group");
        // A review state: the newest one counts (annotations are read in file order).
        if let Some(state) = text_of(d, b"State") {
            let model = text_of(d, b"StateModel").unwrap_or_default();
            if model.is_empty() || model == "Review" {
                match target {
                    Target::Comment(c) => {
                        let cm = &mut self.doc.comments[c];
                        cm.resolved = state == "Completed";
                        cm.state = (!cm.resolved && state != "None").then_some(state);
                    }
                    Target::Change(c) => self.doc.changes[c].state = (state != "None").then_some(state),
                }
            }
            return true;
        }
        match (sub.as_str(), target) {
            // Acrobat's "replace text": a caret grouped with a strike-out.
            ("Caret", Target::Change(c)) | ("StrikeOut", Target::Change(c)) if grouped => {
                let ch = &mut self.doc.changes[c];
                ch.kind = ChangeKind::Replace;
                ch.keys.push(Key::PdfObj(num(id).0, num(id).1));
                if sub == "Caret" {
                    ch.new = text_of(d, b"Contents").unwrap_or_default();
                }
                self.by_obj.insert(id, target);
                true
            }
            (_, Target::Comment(c)) => {
                let n = self.doc.comments.len();
                let mut cm = self.base_comment(id, d);
                cm.parent = Some(c);
                self.doc.comments.push(cm);
                self.by_obj.insert(id, Target::Comment(n));
                true
            }
            // A comment on a change: a comment of its own, at the change's place.
            (_, Target::Change(c)) => {
                let n = self.doc.comments.len();
                self.doc.comments.push(self.base_comment(id, d));
                self.by_obj.insert(id, Target::Comment(n));
                if let Some(m) = self.marks.iter().find(|m| matches!(m.what, MarkKind::Del(x) | MarkKind::Ins(x) if x == c)).cloned() {
                    self.marks.push(Mark { page: pi, spans: m.spans, what: MarkKind::Comment(n) });
                } else if let Some((li, ci)) = rect_of(d).and_then(|r| place_of(lines, r.center())) {
                    self.marks.push(Mark { page: pi, spans: vec![(li, ci, ci)], what: MarkKind::Comment(n) });
                }
                true
            }
        }
    }
}

/// The printed lines as the document's lines, with the marks in them.
fn build_lines(doc: &mut Doc, printed: &[Vec<PrintedLine>], tops: &[f64], marks: &[Mark]) {
    for (pi, lines) in printed.iter().enumerate() {
        for (li, l) in lines.iter().enumerate() {
            let n = l.glyphs.len();
            // Per char: struck out by; per place (0..=n): what starts / ends / is inserted there.
            let mut del: Vec<Option<usize>> = vec![None; n];
            let mut starts: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
            let mut ends: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
            let mut ins: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
            let mut points: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
            for m in marks.iter().filter(|m| m.page == pi) {
                for &(ml, a, b) in m.spans.iter().filter(|s| s.0 == li) {
                    match m.what {
                        MarkKind::Del(c) => (a..b.min(n)).for_each(|i| del[i] = Some(c)),
                        MarkKind::Ins(c) => ins[a.min(n)].push(c),
                        MarkKind::Comment(c) if a == b && m.spans.len() == 1 => points[a.min(n)].push(c),
                        MarkKind::Comment(c) => {
                            // A comment spanning lines opens on its first and closes on its last.
                            let first = m.spans.first().is_some_and(|s| s.0 == ml);
                            let last = m.spans.last().is_some_and(|s| s.0 == ml);
                            if first {
                                starts[a.min(n)].push(c);
                            }
                            if last {
                                ends[b.min(n)].push(c);
                            }
                        }
                    }
                }
            }
            let mut segs: Vec<Seg> = Vec::new();
            let push = |segs: &mut Vec<Seg>, s: Seg| match (segs.last_mut(), s) {
                (Some(Seg::Text(a)), Seg::Text(b)) => a.push_str(&b),
                (Some(Seg::Del(x, a)), Seg::Del(y, b)) if *x == y => a.push_str(&b),
                (_, s) => segs.push(s),
            };
            for i in 0..=n {
                for &c in &ends[i] {
                    segs.push(Seg::End(c));
                }
                // An insertion grouped with the deletion just before it (a replacement) follows it.
                for &c in &ins[i] {
                    let text = doc.changes[c].new.clone();
                    segs.push(Seg::Ins(c, text));
                }
                for &c in &points[i] {
                    segs.push(Seg::Start(c));
                    segs.push(Seg::End(c));
                }
                for &c in &starts[i] {
                    segs.push(Seg::Start(c));
                }
                if i < n {
                    let t = l.glyphs[i].text.clone();
                    match del[i] {
                        Some(c) => push(&mut segs, Seg::Del(c, t)),
                        None => push(&mut segs, Seg::Text(t)),
                    }
                }
            }
            // A replacement's insertion right after its deletion, whatever the caret's place.
            reorder_replacements(doc, &mut segs);
            let y = tops.get(pi).map(|top| (top - l.rect().y1).max(0.0) as f32);
            doc.lines.push(Line { label: format!("{}:{}", pi + 1, li + 1), page: Some(pi as u32 + 1), part: None, y, segs, at: Key::None });
        }
    }
    // Each change's text, from the lines.
    for line in &doc.lines {
        for s in &line.segs {
            if let Seg::Del(c, t) = s {
                doc.changes[*c].old.push_str(t);
            }
        }
    }
    for ch in &mut doc.changes {
        ch.old = squash(&ch.old);
    }
}

fn reorder_replacements(doc: &Doc, segs: &mut Vec<Seg>) {
    // A replacement's new text, when its caret is not on this line (or has no place of its own).
    let mut missing: Vec<usize> = Vec::new();
    for s in segs.iter() {
        if let Seg::Del(c, _) = s {
            let c = *c;
            let replace = doc.changes[c].kind == ChangeKind::Replace;
            if replace && !missing.contains(&c) && !segs.iter().any(|x| matches!(x, Seg::Ins(i, _) if *i == c)) {
                missing.push(c);
            }
        }
    }
    for c in missing {
        if let Some(at) = segs.iter().rposition(|x| matches!(x, Seg::Del(d, _) if *d == c)) {
            segs.insert(at + 1, Seg::Ins(c, doc.changes[c].new.clone()));
        }
    }
    let ins: Vec<(usize, Seg)> = segs.iter().cloned().enumerate().filter(|(_, s)| matches!(s, Seg::Ins(c, _) if doc.changes[*c].kind == ChangeKind::Replace)).collect();
    for (_, s) in ins.into_iter().rev() {
        let Seg::Ins(c, _) = &s else { continue };
        let c = *c;
        let Some(del_end) = segs.iter().rposition(|x| matches!(x, Seg::Del(d, _) if *d == c)) else { continue };
        let Some(at) = segs.iter().position(|x| *x == s) else { continue };
        let item = segs.remove(at);
        let del_end = if at < del_end { del_end - 1 } else { del_end };
        segs.insert(del_end + 1, item);
    }
}

fn info(pdf: &Pdf, doc: &mut Doc, printed: usize) {
    let pages = pdf.pages().len();
    let mut info = vec![("format".to_string(), "PDF".to_string()), ("pages".into(), pages.to_string()), ("lines".into(), printed.to_string())];
    let m = pdf.metadata();
    let text = |b: &Option<Box<[u8]>>| b.as_ref().map(|b| decode_text(b)).filter(|s| !s.trim().is_empty());
    for (name, v) in [("title", text(&m.title)), ("author", text(&m.author)), ("created by", text(&m.creator)), ("producer", text(&m.producer))] {
        if let Some(v) = v {
            info.push((name.into(), v));
        }
    }
    if printed == 0 && pages > 0 {
        info.push(("text".into(), "none: a scanned PDF (no text layer); comments are still listed".into()));
    }
    let threads = doc.comments.iter().filter(|c| c.parent.is_none()).count();
    let open = doc.comments.iter().filter(|c| c.parent.is_none() && !c.resolved).count();
    info.push(("comments".into(), format!("{} in {threads} threads ({open} open)", doc.comments.len())));
    info.push(("changes".into(), doc.changes.len().to_string()));
    let mut authors: Vec<&str> = doc.comments.iter().map(|c| c.author.as_str()).chain(doc.changes.iter().map(|c| c.author.as_str())).filter(|a| !a.is_empty()).collect();
    authors.sort();
    authors.dedup();
    if !authors.is_empty() {
        info.push(("reviewers".into(), authors.join(", ")));
    }
    doc.info = info;
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::critic::{render_text, View};
    use crate::fixtures;

    /// Quads over a box: x0..x1 on the baseline of text line `n` (0-based) of the fixture.
    fn quad(n: usize, x0: f64, x1: f64) -> String {
        let y = 700.0 - 20.0 * n as f64;
        format!("/QuadPoints [{x0} {} {x1} {} {x0} {} {x1} {}]/Rect [{x0} {} {x1} {}]", y + 10.0, y + 10.0, y - 3.0, y - 3.0, y - 3.0, y + 10.0)
    }

    fn sample(stream: bool) -> Vec<u8> {
        // Helvetica 12: "Target users are " is about 92 points wide.
        let annots = vec![
            // 6: a highlight with a comment on "ED physicians"
            format!("<</Type/Annot/Subtype/Highlight{}/Contents (Broaden: MD, APP, nurses)/T (ada)/M (D:20261130102200Z)>>", quad(0, 164.0, 240.0)),
            // 7: a reply to it
            "<</Type/Annot/Subtype/Text/Rect [164 697 184 717]/Contents <FEFF00410067007200650065006400200074006F006F002000E9>/T (tidepool)/IRT 6 0 R/RT/R>>".into(),
            // 8: struck out "cart-based", 9: grouped caret replacing it
            format!("<</Type/Annot/Subtype/StrikeOut{}/T (ada)/M (D:20261130102500Z)>>", quad(1, 185.0, 245.0)),
            "<</Type/Annot/Subtype/Caret/Rect [243 676 250 684]/Contents (handheld)/T (ada)/IRT 8 0 R/RT/Group>>".into(),
            // 10: a sticky note at the start of line 3, 11: it is resolved
            "<</Type/Annot/Subtype/Text/Rect [60 650 80 670]/Contents (Which systems?)/T (ada)>>".into(),
            "<</Type/Annot/Subtype/Text/Rect [60 650 80 670]/T (ada)/IRT 10 0 R/State (Completed)/StateModel (Review)/F 30>>".into(),
            // 12: an insertion alone, after "today"
            "<</Type/Annot/Subtype/Caret/Rect [139 656 143 664]/Contents ( at dawn)/T (ada)>>".into(),
            // 13: a popup (not a comment)
            "<</Type/Annot/Subtype/Popup/Rect [300 600 400 700]/Parent 6 0 R>>".into(),
        ];
        fixtures::pdf(&["Target users are ED physicians.", "The device supports cart-based systems.", "Tested today."], &annots, stream)
    }

    #[test]
    fn annotations_read() {
        for stream in [false, true] {
            let doc = read(sample(stream)).unwrap();
            let text = render_text(&doc, View::Markup, 0..doc.lines.len());
            let lines: Vec<&str> = text.lines().collect();
            assert_eq!(lines[0], "1:1  Target users are {==ED physicians==}{>>c6 ada: Broaden: MD, APP, nurses | c7 tidepool: Agreed too é<<}.");
            assert_eq!(lines[1], "1:2  The device supports {~~cart-based~>handheld~~} systems.");
            assert_eq!(lines[2], "1:3  {>>c10 ada (resolved): Which systems?<<}Tested today{++ at dawn++}.");
            let t8 = doc.change("t8").unwrap();
            assert_eq!((t8.kind, t8.old.as_str(), t8.new.as_str(), t8.keys.len()), (crate::ChangeKind::Replace, "cart-based", "handheld", 2));
            assert_eq!(doc.comments.len(), 3);
            assert!(doc.comment("c10").unwrap().resolved);
            assert_eq!(doc.comment("c6").unwrap().date, "2026-11-30 10:22");
            assert!(doc.info.iter().any(|(k, v)| k == "title" && v == "Tidepool sensor"));
        }
    }

    pub(crate) fn sample_pdf() -> Vec<u8> {
        sample(false)
    }

    pub(crate) fn sample_pdf_stream() -> Vec<u8> {
        sample(true)
    }

    /// `NIB_DOC_DUMP=DIR`: write the sample files there, to try `nib-doc` on.
    #[test]
    fn dump_samples() {
        let Ok(dir) = std::env::var("NIB_DOC_DUMP") else { return };
        let dir = std::path::Path::new(&dir);
        std::fs::write(dir.join("sample.docx"), fixtures::sample()).unwrap();
        std::fs::write(dir.join("sample.pdf"), sample(false)).unwrap();
    }

    #[test]
    fn spike_sample() {
        let Ok(path) = std::env::var("NIB_DOC_PDF") else { return };
        let doc = read(std::fs::read(path).unwrap()).unwrap();
        print!("{}", render_text(&doc, View::Markup, 0..doc.lines.len()));
        println!("{:?}", doc.info);
    }
}
