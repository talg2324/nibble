//! LaTeX math in Markdown: `$…$` and `\(…\)` inline; `$$…$$`, `\[…\]` and ```` ```math ```` blocks
//! as display math. Used by the Markdown preview and the AI panel.
//!
//! Before Iced parses the Markdown, each formula is typeset with RaTeX (KaTeX's layout, in Rust;
//! glyphs as paths, so the SVG needs no fonts) and replaced by a reference to its picture: display
//! math by an image block, inline math by a link in its paragraph. The viewers draw those: the
//! image through `display`, a paragraph holding links through `rich` (words and formulas in a
//! wrapping row, since Iced's rich text can't hold pictures). A formula that doesn't parse is left
//! as it was written.
//!
//! ```` ```mermaid ```` blocks go the same way as display math: laid out by merman (Mermaid's own
//! layout and SVG, in Rust, no browser) into an SVG drawn in its own colours on a white background,
//! at the text's size, scrolled sideways if it is wider than the pane.

use iced::widget::markdown::Uri;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Tree, Widget};
use iced::advanced::renderer;
use iced::widget::{container, rich_text, row, svg, text};
use iced::{mouse, Color, Element, Length, Padding, Rectangle, Size};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex};

/// Links and images to a typeset formula: `nib-math:<hash>`.
pub const SCHEME: &str = "nib-math:";

/// SVG user units per em: the picture's own size, before the viewer scales it.
const EM: f64 = 40.0;
/// Room around the ink in user units (some glyphs stick out of their boxes a little).
const PAD: f64 = 2.0;
/// Math em per text pixel (KaTeX's default: math a little larger than the text around it).
const SCALE: f32 = 1.15;
/// How far above the baseline the middle of a line of text is, in text sizes; an inline formula
/// is padded so its baseline lines up with the text's.
const MID: f32 = 0.33;

/// What a reference stands for, and how it is drawn.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Inline,
    Display,
    Diagram,
}

pub struct Formula {
    pub svg: svg::Handle,
    /// In em, padding included.
    pub width: f32,
    /// Above and below the baseline, in em, padding included.
    pub ascent: f32,
    pub descent: f32,
    /// A Mermaid diagram: drawn in its own colours, its em the diagram's font size (not tinted
    /// with the text colour, not scaled up like math).
    pub diagram: bool,
    /// A diagram's code nodes (plain boxes): what each names, and where it is.
    pub nodes: Vec<Node>,
}

/// A code node of a diagram: a plain box labelled `path` or `path::symbol` (as plans draw them,
/// see the nib-work skill), and its box in em from the picture's top left.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub path: String,
    pub symbol: Option<String>,
    pub rect: Rectangle,
}

/// The formulas a piece of Markdown refers to, by link / image URL.
pub type Formulas = HashMap<String, Arc<Formula>>;

pub struct Prepared {
    /// The Markdown with formulas replaced by references.
    pub md: String,
    pub formulas: Formulas,
    /// `(offset in md, offset in the source)` at the start and end of each replacement.
    marks: Vec<(usize, usize)>,
}

impl Prepared {
    /// Where an offset in `md` is in the source: inside a replacement, the formula's start.
    pub fn source_offset(&self, md: usize) -> usize {
        offset_before(&self.marks, md)
    }
}

/// Where offset `at` of a rewritten text was before the rewrite. `marks` holds `(offset after,
/// offset before)` at the start and end of each replacement; inside one, the answer is its start.
pub fn offset_before(marks: &[(usize, usize)], at: usize) -> usize {
    let i = marks.partition_point(|m| m.0 <= at);
    match i.checked_sub(1) {
        None => at,
        Some(k) if k % 2 == 0 => marks[k].1,
        Some(k) => marks[k].1 + (at - marks[k].0),
    }
}

/// Whether `s` might hold math or a diagram (a cheap test before `prepare`).
pub fn maybe(s: &str) -> bool {
    s.contains('$')
        || s.contains("\\(")
        || s.contains("\\[")
        || s.contains("```math")
        || s.contains("~~~math")
        || s.contains("```mermaid")
        || s.contains("~~~mermaid")
}

/// Typesets the formulas in `src` and replaces them with references.
pub fn prepare(src: &str) -> Prepared {
    let mut p = Prepared { md: String::with_capacity(src.len()), formulas: HashMap::new(), marks: Vec::new() };
    if !maybe(src) {
        p.md.push_str(src);
        return p;
    }
    let (skips, inline_only) = regions(src);
    let b = src.as_bytes();
    let (mut i, mut copied, mut k) = (0, 0, 0);
    while i < b.len() {
        while k < skips.len() && skips[k].0.end <= i {
            k += 1;
        }
        if let Some((r, block)) = skips.get(k).filter(|s| s.0.start <= i) {
            match block {
                Some((Fence::Math, tex)) => {
                    let kind = if in_any(&inline_only, r.start) { Kind::Inline } else { Kind::Display };
                    p.replace(src, &mut copied, r.clone(), tex, kind);
                }
                Some((Fence::Mermaid, code)) => p.replace(src, &mut copied, r.clone(), code, Kind::Diagram),
                None => {}
            }
            i = r.end;
            continue;
        }
        // A formula never runs into the next code span / block.
        let limit = skips.get(k).map_or(b.len(), |s| s.0.start);
        let found = match b[i] {
            b'\\' if matches!(b.get(i + 1), Some(b'[' | b'(')) => {
                let (close, display) = if b[i + 1] == b'[' { ("\\]", true) } else { ("\\)", false) };
                src[i + 2..limit].find(close).map(|j| (i + 2..i + 2 + j, i + 2 + j + 2, display))
            }
            b'\\' => {
                // An escaped character (`\$`, `\\`): text.
                i += 2;
                continue;
            }
            b'$' if b.get(i + 1) == Some(&b'$') => close_display(b, i + 2, limit).map(|j| (i + 2..j, j + 2, true)),
            b'$' => close_inline(b, i, limit).map(|j| (i + 1..j, j + 1, false)),
            _ => None,
        };
        match found {
            Some((tex, end, display)) if !src[tex.clone()].trim().is_empty() => {
                let kind = if display && !in_any(&inline_only, i) { Kind::Display } else { Kind::Inline };
                p.replace(src, &mut copied, i..end, &src[tex], kind);
                i = end;
            }
            _ => i += 1,
        }
    }
    p.md.push_str(&src[copied..]);
    p
}

impl Prepared {
    /// Replaces `src[range]` with a reference to `tex` typeset (or drawn, for a diagram), if it
    /// typesets.
    fn replace(&mut self, src: &str, copied: &mut usize, range: Range<usize>, tex: &str, kind: Kind) {
        let Some(formula) = typeset(tex.trim(), kind) else { return };
        let mut h = DefaultHasher::new();
        (kind, tex.trim()).hash(&mut h);
        let url = format!("{SCHEME}{:016x}", h.finish());
        self.md.push_str(&src[*copied..range.start]);
        self.marks.push((self.md.len(), range.start));
        let alt = if kind == Kind::Diagram { "Mermaid diagram".to_string() } else { escape(tex.trim()) };
        if kind != Kind::Inline {
            let (prefix, at_marker) = line_prefix(src, range.start);
            // An image block of its own (Iced folds a paragraph's text before an image into the
            // image's alt text), in the same list item / quote as the text around it.
            if !at_marker {
                self.md.push_str(&format!("\n{prefix}\n{prefix}"));
            }
            self.md.push_str(&format!("![{alt}]({url})\n{prefix}\n{prefix}"));
        } else {
            self.md.push_str(&format!("[{alt}]({url})"));
        }
        self.marks.push((self.md.len(), range.end));
        *copied = range.end;
        self.formulas.insert(url, formula);
    }
}

/// A fenced code block that becomes a picture.
#[derive(Clone, Copy)]
enum Fence {
    Math,
    Mermaid,
}

/// A range where `$` isn't math, and its text if it's a ```` ```math ```` or ```` ```mermaid ````
/// block.
type Skip = (Range<usize>, Option<(Fence, String)>);

/// Code (spans, blocks, HTML, front matter) where `$` isn't math, with the text of ```` ```math ````
/// and ```` ```mermaid ```` blocks; and headings and tables, where display math stays inline. Both
/// sorted by start.
fn regions(src: &str) -> (Vec<Skip>, Vec<Range<usize>>) {
    let opts = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let mut skips: Vec<Skip> = Vec::new();
    let mut inline_only = Vec::new();
    // The code block being read: its range, and its text if it becomes a picture.
    let mut block: Option<Skip> = None;
    for (ev, r) in Parser::new_ext(src, opts).into_offset_iter() {
        match ev {
            Event::Start(Tag::CodeBlock(kind)) => {
                let fence = match &kind {
                    CodeBlockKind::Fenced(lang) if lang.trim() == "math" => Some(Fence::Math),
                    CodeBlockKind::Fenced(lang) if lang.trim() == "mermaid" => Some(Fence::Mermaid),
                    _ => None,
                };
                block = Some((r, fence.map(|f| (f, String::new()))));
            }
            Event::Text(t) => {
                if let Some((_, Some((_, text)))) = &mut block {
                    text.push_str(&t);
                }
            }
            Event::End(TagEnd::CodeBlock) => skips.extend(block.take()),
            Event::Start(Tag::HtmlBlock | Tag::MetadataBlock(_)) | Event::Code(_) | Event::Html(_) | Event::InlineHtml(_) => {
                skips.push((r, None))
            }
            Event::Start(Tag::Heading { .. } | Tag::Table(_)) => inline_only.push(r),
            _ => {}
        }
    }
    skips.sort_by_key(|s| s.0.start);
    // HTML events inside an HTML block: keep the outer range only.
    let mut end = 0;
    skips.retain(|s| {
        let keep = s.0.start >= end;
        end = end.max(s.0.end);
        keep
    });
    (skips, inline_only)
}

fn in_any(ranges: &[Range<usize>], at: usize) -> bool {
    ranges.iter().any(|r| r.contains(&at))
}

/// The `$$` closing one opened before `from`.
fn close_display(b: &[u8], from: usize, limit: usize) -> Option<usize> {
    let mut j = from;
    while j + 1 < limit {
        match b[j] {
            b'\\' => j += 2,
            b'$' if b[j + 1] == b'$' => return Some(j),
            _ => j += 1,
        }
    }
    None
}

/// The `$` closing inline math opened at `open` (Pandoc's rule, so prices stay text: the opener
/// isn't followed by a space, the closer isn't preceded by one or followed by a digit; and math
/// doesn't run past the end of the paragraph).
fn close_inline(b: &[u8], open: usize, limit: usize) -> Option<usize> {
    if b.get(open + 1).is_none_or(|c| c.is_ascii_whitespace()) {
        return None;
    }
    let mut j = open + 1;
    while j < limit {
        match b[j] {
            b'\\' => j += 2,
            b'\n' => {
                let rest = &b[j + 1..limit];
                let line = rest.iter().position(|&c| c == b'\n').map_or(rest, |n| &rest[..n]);
                if line.iter().all(|c| c.is_ascii_whitespace()) {
                    return None;
                }
                j += 1;
            }
            b'$' if !b[j - 1].is_ascii_whitespace() && !b.get(j + 1).is_some_and(|c| c.is_ascii_digit()) => {
                return Some(j)
            }
            _ => j += 1,
        }
    }
    None
}

/// What keeps a block on the line at `at` inside its list item / quote (indentation, `>`, a list
/// marker turned into spaces), and whether only that comes before `at` with a list marker in it.
fn line_prefix(src: &str, at: usize) -> (String, bool) {
    let start = src[..at].rfind('\n').map_or(0, |n| n + 1);
    let line = &src.as_bytes()[start..at];
    let (mut prefix, mut marker, mut i) = (String::new(), false, 0);
    while i < line.len() {
        let digits = line[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        match line[i] {
            b' ' | b'\t' | b'>' => {
                prefix.push(line[i] as char);
                i += 1;
            }
            b'-' | b'*' | b'+' if line.get(i + 1) == Some(&b' ') => {
                prefix.push(' ');
                marker = true;
                i += 1;
            }
            _ if digits > 0 && matches!(line.get(i + digits), Some(b'.' | b')')) && line.get(i + digits + 1) == Some(&b' ') => {
                prefix.push_str(&" ".repeat(digits + 1));
                marker = true;
                i += digits + 1;
            }
            _ => return (prefix, false),
        }
    }
    (prefix, marker)
}

/// `tex` as Markdown text (shown only where a viewer doesn't draw the formula).
fn escape(tex: &str) -> String {
    let mut out = String::with_capacity(tex.len() + 8);
    for c in tex.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Typeset formulas and drawn diagrams, so re-parsing (a reply streaming in, a document being
/// edited) doesn't lay them out again. `None`: doesn't parse.
type Cache = HashMap<(Kind, String), Option<Arc<Formula>>>;
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
const CACHE_MAX: usize = 2048;

fn typeset(tex: &str, kind: Kind) -> Option<Arc<Formula>> {
    let key = (kind, tex.to_string());
    if let Some(f) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return f.clone();
    }
    // A layout bug must not take the editor down; the formula is then shown as written.
    let f = std::panic::catch_unwind(|| match kind {
        Kind::Diagram => diagram(tex),
        _ => render(tex, kind == Kind::Display),
    });
    let f = f.ok().flatten().map(Arc::new);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= CACHE_MAX {
        cache.clear();
    }
    cache.insert(key, f.clone());
    f
}

fn render(tex: &str, display: bool) -> Option<Formula> {
    use ratex_layout::{layout, to_display_list, validate_layout, LayoutOptions};
    use ratex_types::math_style::MathStyle;
    let ast = ratex_parser::parser::parse(tex).ok()?;
    let style = if display { MathStyle::Display } else { MathStyle::Text };
    let lbox = layout(&ast, &LayoutOptions::default().with_style(style));
    validate_layout(&lbox).ok()?;
    let list = to_display_list(&lbox);
    let opts = ratex_svg::SvgOptions { font_size: EM, padding: PAD, embed_glyphs: true, ..Default::default() };
    let mut svg = ratex_svg::render_to_svg(&list, &opts);
    // The root's width / height are in `pt`, which usvg reads as 4/3 px; plain px keep the
    // picture at `EM` px per em.
    let root = svg.find('>')?;
    svg.replace_range(..root, &svg[..root].replace("pt\"", "\""));
    let pad = PAD / EM;
    Some(Formula {
        svg: svg::Handle::from_memory(svg.into_bytes()),
        width: (list.width + 2.0 * pad) as f32,
        ascent: (list.height + pad) as f32,
        descent: (list.depth + pad) as f32,
        diagram: false,
        nodes: Vec::new(),
    })
}

/// Mermaid's font size, the diagram's em.
const DIAGRAM_EM: f32 = 14.0;

/// A Mermaid diagram as an SVG, Mermaid's own default theme (light, on a white background, so
/// `classDef` colours read as their authors meant on any editor theme). merman's resvg-safe output:
/// labels as SVG text (Mermaid's HTML labels can't be drawn by an SVG renderer), and text resvg
/// draws right (`x̂` mid-label loses its `x` otherwise, and a label ending in a combining mark panics
/// usvg, which aborts nib).
/// Fonts every OS has (the renderer's `sans-serif` is Arial, missing on most Linux systems).
fn diagram(code: &str) -> Option<Formula> {
    let (svg, width, height) = diagram_svg(&themed(code))?;
    let nodes = code_nodes(code, &svg);
    let svg = outlined(&svg).unwrap_or(svg);
    Some(Formula {
        svg: svg::Handle::from_memory(svg.into_bytes()),
        width: width / DIAGRAM_EM,
        ascent: height / DIAGRAM_EM,
        descent: 0.0,
        diagram: true,
        nodes,
    })
}

/// nib's classes for change maps (the nib-work skill), for the white diagrams are drawn on:
/// what a change does to a node, a thing outside the project, a loop.
const CLASSES: [(&str, &str); 6] = [
    ("new", "fill:#e3f4e6,stroke:#2f8a46,color:#173d20"),
    ("changed", "fill:#fff3d1,stroke:#b8860b,color:#3d2c00"),
    ("removed", "fill:#fde8e8,stroke:#c0392b,stroke-dasharray:5 3,color:#5c1611"),
    ("context", "fill:#f3f3f4,stroke:#a3a3ab,color:#4f4f57"),
    ("ext", "fill:#ffffff,stroke:#a3a3ab,stroke-dasharray:4 3,color:#4f4f57"),
    ("loop", "fill:none,stroke:#77777f,stroke-dasharray:6 4"),
];

/// A flowchart with nib's classes added (those its author did not define) and `↻ ` before the
/// title of each subgraph of class `loop`. Anything else as it is.
fn themed(code: &str) -> String {
    let lines: Vec<&str> = code.lines().collect();
    let first = lines.iter().map(|l| l.trim()).find(|l| !l.is_empty() && !l.starts_with("%%")).unwrap_or_default();
    if !matches!(first.split_whitespace().next(), Some("flowchart" | "graph")) {
        return code.to_string();
    }
    let defined = |name: &str| lines.iter().any(|l| l.trim().strip_prefix("classDef ").is_some_and(|r| r.split_whitespace().next() == Some(name)));
    // `class A,B loop`: the loops.
    let loops: Vec<&str> = lines
        .iter()
        .filter_map(|l| {
            let mut w = l.trim().strip_prefix("class ")?.split_whitespace();
            let (ids, class) = (w.next()?, w.next()?);
            (class == "loop" && !defined("loop")).then(|| ids.split(',').map(str::trim))
        })
        .flatten()
        .collect();
    let mut out = String::with_capacity(code.len() + 512);
    for l in &lines {
        out.push_str(&loop_title(l, &loops).unwrap_or_else(|| l.to_string()));
        out.push('\n');
    }
    for (name, style) in CLASSES {
        if !defined(name) {
            out.push_str(&format!("classDef {name} {style}\n"));
        }
    }
    out
}

/// `subgraph ID[title]` (or `["title"]`, or no title) with `↻ ` before the title, if `ID` is one
/// of `loops`.
fn loop_title(line: &str, loops: &[&str]) -> Option<String> {
    let indent = &line[..line.len() - line.trim_start().len()];
    let rest = line.trim().strip_prefix("subgraph ")?.trim_start();
    let end = rest.find(|c: char| c == '[' || c.is_whitespace()).unwrap_or(rest.len());
    let (id, after) = rest.split_at(end);
    if !loops.contains(&id) {
        return None;
    }
    let after = after.trim_start();
    Some(match after.strip_prefix('[') {
        Some(t) => match t.strip_prefix('"') {
            Some(q) => format!("{indent}subgraph {id}[\"↻ {q}"),
            None => format!("{indent}subgraph {id}[↻ {t}"),
        },
        None if after.is_empty() => format!("{indent}subgraph {id}[\"↻ {id}\"]"),
        None => return None,
    })
}

/// The plain-box nodes of flowchart `code`, with their boxes in `svg` (merman's: each node a
/// group with `data-id` around its centre, a box a `<rect>` in it).
fn code_nodes(code: &str, svg: &str) -> Vec<Node> {
    use merman::model::semantic::SemanticDiagramModel;
    let Ok(parsed) = merman::SemanticParser::new().parse_diagram_sync(code) else { return Vec::new() };
    let SemanticDiagramModel::Flowchart(f) = parsed.model else { return Vec::new() };
    let labels: HashMap<&str, &str> = f
        .nodes
        .iter()
        .filter(|n| n.shape.as_deref() == Some("square"))
        .filter_map(|n| Some((n.id.as_str(), n.label.as_deref()?.trim().trim_matches('"').trim())))
        .filter(|(_, l)| !l.is_empty())
        .collect();
    let root = svg.find('>').unwrap_or(0);
    let view: Vec<f32> = attr(&svg[..root], "viewBox").unwrap_or_default().split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let (ox, oy) = (view.first().copied().unwrap_or(0.0), view.get(1).copied().unwrap_or(0.0));
    node_boxes(svg)
        .into_iter()
        .filter_map(|(id, r)| {
            let label = labels.get(id.as_str())?;
            let (path, symbol) = match label.split_once("::") {
                Some((p, s)) => (p.trim(), Some(s.trim().to_string()).filter(|s| !s.is_empty())),
                None => (*label, None),
            };
            let rect = Rectangle { x: (r.x - ox) / DIAGRAM_EM, y: (r.y - oy) / DIAGRAM_EM, width: r.width / DIAGRAM_EM, height: r.height / DIAGRAM_EM };
            Some(Node { path: path.to_string(), symbol, rect })
        })
        .collect()
}

/// Each node group's `data-id` and its first `<rect>`, in the SVG's own units: the groups'
/// `translate`s added up.
fn node_boxes(svg: &str) -> Vec<(String, Rectangle)> {
    let translate = |tag: &str| -> (f32, f32) {
        let Some(t) = attr(tag, "transform").and_then(|t| t.trim().strip_prefix("translate(")) else { return (0.0, 0.0) };
        let n: Vec<f32> = t.trim_end_matches(')').split([',', ' ']).filter_map(|v| v.trim().parse().ok()).collect();
        (n.first().copied().unwrap_or(0.0), n.get(1).copied().unwrap_or(0.0))
    };
    // Per open group: where it puts its children, and the node it is (until its box is found).
    let mut stack: Vec<(f32, f32, Option<String>)> = Vec::new();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = svg[i..].find('<') {
        let start = i + at;
        let Some(len) = svg[start..].find('>') else { break };
        let tag = &svg[start..=start + len];
        i = start + len + 1;
        if tag.starts_with("</g") {
            stack.pop();
        } else if tag.starts_with("<g ") || tag == "<g>" {
            if tag.ends_with("/>") {
                continue;
            }
            let (x0, y0) = stack.last().map_or((0.0, 0.0), |g| (g.0, g.1));
            let (dx, dy) = translate(tag);
            let node = (attr(tag, "data-et") == Some("node")).then(|| attr(tag, "data-id").map(str::to_string)).flatten();
            stack.push((x0 + dx, y0 + dy, node));
        } else if tag.starts_with("<rect ") {
            let Some(g) = stack.last_mut() else { continue };
            let Some(id) = g.2.take() else { continue };
            let num = |n: &str| attr(tag, n).and_then(|v| v.parse::<f32>().ok());
            if let (Some(w), Some(h)) = (num("width"), num("height")) {
                let (x, y) = (num("x").unwrap_or(0.0), num("y").unwrap_or(0.0));
                out.push((id, Rectangle { x: g.0 + x, y: g.1 + y, width: w, height: h }));
            }
        }
    }
    out
}

/// The diagram's SVG and its size in px.
fn diagram_svg(code: &str) -> Option<(String, f32, f32)> {
    use merman::{MermaidEngine, OperationControl, RenderOutput, RenderRequest, Renderer, SourcePresentationConfig, SvgRequest};
    let config = SourcePresentationConfig::from_value(serde_json::json!({
        "fontFamily": "\"Segoe UI\", Helvetica, Arial, \"DejaVu Sans\", \"Liberation Sans\", sans-serif",
    }));
    let renderer = Renderer::new().with_presentation_engine(MermaidEngine::new().with_site_config(config));
    let request = SvgRequest { pipeline: Some(merman::svg::SvgPipeline::resvg_safe()), ..Default::default() };
    let out = renderer.render(RenderRequest::svg(code, OperationControl::new(), request)).ok()?;
    let RenderOutput::Svg(Some(svg)) = out else { return None };
    let mut svg = svg.svg().to_string();
    // The root says `width="100%"` (Mermaid's useMaxWidth): its size in px is the viewBox's.
    let root = svg.find('>')?;
    let view: Vec<f32> = attr(&svg[..root], "viewBox")?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let (width, height) = (*view.get(2)?, *view.get(3)?);
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let sized = svg[..root].replacen("width=\"100%\"", &format!("width=\"{width}\" height=\"{height}\""), 1);
    // Mermaid leaves the background transparent; its dark text needs the white it was drawn for.
    let backing = format!("<rect x=\"{}\" y=\"{}\" width=\"{width}\" height=\"{height}\" fill=\"white\"/>", view[0], view[1]);
    svg.replace_range(..=root, &format!("{sized}>{backing}"));
    Some((svg, width, height))
}

/// The system's fonts, less macOS's `.LastResort`.
static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    let last: Vec<_> = fonts.faces().filter(|f| f.families.iter().any(|(n, _)| last_resort(n))).map(|f| f.id).collect();
    for id in last {
        fonts.remove_face(id);
    }
    Arc::new(fonts)
});

fn last_resort(family: &str) -> bool {
    family.trim_start_matches('.') == "LastResort"
}

/// `svg` with its text drawn as outlines (and emoji as pictures), in [`FONTS`]. Left as text,
/// Iced draws it with all the system's fonts: usvg shapes a line in its font and, missing a
/// character there (an emoji in Helvetica), takes the first font with that character, and if that
/// font has the whole line, draws the whole line in it. On macOS that's `LastResort`, whose
/// glyphs are boxes, so a label with an emoji came out a row of boxes. Iced loads its own fonts,
/// so nib can't leave that one out there.
fn outlined(svg: &str) -> Option<String> {
    let opts = usvg::Options { fontdb: FONTS.clone(), ..Default::default() };
    let tree = usvg::Tree::from_str(svg, &opts).ok()?;
    Some(tree.to_string(&usvg::WriteOptions::default()))
}

/// The value of attribute `name` in an XML tag.
fn attr<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    let from = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    tag[from..].find('"').map(|len| &tag[from..from + len])
}

/// The formula a link / image URL refers to.
pub fn get<'f>(formulas: Option<&'f Formulas>, url: &str) -> Option<&'f Arc<Formula>> {
    url.starts_with(SCHEME).then(|| formulas?.get(url)).flatten()
}

/// A formula's picture, a whole number of pixels in size. Iced draws SVGs snapped to the pixel
/// grid with nearest sampling, so at a fractional size rows of pixels go missing (an `=` loses
/// a bar).
struct Picture {
    svg: svg::Handle,
    /// The text colour the picture is drawn in; `None` for its own colours.
    color: Option<Color>,
    size: Size,
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for Picture {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    /// Shrunk to fit if the room is narrower than the formula.
    fn layout(&mut self, _: &mut Tree, _: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let scale = (limits.max().width / self.size.width).min(1.0);
        let (w, h) = (self.size.width * scale, self.size.height * scale);
        layout::Node::new(Size::new(w.round().max(1.0), h.round().max(1.0)))
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut iced::Renderer,
        _: &iced::Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        use iced::advanced::svg::Renderer as _;
        let b = layout.bounds();
        let mut svg = iced::advanced::svg::Svg::new(self.svg.clone());
        if let Some(color) = self.color {
            svg = svg.color(color);
        }
        renderer.draw_svg(svg, b, b);
    }
}

fn picture<'a, M: 'a>(f: &Formula, em: f32, color: Color) -> Element<'a, M> {
    let size = Size::new(f.width * em, (f.ascent + f.descent) * em);
    Element::new(Picture { svg: f.svg.clone(), color: (!f.diagram).then_some(color), size })
}

/// A display formula, or a diagram at the text's size: centred, and shrunk to fit if it's wider
/// than the pane.
pub fn display<'a, M: Clone + 'a>(f: &Formula, size: f32, color: Color) -> Element<'a, M> {
    if f.diagram {
        return container(linked(f, size, Vec::new(), color)).center_x(Length::Fill).into();
    }
    container(picture(f, size * SCALE, color)).center_x(Length::Fill).into()
}

/// A diagram at the text's size, shrunk to fit (not centred: `display` centres it), whose code
/// nodes with a message in `links` (one per `f.nodes`, in order) can be clicked: the pointer, a
/// frame in `accent` and "Click to review" while the mouse is on one, the message when it is
/// clicked.
pub fn linked<'a, M: Clone + 'a>(f: &Formula, size: f32, links: Vec<Option<M>>, accent: Color) -> Element<'a, M> {
    let natural = Size::new(f.width * size, f.ascent * size);
    let targets = f.nodes.iter().zip(links).filter_map(|(n, m)| Some((n.rect, m?))).collect();
    Element::new(Diagram { svg: f.svg.clone(), natural, em: size, targets, accent })
}

/// A diagram drawn to fit, with nodes that can be clicked (`linked`).
struct Diagram<M> {
    svg: svg::Handle,
    /// Its size at the text's size, in px; it is never drawn bigger.
    natural: Size,
    /// px per em at its natural size.
    em: f32,
    /// The nodes that can be clicked: their boxes in em, and what a click sends.
    targets: Vec<(Rectangle, M)>,
    accent: Color,
}

/// The node the mouse is on, by its index in `targets`.
#[derive(Default)]
struct Hover(Option<usize>);

impl<M> Diagram<M> {
    /// The target under `p` (in window coordinates) in a diagram drawn at `b`.
    fn at(&self, b: Rectangle, p: iced::Point) -> Option<usize> {
        self.targets.iter().position(|(r, _)| self.place(b, *r).contains(p))
    }

    /// Where box `r` (em) is drawn in a diagram drawn at `b`.
    fn place(&self, b: Rectangle, r: Rectangle) -> Rectangle {
        let k = self.em * b.width / self.natural.width.max(1.0);
        Rectangle { x: b.x + r.x * k, y: b.y + r.y * k, width: r.width * k, height: r.height * k }
    }
}

/// Shown on a node that can be clicked.
const CLICK_TIP: &str = "Click to review";

impl<M: Clone> Widget<M, iced::Theme, iced::Renderer> for Diagram<M> {
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        iced::advanced::widget::tree::Tag::of::<Hover>()
    }

    fn state(&self) -> iced::advanced::widget::tree::State {
        iced::advanced::widget::tree::State::new(Hover::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    /// Its natural size, shrunk (same shape) to the room there is: whole pixels, as `Picture`.
    fn layout(&mut self, _: &mut Tree, _: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let scale = (limits.max().width / self.natural.width).min(1.0);
        let (w, h) = (self.natural.width * scale, self.natural.height * scale);
        layout::Node::new(Size::new(w.round().max(1.0), h.round().max(1.0)))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &iced::Renderer,
        _: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, M>,
        _: &Rectangle,
    ) {
        if self.targets.is_empty() {
            return;
        }
        let b = layout.bounds();
        let on = cursor.position_over(b).and_then(|p| self.at(b, p));
        let hover = tree.state.downcast_mut::<Hover>();
        match event {
            iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(i) = on {
                    shell.publish(self.targets[i].1.clone());
                    shell.capture_event();
                }
            }
            iced::Event::Mouse(_) if hover.0 != on => {
                hover.0 = on;
                shell.request_redraw();
            }
            _ => {}
        }
    }

    fn mouse_interaction(&self, _: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &iced::Renderer) -> mouse::Interaction {
        let b = layout.bounds();
        match cursor.position_over(b).and_then(|p| self.at(b, p)) {
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::None,
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut iced::Renderer, _: &iced::Theme, _: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        use iced::advanced::svg::Renderer as _;
        use iced::advanced::text::Renderer as _;
        use iced::advanced::Renderer as _;
        let b = layout.bounds();
        renderer.draw_svg(iced::advanced::svg::Svg::new(self.svg.clone()), b, b);
        let Some(i) = tree.state.downcast_ref::<Hover>().0.filter(|_| cursor.is_over(b)) else { return };
        let Some((r, _)) = self.targets.get(i) else { return };
        let node = self.place(b, *r);
        renderer.fill_quad(
            renderer::Quad { bounds: node.expand(2.0), border: iced::Border { color: self.accent, width: 2.0, radius: 4.0.into() }, ..Default::default() },
            Color::TRANSPARENT,
        );
        // The tip under the node (over it, if the diagram ends there), on top of everything.
        let size = 12.0;
        let (w, h) = (CLICK_TIP.chars().count() as f32 * size * 0.6 + 12.0, size + 8.0);
        let below = node.y + node.height + 6.0;
        let y = if below + h <= b.y + b.height { below } else { (node.y - h - 6.0).max(b.y) };
        let x = (node.center_x() - w / 2.0).clamp(b.x, (b.x + b.width - w).max(b.x));
        let tip = Rectangle { x, y, width: w, height: h };
        renderer.with_layer(*viewport, |r| {
            r.fill_quad(
                renderer::Quad { bounds: tip, border: iced::Border { color: self.accent, width: 1.0, radius: 4.0.into() }, ..Default::default() },
                Color::from_rgb8(0x20, 0x20, 0x24),
            );
            let t = iced::advanced::text::Text {
                content: CLICK_TIP.to_string(),
                bounds: Size::new(f32::INFINITY, h),
                size: iced::Pixels(size),
                line_height: iced::advanced::text::LineHeight::Absolute(iced::Pixels(h)),
                font: iced::Font::DEFAULT,
                align_x: iced::advanced::text::Alignment::Center,
                align_y: iced::alignment::Vertical::Top,
                shaping: iced::advanced::text::Shaping::Basic,
                wrapping: iced::advanced::text::Wrapping::None,
            };
            r.fill_text(t, iced::Point::new(tip.center_x(), tip.y), Color::WHITE, *viewport);
        });
    }
}

/// Text with inline formulas (a paragraph, a heading, a table cell): its words and formulas in a
/// wrapping row. `None` if it has no formula, for the viewer's usual rendering.
pub fn rich<'a, M: 'a>(
    spans: &[text::Span<'static, Uri>],
    formulas: Option<&Formulas>,
    size: f32,
    color: Color,
    on_link: fn(Uri) -> M,
) -> Option<Element<'a, M>> {
    let is_math = |s: &text::Span<'static, Uri>| s.link.as_deref().and_then(|u| get(formulas, u));
    if !spans.iter().any(|s| is_math(s).is_some()) {
        return None;
    }
    let em = size * SCALE;
    let mut parts: Vec<Element<'a, M>> = Vec::new();
    let mut word: Vec<text::Span<'static, Uri>> = Vec::new();
    let flush = |word: &mut Vec<text::Span<'static, Uri>>, parts: &mut Vec<Element<'a, M>>| {
        if !word.is_empty() {
            parts.push(rich_text(std::mem::take(word)).size(size).on_link_click(on_link).into());
        }
    };
    let mut last_math: Option<&str> = None;
    for s in spans {
        if let Some(f) = is_math(s) {
            // A formula's alt text can come as several spans, all with its link.
            let url = s.link.as_deref();
            if last_math != url {
                flush(&mut word, &mut parts);
                let (a, d) = (f.ascent * em, f.descent * em);
                // Pad so the middle of the box is where a text line's middle is.
                let lift = (2.0 * MID * size - a + d).round();
                let pad = Padding { top: lift.max(0.0), bottom: (-lift).max(0.0), ..Padding::ZERO };
                parts.push(container(picture::<M>(f, em, color)).padding(pad).into());
                last_math = url;
            }
            continue;
        }
        last_math = None;
        // One element per word, so the row can wrap between them.
        let t: &str = &s.text;
        let mut from = 0;
        let mut chars = t.char_indices().peekable();
        while let Some((n, c)) = chars.next() {
            let ends_word = c.is_whitespace() && !chars.peek().is_some_and(|(_, c)| c.is_whitespace());
            if ends_word {
                let end = n + c.len_utf8();
                word.push(text::Span { text: t[from..end].to_string().into(), ..s.clone() });
                flush(&mut word, &mut parts);
                from = end;
            }
        }
        if from < t.len() {
            word.push(text::Span { text: t[from..].to_string().into(), ..s.clone() });
        }
    }
    flush(&mut word, &mut parts);
    Some(row(parts).align_y(iced::Alignment::Center).wrap().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(p: &Prepared) -> usize {
        p.md.matches(SCHEME).count()
    }

    #[test]
    fn finds_formulas() {
        let p = prepare("Euler: $e^{i\\pi}+1=0$ and \\(x^2\\).\n\n$$\n\\int_0^1 x\\,dx\n$$\n\n\\[a=b\\]\n");
        assert_eq!(urls(&p), 4, "{}", p.md);
        assert_eq!(p.formulas.len(), 4);
        assert!(p.md.starts_with("Euler: [e\\^\\{i\\\\pi\\}\\+1\\=0](nib-math:"), "{}", p.md);
        assert_eq!(p.md.matches("![").count(), 2, "{}", p.md);
    }

    #[test]
    fn leaves_prices_code_and_escapes() {
        for s in [
            "costs $5 and $10",
            "between $5-$10",
            "`$x$` and\n\n```\n$$y$$\n```\n",
            "\\$x\\$",
            "$ x $",
            "$a\n\nb$",
        ] {
            let p = prepare(s);
            assert_eq!(p.md, s);
            assert!(p.formulas.is_empty(), "{s}");
        }
        // Doesn't parse: kept as written.
        assert_eq!(prepare("$\\frac{a}{$").md, "$\\frac{a}{$");
    }

    #[test]
    fn math_blocks_and_lists() {
        let p = prepare("```math\nE = mc^2\n```\n");
        assert_eq!(urls(&p), 1, "{}", p.md);
        let p = prepare("- item\n  $$x$$\n- next\n");
        let c = iced::widget::markdown::Content::parse(&p.md);
        let items = c.items();
        assert_eq!(items.len(), 1, "{}", p.md);
        let iced::widget::markdown::Item::List { bullets, .. } = &items[0] else { panic!("{}", p.md) };
        assert_eq!(bullets.len(), 2, "{}", p.md);
        let (iced::widget::markdown::Bullet::Point { items } | iced::widget::markdown::Bullet::Task { items, .. }) = &bullets[0];
        assert!(items.iter().any(|i| matches!(i, iced::widget::markdown::Item::Image { .. })), "{}", p.md);
        // In a table, display math stays in its cell.
        let p = prepare("| a | b |\n|---|---|\n| $$x$$ | 2 |\n");
        assert!(!p.md.contains("!["), "{}", p.md);
    }

    #[test]
    fn mermaid_blocks() {
        let chart = "flowchart TD\n    subgraph S[\"S · one\"]\n        a([\"x<br/>[B, 1]\"]) --> b[\\\"E\"/]\n        b -. sg .-> c{{\"Q\"}}\n        c --> d[[\"T\"]] --> e[/\"G\"\\]\n    end\n    classDef t fill:#eef4ff,stroke:#4a6fa5\n    class a t\n";
        let src = format!("Text.\n\n```mermaid\n{chart}```\n\nMore, $5 and $10.\n");
        let p = prepare(&src);
        assert_eq!(urls(&p), 1, "{}", p.md);
        let f = p.formulas.values().next().unwrap();
        assert!(f.diagram && f.width > 0.0 && f.ascent > 0.0);
        let c = iced::widget::markdown::Content::parse(&p.md);
        assert!(c.items().iter().any(|i| matches!(i, iced::widget::markdown::Item::Image { .. })), "{}", p.md);
        assert!(p.md.ends_with("More, $5 and $10.\n"), "{}", p.md);
        // Doesn't parse: kept as written.
        let bad = "```mermaid\nnot a diagram {{{\n```\n";
        assert_eq!(prepare(bad).md, bad);
        // Labels ending in a combining mark: usvg (Iced's, with the system's fonts) panics on them
        // unless merman makes them safe, and nib's builds abort on a panic.
        let svg = diagram_svg("flowchart TD\n    a[\"mean x̂\"] --> b[\"(x̂\"]").unwrap().0;
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        let opts = usvg::Options { fontdb: Arc::new(fonts), ..Default::default() };
        assert!(svg.contains("<text") && !svg.contains("<foreignObject"), "labels must be SVG text");
        assert!(usvg::Tree::from_str(&svg, &opts).is_ok());
    }

    #[test]
    fn emoji_labels_keep_their_letters() {
        assert!(FONTS.faces().all(|f| f.families.iter().all(|(n, _)| !last_resort(n))));
        let code = "sequenceDiagram\n    A->>U: 🟣 card<br/>card turns 🟢 ✅ Finished\n    A->>U: x 👍🏽 and 1️⃣\n";
        let svg = outlined(&diagram_svg(code).unwrap().0).unwrap();
        assert!(!svg.contains("<text"), "text drawn as outlines");
        // Drawn by Iced, with all the system's fonts: no text left to fall back on `.LastResort`.
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        let opts = usvg::Options { fontdb: Arc::new(fonts), ..Default::default() };
        assert!(usvg::Tree::from_str(&svg, &opts).is_ok());
    }

    #[test]
    fn change_maps_get_nibs_classes_loop_titles_and_node_boxes() {
        let code = "flowchart LR\n  subgraph L[\"for each file\"]\n    W[\"crates/tide/src/pool.rs::fill\"]:::changed\n  end\n  class L loop\n  N[\"crates/tide/src/drain.rs\"]:::new\n  D@{ shape: cyl, label: \"db\" }\n  classDef new fill:#000\n  W --> D\n  N --> W\n";
        let t = themed(code);
        assert!(t.contains("subgraph L[\"↻ for each file\"]"), "{t}");
        for name in ["changed", "removed", "context", "ext", "loop"] {
            assert_eq!(t.matches(&format!("classDef {name} ")).count(), 1, "{name}: {t}");
        }
        assert_eq!(t.matches("classDef new ").count(), 1, "the author's own is kept, not added to");
        assert_eq!(themed("sequenceDiagram\n  a->>b: hi\n"), "sequenceDiagram\n  a->>b: hi\n", "only flowcharts");
        assert_eq!(loop_title("  subgraph L", &["L"]).as_deref(), Some("  subgraph L[\"↻ L\"]"));
        assert_eq!(loop_title("subgraph L[each]", &["L"]).as_deref(), Some("subgraph L[↻ each]"));
        assert_eq!(loop_title("subgraph M[each]", &["L"]), None);

        let f = diagram(code).unwrap();
        let names: Vec<(&str, Option<&str>)> = f.nodes.iter().map(|n| (n.path.as_str(), n.symbol.as_deref())).collect();
        assert_eq!(names.len(), 2, "plain boxes only: {names:?}");
        assert!(names.contains(&("crates/tide/src/pool.rs", Some("fill"))) && names.contains(&("crates/tide/src/drain.rs", None)), "{names:?}");
        for n in &f.nodes {
            let r = n.rect;
            assert!(r.x >= 0.0 && r.y >= 0.0 && r.width > 1.0 && r.height > 1.0, "{n:?}");
            assert!(r.x + r.width <= f.width + 1e-3 && r.y + r.height <= f.ascent + 1e-3, "inside the picture: {n:?} in {}x{}", f.width, f.ascent);
        }
        // The two boxes do not overlap: each is its own node.
        let (a, b) = (f.nodes[0].rect, f.nodes[1].rect);
        assert!(a.intersection(&b).is_none(), "{a:?} {b:?}");
    }

    #[test]
    fn node_boxes_add_up_their_groups() {
        let svg = "<svg viewBox=\"0 0 100 100\"><g transform=\"translate(10,20)\"><g/><g data-et=\"node\" data-id=\"A\" transform=\"translate(30, 40)\"><rect x=\"-5\" y=\"-4\" width=\"10\" height=\"8\"/><rect x=\"0\" y=\"0\" width=\"1\" height=\"1\"/></g></g><rect x=\"0\" y=\"0\" width=\"2\" height=\"2\"/></svg>";
        assert_eq!(node_boxes(svg), vec![("A".to_string(), Rectangle { x: 35.0, y: 56.0, width: 10.0, height: 8.0 })]);
    }

    #[test]
    fn maps_offsets_back() {
        let src = "ab $x$ cd";
        let p = prepare(src);
        let cd = p.md.rfind("cd").unwrap();
        assert_eq!(p.source_offset(cd), src.find("cd").unwrap());
        assert_eq!(p.source_offset(1), 1);
        assert_eq!(p.source_offset(p.md.find('[').unwrap() + 1), 3);
    }
}
