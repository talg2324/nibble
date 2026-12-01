//! Writing a PDF review: new annotations appended as an incremental update (the original bytes
//! stay as they are, the new objects and a cross-reference section for them follow), as Acrobat
//! and Preview save comments.
//!
//! - reply: a note answering the comment (`/IRT`), in its place;
//! - resolve: a hidden review-state note (`/State (Completed)`) on the thread;
//! - comment: a highlight over the line (or a part of it) carrying the text;
//! - accept / reject: a review state (`Accepted` / `Rejected`) on the change's mark. A PDF's
//!   changes are marks on the page: the text itself does not change.

use crate::model::{Doc, Key};
use crate::pdf::{self, PrintedLine};
use crate::Edit;
use anyhow::{anyhow, bail, Context, Result};
use hayro_interpret::hayro_syntax::object::{Array, Dict, ObjRef, ObjectIdentifier};
use hayro_interpret::hayro_syntax::Pdf;
use hayro_interpret::kurbo::Rect;
use std::fmt::Write as _;

pub fn apply(data: Vec<u8>, edit: &Edit, author: &str) -> Result<Vec<u8>> {
    let pdf = pdf::load(data.clone())?;
    let doc = pdf::read_pdf(&pdf)?;
    let mut up = Update::new(&data)?;
    if up.encrypted {
        bail!("an encrypted PDF: nib-doc can read it but not add to it");
    }
    let by = Who::new(author);
    match edit {
        Edit::Reply { id, text } => {
            let (obj, d, page) = annotation(&pdf, &doc, id, true)?;
            let rect = rect_text(&d).unwrap_or_else(|| "[0 0 20 20]".into());
            let n = up.add(format!(
                "<</Type/Annot/Subtype/Text/Rect {rect}/Contents {}/T {}/M {d8}/CreationDate {d8}/IRT {} {} R/RT/R/Name/Comment/F 28/C [1 0.82 0]/Open false/P {} {} R>>",
                pdf_text(text),
                pdf_text(&by.name),
                obj.0,
                obj.1,
                page.0,
                page.1,
                d8 = by.date
            ));
            up.add_annots(&pdf, page, &[n])?;
        }
        Edit::Resolve { id } => {
            let i = doc.comments.iter().position(|c| c.id == *id).ok_or_else(|| no_such(&doc, id))?;
            let root = doc.comments[doc.root_of(i)].id.clone();
            state(&mut up, &pdf, &doc, &root, "Completed", &by, true)?;
        }
        Edit::Accept { id } => state(&mut up, &pdf, &doc, id, "Accepted", &by, false)?,
        Edit::Reject { id } => state(&mut up, &pdf, &doc, id, "Rejected", &by, false)?,
        Edit::Comment { line, anchor, text } => {
            let li = doc.line_index(line).ok_or_else(|| anyhow!("no line {line} (PDF lines are page:line, 1:1 to {})", doc.lines.last().map_or("1:1", |l| l.label.as_str())))?;
            let page_no = doc.lines[li].page.context("a line with no page")? as usize - 1;
            let pg = pdf.pages().get(page_no).context("no such page")?;
            let printed = pdf::page_lines(pg);
            let line_no: usize = line.split(':').nth(1).and_then(|n| n.parse().ok()).context("a PDF line is page:line")?;
            let pl = printed.get(line_no - 1).context("the line is not on its page")?;
            let quads = anchor_quads(pl, anchor.as_deref()).with_context(|| format!("{:?} is not in line {line}", anchor.as_deref().unwrap_or("")))?;
            let page = page_id(pg)?;
            let union = quads.iter().copied().reduce(|a, b| a.union(b)).context("nothing to mark")?;
            let quad_nums: String = quads.iter().map(|q| format!("{} {} {} {} {} {} {} {} ", f(q.x0), f(q.y1), f(q.x1), f(q.y1), f(q.x0), f(q.y0), f(q.x1), f(q.y0))).collect();
            let mut ap = String::from("/G0 gs 1 0.92 0.23 rg\n");
            for q in &quads {
                let _ = writeln!(ap, "{} {} {} {} re f", f(q.x0), f(q.y0), f(q.width()), f(q.height()));
            }
            let bbox = format!("[{} {} {} {}]", f(union.x0), f(union.y0), f(union.x1), f(union.y1));
            let form = up.add_stream(format!("<</Type/XObject/Subtype/Form/BBox {bbox}/Resources <</ExtGState <</G0 <</BM/Multiply/ca 1/CA 1>>>>>>>>"), ap.into_bytes());
            let n = up.add(format!(
                "<</Type/Annot/Subtype/Highlight/Rect {bbox}/QuadPoints [{}]/Contents {}/T {}/M {d}/CreationDate {d}/C [1 0.92 0.23]/CA 1/F 4/AP <</N {form} 0 R>>/P {} {} R>>",
                quad_nums.trim_end(),
                pdf_text(text),
                pdf_text(&by.name),
                page.0,
                page.1,
                d = by.date
            ));
            up.add_annots(&pdf, page, &[n])?;
        }
    }
    Ok(up.finish())
}

struct Who {
    name: String,
    /// `(D:20261201093000Z)`
    date: String,
}

impl Who {
    fn new(name: &str) -> Who {
        let iso = crate::now_iso();
        let d: String = iso.chars().filter(char::is_ascii_digit).collect();
        Who { name: name.to_string(), date: format!("(D:{d}Z)") }
    }
}

fn no_such(doc: &Doc, id: &str) -> anyhow::Error {
    let mut ids: Vec<&str> = doc.comments.iter().map(|c| c.id.as_str()).collect();
    ids.extend(doc.changes.iter().map(|c| c.id.as_str()));
    if ids.is_empty() {
        anyhow!("no {id}: the PDF has no comments or changes")
    } else {
        anyhow!("no {id} (there are {})", ids.join(", "))
    }
}

/// A review-state note on comment / change `id`.
fn state(up: &mut Update, pdf: &Pdf, doc: &Doc, id: &str, state: &str, by: &Who, comment: bool) -> Result<()> {
    let (obj, d, page) = annotation(pdf, doc, id, comment)?;
    let rect = rect_text(&d).unwrap_or_else(|| "[0 0 20 20]".into());
    let words = format!("{} set the status to {state}", by.name);
    let n = up.add(format!(
        "<</Type/Annot/Subtype/Text/Rect {rect}/Contents {}/T {}/M {d8}/CreationDate {d8}/IRT {} {} R/State {}/StateModel (Review)/Name/Comment/F 30/Open false/P {} {} R>>",
        pdf_text(&words),
        pdf_text(&by.name),
        obj.0,
        obj.1,
        pdf_text(state),
        page.0,
        page.1,
        d8 = by.date
    ));
    up.add_annots(pdf, page, &[n])
}

/// Comment (or change) `id`'s annotation: its object, its dictionary and its page.
/// An object's number and generation.
type Obj = (u32, i32);

fn annotation<'a>(pdf: &'a Pdf, doc: &Doc, id: &str, comment: bool) -> Result<(Obj, Dict<'a>, Obj)> {
    let key = if comment {
        doc.comment(id).map(|c| c.key.clone())
    } else {
        doc.change(id).map(|c| c.keys[0].clone())
    }
    .ok_or_else(|| {
        if !comment && doc.comment(id).is_some() {
            anyhow!("{id} is a comment: resolve or reply to it")
        } else if comment && doc.change(id).is_some() {
            anyhow!("{id} is a change: accept or reject it")
        } else {
            no_such(doc, id)
        }
    })?;
    let Key::PdfObj(n, g) = key else { bail!("{id} is not a PDF annotation") };
    let oid: ObjectIdentifier = ObjRef::new(n, g).into();
    let d = pdf.xref().get::<Dict>(oid).context("the annotation is gone")?;
    // Its page: the one listing it.
    for pg in pdf.pages().iter() {
        let listed = pg.raw().get::<Array>(b"Annots").is_some_and(|a| {
            a.raw_iter().any(|x| matches!(x, hayro_interpret::hayro_syntax::object::MaybeRef::Ref(r) if r == ObjRef::new(n, g)))
        });
        if listed {
            return Ok(((n, g), d, page_id(pg)?));
        }
    }
    bail!("{id} is on no page")
}

fn page_id(pg: &hayro_interpret::hayro_syntax::page::Page) -> Result<(u32, i32)> {
    let id = pg.raw().obj_id().context("a page that is not an object of its own")?;
    Ok(pdf::num(id))
}

fn rect_text(d: &Dict) -> Option<String> {
    let a = d.get::<Array>(b"Rect")?;
    let v: Vec<f64> = a.iter::<f64>().collect();
    (v.len() == 4).then(|| format!("[{} {} {} {}]", f(v[0]), f(v[1]), f(v[2]), f(v[3])))
}

/// The boxes of the anchor's characters in a printed line (the whole line without one), one per
/// run of characters.
fn anchor_quads(pl: &PrintedLine, anchor: Option<&str>) -> Option<Vec<Rect>> {
    let glyphs = &pl.glyphs;
    let (a, b) = match anchor {
        None => (0, glyphs.len()),
        Some(text) => {
            // Chars to glyphs (a glyph may be several chars: a ligature).
            let mut s = String::new();
            let mut starts = Vec::new();
            for g in glyphs {
                starts.push(s.chars().count());
                s.push_str(&g.text);
            }
            let byte = s.find(text)?;
            let from = s[..byte].chars().count();
            let to = from + text.chars().count();
            let a = starts.iter().rposition(|&st| st <= from)?;
            let b = starts.iter().position(|&st| st >= to).unwrap_or(glyphs.len());
            (a, b)
        }
    };
    let rect = glyphs[a..b].iter().filter(|g| !g.text.trim().is_empty()).map(|g| g.rect).reduce(|x, y| x.union(y))?;
    Some(vec![rect])
}

fn f(x: f64) -> String {
    let s = format!("{x:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// A PDF text string: UTF-16BE with its mark, in hex.
fn pdf_text(s: &str) -> String {
    let mut out = String::from("<FEFF");
    for u in s.encode_utf16() {
        let _ = write!(out, "{u:04X}");
    }
    out.push('>');
    out
}

/// An incremental update being built: new and replaced objects, then a cross-reference section
/// of the same kind as the file's last one (a table or a stream), pointing back to it.
struct Update<'a> {
    data: &'a [u8],
    next: u32,
    objs: Vec<(u32, i32, Vec<u8>)>,
    root: String,
    info: Option<String>,
    id: Option<String>,
    prev: usize,
    stream: bool,
    encrypted: bool,
}

impl<'a> Update<'a> {
    fn new(data: &'a [u8]) -> Result<Update<'a>> {
        let at = rfind(data, b"startxref").context("no startxref: a damaged PDF (open and save it in a PDF viewer first)")?;
        let prev: usize = token_after(data, at + 9).and_then(|t| t.parse().ok()).context("a damaged startxref")?;
        let tail = data.get(prev..).context("startxref points past the end")?;
        let tail = &tail[skip_ws(tail, 0)..];
        let (dict, stream) = if tail.starts_with(b"xref") {
            let t = find(tail, b"trailer").context("no trailer")?;
            let d = skip_ws(tail, t + 7);
            (value_end(tail, d).map(|e| &tail[d..e]).context("a damaged trailer")?, false)
        } else {
            let d = find(tail, b"<<").context("a damaged cross-reference stream")?;
            (value_end(tail, d).map(|e| &tail[d..e]).context("a damaged cross-reference stream")?, true)
        };
        let entries = dict_entries(dict);
        let get = |k: &str| entries.iter().find(|(key, _)| key == k).map(|(_, v)| String::from_utf8_lossy(v).trim().to_string());
        let size: u32 = get("Size").and_then(|s| s.parse().ok()).context("the trailer has no /Size")?;
        Ok(Update {
            data,
            next: size,
            objs: Vec::new(),
            root: get("Root").context("the trailer has no /Root")?,
            info: get("Info"),
            id: get("ID"),
            prev,
            stream,
            encrypted: get("Encrypt").is_some(),
        })
    }

    fn add(&mut self, dict: String) -> u32 {
        let n = self.next;
        self.next += 1;
        self.objs.push((n, 0, dict.into_bytes()));
        n
    }

    fn add_stream(&mut self, dict: String, body: Vec<u8>) -> u32 {
        let open = dict.strip_suffix(">>").unwrap_or(&dict);
        let dict = format!("{open}/Length {}>>", body.len());
        let mut raw = dict.into_bytes();
        raw.extend_from_slice(b"\nstream\n");
        raw.extend_from_slice(&body);
        raw.extend_from_slice(b"\nendstream");
        let n = self.next;
        self.next += 1;
        self.objs.push((n, 0, raw));
        n
    }

    /// List annotations `new` on page `page`: the page (or its `/Annots` array) written anew.
    fn add_annots(&mut self, pdf: &Pdf, page: (u32, i32), new: &[u32]) -> Result<()> {
        let refs: String = new.iter().map(|n| format!(" {n} 0 R")).collect();
        let pid: ObjectIdentifier = ObjRef::new(page.0, page.1).into();
        let pd = pdf.xref().get::<Dict>(pid).context("the page is gone")?;
        let raw = pd.data();
        let entries = dict_entries(raw);
        match entries.iter().find(|(k, _)| k == "Annots") {
            Some((_, v)) if v.trim_ascii_start().starts_with(b"[") => {
                // In the page: the page anew, its array longer.
                let v = v.trim_ascii();
                let mut arr = v[..v.len() - 1].to_vec();
                arr.extend_from_slice(refs.as_bytes());
                arr.push(b']');
                let new_page = replace_value(raw, "Annots", &arr);
                self.objs.push((page.0, page.1, new_page));
            }
            Some(_) => {
                // An array of its own: that array anew.
                let r = pd.get_ref(b"Annots").context("a damaged /Annots")?;
                let a = pdf.xref().get::<Array>(r.into()).context("a damaged /Annots")?;
                let body = a.data();
                let body = body.trim_ascii();
                let inner = body.strip_prefix(b"[").and_then(|b| b.strip_suffix(b"]")).unwrap_or(body);
                let mut arr = b"[".to_vec();
                arr.extend_from_slice(inner);
                arr.extend_from_slice(refs.as_bytes());
                arr.push(b']');
                self.objs.push((r.obj_number, r.gen_number, arr));
            }
            None => {
                let new_page = add_entry(raw, &format!("/Annots [{}]", refs.trim()));
                self.objs.push((page.0, page.1, new_page));
            }
        }
        Ok(())
    }

    fn finish(mut self) -> Vec<u8> {
        let mut out = self.data.to_vec();
        if !out.ends_with(b"\n") {
            out.push(b'\n');
        }
        let mut offsets: Vec<(u32, i32, usize)> = Vec::new();
        for (n, g, body) in &self.objs {
            offsets.push((*n, *g, out.len()));
            out.extend_from_slice(format!("{n} {g} obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let mut trailer = format!("/Root {}", self.root);
        if let Some(i) = &self.info {
            let _ = write!(trailer, "/Info {i}");
        }
        if let Some(id) = &self.id {
            let _ = write!(trailer, "/ID {id}");
        }
        let _ = write!(trailer, "/Prev {}", self.prev);
        if self.stream {
            let me = self.next;
            self.next += 1;
            let here = out.len();
            offsets.push((me, 0, here));
            offsets.sort_by_key(|o| o.0);
            let mut rows = Vec::new();
            let mut index = String::new();
            for (n, g, off) in &offsets {
                let _ = write!(index, "{n} 1 ");
                rows.push(1u8);
                rows.extend_from_slice(&(*off as u32).to_be_bytes());
                rows.extend_from_slice(&(*g as u16).to_be_bytes());
            }
            out.extend_from_slice(
                format!("{me} 0 obj\n<</Type/XRef/Size {}/W [1 4 2]/Index [{}]{trailer}/Length {}>>\nstream\n", self.next, index.trim_end(), rows.len()).as_bytes(),
            );
            out.extend_from_slice(&rows);
            out.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{here}\n%%EOF\n").as_bytes());
        } else {
            offsets.sort_by_key(|o| o.0);
            let here = out.len();
            let mut x = String::from("xref\n");
            for (n, g, off) in &offsets {
                let _ = write!(x, "{n} 1\n{off:010} {g:05} n \n");
            }
            let _ = write!(x, "trailer\n<</Size {}{trailer}>>\nstartxref\n{here}\n%%EOF\n", self.next);
            out.extend_from_slice(x.as_bytes());
        }
        out
    }
}

// --- Just enough PDF syntax to find a dictionary's entries. ---

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
}

fn is_delim(c: u8) -> bool {
    is_ws(c) || matches!(c, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn skip_ws(d: &[u8], mut i: usize) -> usize {
    while i < d.len() {
        if is_ws(d[i]) {
            i += 1;
        } else if d[i] == b'%' {
            while i < d.len() && d[i] != b'\n' && d[i] != b'\r' {
                i += 1;
            }
        } else {
            break;
        }
    }
    i
}

fn token_after(d: &[u8], i: usize) -> Option<String> {
    let s = skip_ws(d, i);
    let mut e = s;
    while e < d.len() && !is_delim(d[e]) {
        e += 1;
    }
    (e > s).then(|| String::from_utf8_lossy(&d[s..e]).into_owned())
}

/// Where the object starting at `i` ends (after it).
fn value_end(d: &[u8], i: usize) -> Option<usize> {
    let c = *d.get(i)?;
    match c {
        b'<' if d.get(i + 1) == Some(&b'<') => {
            let mut j = i + 2;
            loop {
                j = skip_ws(d, j);
                if d.get(j..j + 2)? == b">>" {
                    return Some(j + 2);
                }
                j = value_end(d, j)?;
            }
        }
        b'[' => {
            let mut j = i + 1;
            loop {
                j = skip_ws(d, j);
                if *d.get(j)? == b']' {
                    return Some(j + 1);
                }
                j = value_end(d, j)?;
            }
        }
        b'(' => {
            let (mut j, mut depth) = (i + 1, 1);
            while depth > 0 {
                match *d.get(j)? {
                    b'\\' => j += 1,
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                j += 1;
            }
            Some(j)
        }
        b'<' => Some(i + find(&d[i..], b">")? + 1),
        b'/' => {
            let mut j = i + 1;
            while j < d.len() && !is_delim(d[j]) {
                j += 1;
            }
            Some(j)
        }
        _ => {
            // A number, `true`, `null` — or a reference, `12 0 R`.
            let word = |j: usize| {
                let mut e = j;
                while e < d.len() && !is_delim(d[e]) {
                    e += 1;
                }
                e
            };
            let e1 = word(i);
            if e1 == i {
                return None;
            }
            let s2 = skip_ws(d, e1);
            let e2 = word(s2);
            let s3 = skip_ws(d, e2);
            let is_int = |a: usize, b: usize| b > a && d[a..b].iter().all(u8::is_ascii_digit);
            if is_int(i, e1) && is_int(s2, e2) && d.get(s3) == Some(&b'R') && d.get(s3 + 1).is_none_or(|&c| is_delim(c)) {
                return Some(s3 + 1);
            }
            Some(e1)
        }
    }
}

/// The top-level entries of a dictionary's bytes (`<< … >>`): key (no slash) and value bytes.
fn dict_entries(raw: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let Some(start) = find(raw, b"<<") else { return out };
    let mut i = start + 2;
    loop {
        i = skip_ws(raw, i);
        if raw.get(i..i + 2).is_none_or(|t| t == b">>") || raw.get(i) != Some(&b'/') {
            break;
        }
        let Some(ke) = value_end(raw, i) else { break };
        let key = String::from_utf8_lossy(&raw[i + 1..ke]).into_owned();
        let vs = skip_ws(raw, ke);
        let Some(ve) = value_end(raw, vs) else { break };
        out.push((key, raw[vs..ve].to_vec()));
        i = ve;
    }
    out
}

/// The dictionary `raw` with entry `key`'s value replaced.
fn replace_value(raw: &[u8], key: &str, value: &[u8]) -> Vec<u8> {
    let Some(start) = find(raw, b"<<") else { return raw.to_vec() };
    let mut i = start + 2;
    loop {
        i = skip_ws(raw, i);
        if raw.get(i) != Some(&b'/') {
            return raw.to_vec();
        }
        let Some(ke) = value_end(raw, i) else { return raw.to_vec() };
        let vs = skip_ws(raw, ke);
        let Some(ve) = value_end(raw, vs) else { return raw.to_vec() };
        if &raw[i + 1..ke] == key.as_bytes() {
            let mut out = raw[..vs].to_vec();
            out.extend_from_slice(value);
            out.extend_from_slice(&raw[ve..]);
            return out;
        }
        i = ve;
    }
}

/// The dictionary `raw` with `entry` added before its end.
fn add_entry(raw: &[u8], entry: &str) -> Vec<u8> {
    let end = raw.iter().rposition(|_| true).and_then(|_| rfind(raw, b">>")).unwrap_or(raw.len());
    let mut out = raw[..end].to_vec();
    out.extend_from_slice(entry.as_bytes());
    out.extend_from_slice(&raw[end..]);
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn dictionaries() {
        let raw = b"<</Type/Page/Parent 1 0 R/MediaBox [0 0 595 842]/Annots[3 0 R 4 0 R]/Contents (a (b) \\) c)/N 12>>";
        let e = dict_entries(raw);
        let keys: Vec<&str> = e.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["Type", "Parent", "MediaBox", "Annots", "Contents", "N"]);
        assert_eq!(e[1].1, b"1 0 R");
        assert_eq!(e[3].1, b"[3 0 R 4 0 R]");
        assert_eq!(replace_value(raw, "Annots", b"[9 0 R]"), b"<</Type/Page/Parent 1 0 R/MediaBox [0 0 595 842]/Annots[9 0 R]/Contents (a (b) \\) c)/N 12>>".to_vec());
        assert_eq!(add_entry(b"<</A 1>>", "/B 2"), b"<</A 1/B 2>>".to_vec());
        assert_eq!(f(12.0), "12");
        assert_eq!(f(-0.001), "0");
        assert_eq!(pdf_text("hé"), "<FEFF006800E9>");
    }

    use crate::critic::{render_text, View};
    use crate::pdf::tests::{sample_pdf, sample_pdf_stream};
    use crate::{fixtures, read, Format};

    fn run(data: &[u8], edit: Edit) -> (Vec<u8>, Doc) {
        let out = crate::apply(Format::Pdf, data.to_vec(), &edit, "tidepool").unwrap();
        assert!(out.starts_with(data), "an incremental update keeps the file's bytes");
        let doc = read(Format::Pdf, out.clone()).unwrap();
        (out, doc)
    }

    fn line(doc: &Doc, i: usize) -> String {
        render_text(doc, View::Markup, i..i + 1).trim_end().split_once("  ").unwrap().1.to_string()
    }

    #[test]
    fn writes_on_both_kinds_of_cross_reference() {
        for src in [sample_pdf(), sample_pdf_stream()] {
            let (out, doc) = run(&src, Edit::Reply { id: "c6".into(), text: "Done in a1b2c3".into() });
            let reply = doc.comments.iter().find(|c| c.text == "Done in a1b2c3").unwrap().id.clone();
            assert!(line(&doc, 0).ends_with(&format!("| c7 tidepool: Agreed too é | {reply} tidepool: Done in a1b2c3<<}}.")), "{}", line(&doc, 0));
            // Updates stack.
            let (out, doc) = run(&out, Edit::Resolve { id: reply });
            assert!(doc.comment("c6").unwrap().resolved);
            let (out, doc) = run(&out, Edit::Comment { line: "1:2".into(), anchor: Some("systems".into()), text: "Name them".into() });
            assert!(line(&doc, 1).contains("{==systems==}{>>c") && line(&doc, 1).contains(" tidepool: Name them<<}"), "{}", line(&doc, 1));
            let (out, doc) = run(&out, Edit::Accept { id: "t8".into() });
            assert_eq!(doc.change("t8").unwrap().state.as_deref(), Some("Accepted"));
            let (_, doc) = run(&out, Edit::Reject { id: "t12".into() });
            assert_eq!(doc.change("t12").unwrap().state.as_deref(), Some("Rejected"));
        }
    }

    /// Every object written in an update parses as one whole value.
    #[test]
    fn written_objects_are_whole() {
        let src = sample_pdf();
        let (out, _) = run(&src, Edit::Comment { line: "1:1".into(), anchor: Some("users".into()), text: "x".into() });
        let tail = &out[src.len()..];
        let text = String::from_utf8_lossy(tail);
        for obj in text.split(" obj\n").skip(1) {
            let body = obj.as_bytes();
            let end = value_end(body, 0).expect("a whole value");
            let rest = String::from_utf8_lossy(&body[end..]);
            assert!(rest.starts_with("\nendobj") || rest.starts_with("\nstream"), "{}", &obj[..obj.len().min(200)]);
        }
    }

    #[test]
    fn a_page_with_no_annotations_and_errors() {
        let src = fixtures::pdf(&["Only line here."], &[], false);
        let (_, doc) = run(&src, Edit::Comment { line: "1:1".into(), anchor: None, text: "Whole line".into() });
        assert_eq!(doc.comments[0].anchor, "Only line here.");
        let err = |e: Edit| crate::apply(Format::Pdf, sample_pdf(), &e, "t").unwrap_err().to_string();
        assert!(err(Edit::Accept { id: "c6".into() }).contains("is a comment"));
        assert!(err(Edit::Reply { id: "t8".into(), text: "x".into() }).contains("is a change"));
        assert!(err(Edit::Comment { line: "1:9".into(), anchor: None, text: "x".into() }).contains("no line 1:9"));
        assert!(err(Edit::Comment { line: "1:1".into(), anchor: Some("zebra".into()), text: "x".into() }).contains("not in line"));
    }
}
