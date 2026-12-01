//! Writing a .docx: reply to a comment, resolve a thread, add a comment, accept or reject a
//! tracked change. Only the parts that change are written anew, and within them only the
//! elements that change.
//!
//! A comment lives in six places: `comments.xml` (its text), `commentsExtended.xml` (its thread
//! and done flag, by the `w14:paraId` of its last paragraph), `commentsIds.xml` and
//! `commentsExtensible.xml` (Word's durable id and UTC date), and the document (its range
//! markers and reference run); the parts are listed in the content types and the document's
//! relationships.

use crate::docx::{self, TRACKED};
use crate::model::{Doc, Key};
use crate::package::Package;
use crate::xml::{escape, fragment, Elem, Node, Tree};
use crate::Edit;
use anyhow::{anyhow, bail, Context, Result};
use std::sync::atomic::{AtomicU32, Ordering};

const NS_W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const NS_W15: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const NS_W16CID: &str = "http://schemas.microsoft.com/office/word/2016/wordml/cid";
const NS_W16CEX: &str = "http://schemas.microsoft.com/office/word/2018/wordml/cex";

/// A comment part: name, root element, the namespaces it needs, relationship and content type.
type Part = (&'static str, &'static str, &'static [(&'static str, &'static str)], &'static str, &'static str);

const PARTS: [Part; 4] = [
    (
        "word/comments.xml",
        "w:comments",
        &[("xmlns:w", NS_W), ("xmlns:w14", NS_W14)],
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml",
    ),
    (
        "word/commentsExtended.xml",
        "w15:commentsEx",
        &[("xmlns:w15", NS_W15)],
        "http://schemas.microsoft.com/office/2011/relationships/commentsExtended",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml",
    ),
    (
        "word/commentsIds.xml",
        "w16cid:commentsIds",
        &[("xmlns:w16cid", NS_W16CID)],
        "http://schemas.microsoft.com/office/2016/09/relationships/commentsIds",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml",
    ),
    (
        "word/commentsExtensible.xml",
        "w16cex:commentsExtensible",
        &[("xmlns:w16cex", NS_W16CEX)],
        "http://schemas.microsoft.com/office/2018/08/relationships/commentsExtensible",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtensible+xml",
    ),
];

/// The parts whose text is read as lines, where comment markers can be.
const TEXT_PARTS: [&str; 3] = ["word/document.xml", "word/footnotes.xml", "word/endnotes.xml"];

pub fn apply(data: Vec<u8>, edit: &Edit, author: &str) -> Result<Vec<u8>> {
    let mut pkg = Package::open(data)?;
    let doc = docx::read_package(&pkg)?;
    let mut w = Writer { pkg: &mut pkg, parts: Default::default() };
    match edit {
        Edit::Reply { id, text } => w.reply(&doc, id, text, author)?,
        Edit::Resolve { id } => w.resolve(&doc, id)?,
        Edit::Comment { line, anchor, text } => w.comment(&doc, line, anchor.as_deref(), text, author)?,
        Edit::Accept { id } => w.decide(&doc, id, true)?,
        Edit::Reject { id } => w.decide(&doc, id, false)?,
    }
    w.save()?;
    pkg.to_bytes()
}

struct Writer<'a> {
    pkg: &'a mut Package,
    /// Parts read for changing, written back by `save`.
    parts: std::collections::BTreeMap<String, Tree>,
}

impl Writer<'_> {
    fn tree(&mut self, name: &str) -> Result<Option<&mut Tree>> {
        if !self.parts.contains_key(name) {
            match docx::parse(self.pkg, name)? {
                Some(t) => {
                    self.parts.insert(name.to_string(), t);
                }
                None => return Ok(None),
            }
        }
        Ok(self.parts.get_mut(name))
    }

    /// A comment part, made (and listed) when the file has none.
    fn comment_part(&mut self, i: usize) -> Result<&mut Elem> {
        let (name, root, ns, rel, ctype) = PARTS[i];
        if self.tree(name)?.is_none() {
            let attrs: String = ns.iter().map(|(k, v)| format!(" {k}=\"{v}\"")).collect();
            let xml = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n<{root}{attrs}></{root}>");
            self.parts.insert(name.to_string(), Tree::parse(xml.as_bytes())?);
            self.list_part(name, rel, ctype)?;
        }
        let r = self.parts.get_mut(name).and_then(Tree::root_mut).with_context(|| format!("{name} has no root"))?;
        // A part another tool wrote may lack a namespace these elements use.
        for (k, v) in ns {
            if r.attr(k).is_none() {
                r.set_attr(k, v);
            }
        }
        Ok(r)
    }

    fn list_part(&mut self, name: &str, rel: &str, ctype: &str) -> Result<()> {
        let target = name.trim_start_matches("word/");
        let rels = self.tree("word/_rels/document.xml.rels")?.and_then(Tree::root_mut).context("the document has no relationships part")?;
        if !rels.elems().any(|r| r.attr("Type") == Some(rel)) {
            let mut n = 1;
            while rels.elems().any(|r| r.attr("Id") == Some(&format!("rId{n}"))) {
                n += 1;
            }
            rels.children.extend(fragment(&format!("<Relationship Id=\"rId{n}\" Type=\"{rel}\" Target=\"{target}\"/>"))?);
        }
        let types = self.tree("[Content_Types].xml")?.and_then(Tree::root_mut).context("the document has no content types")?;
        let part = format!("/{name}");
        if !types.elems().any(|o| o.attr("PartName") == Some(&part)) {
            types.children.extend(fragment(&format!("<Override PartName=\"{part}\" ContentType=\"{ctype}\"/>"))?);
        }
        Ok(())
    }

    fn save(self) -> Result<()> {
        for (name, tree) in self.parts {
            self.pkg.set(&name, tree.to_bytes());
        }
        Ok(())
    }

    /// The comment's `w14:paraId` (its last paragraph's), given one when it has none.
    fn para_id(&mut self, w_id: &str) -> Result<String> {
        let comments = self.comment_part(0)?;
        let c = comments.elems_mut().find(|c| c.name == "w:comment" && c.attr("w:id") == Some(w_id)).with_context(|| format!("no comment {w_id} in comments.xml"))?;
        let p = c.elems_mut().filter(|p| p.name == "w:p").last().context("a comment with no paragraph")?;
        if let Some(id) = p.attr("w14:paraId") {
            return Ok(id.to_string());
        }
        let id = hex_id();
        p.set_attr("w14:paraId", &id);
        Ok(id)
    }

    /// Write a new comment's own parts; its `w:id`.
    fn new_comment(&mut self, text: &str, author: &str, parent: Option<&str>) -> Result<String> {
        let parent_para = match parent {
            Some(p) => Some(self.para_id(p)?),
            None => None,
        };
        let comments = self.comment_part(0)?;
        let next = comments.elems().filter_map(|c| c.attr("w:id")?.parse::<i64>().ok()).max().map_or(0, |m| m + 1);
        let (para, durable, date) = (hex_id(), hex_id(), crate::now_iso());
        let initials: String = author.split_whitespace().filter_map(|w| w.chars().next()).collect::<String>().to_uppercase();
        let paras: String = text
            .split('\n')
            .enumerate()
            .map(|(i, line)| {
                let pid = if i + 1 == text.split('\n').count() { para.clone() } else { hex_id() };
                let mark = if i == 0 { "<w:r><w:rPr><w:rStyle w:val=\"CommentReference\"/></w:rPr><w:annotationRef/></w:r>" } else { "" };
                format!("<w:p w14:paraId=\"{pid}\" w14:textId=\"77777777\"><w:pPr><w:pStyle w:val=\"CommentText\"/></w:pPr>{mark}<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>", escape(line))
            })
            .collect();
        comments.children.extend(fragment(&format!(
            "<w:comment w:id=\"{next}\" w:author=\"{}\" w:date=\"{date}\" w:initials=\"{}\">{paras}</w:comment>",
            escape(author),
            escape(&initials)
        ))?);
        let ex = match &parent_para {
            Some(pp) => {
                // The parent needs its own entry for the link to hold.
                let exs = self.comment_part(1)?;
                if !exs.elems().any(|e| e.attr("w15:paraId") == Some(pp)) {
                    exs.children.extend(fragment(&format!("<w15:commentEx w15:paraId=\"{pp}\" w15:done=\"0\"/>"))?);
                }
                format!("<w15:commentEx w15:paraId=\"{para}\" w15:paraIdParent=\"{pp}\" w15:done=\"0\"/>")
            }
            None => format!("<w15:commentEx w15:paraId=\"{para}\" w15:done=\"0\"/>"),
        };
        self.comment_part(1)?.children.extend(fragment(&ex)?);
        self.comment_part(2)?.children.extend(fragment(&format!("<w16cid:commentId w16cid:paraId=\"{para}\" w16cid:durableId=\"{durable}\"/>"))?);
        self.comment_part(3)?.children.extend(fragment(&format!("<w16cex:commentExtensible w16cex:durableId=\"{durable}\" w16cex:dateUtc=\"{date}\"/>"))?);
        Ok(next.to_string())
    }

    fn reply(&mut self, doc: &Doc, id: &str, text: &str, author: &str) -> Result<()> {
        let c = doc.comment(id).ok_or_else(|| no_such(doc, id, "comment"))?;
        let Key::DocxComment(w_id) = &c.key else { bail!("{id} is not a Word comment") };
        let new = self.new_comment(text, author, Some(w_id))?;
        // The reply's markers go beside its parent's.
        for part in TEXT_PARTS {
            let Some(root) = self.tree(part)?.and_then(Tree::root_mut) else { continue };
            let start = find(root, &|e| e.name == "w:commentRangeStart" && e.attr("w:id") == Some(w_id));
            let end = find(root, &|e| e.name == "w:commentRangeEnd" && e.attr("w:id") == Some(w_id));
            let refr = find(root, &|e| e.name == "w:r" && e.child("w:commentReference").is_some_and(|r| r.attr("w:id") == Some(w_id)));
            if start.is_none() && end.is_none() && refr.is_none() {
                continue;
            }
            // From the last place to the first, so earlier places stay put.
            if let Some(p) = refr.as_ref().or(end.as_ref()) {
                insert_after(root, p, &reference_run(&new))?;
            }
            if let Some(p) = &end {
                insert_after(root, p, &format!("<w:commentRangeEnd w:id=\"{new}\"/>"))?;
            }
            if let Some(p) = &start {
                insert_after(root, p, &format!("<w:commentRangeStart w:id=\"{new}\"/>"))?;
            }
            return Ok(());
        }
        Ok(())
    }

    fn resolve(&mut self, doc: &Doc, id: &str) -> Result<()> {
        let i = doc.comments.iter().position(|c| c.id == id).ok_or_else(|| no_such(doc, id, "comment"))?;
        let root = &doc.comments[doc.root_of(i)];
        let Key::DocxComment(w_id) = &root.key else { bail!("{id} is not a Word comment") };
        let para = self.para_id(w_id)?;
        let exs = self.comment_part(1)?;
        let found = exs.elems().position(|e| e.attr("w15:paraId") == Some(&para));
        if let Some(i) = found {
            if let Some(e) = exs.elems_mut().nth(i) {
                e.set_attr("w15:done", "1");
            }
        } else {
            exs.children.extend(fragment(&format!("<w15:commentEx w15:paraId=\"{para}\" w15:done=\"1\"/>"))?);
        }
        Ok(())
    }

    fn comment(&mut self, doc: &Doc, label: &str, anchor: Option<&str>, text: &str, author: &str) -> Result<()> {
        let li = doc.line_index(label).ok_or_else(|| anyhow!("no line {label} (lines are 1 to {})", doc.lines.len()))?;
        let Key::DocxNode(part, n) = doc.lines[li].at.clone() else { bail!("line {label} can't take a comment") };
        let new = self.new_comment(text, author, None)?;
        let root = self.tree(&part)?.and_then(Tree::root_mut).with_context(|| format!("no {part}"))?;
        let line = nth(root, n).with_context(|| format!("line {label} is not where it was in {part}"))?;
        let paras: Vec<Vec<usize>> = {
            let el = at(root, &line);
            if el.name == "w:p" {
                vec![line.clone()]
            } else {
                all(el, &|e| e.name == "w:p").into_iter().map(|p| [line.clone(), p].concat()).collect()
            }
        };
        let (first, last) = (paras.first().context("an empty line")?.clone(), paras.last().unwrap().clone());
        let (start, end) = match anchor {
            None => {
                // The whole line: from after the first paragraph's properties to the end of the last.
                let p = at(root, &first);
                let s = p.children.iter().position(|n| matches!(n, Node::Elem(e) if e.name != "w:pPr")).unwrap_or(p.children.len());
                (Spot { parent: first, index: s }, Spot { parent: last.clone(), index: at(root, &last).children.len() })
            }
            Some(a) => find_anchor(root, &paras, a).with_context(|| {
                format!("{a:?} is not in line {label} as it reads with every change accepted (`nib-doc text --plain --lines {label}`)")
            })?,
        };
        // The end first: inserting there leaves the start's place alone.
        let after_end = format!("<w:commentRangeEnd w:id=\"{new}\"/>{}", reference_run(&new));
        insert_at(root, &end, &after_end)?;
        insert_at(root, &start, &format!("<w:commentRangeStart w:id=\"{new}\"/>"))?;
        Ok(())
    }

    fn decide(&mut self, doc: &Doc, id: &str, accept: bool) -> Result<()> {
        let ch = doc.change(id).ok_or_else(|| no_such(doc, id, "change"))?;
        let mut keys: Vec<(String, usize)> = ch.keys.iter().filter_map(|k| if let Key::DocxElem(p, n) = k { Some((p.clone(), *n)) } else { None }).collect();
        // From the last element to the first: deciding one renumbers only those after it.
        keys.sort_by_key(|k| std::cmp::Reverse(k.1));
        for (part, n) in keys {
            let root = self.tree(&part)?.and_then(Tree::root_mut).with_context(|| format!("no {part}"))?;
            let path = nth_tracked(root, n).with_context(|| format!("change {id} is not where it was in {part}"))?;
            decide_one(root, &path, accept)?;
        }
        Ok(())
    }
}

fn no_such(doc: &Doc, id: &str, what: &str) -> anyhow::Error {
    let ids: Vec<&str> = if what == "comment" { doc.comments.iter().map(|c| c.id.as_str()).collect() } else { doc.changes.iter().map(|c| c.id.as_str()).collect() };
    if ids.is_empty() {
        anyhow!("no {what} {id}: the document has none")
    } else {
        anyhow!("no {what} {id} (there are {})", ids.join(", "))
    }
}

fn reference_run(id: &str) -> String {
    format!("<w:r><w:rPr><w:rStyle w:val=\"CommentReference\"/></w:rPr><w:commentReference w:id=\"{id}\"/></w:r>")
}

/// An id Word takes for `w14:paraId` and durable ids: 8 hex digits, below 0x7FFFFFFF.
fn hex_id() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut x = (t as u64) ^ (u64::from(N.fetch_add(1, Ordering::Relaxed)) << 32) ^ u64::from(std::process::id());
    // splitmix64
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    format!("{:08X}", (x as u32 % 0x7FFF_FFFE) + 1)
}

// --- Places in a tree: a path of child (node) indices from the root. ---

fn at<'a>(root: &'a Elem, path: &[usize]) -> &'a Elem {
    let mut e = root;
    for &i in path {
        let Node::Elem(c) = &e.children[i] else { unreachable!("a path through text") };
        e = c;
    }
    e
}

fn at_mut<'a>(root: &'a mut Elem, path: &[usize]) -> &'a mut Elem {
    let mut e = root;
    for &i in path {
        let Node::Elem(c) = &mut e.children[i] else { unreachable!("a path through text") };
        e = c;
    }
    e
}

/// Every element below `e` (not `e`) that `pred` takes, in pre-order, as paths from `e`.
fn all(e: &Elem, pred: &dyn Fn(&Elem) -> bool) -> Vec<Vec<usize>> {
    fn go(e: &Elem, pred: &dyn Fn(&Elem) -> bool, path: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        for (i, n) in e.children.iter().enumerate() {
            if let Node::Elem(c) = n {
                path.push(i);
                if pred(c) {
                    out.push(path.clone());
                }
                go(c, pred, path, out);
                path.pop();
            }
        }
    }
    let mut out = Vec::new();
    go(e, pred, &mut Vec::new(), &mut out);
    out
}

fn find(root: &Elem, pred: &dyn Fn(&Elem) -> bool) -> Option<Vec<usize>> {
    all(root, pred).into_iter().next()
}

/// The n-th element in pre-order, the root being the 0th (how the reader counts).
fn nth(root: &Elem, n: usize) -> Option<Vec<usize>> {
    if n == 0 {
        return Some(Vec::new());
    }
    all(root, &|_| true).into_iter().nth(n - 1)
}

/// The n-th tracked-change element in pre-order (the root counts, as in the reader).
fn nth_tracked(root: &Elem, n: usize) -> Option<Vec<usize>> {
    let tracked = |e: &Elem| TRACKED.contains(&e.name.as_str());
    let mut list = Vec::new();
    if tracked(root) {
        list.push(Vec::new());
    }
    list.extend(all(root, &tracked));
    list.into_iter().nth(n)
}

/// A place between two children.
struct Spot {
    parent: Vec<usize>,
    index: usize,
}

fn insert_at(root: &mut Elem, spot: &Spot, xml: &str) -> Result<()> {
    let nodes = fragment(xml)?;
    let p = at_mut(root, &spot.parent);
    let i = spot.index.min(p.children.len());
    p.children.splice(i..i, nodes);
    Ok(())
}

fn insert_after(root: &mut Elem, path: &[usize], xml: &str) -> Result<()> {
    let (last, parent) = path.split_last().context("no place after the root")?;
    insert_at(root, &Spot { parent: parent.to_vec(), index: last + 1 }, xml)
}

/// The text a run shows (as the reader counts it) and each of its children's share.
fn run_pieces(run: &Elem) -> Vec<(usize, String)> {
    run.children
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let Node::Elem(c) = n else { return None };
            let t = match c.name.as_str() {
                "w:t" => c.text_of(&["w:t"]),
                "w:tab" | "w:ptab" => "\t".into(),
                "w:br" | "w:cr" => " ".into(),
                "w:noBreakHyphen" => "-".into(),
                _ => return None,
            };
            Some((i, t))
        })
        .collect()
}

/// Where `anchor` starts and ends among the runs of `paras` that show (not deleted), splitting
/// runs so it starts and ends between them.
fn find_anchor(root: &mut Elem, paras: &[Vec<usize>], anchor: &str) -> Option<(Spot, Spot)> {
    // The runs, and the visible text they make.
    let mut runs: Vec<(Vec<usize>, usize, usize)> = Vec::new();
    let mut text = String::new();
    for p in paras {
        let el = at(root, p);
        let deleted = |path: &[usize]| {
            let mut e = el;
            for &i in &path[..path.len() - 1] {
                let Node::Elem(c) = &e.children[i] else { return false };
                if c.name == "w:del" || c.name == "w:moveFrom" {
                    return true;
                }
                e = c;
            }
            false
        };
        for r in all(el, &|e| e.name == "w:r") {
            if deleted(&r) {
                continue;
            }
            let t: String = run_pieces(at(el, &r)).into_iter().map(|(_, t)| t).collect();
            let from = text.chars().count();
            text.push_str(&t);
            runs.push(([p.clone(), r].concat(), from, text.chars().count()));
        }
        text.push(' ');
    }
    let byte = text.find(anchor)?;
    let from = text[..byte].chars().count();
    let to = from + anchor.chars().count();
    // The end first, so splitting it leaves the start's run where it is.
    let (end_run, er_from, _) = runs.iter().rev().find(|(_, a, b)| *a < to && to <= *b)?.clone();
    let mut end = split_run(root, &end_run, to - er_from).spot;
    let (start_run, sr_from, _) = runs.iter().find(|(_, a, b)| *a <= from && from < *b)?.clone();
    let start = split_run(root, &start_run, from - sr_from);
    // Splitting the start's run made one node two: what came after it moved along.
    let (s_last, s_parent) = start_run.split_last()?;
    if start.split && *s_parent == end.parent[..] && *s_last < end.index {
        end.index += 1;
    }
    Some((start.spot, end))
}

struct Split {
    spot: Spot,
    split: bool,
}

/// Split the run at `path` after `k` chars of its text; the place between the halves (or before
/// or after the run when `k` is at an end).
fn split_run(root: &mut Elem, path: &[usize], k: usize) -> Split {
    let (last, parent) = path.split_last().expect("a run has a parent");
    let run = at(root, path).clone();
    let total: usize = run_pieces(&run).iter().map(|(_, t)| t.chars().count()).sum();
    if k == 0 {
        return Split { spot: Spot { parent: parent.to_vec(), index: *last }, split: false };
    }
    if k >= total {
        return Split { spot: Spot { parent: parent.to_vec(), index: last + 1 }, split: false };
    }
    let mut a = run.clone();
    let mut b = run.clone();
    a.children.clear();
    b.children.clear();
    let mut seen = 0usize;
    for (i, n) in run.children.iter().enumerate() {
        let Node::Elem(c) = n else {
            a.children.push(n.clone());
            continue;
        };
        if c.name == "w:rPr" {
            a.children.push(n.clone());
            b.children.push(n.clone());
            continue;
        }
        let len = run_pieces(&run).into_iter().find(|(j, _)| *j == i).map(|(_, t)| t.chars().count()).unwrap_or(0);
        if seen + len <= k {
            a.children.push(n.clone());
        } else if seen >= k {
            b.children.push(n.clone());
        } else {
            // A `w:t` the split goes through.
            let t = c.text_of(&["w:t"]);
            let cut = t.char_indices().nth(k - seen).map(|(x, _)| x).unwrap_or(t.len());
            for (half, dest) in [(&t[..cut], &mut a), (&t[cut..], &mut b)] {
                let mut piece = Elem::new("w:t", &[("xml:space", "preserve")]);
                piece.children.push(Node::Text(escape(half).into_bytes()));
                dest.children.push(Node::Elem(piece));
            }
        }
        seen += len;
    }
    let p = at_mut(root, parent);
    p.children.splice(*last..=*last, [Node::Elem(a), Node::Elem(b)]);
    Split { spot: Spot { parent: parent.to_vec(), index: last + 1 }, split: true }
}

/// Accept or reject the tracked-change element at `path`.
fn decide_one(root: &mut Elem, path: &[usize], accept: bool) -> Result<()> {
    let (last, parent_path) = path.split_last().context("a change at the root")?;
    let el = at(root, path).clone();
    let parent = at(root, parent_path).name.clone();
    let grand = if parent_path.is_empty() { String::new() } else { at(root, &parent_path[..parent_path.len() - 1]).name.clone() };
    match el.name.as_str() {
        "w:rPrChange" | "w:pPrChange" => {
            if !accept {
                // The properties as they were, in place of the changed ones.
                let old = el.child(if el.name == "w:rPrChange" { "w:rPr" } else { "w:pPr" }).cloned();
                let p = at_mut(root, parent_path);
                let keep: Vec<Node> = p
                    .children
                    .iter()
                    .filter(|n| matches!(n, Node::Elem(e) if e.name == "w:rPr" || e.name == "w:sectPr") && el.name == "w:pPrChange")
                    .cloned()
                    .collect();
                p.children = old.map(|o| o.children).unwrap_or_default();
                p.children.extend(keep);
                return Ok(());
            }
            at_mut(root, parent_path).children.remove(*last);
        }
        // A paragraph's break: in the properties of its mark.
        "w:ins" | "w:del" if parent == "w:rPr" && grand == "w:pPr" => {
            at_mut(root, parent_path).children.remove(*last);
            let join = (el.name == "w:del") == accept;
            if join {
                join_paragraph(root, &parent_path[..parent_path.len() - 2]);
            }
        }
        "w:ins" | "w:del" if parent == "w:trPr" => {
            let row = &parent_path[..parent_path.len() - 1];
            if (el.name == "w:del") == accept {
                remove_keeping_marks(root, row);
            } else {
                at_mut(root, parent_path).children.remove(*last);
            }
        }
        "w:ins" | "w:moveTo" | "w:del" | "w:moveFrom" => {
            let inserted = el.name == "w:ins" || el.name == "w:moveTo";
            if inserted == accept {
                // Keep the content, drop the wrapper; deleted text becomes text again.
                let mut kids = el.children.clone();
                if !inserted {
                    for n in &mut kids {
                        if let Node::Elem(e) = n {
                            undelete(e);
                        }
                    }
                }
                at_mut(root, parent_path).children.splice(*last..=*last, kids);
            } else {
                remove_keeping_marks(root, path);
            }
        }
        other => bail!("can't decide a {other}"),
    }
    Ok(())
}

fn undelete(e: &mut Elem) {
    match e.name.as_str() {
        "w:delText" => e.rename("w:t"),
        "w:delInstrText" => e.rename("w:instrText"),
        _ => {}
    }
    for c in e.elems_mut() {
        undelete(c);
    }
}

/// Remove the element at `path`, keeping the comment and bookmark markers inside it (a comment
/// on deleted text stays, on the place where the text was).
fn remove_keeping_marks(root: &mut Elem, path: &[usize]) {
    let el = at(root, path);
    let marks: Vec<Node> = all(el, &|e| {
        matches!(e.name.as_str(), "w:commentRangeStart" | "w:commentRangeEnd" | "w:bookmarkStart" | "w:bookmarkEnd") || (e.name == "w:r" && e.child("w:commentReference").is_some())
    })
    .into_iter()
    .map(|p| {
        let mut e = at(el, &p).clone();
        if e.name == "w:r" {
            e.children.retain(|n| matches!(n, Node::Elem(c) if c.name == "w:rPr" || c.name == "w:commentReference"));
        }
        Node::Elem(e)
    })
    .collect();
    let (last, parent) = path.split_last().expect("not the root");
    // In a table row's place, markers would sit between rows: drop them with it.
    let marks = if at(root, path).name == "w:tr" { Vec::new() } else { marks };
    at_mut(root, parent).children.splice(*last..=*last, marks);
}

/// Join the paragraph at `path` to the next one, as Word does when its break is deleted: its
/// content goes to the start of the next, which keeps its own properties.
fn join_paragraph(root: &mut Elem, path: &[usize]) {
    let (last, parent) = path.split_last().expect("a paragraph has a parent");
    let p = at(root, parent);
    let next = p.children.iter().enumerate().skip(last + 1).find_map(|(i, n)| matches!(n, Node::Elem(_)).then_some(i));
    let Some(next) = next.filter(|&i| matches!(&p.children[i], Node::Elem(e) if e.name == "w:p")) else { return };
    let this = at(root, path).clone();
    let content: Vec<Node> = this.children.into_iter().filter(|n| !matches!(n, Node::Elem(e) if e.name == "w:pPr")).collect();
    let par = at_mut(root, parent);
    if let Node::Elem(n) = &mut par.children[next] {
        let at = n.children.iter().position(|c| matches!(c, Node::Elem(e) if e.name == "w:pPr")).map_or(0, |i| i + 1);
        n.children.splice(at..at, content);
    }
    par.children.remove(*last);
}

#[cfg(test)]
mod tests {
    use crate::critic::{render_text, View};
    use crate::package::Package;
    use crate::{apply, fixtures, read, Edit, Format};

    fn run(data: Vec<u8>, edit: Edit) -> (Vec<u8>, crate::Doc) {
        let out = apply(Format::Docx, data, &edit, "tidepool").unwrap();
        let doc = read(Format::Docx, out.clone()).unwrap();
        (out, doc)
    }

    fn line(doc: &crate::Doc, label: &str, view: View) -> String {
        let i = doc.line_index(label).unwrap();
        render_text(doc, view, i..i + 1).trim_end().split_once("  ").unwrap().1.to_string()
    }

    #[test]
    fn reply_and_resolve() {
        let (out, doc) = run(fixtures::sample(), Edit::Reply { id: "c2".into(), text: "Handheld & cart".into() });
        let r = doc.comment("c3").unwrap();
        assert_eq!((r.parent, r.author.as_str(), r.text.as_str(), r.anchor.as_str()), (Some(2), "tidepool", "Handheld & cart", "systems"));
        assert!(line(&doc, "3", View::Markup).contains("{==systems==}{>>c2 ada (resolved): Which systems? | c3 tidepool (resolved): Handheld & cart<<}"));
        let (_, doc) = run(out, Edit::Resolve { id: "c1".into() });
        assert!(doc.comment("c0").unwrap().resolved && doc.comment("c1").unwrap().resolved);
        // A reply to a comment with no extended parts yet.
        let doc = run(fixtures::sample(), Edit::Reply { id: "c0".into(), text: "Done".into() }).1;
        assert_eq!(doc.replies(0).len(), 2);
    }

    #[test]
    fn untouched_parts_are_kept_byte_for_byte() {
        let src = fixtures::sample();
        let out = apply(Format::Docx, src.clone(), &Edit::Resolve { id: "c0".into() }, "tidepool").unwrap();
        let (a, b) = (Package::open(src).unwrap(), Package::open(out).unwrap());
        assert!(!b.names().any(|n| n.ends_with('/')), "folder entries dropped");
        for name in ["word/document.xml", "word/comments.xml", "word/footnotes.xml", "docProps/core.xml", "[Content_Types].xml"] {
            assert_eq!(a.get(name).unwrap(), b.get(name).unwrap(), "{name}");
        }
        assert_ne!(a.get("word/commentsExtended.xml").unwrap(), b.get("word/commentsExtended.xml").unwrap());
    }

    #[test]
    fn new_comments() {
        let (out, doc) = run(fixtures::sample(), Edit::Comment { line: "3".into(), anchor: Some("cart-based sys".into()), text: "Name them".into() });
        let c = doc.comments.iter().find(|c| c.text == "Name them").unwrap();
        assert_eq!((c.anchor.as_str(), c.line, c.parent), ("cart-based sys", Some(2), None));
        assert_eq!(line(&doc, "3", View::Accepted), "The device supports handheld and cart-based systems today.");
        let (_, doc) = run(out, Edit::Comment { line: "1".into(), anchor: None, text: "Title?".into() });
        let c = doc.comments.iter().find(|c| c.text == "Title?").unwrap();
        assert_eq!(c.anchor, "Review of the tidepool sensor");
        let e = apply(Format::Docx, fixtures::sample(), &Edit::Comment { line: "3".into(), anchor: Some("nowhere".into()), text: "x".into() }, "t").unwrap_err();
        assert!(e.to_string().contains("not in line 3"), "{e}");
        // A file with no comment parts gets all of them, listed.
        let bare = fixtures::bare("<w:p><w:r><w:t>Only line</w:t></w:r></w:p>");
        let (out, doc) = run(bare, Edit::Comment { line: "1".into(), anchor: Some("line".into()), text: "Hm".into() });
        assert_eq!(doc.comments[0].anchor, "line");
        let p = Package::open(out).unwrap();
        let types = String::from_utf8(p.get("[Content_Types].xml").unwrap().unwrap()).unwrap();
        let rels = String::from_utf8(p.get("word/_rels/document.xml.rels").unwrap().unwrap()).unwrap();
        for part in ["comments", "commentsExtended", "commentsIds", "commentsExtensible"] {
            assert!(types.contains(&format!("/word/{part}.xml")), "{part}");
            assert!(rels.contains(&format!("Target=\"{part}.xml\"")), "{part}");
        }
    }

    #[test]
    fn accept_and_reject() {
        let s = fixtures::sample;
        let (_, d) = run(s(), Edit::Accept { id: "t11".into() });
        assert_eq!(line(&d, "2", View::Markup), "Target users are {==clinicians==}{>>c0 ada: Broaden: MD, APP, nurses | c1 tidepool: Agreed<<}.");
        let (_, d) = run(s(), Edit::Reject { id: "t11".into() });
        assert_eq!(line(&d, "2", View::Markup), "Target users are {==ED physicians==}{>>c0 ada: Broaden: MD, APP, nurses | c1 tidepool: Agreed<<}.");
        let (_, d) = run(s(), Edit::Reject { id: "t13".into() });
        assert_eq!(line(&d, "3", View::Accepted), "The device supports systems today.");
        // Paragraphs joined; the next one's properties kept.
        let (out, d) = run(s(), Edit::Accept { id: "t16".into() });
        assert_eq!(line(&d, "4", View::Markup), "First half and second half.");
        let doc_xml = String::from_utf8(Package::open(out).unwrap().get("word/document.xml").unwrap().unwrap()).unwrap();
        assert!(doc_xml.contains("<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr><w:r><w:t>First half</w:t></w:r>"));
        let (_, d) = run(s(), Edit::Reject { id: "t16".into() });
        assert_eq!(line(&d, "4", View::Markup), "First half");
        // A row inserted, rejected: gone with its content.
        let (_, d) = run(s(), Edit::Reject { id: "t17".into() });
        assert!(d.change("t18").is_none() && !render_text(&d, View::Markup, 0..d.lines.len()).contains("Depth"));
        let (_, d) = run(s(), Edit::Accept { id: "t17".into() });
        assert_eq!(line(&d, "7", View::Markup), "{++Depth++} | {++12 m++} / approx");
        // Formatting.
        let (_, d) = run(s(), Edit::Accept { id: "t15".into() });
        assert!(d.change("t15").is_none());
        let (out, _) = run(s(), Edit::Reject { id: "t15".into() });
        let doc_xml = String::from_utf8(Package::open(out).unwrap().get("word/document.xml").unwrap().unwrap()).unwrap();
        assert!(doc_xml.contains("<w:r><w:rPr></w:rPr><w:t xml:space=\"preserve\"> today</w:t></w:r>"), "{doc_xml}");
        // In a footnote.
        let (_, d) = run(s(), Edit::Accept { id: "t30fn".into() });
        assert!(render_text(&d, View::Markup, 0..d.lines.len()).contains("Measured at  low tide."));
        assert!(apply(Format::Docx, s(), &Edit::Accept { id: "t99".into() }, "t").unwrap_err().to_string().contains("t11"));
    }
}
