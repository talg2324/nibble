//! Non-text views of a tab: images, the CSV table, and the Markdown / HTML preview.

use super::{App, Focus, Message, Pending, Tab};
use crate::editor_view::{EditorView, Typeface};
use crate::math;
use crate::media::{self, Kind, Media};
use crate::preview::{self, block_key, Place, SourceMap, Target, WIDTH_TITLE};
use crate::table::Table;
use crate::table_view::{total_cols, TableEvent, TableView};
use crate::zoom::{Zone, ZoomZone};
use iced::widget::image::Handle;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{tree, Tree, Widget};
use iced::advanced::{renderer, Clipboard, Shell};
use iced::widget::operation::{scroll_to, AbsoluteOffset};
use iced::widget::{
    button, column, container, image as image_widget, markdown, mouse_area, row, scrollable, space, svg, text,
};
use iced::{mouse, Border, ContentFit, Element, Event, Length, Rectangle, Size, Task};
use nib_editor::keymap::{Key, KeyChord};
use nib_editor::{Command, Document};
use nib_proto::Request;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// How long typing pauses before a rendered view (preview, table, picture) is made again.
const DERIVE_PAUSE: std::time::Duration = std::time::Duration::from_millis(150);

/// A rendered view made from one version of a tab's text (off the UI thread). One at a time,
/// moved once: the size difference between variants doesn't matter.
#[allow(clippy::large_enum_variant)]
enum Fresh {
    Table(Table),
    Preview(markdown::Content, SourceMap, math::Formulas, Vec<u64>),
    /// The picture, or why the text isn't valid SVG.
    Svg(Result<svg::Handle, String>),
}

/// Make the rendered view of a `kind` file with this text. `None`: not a kind that has one.
fn build(kind: Kind, text: &str, delimiter: Option<u8>) -> Option<Fresh> {
    Some(match kind {
        Kind::Csv => Fresh::Table(Table::parse(text, delimiter)),
        Kind::Markdown | Kind::Html => {
            let (content, map, math) = preview::render(kind, text);
            let hashes = block_hashes(text, &map.top, content.items().len());
            Fresh::Preview(content, map, math, hashes)
        }
        Kind::Svg => Fresh::Svg(match usvg::Tree::from_str(text, &usvg::Options::default()) {
            Ok(_) => Ok(svg::Handle::from_memory(text.as_bytes().to_vec())),
            Err(e) => Err(e.to_string()),
        }),
        _ => return None,
    })
}

/// A hash of each top-level block's source (from its first line to the next block's): blocks
/// whose source is unchanged keep their measured height across edits. Empty: no source map.
fn block_hashes(text: &str, lines: &[usize], n: usize) -> Vec<u64> {
    use std::hash::{Hash, Hasher};
    if lines.len() != n {
        return Vec::new();
    }
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let at = |line: usize| starts.get(line).copied().unwrap_or(text.len());
    (0..n)
        .map(|i| {
            let from = at(lines[i]);
            let to = lines.get(i + 1).map_or(text.len(), |&l| at(l)).max(from);
            let mut h = std::hash::DefaultHasher::new();
            text[from..to].hash(&mut h);
            h.finish()
        })
        .collect()
}

/// `Fresh` in a message (messages are cloned; the first to take it gets it).
#[derive(Clone)]
pub struct Built {
    version: u64,
    fresh: Arc<Mutex<Option<Fresh>>>,
}

impl std::fmt::Debug for Built {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Built({})", self.version)
    }
}

/// The rendered side of a Markdown / HTML tab.
pub struct Preview {
    content: markdown::Content,
    /// The typeset formulas `content` refers to.
    math: math::Formulas,
    /// `Document::version` the content was parsed from.
    pub(super) version: u64,
    /// Images the document refers to, by the URL written in it. `None`: requested, not here (yet).
    images: HashMap<String, Option<PreviewImage>>,
    /// Which source position each rendered block comes from.
    map: SourceMap,
    /// Where the blocks are (written by `Probe`).
    measure: RefCell<Measure>,
    /// `block_hashes` of `content`.
    hashes: Vec<u64>,
    pub(super) scroll: PreviewScroll,
}

/// Keeps the editor and the preview scrolled to the same place.
#[derive(Default, Clone, Copy)]
pub(super) struct PreviewScroll {
    /// The preview's scroll offset, as last reported or asked for.
    y: f32,
    /// Its visible height and the height of everything in it.
    view_h: f32,
    content_h: f32,
    /// `Tab::top` the two were last lined up at; the preview follows when the editor moves off it.
    synced_top: Option<usize>,
}

/// Where the preview's blocks are: from a full layout, carried over edits (`remap`) and kept up
/// to date by the layout of the blocks that are built. While it fits (`Fit`, and the width),
/// only the blocks near the scroll window are built, with space for the rest.
#[derive(Default, Clone)]
struct Measure {
    /// Top of each top-level block in the body.
    tops: Vec<f32>,
    /// The body's height, and the width it was laid out at.
    height: f32,
    width: f32,
    /// What it was laid out for.
    fit: Option<Fit>,
    /// Laid out since at another width: the next view builds it all again.
    stale: bool,
    /// Blocks an edit changed, their tops guessed: built (and so measured) with the window.
    pending: Option<std::ops::Range<usize>>,
    /// The built blocks came out another height than the room left for them: build again.
    dirty: bool,
}

/// An edit that changed more blocks than this, or this far from the scroll window, is measured
/// by laying out the whole preview again.
const MAX_PENDING: usize = 64;

impl Measure {
    /// Carry the measurement over an edit: blocks before and after the changed ones (`old` and
    /// `new` are `block_hashes`) keep their tops, the changed ones get a guess and are `pending`.
    /// The default (measure it all) when that isn't worth it.
    fn remap(self, old: &[u64], new: &[u64]) -> Measure {
        let n = old.len();
        if self.fit.is_none() || self.stale || self.pending.is_some() || self.tops.len() != n || n == 0 || new.is_empty() {
            return Measure::default();
        }
        let p = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let q = old[p..].iter().rev().zip(new[p..].iter().rev()).take_while(|(a, b)| a == b).count();
        let (old_mid, mid) = (p..n - q, p..new.len() - q);
        if mid.len() > MAX_PENDING {
            return Measure::default();
        }
        let top = |i: usize| self.tops.get(i).copied().unwrap_or(self.height);
        let (start, end) = (top(old_mid.start), top(old_mid.end));
        let k = mid.len() as f32;
        let mut tops = self.tops[..p].to_vec();
        tops.extend(mid.clone().map(|i| start + (end - start) * (i - p) as f32 / k));
        tops.extend_from_slice(&self.tops[n - q..]);
        // The block after the changed ones too: its top is where their height shows.
        let pending = p.min(new.len() - 1)..(mid.end + 1).min(new.len());
        Measure { tops, pending: Some(pending), ..self }
    }
}

/// What the preview's geometry depends on besides the pane's width and its text.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fit {
    zoom: u32,
    font_size: u32,
    /// How many of its images have arrived.
    images: usize,
}

/// The rendered body sits this far inside the scrollable.
const PREVIEW_PAD: f32 = 18.0;

/// Preview zoom: the factor per step, and its range.
const PREVIEW_ZOOM_STEP: f32 = 1.1;
const MIN_PREVIEW_ZOOM: f32 = 0.5;
const MAX_PREVIEW_ZOOM: f32 = 3.0;

fn preview_id() -> iced::widget::Id {
    iced::widget::Id::new("nib-preview")
}

/// Piecewise-linear lookup in `points` (sorted by both coordinates): the second coordinate at `x`.
fn interpolate(points: &[(f32, f32)], x: f32) -> f32 {
    let i = points.partition_point(|p| p.0 <= x);
    match (i.checked_sub(1).map(|j| points[j]), points.get(i)) {
        (Some(a), Some(b)) if b.0 > a.0 => a.1 + (x - a.0) / (b.0 - a.0) * (b.1 - a.1),
        (Some(a), _) => a.1,
        (None, Some(b)) => b.1,
        (None, None) => 0.0,
    }
}

impl Preview {
    /// (source line, preview offset) pairs that should be at the top of their panes together.
    fn anchors(&self, lines: usize) -> Vec<(f32, f32)> {
        let m = self.measure.borrow();
        let tops = &m.tops;
        let max_y = (self.scroll.content_h - self.scroll.view_h).max(0.0);
        let mut pts = vec![(0.0, 0.0)];
        if tops.len() == self.map.top.len() {
            for (&line, &y) in self.map.top.iter().zip(tops.iter()) {
                let last = *pts.last().unwrap();
                let (line, y) = (line as f32, (y + PREVIEW_PAD).min(max_y));
                // Keep both coordinates increasing (a block can't be above its predecessor).
                if line >= last.0 && y >= last.1 {
                    pts.push((line, y));
                }
            }
        }
        // The editor's last possible top line goes with the preview scrolled to the bottom.
        let last = *pts.last().unwrap();
        let end = lines.saturating_sub(1) as f32;
        if end > last.0 && max_y >= last.1 {
            pts.push((end, max_y));
        }
        pts
    }
}

/// Lays out its content unchanged. Holding the whole body (`full`), reports where the content's
/// children ended up; holding a window of it, asks for `remeasure` if the width changed.
struct Probe<'a, Message> {
    content: Element<'a, Message>,
    measure: &'a RefCell<Measure>,
    /// What each child of `content` holds; empty: one top-level block each.
    shapes: Vec<Shape>,
    /// The whole body, laid out for this.
    full: Option<Fit>,
    /// Otherwise: which blocks the content's middle child holds, and the space between blocks.
    range: std::ops::Range<usize>,
    spacing: f32,
    remeasure: Message,
}

/// The top of each top-level block in a laid-out body (see `Probe::shapes`).
fn block_tops(node: &layout::Node, shapes: &[Shape]) -> Vec<f32> {
    if shapes.is_empty() {
        return node.children().iter().map(|c| c.bounds().y).collect();
    }
    let mut tops = Vec::new();
    for (c, shape) in node.children().iter().zip(shapes) {
        match *shape {
            Shape::Run => tops.extend(c.children().iter().map(|b| c.bounds().y + b.bounds().y)),
            Shape::One(n) => tops.extend(std::iter::repeat_n(c.bounds().y, n)),
        }
    }
    tops
}

/// What one child of the preview's body is made of.
#[derive(Clone, Copy)]
enum Shape {
    /// A column of top-level blocks, one child each.
    Run,
    /// One element for this many top-level blocks (centered, or a row of columns).
    One(usize),
}

impl<Message: Clone> Widget<Message, iced::Theme, iced::Renderer> for Probe<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }
    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }
    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }
    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let t0 = std::time::Instant::now();
        let node = self.content.as_widget_mut().layout(tree, renderer, limits);
        crate::timing::report("layout", "preview", t0.elapsed(), nib_proto::timing::SLOW_UI);
        let mut m = self.measure.borrow_mut();
        let width = limits.max().width;
        let Some(fit) = self.full else {
            if (width - m.width).abs() > 0.5 {
                m.stale = true;
                return node;
            }
            // The built blocks, measured: their tops; what follows moves by what they grew.
            let (r, s) = (self.range.clone(), self.spacing);
            let Some(win) = node.children().get(1) else { return node };
            let local = block_tops(win, &self.shapes);
            if local.len() != r.len() || r.end > m.tops.len() {
                return node;
            }
            let above = m.tops[r.start];
            let end = m.tops.get(r.end).map_or(m.height, |&t| t - s);
            let grew = above + win.size().height - end;
            for (t, y) in m.tops[r.clone()].iter_mut().zip(local) {
                *t = above + y;
            }
            if grew.abs() > 0.5 {
                m.tops[r.end..].iter_mut().for_each(|t| *t += grew);
                m.height += grew;
                m.dirty = true;
            }
            if m.pending.as_ref().is_some_and(|p| r.start <= p.start && p.end <= r.end) {
                m.pending = None;
            }
            return node;
        };
        let tops = block_tops(&node, &self.shapes);
        *m = Measure { tops, height: node.size().height, width, fit: Some(fit), ..Default::default() };
        node
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.full.is_none() {
            let mut m = self.measure.borrow_mut();
            if m.stale || m.dirty {
                m.dirty = false;
                shell.publish(self.remeasure.clone());
            }
        }
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

impl<'a, Message: Clone + 'a> From<Probe<'a, Message>> for Element<'a, Message> {
    fn from(p: Probe<'a, Message>) -> Self {
        Element::new(p)
    }
}

/// The picture next to an SVG's source.
pub struct SvgPreview {
    /// The last text that parsed: kept while an edit leaves the file invalid.
    pub(super) handle: Option<svg::Handle>,
    /// Why the current text doesn't parse.
    pub(super) error: Option<String>,
    /// `Document::version` the preview was made from.
    pub(super) version: u64,
}

/// A decoded image in a preview: raster formats go through `media::decode`, SVG is drawn as vectors.
#[derive(Clone)]
pub enum PreviewImage {
    Raster(Handle),
    Svg(svg::Handle),
}

impl std::fmt::Debug for PreviewImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PreviewImage::Raster(_) => "PreviewImage::Raster",
            PreviewImage::Svg(_) => "PreviewImage::Svg",
        })
    }
}

impl PreviewImage {
    /// The longest side an SVG is drawn with to be copied: twice its own size, up to this.
    const SVG_COPY_MAX_SIDE: f32 = 4096.0;

    /// Its pixels, straight RGBA, and their width and height: to put it on the clipboard. An SVG
    /// is drawn (at twice its size, so it stays sharp pasted into a document). Blocking.
    pub(super) fn rgba(&self) -> Result<(u32, u32, Vec<u8>), String> {
        match self {
            PreviewImage::Raster(Handle::Rgba { width, height, pixels, .. }) => Ok((*width, *height, pixels.to_vec())),
            PreviewImage::Raster(_) => Err("the picture isn't decoded".into()),
            PreviewImage::Svg(h) => {
                let data = match h.data() {
                    iced::advanced::svg::Data::Bytes(b) => b.to_vec(),
                    iced::advanced::svg::Data::Path(p) => std::fs::read(p).map_err(|e| e.to_string())?,
                };
                let mut opt = resvg::usvg::Options::default();
                opt.fontdb_mut().load_system_fonts();
                let tree = resvg::usvg::Tree::from_data(&data, &opt).map_err(|e| e.to_string())?;
                let size = tree.size();
                let k = (Self::SVG_COPY_MAX_SIDE / size.width().max(size.height())).min(2.0);
                let (w, h) = (((size.width() * k).round() as u32).max(1), ((size.height() * k).round() as u32).max(1));
                let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or("the SVG has no size")?;
                resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(k, k), &mut pixmap.as_mut());
                let rgba = pixmap.pixels().iter().flat_map(|p| {
                    let c = p.demultiply();
                    [c.red(), c.green(), c.blue(), c.alpha()]
                });
                Ok((w, h, rgba.collect()))
            }
        }
    }

    /// Decoded here (not lazily by the renderer) so the image has its size from the first frame.
    pub(super) fn decode(url: &str, data: Vec<u8>) -> Option<PreviewImage> {
        if is_svg(url) {
            Some(PreviewImage::Svg(svg::Handle::from_memory(data)))
        } else {
            media::decode_first(&data).ok().and_then(|d| d.frames.into_iter().next()).map(|f| PreviewImage::Raster(f.handle))
        }
    }

    /// Whether a file can be shown as one: a raster format nib views, or SVG.
    pub(super) fn wanted(path: &str) -> bool {
        Kind::of(Path::new(path)) == Kind::Image || is_svg(path)
    }

    /// Its natural size, shrunk to fit the space it gets.
    pub(super) fn view<'a>(&self) -> Element<'a, Message> {
        self.view_at(None)
    }

    /// As `view`, or this wide (less if the space is narrower).
    fn view_at<'a>(&self, width: Option<f32>) -> Element<'a, Message> {
        if let Some(w) = width {
            let fill: Element<'a, Message> = match self {
                PreviewImage::Raster(h) => image_widget(h.clone()).width(Length::Fill).content_fit(ContentFit::Contain).into(),
                PreviewImage::Svg(h) => svg(h.clone()).width(Length::Fill).height(Length::Shrink).content_fit(ContentFit::Contain).into(),
            };
            // Fixed, not Fill, so a centered block can shrink to it; `max_width` shrinks it with the pane.
            return container(fill).width(Length::Fixed(w)).max_width(w).into();
        }
        match self {
            PreviewImage::Raster(handle) => image_widget(handle.clone()).content_fit(ContentFit::ScaleDown).into(),
            PreviewImage::Svg(handle) => {
                svg(handle.clone()).width(Length::Shrink).height(Length::Shrink).content_fit(ContentFit::ScaleDown).into()
            }
        }
    }
}

fn is_svg(path: &str) -> bool {
    Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

/// Draws preview images that have arrived; everything else is Iced's default Markdown rendering.
struct Viewer<'a> {
    images: &'a HashMap<String, Option<PreviewImage>>,
    /// The editor's code font and size, for code blocks.
    code: (iced::Font, f32),
    /// The preview's zoom, for images given a width.
    zoom: f32,
    code_color: iced::Color,
    /// Source position of each block, by `preview::block_key`.
    targets: &'a HashMap<usize, usize>,
    math: &'a math::Formulas,
    /// The text's color, for formulas.
    color: iced::Color,
    /// How long the mouse rests on a picture or a diagram before it is shown bigger.
    peek: std::time::Duration,
}

impl<'a> Viewer<'a> {
    /// A click on the block puts the editor's cursor where it comes from.
    fn clickable(&self, key: usize, el: Element<'a, Message>) -> Element<'a, Message> {
        match self.targets.get(&key) {
            Some(&pos) => mouse_area(el).on_press(Message::PreviewClick(pos)).into(),
            None => el,
        }
    }
}

/// The text size `markdown::heading` uses for `level`.
fn heading_size(settings: markdown::Settings, level: &markdown::HeadingLevel) -> f32 {
    use markdown::HeadingLevel as H;
    match level {
        H::H1 => settings.h1_size,
        H::H2 => settings.h2_size,
        H::H3 => settings.h3_size,
        H::H4 => settings.h4_size,
        H::H5 => settings.h5_size,
        H::H6 => settings.h6_size,
    }
    .0
}

/// The preview body, or the blocks `range` of it: Iced's rendering, with the blocks HTML centered
/// or put side by side (`places`) taken out of the flow and set where it asked. `range` doesn't
/// split a row of side-by-side blocks.
fn laid_out<'a>(
    items: &'a [markdown::Item],
    places: &[Place],
    range: std::ops::Range<usize>,
    settings: markdown::Settings,
    viewer: &Viewer<'a>,
) -> (Element<'a, Message>, Vec<Shape>) {
    // As `markdown::view_with`, numbering each block from the start of its run (a heading's top
    // padding depends on it), wherever the range starts.
    let flow = |from: usize, to: usize, run: usize| -> Element<'a, Message> {
        column((from..to).map(|k| markdown::item(viewer, settings, &items[k], k - run))).spacing(settings.spacing.0).into()
    };
    if places.len() != items.len() {
        return (flow(range.start, range.end, 0), Vec::new());
    }
    let (mut kids, mut shapes, mut i) = (Vec::new(), Vec::new(), range.start);
    while i < range.end {
        let end = |from: usize, same: &dyn Fn(Place) -> bool| (from..range.end).find(|&j| !same(places[j])).unwrap_or(range.end);
        match places[i] {
            Place::Flow => {
                let j = end(i, &|p| p == Place::Flow);
                let run = (0..i).rev().find(|&k| places[k] != Place::Flow).map_or(0, |k| k + 1);
                kids.push(flow(i, j, run));
                shapes.push(Shape::Run);
                i = j;
            }
            Place::Center => {
                kids.push(container(markdown::view_with(&items[i..=i], settings, viewer)).center_x(Length::Fill).into());
                shapes.push(Shape::One(1));
                i += 1;
            }
            Place::Cell { row: r, .. } => {
                let j = end(i, &|p| matches!(p, Place::Cell { row, .. } if row == r));
                let mut cols: Vec<Element<'a, Message>> = Vec::new();
                let mut from = i;
                while from < j {
                    let to = (from..j).find(|&k| places[k] != places[from]).unwrap_or(j);
                    cols.push(container(markdown::view_with(&items[from..to], settings, viewer)).width(Length::FillPortion(1)).into());
                    from = to;
                }
                kids.push(row(cols).spacing(settings.spacing.0 * 2.0).into());
                shapes.push(Shape::One(j - i));
                i = j;
            }
        }
    }
    (column(kids).spacing(settings.spacing.0).into(), shapes)
}

/// The blocks to build for a preview scrolled to `scroll`: those within a screen of the visible
/// part, never splitting a row of side-by-side blocks. `None`: build them all (nothing measured
/// that fits, or nothing to scroll).
fn window(m: &Measure, fit: Fit, places: &[Place], scroll: PreviewScroll) -> Option<std::ops::Range<usize>> {
    let n = m.tops.len();
    if m.fit != Some(fit) || m.stale || n == 0 || scroll.view_h <= 0.0 {
        return None;
    }
    let y = scroll.y - PREVIEW_PAD;
    let (y0, y1) = (y - scroll.view_h, y + 2.0 * scroll.view_h);
    let mut a = m.tops.partition_point(|&t| t <= y0).saturating_sub(1);
    let mut b = m.tops.partition_point(|&t| t < y1).max(a + 1);
    if let Some(p) = &m.pending {
        if p.start > b + MAX_PENDING || p.end + MAX_PENDING < a {
            return None;
        }
        (a, b) = (a.min(p.start), b.max(p.end));
    }
    if places.len() == n {
        let same_row = |i: usize, j: usize| matches!((places[i], places[j]), (Place::Cell { row: p, .. }, Place::Cell { row: q, .. }) if p == q);
        while a > 0 && same_row(a - 1, a) {
            a -= 1;
        }
        while b < n && same_row(b - 1, b) {
            b += 1;
        }
    }
    (a > 0 || b < n).then_some(a..b)
}

impl<'a> markdown::Viewer<'a, Message> for Viewer<'a> {
    fn on_link_click(url: markdown::Uri) -> Message {
        Message::PreviewLink(url)
    }

    fn image(
        &self,
        settings: markdown::Settings,
        url: &'a markdown::Uri,
        title: &'a str,
        alt: &markdown::Text,
    ) -> Element<'a, Message> {
        if let Some(f) = math::get(Some(self.math), url) {
            let pad = settings.spacing.0 / 2.0;
            let el = match f.diagram {
                true => container(super::peek::peek(math::linked(f, settings.text_size.0, Vec::new(), self.color), &PreviewImage::Svg(f.svg.clone()), self.peek)).center_x(Length::Fill),
                false => container(math::display(f, settings.text_size.0, self.color)),
            };
            return self.clickable(block_key(url), el.padding([pad, 0.0]).into());
        }
        let el = match self.images.get(url) {
            // Intrinsic size (an SVG's width/height attributes), shrunk to fit the pane.
            Some(Some(img)) => super::peek::peek(img.view_at(title.strip_prefix(WIDTH_TITLE).and_then(|w| w.parse::<f32>().ok()).map(|w| w * self.zoom)), img, self.peek),
            _ => {
                container(iced::widget::rich_text(alt.spans(settings.style)).on_link_click(Self::on_link_click))
                    .padding(settings.spacing.0)
                    .style(container::dark)
                    .into()
            }
        };
        self.clickable(block_key(url), el)
    }

    fn heading(
        &self,
        settings: markdown::Settings,
        level: &'a markdown::HeadingLevel,
        text: &'a markdown::Text,
        index: usize,
    ) -> Element<'a, Message> {
        let size = heading_size(settings, level);
        let el = match math::rich(&text.spans(settings.style), Some(self.math), size, self.color, Self::on_link_click) {
            Some(el) => container(el).padding(iced::padding::top(if index > 0 { settings.text_size.0 / 2.0 } else { 0.0 })).into(),
            None => markdown::heading(settings, level, text, index, Self::on_link_click),
        };
        self.clickable(block_key(text), el)
    }

    fn paragraph(&self, settings: markdown::Settings, text: &markdown::Text) -> Element<'a, Message> {
        let el = math::rich(&text.spans(settings.style), Some(self.math), settings.text_size.0, self.color, Self::on_link_click)
            .unwrap_or_else(|| markdown::paragraph(settings, text, Self::on_link_click));
        self.clickable(block_key(text), el)
    }

    fn table(
        &self,
        settings: markdown::Settings,
        columns: &'a [markdown::Column],
        rows: &'a [markdown::Row],
    ) -> Element<'a, Message> {
        self.clickable(block_key(columns), markdown::table(self, settings, columns, rows))
    }

    /// Code blocks in the editor's own font, scrolling sideways instead of wrapping.
    fn code_block(
        &self,
        settings: markdown::Settings,
        _language: Option<&'a str>,
        code: &'a str,
        _lines: &'a [markdown::Text],
    ) -> Element<'a, Message> {
        let (font, size) = self.code;
        let body = text(code.trim_end_matches('\n')).font(font).size(size).color(self.code_color);
        let el = container(
            scrollable(container(body).padding(settings.spacing.0)).direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::default().width(4).scroller_width(4),
            ))
            .style(crate::theme::scrollbar),
        )
        .width(Length::Fill)
        .style(container::dark)
        .into();
        self.clickable(block_key(code), el)
    }
}

impl Tab {
    pub(super) fn new(id: u64, doc: Document) -> Self {
        let kind = doc.path.as_deref().map_or(Kind::Text, Kind::of);
        Tab {
            id,
            doc,
            top: 0,
            left: 0,
            local: false,
            kind,
            // A CSV opens as its table, an SVG next to its picture; other previews on request.
            rendered: matches!(kind, Kind::Csv | Kind::Svg),
            media: None,
            table: None,
            table_version: 0,
            derive_due: None,
            preview: None,
            svg: None,
            lsp_synced: None,
            out: None,
            diff: false,
            web: None,
            review: None,
            wrap: None,
            transient: None,
        }
    }

    /// Opened in passing and not touched since: the next file opened in passing replaces it.
    pub(super) fn is_transient(&self) -> bool {
        self.transient == Some(self.doc.version()) && !self.doc.is_modified() && !self.diff && self.web.is_none()
    }

    /// Has a rendered view to show next to (or instead of) its text: a preview, a table, or the
    /// PDF it compiles to.
    pub(super) fn has_preview(&self) -> bool {
        self.media.is_none() && (self.kind.has_preview() || self.out.is_some())
    }

    /// Shows something other than the editable text, so typing and cursor keys don't apply.
    pub(super) fn passive(&self) -> bool {
        self.diff || self.web.is_some() || self.media.is_some() || (self.kind == Kind::Csv && self.rendered)
    }

    /// The document version its rendered view was made from: `None` it has none (not one of
    /// the kinds rendered here), `Some(None)` none made yet.
    fn derived_version(&self) -> Option<Option<u64>> {
        match self.kind {
            Kind::Csv => Some(self.table.as_ref().map(|_| self.table_version)),
            Kind::Markdown | Kind::Html => Some(self.preview.as_ref().map(|p| p.version)),
            Kind::Svg => Some(self.svg.as_ref().map(|p| p.version)),
            _ => None,
        }
    }

    fn csv_delimiter(&self) -> Option<u8> {
        let ext = self.doc.path.as_ref().and_then(|p| p.extension()).and_then(|e| e.to_str()).unwrap_or("");
        matches!(ext.to_ascii_lowercase().as_str(), "tsv" | "tab").then_some(b'\t')
    }
}

/// Open `url` in the system's browser (or whatever the system opens it with), on this
/// machine. Off the UI thread; a failure is said in the window's message line.
pub(super) fn open_external(url: &str) {
    let url = url.to_string();
    std::thread::spawn(move || {
        if let Err(e) = launch(&url) {
            crate::control::log("warn", &format!("opening {url}: {e}"));
            crate::forward::note(format!("could not open {url}: {e}"), true);
        }
    });
}

#[cfg(not(windows))]
fn launch(url: &str) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let status = std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("{program}: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("{program} failed ({status})")) }
}

/// The shell's own "open", as Explorer does it: `rundll32 url.dll,FileProtocolHandler`, which
/// this replaced, loses long URLs with query strings (a login link) without a word.
#[cfg(windows)]
fn launch(url: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    // Some URL handlers are COM objects: the shell asks for this before ShellExecute.
    // SAFETY: plain Win32 calls with NUL-terminated wide strings that outlive them.
    let r = unsafe {
        CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
    };
    // Above 32 is success; anything else is an error code.
    match r as isize {
        n if n > 32 => Ok(()),
        n => Err(format!("Windows could not open it (ShellExecute error {n})")),
    }
}

/// Show the daemon's `path` (a file or a folder) selected in the system's file manager: Finder,
/// Explorer, or the Linux desktop's. `wsl`: the daemon runs in this WSL distro and nib on
/// Windows. Off the UI thread; a failure is said in the window's message line.
pub(super) fn reveal_external(path: String, wsl: Option<String>) {
    std::thread::spawn(move || {
        if let Err(e) = reveal(&path, wsl.as_deref()) {
            crate::control::log("warn", &format!("showing {path}: {e}"));
            crate::forward::note(format!("could not show {path}: {e}"), true);
        }
    });
}

/// Open the daemon's file `path` with what the system opens its kind with (a browser for HTML).
/// `wsl` as in [`reveal_external`].
pub(super) fn open_file_external(path: String, wsl: Option<String>) {
    if let Some(distro) = wsl {
        return open_external(&wsl_unc(&distro, &path));
    }
    if !crate::clipboard::is_wsl() {
        return open_external(&path);
    }
    // Linux nib under WSLg: xdg-open is often missing; Windows opens it.
    std::thread::spawn(move || {
        if let Err(e) = windows_path_in_wsl(&path).and_then(|p| explorer(&p)) {
            crate::control::log("warn", &format!("opening {path}: {e}"));
            crate::forward::note(format!("could not open {path}: {e}"), true);
        }
    });
}

fn reveal(path: &str, wsl: Option<&str>) -> Result<(), String> {
    if cfg!(target_os = "macos") {
        return run("open", &["-R", path]);
    }
    if cfg!(windows) {
        let win = match wsl {
            Some(distro) => wsl_unc(distro, path),
            None => path.replace('/', "\\"),
        };
        return explorer_select(&win);
    }
    if crate::clipboard::is_wsl() {
        return explorer_select(&windows_path_in_wsl(path)?);
    }
    // A Linux desktop: the file managers' common D-Bus call selects the item; without one,
    // open its folder.
    let shown = run(
        "dbus-send",
        &[
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.FileManager1",
            "--type=method_call",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
            &format!("array:string:{}", file_uri(path)),
            "string:",
        ],
    );
    if shown.is_ok() {
        return Ok(());
    }
    let parent = Path::new(path).parent().and_then(|p| p.to_str()).filter(|p| !p.is_empty()).unwrap_or("/");
    run("xdg-open", &[parent])
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("{program}: {e}"))?;
    if status.success() { Ok(()) } else { Err(format!("{program} failed ({status})")) }
}

/// `explorer.exe /select,"<win>"`. Explorer's own quoting: the path quoted after the comma.
fn explorer_select(win: &str) -> Result<(), String> {
    let mut c = std::process::Command::new("explorer.exe");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.raw_arg(format!("/select,\"{win}\""));
    }
    #[cfg(not(windows))]
    c.arg(format!("/select,{win}"));
    spawn_explorer(c)
}

fn explorer(win: &str) -> Result<(), String> {
    let mut c = std::process::Command::new("explorer.exe");
    c.arg(win);
    spawn_explorer(c)
}

/// Explorer exits 1 even when it did what was asked: only failing to start it is an error.
fn spawn_explorer(mut c: std::process::Command) -> Result<(), String> {
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c.status().map(drop).map_err(|e| format!("explorer.exe: {e}"))
}

/// Windows' name for a path of the WSL distro nib runs in (`wslpath -w`).
fn windows_path_in_wsl(path: &str) -> Result<String, String> {
    let out = std::process::Command::new("wslpath").args(["-w", path]).output().map_err(|e| format!("wslpath: {e}"))?;
    let win = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !win.is_empty() { Ok(win) } else { Err(format!("wslpath -w failed ({})", out.status)) }
}

/// Windows' name for `path` inside WSL distro `distro`: `\\wsl.localhost\<distro>\…`.
fn wsl_unc(distro: &str, path: &str) -> String {
    format!(r"\\wsl.localhost\{distro}{}", path.replace('/', "\\"))
}

/// `file://` URL of an absolute path, its bytes outside the unreserved set percent-encoded.
fn file_uri(path: &str) -> String {
    let mut s = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

impl App {
    /// Open `path` from the daemon, or switch to its tab if it is already open.
    pub(super) fn open_path(&mut self, path: String, new_tab: bool) -> Task<Message> {
        self.open_path_at(path, new_tab, None)
    }

    /// `open_path`, then put the cursor at `goto`.
    pub(super) fn open_path_at(&mut self, path: String, new_tab: bool, goto: Option<nib_proto::Pos>) -> Task<Message> {
        self.open_path_with(path, new_tab, goto, false)
    }

    /// Show `path` in passing for the file tree's cursor: in the one slot for files opened in
    /// passing (so browsing never piles up tabs), with the keyboard left in the tree.
    pub(super) fn peek_path(&mut self, path: String) -> Task<Message> {
        // Already on its way (a double click asked to keep it): that answer shows it.
        if self.pending.values().any(|p| matches!(p, Pending::Open { path: q, .. } if *q == path)) {
            return Task::none();
        }
        let out = self.open_path_with(path, false, None, true);
        self.focus = Focus::Tree;
        out
    }

    /// The file tree's double click: `path` in a tab of its own, the keyboard left in the tree.
    pub(super) fn keep_path(&mut self, path: String) -> Task<Message> {
        let out = self.open_path_with(path, true, None, true);
        self.focus = Focus::Tree;
        out
    }

    fn open_path_with(&mut self, path: String, new_tab: bool, goto: Option<nib_proto::Pos>, peek: bool) -> Task<Message> {
        if let Some(i) = self.tabs.iter().position(|t| t.doc.path.as_deref() == Some(Path::new(&path))) {
            self.active = i;
            // Asked for in a tab of its own: it is one now.
            if new_tab {
                self.tabs[i].transient = None;
            }
            if let Some(pos) = goto {
                self.goto_in_active(pos);
            }
            return Task::none();
        }
        if Kind::of(Path::new(&path)) == Kind::Video {
            // Not read: videos are large and nothing here can decode them.
            let abs = nib_proto::path::join(&self.root, &path);
            self.put_media(PathBuf::from(abs), Media::Unsupported("Video"), new_tab);
            return Task::none();
        }
        self.request(Request::ReadFile { path: path.clone() }, Pending::Open { path, new_tab, goto, peek })
    }

    /// A tab that shows `media` for `path` (its document is an empty read-only placeholder).
    pub(super) fn put_media(&mut self, path: PathBuf, media: Media, new_tab: bool) -> u64 {
        let mut doc = Document::new_plain(Default::default(), Some(path));
        doc.read_only = true;
        self.put_doc(doc, new_tab);
        let tab = &mut self.tabs[self.active];
        tab.media = Some(media);
        tab.id
    }

    /// An image file arrived: show the tab now, decode in the background.
    pub(super) fn open_image(&mut self, path: String, data: Vec<u8>, new_tab: bool) -> Task<Message> {
        let id = self.put_media(PathBuf::from(path), Media::Loading, new_tab);
        Task::perform(async move { media::decode(&data).map(Arc::new) }, move |r| Message::MediaDecoded(id, r))
    }

    pub(super) fn on_media_decoded(&mut self, id: u64, r: Result<Arc<media::Decoded>, String>) -> Task<Message> {
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
            t.media = Some(match r {
                Ok(img) => Media::image_like(img, t.media.as_ref()),
                Err(e) => Media::Failed(e),
            });
        }
        Task::none()
    }

    /// The active tab is an animation that is on screen and running.
    pub(super) fn animating(&self) -> bool {
        self.tab().and_then(|t| t.media.as_ref()).is_some_and(Media::playing)
    }

    /// A redraw while an animation plays: step it, and pin the frames it needs next.
    pub(super) fn media_tick(&mut self) -> Task<Message> {
        let Some(tab) = self.tabs.get_mut(self.active) else { return Task::none() };
        let id = tab.id;
        let Some(m) = tab.media.as_mut() else { return Task::none() };
        Task::batch(m.tick().into_iter().map(|(i, h)| iced_runtime::image::allocate(h).map(move |r| Message::MediaPinned(id, i, r))))
    }

    /// The active tab is a picture, on screen.
    pub(super) fn image_shown(&self) -> bool {
        !self.ai.shown() && self.tab().and_then(|t| t.media.as_ref()).and_then(Media::look).is_some()
    }

    fn image_look(&mut self) -> Option<&mut media::Look> {
        self.tabs.get_mut(self.active).and_then(|t| t.media.as_mut()).and_then(Media::look_mut)
    }

    pub(super) fn on_image(&mut self, ev: media::ImageEvent) -> Task<Message> {
        self.focus = Focus::Main;
        match ev {
            media::ImageEvent::Zoom(factor, at) => {
                let Some(s) = self.image_look().map(|l| l.zoom_by(factor, Some(at))) else { return Task::none() };
                self.flash_info(format!("image {:.0}%", s * 100.0))
            }
            media::ImageEvent::Pan(dx, dy) => {
                if let Some(l) = self.image_look() {
                    l.pan(dx, dy);
                }
                Task::none()
            }
            media::ImageEvent::Click => self.handle(Message::MediaClick),
        }
    }

    /// Zoom the picture `steps` steps about the pane's centre.
    pub(super) fn zoom_image(&mut self, steps: i32) -> Task<Message> {
        let Some(s) = self.image_look().map(|l| l.zoom_by(media::ZOOM_STEP.powi(steps), None)) else { return Task::none() };
        self.flash_info(format!("image {:.0}%", s * 100.0))
    }

    pub(super) fn fit_image(&mut self) -> Task<Message> {
        let Some(s) = self.image_look().map(|l| {
            l.fit();
            l.scale()
        }) else {
            return Task::none();
        };
        self.flash_info(format!("image fitted ({:.0}%)", s * 100.0))
    }

    pub(super) fn set_image_tool(&mut self, tool: media::Tool) -> Task<Message> {
        let Some(l) = self.image_look() else { return Task::none() };
        l.tool = tool;
        self.flash_info(format!("image: {}", tool.name()))
    }

    /// Keys over a picture: the arrows pan it, and the image-only commands (H / V) act.
    pub(super) fn image_key(&mut self, chord: KeyChord) -> Option<Task<Message>> {
        let plain = !(chord.ctrl || chord.logo || chord.alt || chord.shift);
        let (dx, dy) = match chord.key {
            Key::Left if plain => (1.0, 0.0),
            Key::Right if plain => (-1.0, 0.0),
            Key::Up if plain => (0.0, 1.0),
            Key::Down if plain => (0.0, -1.0),
            _ => {
                let c = self.keymap.lookup_image(&chord).filter(|c| c.image_only())?;
                return Some(self.exec(c));
            }
        };
        let l = self.image_look()?;
        // A tenth of the pane per press.
        let (pw, ph) = l.pane();
        l.pan(dx * (pw / 10.0).max(20.0), dy * (ph / 10.0).max(20.0));
        Some(Task::none())
    }

    /// Whether the main pane shows the active tab's rendered view (preview, table or picture).
    pub(super) fn preview_shown(&self) -> bool {
        !self.ai.shown() && self.tab().is_some_and(|t| t.rendered && !t.diff && t.media.is_none() && t.kind.has_preview())
    }

    /// Zoom the rendered views by `steps`, leaving the code font (editor, terminals, agents) alone.
    pub(super) fn zoom_preview(&mut self, steps: i32) -> Task<Message> {
        let z = (self.preview_zoom * PREVIEW_ZOOM_STEP.powi(steps)).clamp(MIN_PREVIEW_ZOOM, MAX_PREVIEW_ZOOM);
        // Steps there and back land on 100% again.
        self.preview_zoom = if (z - 1.0).abs() < 0.02 { 1.0 } else { z };
        self.flash_info(format!("preview {:.0}%", self.preview_zoom * 100.0))
    }

    /// The code font one point bigger / smaller per step: everything but the rendered views' own zoom.
    pub(super) fn zoom_font(&mut self, steps: i32) -> Task<Message> {
        let size = (self.face.size + steps as f32).clamp(8.0, 32.0);
        self.update(Message::Settings(super::settings::Msg::FontSize(size)))
    }

    /// Cmd / Ctrl / Shift + wheel: the pane under the pointer zooms.
    pub(super) fn wheel_zoom(&mut self, zone: Option<Zone>, steps: i32) -> Task<Message> {
        match zone {
            Some(Zone::Preview) if self.preview_shown() => self.zoom_preview(steps),
            Some(Zone::Web) if self.web_front().is_some() => self.web_zoom_by(steps),
            Some(Zone::Image) if self.image_shown() => self.zoom_image(steps),
            Some(Zone::Pdf) => {
                let c = if steps > 0 { Command::FontBigger } else { Command::FontSmaller };
                Task::batch((0..steps.unsigned_abs()).filter_map(|_| self.pdf_command(c)).collect::<Vec<_>>())
            }
            _ => self.zoom_font(steps),
        }
    }

    pub(super) fn toggle_preview(&mut self) -> Task<Message> {
        let Some(tab) = self.tabs.get_mut(self.active) else { return Task::none() };
        if !tab.has_preview() {
            return self.flash_info("no preview for this file type");
        }
        if let Some(o) = tab.out.as_mut() {
            o.opened = true;
        }
        tab.rendered = !tab.rendered;
        tab.top = 0;
        tab.left = 0;
        if !tab.rendered && tab.kind == Kind::Csv {
            self.follow_cursor();
        }
        // Switched on with a view made before edits: bring it up to date now, not after a pause.
        self.derive_at_once()
    }

    /// Bring the active tab's table / preview up to date with its text. Runs after every update.
    /// Nothing on screen yet: rendered at once. Out of date (typing): rendered off the UI thread
    /// once the typing pauses (`DeriveDue`), the old view staying on screen until then.
    pub(super) fn refresh_derived(&mut self) -> Task<Message> {
        let Some(tab) = self.tabs.get_mut(self.active) else { return Task::none() };
        if !tab.rendered || tab.media.is_some() {
            return Task::none();
        }
        let version = tab.doc.version();
        match tab.derived_version() {
            Some(Some(v)) if v == version => Task::none(),
            Some(None) => self.derive_at_once(),
            Some(Some(_)) if tab.derive_due == Some(version) => Task::none(),
            Some(Some(_)) => {
                tab.derive_due = Some(version);
                let id = tab.id;
                Task::perform(super::async_sleep(DERIVE_PAUSE), move |_| Message::DeriveDue(id, version))
            }
            None => Task::none(),
        }
    }

    /// Render the active tab's rendered view now, on this thread, if it is out of date.
    fn derive_at_once(&mut self) -> Task<Message> {
        let Some(tab) = self.tabs.get(self.active) else { return Task::none() };
        let version = tab.doc.version();
        if !tab.rendered || tab.media.is_some() || tab.derived_version().is_none_or(|v| v == Some(version)) {
            return Task::none();
        }
        match build(tab.kind, &tab.doc.text.to_string(), tab.csv_delimiter()) {
            Some(fresh) => self.install(self.active, version, fresh),
            None => Task::none(),
        }
    }

    /// Typing paused: render tab `id`'s view off the UI thread, if the text is still as it was.
    pub(super) fn on_derive_due(&mut self, id: u64, version: u64) -> Task<Message> {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return Task::none() };
        if !tab.rendered || tab.doc.version() != version {
            return Task::none();
        }
        // A rope clone is cheap (shared nodes); the text is flattened on the worker.
        let (text, kind, delimiter) = (tab.doc.text.clone(), tab.kind, tab.csv_delimiter());
        Task::perform(async move { build(kind, &text.to_string(), delimiter) }, move |fresh| {
            Message::Derived(id, Built { version, fresh: Arc::new(Mutex::new(fresh)) })
        })
    }

    /// A rendered view arrived: shown unless something newer already is.
    pub(super) fn on_derived(&mut self, id: u64, built: Built) -> Task<Message> {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return Task::none() };
        let Some(fresh) = built.fresh.lock().ok().and_then(|mut f| f.take()) else { return Task::none() };
        if self.tabs[i].derived_version().flatten().is_some_and(|v| v >= built.version) {
            return Task::none();
        }
        self.install(i, built.version, fresh)
    }

    /// Put `fresh`, made from `version` of tab `i`'s text, on screen, keeping what carries over
    /// (the table's sort, the preview's scroll position and images, the last valid picture).
    fn install(&mut self, i: usize, version: u64, fresh: Fresh) -> Task<Message> {
        let rows = self.rows;
        let tab = &mut self.tabs[i];
        match fresh {
            Fresh::Table(mut table) => {
                table.set_sort(tab.table.as_ref().and_then(|t| t.sort));
                tab.top = tab.top.min(table.len().saturating_sub(rows.min(table.len())));
                tab.table = Some(table);
                tab.table_version = version;
                Task::none()
            }
            Fresh::Svg(r) => {
                let prev = tab.svg.take().and_then(|p| p.handle);
                let (handle, error) = match r {
                    Ok(h) => (Some(h), None),
                    Err(e) => (prev, Some(e)),
                };
                tab.svg = Some(SvgPreview { handle, error, version });
                Task::none()
            }
            Fresh::Preview(content, map, math, hashes) => {
                let (mut images, scroll, measure) = match tab.preview.take() {
                    Some(p) => (p.images, p.scroll, p.measure.into_inner().remap(&p.hashes, &hashes)),
                    None => Default::default(),
                };
                let measure = RefCell::new(measure);
                let wanted: Vec<String> = content.images().iter().filter(|u| !images.contains_key(*u)).cloned().collect();
                let doc_path = tab.doc.path.clone().unwrap_or_default();
                let (id, local) = (tab.id, tab.local);
                for url in &wanted {
                    images.insert(url.clone(), None);
                }
                tab.preview = Some(Preview { content, math, version, images, map, measure, hashes, scroll });
                let mut tasks = Vec::new();
                for url in wanted {
                    let Target::File(path) = preview::resolve(&doc_path, &url) else { continue };
                    if !PreviewImage::wanted(&path) {
                        continue;
                    }
                    if local {
                        if let Ok(data) = std::fs::read(&path) {
                            self.preview_image(id, url, data);
                        }
                    } else {
                        tasks.push(self.request(Request::ReadFile { path }, Pending::PreviewImage { tab: id, url }));
                    }
                }
                Task::batch(tasks)
            }
        }
    }

    /// Tests: typing paused, and the render `on_derive_due` starts has arrived (made here).
    #[cfg(test)]
    pub(super) fn settle_derived(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let (id, version) = (t.id, t.doc.version());
        let fresh = build(t.kind, &t.doc.text.to_string(), t.csv_delimiter());
        let _ = self.on_derived(id, Built { version, fresh: Arc::new(Mutex::new(fresh)) });
    }

    pub(super) fn preview_image(&mut self, tab: u64, url: String, data: Vec<u8>) {
        let Some(p) = self.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.preview.as_mut()) else { return };
        let image = PreviewImage::decode(&url, data);
        p.images.insert(url, image);
    }

    /// A block of the preview was clicked: cursor to where it comes from.
    pub(super) fn on_preview_click(&mut self, pos: usize) {
        self.focus = Focus::Main;
        let rows = self.rows.max(1);
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let pos = pos.min(t.doc.text.len_chars());
        t.doc.set_cursor(pos, false);
        let line = t.doc.line_col_of(pos).0;
        if line < t.top || line >= t.top + rows {
            t.top = line.saturating_sub(rows / 3);
        }
    }

    /// The preview scrolled (or was resized): the editor follows if the user did it.
    pub(super) fn on_preview_scrolled(&mut self, v: scrollable::Viewport) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let lines = t.doc.text.len_lines();
        let Some(p) = t.preview.as_mut() else { return };
        p.scroll.view_h = v.bounds().height;
        p.scroll.content_h = v.content_bounds().height;
        // Still the previous tab's position: `sync_preview` is about to replace it.
        if self.preview_tab != Some(t.id) {
            return;
        }
        let y = v.absolute_offset().y;
        let moved = (y - p.scroll.y).abs() >= 1.0;
        p.scroll.y = y;
        // Our own `scroll_to` comes back here too, at the offset we asked for.
        if !moved {
            return;
        }
        let back: Vec<(f32, f32)> = p.anchors(lines).into_iter().map(|(l, y)| (y, l)).collect();
        let top = (interpolate(&back, y).round().max(0.0) as usize).min(lines.saturating_sub(1));
        t.top = top;
        p.scroll.synced_top = Some(top);
    }

    /// The editor moved: scroll the preview to the same place. Runs after every update.
    pub(super) fn sync_preview(&mut self) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
        let (lines, top, id) = (t.doc.text.len_lines(), t.top, t.id);
        let Some(p) = t.preview.as_mut().filter(|_| t.rendered) else { return Task::none() };
        // The pane just switched to this tab: put it where this tab was, whatever it shows now.
        let switched = self.preview_tab != Some(id);
        // Nothing to line up with until the preview has been laid out and reported its size.
        if (!switched && p.scroll.synced_top == Some(top)) || p.scroll.content_h <= 0.0 {
            return Task::none();
        }
        self.preview_tab = Some(id);
        let y = interpolate(&p.anchors(lines), top as f32);
        p.scroll.synced_top = Some(top);
        if !switched && (y - p.scroll.y).abs() < 1.0 {
            return Task::none();
        }
        p.scroll.y = y;
        scroll_to(preview_id(), AbsoluteOffset { x: None, y: Some(y) })
    }

    pub(super) fn on_preview_link(&mut self, url: String) -> Task<Message> {
        // External links (also from the AI chat) open with or without a file tab.
        if let Target::External(u) = preview::resolve(std::path::Path::new(""), &url) {
            open_external(&u);
            return Task::none();
        }
        let Some(doc_path) = self.tab().and_then(|t| t.doc.path.clone()) else { return Task::none() };
        match preview::resolve(&doc_path, &url) {
            Target::External(u) => {
                open_external(&u);
                Task::none()
            }
            Target::File(path) if !self.tab().is_some_and(|t| t.local) => self.open_path(path, true),
            _ => Task::none(),
        }
    }

    pub(super) fn on_table(&mut self, ev: TableEvent) -> Task<Message> {
        // What the user does to the table gives it the keyboard; its layout reporting its size
        // (as it does when the file tree shows a CSV in passing) does not.
        if !matches!(ev, TableEvent::Resized { .. }) {
            self.focus = Focus::Main;
        }
        match ev {
            TableEvent::Resized { rows, cols } => {
                self.rows = rows;
                self.table_cols = cols;
            }
            TableEvent::Scroll { lines, cols } => self.scroll_table(lines.round() as isize, cols.round() as isize),
            TableEvent::ScrollTo { top, left } => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.top = top.unwrap_or(tab.top);
                    tab.left = left.unwrap_or(tab.left);
                }
                self.scroll_table(0, 0);
            }
            TableEvent::Sort(col) => {
                if let Some(table) = self.tab_mut().and_then(|t| t.table.as_mut()) {
                    table.cycle_sort(col);
                }
            }
        }
        Task::none()
    }

    fn scroll_table(&mut self, lines: isize, cols: isize) {
        let rows = self.rows.max(1);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(table) = &tab.table else { return };
        let max_top = table.len().saturating_sub(rows);
        let max_left = total_cols(table).saturating_sub(self.table_cols.max(1));
        tab.top = tab.top.saturating_add_signed(lines).min(max_top);
        tab.left = tab.left.saturating_add_signed(cols).min(max_left);
    }

    /// Keys on a tab that isn't showing editable text: navigation scrolls, Space plays / pauses.
    /// Returns false if the command isn't one of those.
    pub(super) fn passive_command(&mut self, c: Command) -> bool {
        use Command::*;
        let page = self.rows.max(2) as isize - 1;
        let far = isize::MAX / 2;
        let (lines, cols) = match c {
            MoveUp | ScrollLineUp => (-1, 0),
            MoveDown | ScrollLineDown => (1, 0),
            MoveLeft => (0, -4),
            MoveRight => (0, 4),
            PageUp => (-page, 0),
            PageDown => (page, 0),
            MoveDocStart => (-far, 0),
            MoveDocEnd => (far, 0),
            MoveLineStart => (0, -far),
            MoveLineEnd => (0, far),
            _ => return false,
        };
        self.scroll_table(lines, cols);
        true
    }

    /// What to say about a passive tab in the status strip.
    pub(super) fn passive_status(&self) -> Option<String> {
        let tab = self.tab()?;
        if let Some(m) = &tab.media {
            return m.status();
        }
        let table = tab.table.as_ref().filter(|_| tab.passive())?;
        let mut s = format!("{} rows × {} columns", table.len(), table.columns());
        if let Some(sort) = table.sort {
            let name = &table.header[sort.col];
            let name = if name.is_empty() { format!("column {}", sort.col + 1) } else { name.clone() };
            s.push_str(&format!(" · sorted by {name} {}", if sort.descending { "↓" } else { "↑" }));
        }
        Some(s)
    }

    /// The main pane for a tab: its media, its table, its text, or text next to a live preview.
    pub(super) fn tab_view<'a>(&'a self, tab: &'a Tab) -> Element<'a, Message> {
        let th = &self.theme;
        if tab.diff {
            return self.diff_view();
        }
        if let Some(page) = tab.web {
            return self.web_view(page);
        }
        if let Some(m) = &tab.media {
            if let Some(v) = m.pdf() {
                let pane: Element<'a, Message> = ZoomZone::new(Zone::Pdf, v.view(th).map(Message::Pdf)).into();
                return self.with_comments(tab, pane);
            }
            return ZoomZone::new(Zone::Image, m.view(th, Message::Image)).into();
        }
        if tab.kind == Kind::Docx {
            let (mut marks, tag) = self.ai_follow_view(tab.id);
            marks.extend(self.review_marks(tab));
            marks.extend_from_slice(self.search_marks(tab));
            let ed: Element<'a, Message> = EditorView::new(&tab.doc, th, tab.top, tab.left, self.face, Message::View).marks(marks).tag(tag).into();
            return self.with_comments(tab, ed);
        }
        let editor = || -> Element<'a, Message> {
            let (mut marks, tag) = self.ai_follow_view(tab.id);
            let (errors, notes) = self.compile_marks(tab);
            marks.extend(errors);
            marks.extend_from_slice(self.search_marks(tab));
            marks.extend(self.ai_card_marks(tab));
            let ed = EditorView::new(&tab.doc, th, tab.top, tab.left, self.face, Message::View)
                .marks(marks)
                .tag(tag)
                .blame(self.blame_shown(tab.id))
                .notes(notes)
                .into();
            // An agent picker or a card asking about lines, over the text.
            let ed = self.ai_editor_layer(tab, ed);
            match self.lsp_missing_bar(tab) {
                Some(bar) => column![bar, ed].into(),
                None => ed,
            }
        };
        if !tab.rendered {
            return editor();
        }
        if let Some(o) = &tab.out {
            let pane: Element<'a, Message> = match &o.view {
                Some(v) => ZoomZone::new(Zone::Pdf, v.view(th).map(Message::Pdf)).into(),
                None => {
                    let say = if o.running { "Compiling…" } else { "Save to compile" };
                    container(text(say).size(13).color(th.dim)).center(Length::Fill).into()
                }
            };
            return row![
                container(editor()).width(Length::FillPortion(1)),
                self.vrule(),
                container(pane).width(Length::FillPortion(1)),
            ]
            .into();
        }
        if let (Kind::Svg, Some(p)) = (tab.kind, &tab.svg) {
            let z = self.preview_zoom;
            let pic: Element<'a, Message> = match &p.handle {
                Some(h) if z == 1.0 => {
                    let pic = svg(h.clone()).width(Length::Fill).height(Length::Fill).content_fit(ContentFit::Contain);
                    container(pic).center(Length::Fill).padding(12).into()
                }
                // Zoomed: the fitted picture times the zoom, scrolled when it outgrows the pane.
                Some(h) => {
                    let h = h.clone();
                    iced::widget::responsive(move |size| {
                        let (w, ht) = ((size.width - 24.0).max(1.0) * z, (size.height - 24.0).max(1.0) * z);
                        let pic = svg(h.clone()).width(w).height(ht).content_fit(ContentFit::Contain);
                        scrollable(container(pic).padding(12).center_x(size.width.max(w + 24.0)).center_y(size.height.max(ht + 24.0)))
                            .direction(scrollable::Direction::Both {
                                vertical: scrollable::Scrollbar::default(),
                                horizontal: scrollable::Scrollbar::default(),
                            })
                            .style(crate::theme::scrollbar)
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into()
                    })
                    .into()
                }
                None => space().into(),
            };
            let mut pane = column![ZoomZone::new(Zone::Preview, pic)];
            if let Some(e) = &p.error {
                let what = if p.handle.is_some() { "Not valid SVG (showing the last valid version)" } else { "Not valid SVG" };
                pane = pane.push(container(text(format!("{what}: {e}")).size(12).color(th.dim)).padding([6, 12]));
            }
            return row![
                container(editor()).width(Length::FillPortion(1)),
                self.vrule(),
                container(pane).width(Length::FillPortion(1)),
            ]
            .into();
        }
        match (&tab.table, &tab.preview) {
            (Some(table), _) if tab.kind == Kind::Csv => {
                let face = Typeface { size: self.face.size * self.preview_zoom, ..self.face };
                ZoomZone::new(Zone::Preview, TableView::new(table, th, tab.top, tab.left, face, Message::Table)).into()
            }
            (_, Some(p)) => {
                let t0 = std::time::Instant::now();
                let mut style = markdown::Style::from_palette(iced::Theme::Dark.palette());
                style.link_color = th.accent;
                style.inline_code_color = th.scope("string");
                style.inline_code_font = self.face.font;
                style.code_block_font = self.face.font;
                let z = self.preview_zoom;
                let settings = markdown::Settings::with_text_size((self.face.size + 1.0) * z, style);
                let viewer = Viewer {
                    images: &p.images,
                    code: (self.face.font, self.face.size * z),
                    zoom: z,
                    code_color: th.foreground,
                    targets: &p.map.targets,
                    math: &p.math,
                    color: th.foreground,
                    peek: self.ai.zoom_delay(),
                };
                let items = p.content.items();
                let fit = Fit {
                    zoom: z.to_bits(),
                    font_size: self.face.size.to_bits(),
                    images: p.images.values().filter(|i| i.is_some()).count(),
                };
                let range = window(&p.measure.borrow(), fit, &p.map.places, p.scroll);
                let body: Element<'a, Message> = match range {
                    // Only the blocks near the scroll window, with the room the others took.
                    Some(r) => {
                        let m = p.measure.borrow();
                        let s = settings.spacing.0;
                        let above = m.tops[r.start];
                        let below = m.tops.get(r.end).map_or(0.0, |&t| m.height - t + s);
                        drop(m);
                        let (content, shapes) = laid_out(items, &p.map.places, r.clone(), settings, &viewer);
                        let content = column![space().height(above), content, space().height(below)].into();
                        let remeasure = Message::PreviewRemeasure;
                        Probe { content, measure: &p.measure, shapes, full: None, range: r, spacing: s, remeasure }.into()
                    }
                    None => {
                        let (content, shapes) = laid_out(items, &p.map.places, 0..items.len(), settings, &viewer);
                        let remeasure = Message::PreviewRemeasure;
                        Probe { content, measure: &p.measure, shapes, full: Some(fit), range: 0..0, spacing: 0.0, remeasure }.into()
                    }
                };
                let fg = th.foreground;
                let pane = scrollable(
                    container(body)
                        .padding(PREVIEW_PAD)
                        .width(Length::Fill)
                        .style(move |_| container::Style::default().color(fg)),
                )
                .id(preview_id())
                .on_scroll(Message::PreviewScrolled)
                .style(crate::theme::scrollbar)
                .width(Length::Fill)
                .height(Length::Fill);
                crate::timing::report("view", "preview", t0.elapsed(), nib_proto::timing::SLOW_UI);
                row![
                    container(editor()).width(Length::FillPortion(1)),
                    self.vrule(),
                    container(ZoomZone::new(Zone::Preview, pane)).width(Length::FillPortion(1)),
                ]
                .into()
            }
            _ => editor(),
        }
    }

    /// `pane`, with the document's comments beside it when they are shown.
    fn with_comments<'a>(&'a self, tab: &'a Tab, pane: Element<'a, Message>) -> Element<'a, Message> {
        match self.review_sidebar(tab) {
            Some(side) => row![container(pane).width(Length::Fill), self.vrule(), side].into(),
            None => pane,
        }
    }

    /// The button at the right of the tab bar that switches the active tab's rendered view.
    pub(super) fn preview_button(&self) -> Option<Element<'_, Message>> {
        let th = &self.theme;
        let pill = |label: &'static str, on: bool, msg: Message| -> Element<'_, Message> {
            let (fg, bd) = if on { (th.foreground, th.accent) } else { (th.dim, th.divider) };
            button(text(label).size(11).color(fg))
                .on_press(msg)
                .padding([3, 10])
                .style(move |_, _| button::Style {
                    border: Border { color: bd, width: 1.0, radius: 10.0.into() },
                    ..Default::default()
                })
                .into()
        };
        if let Some(v) = self.tab().and_then(|t| t.media.as_ref()).and_then(Media::pdf) {
            let mut pills = row![].spacing(6);
            if !v.fits() {
                pills = pills.push(pill("Fit width", false, Message::Pdf(crate::pdf::Msg::Fit)));
            }
            if !v.doc.outline.is_empty() {
                pills = pills.push(pill("Outline", v.outline_open, Message::Control(Command::TogglePreview)));
            }
            pills = pills.extend(self.review_pills(&pill));
            return Some(container(pills).padding([0, 8]).into());
        }
        if self.tab().is_some_and(|t| t.kind == Kind::Docx) {
            let pills = row![].spacing(6).extend(self.review_pills(&pill));
            return Some(container(pills).padding([0, 8]).into());
        }
        let tab = self.tab().filter(|t| t.has_preview())?;
        let label = match (tab.kind, tab.rendered) {
            (Kind::Csv, true) => "Text",
            (Kind::Csv, false) => "Table",
            _ => "Preview",
        };
        let on = tab.rendered && tab.kind != Kind::Csv;
        Some(container(pill(label, on, Message::Control(Command::TogglePreview))).padding([0, 8]).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_as_windows_and_file_managers_name_them() {
        assert_eq!(wsl_unc("Ubuntu", "/home/ada/tidepool/a b.md"), r"\\wsl.localhost\Ubuntu\home\ada\tidepool\a b.md");
        assert_eq!(file_uri("/home/ada/tidepool/a b#1.md"), "file:///home/ada/tidepool/a%20b%231.md");
        assert_eq!(file_uri("/home/ada/é"), "file:///home/ada/%C3%A9");
    }

    #[test]
    fn only_the_blocks_near_the_scroll_window_are_built() {
        let fit = Fit { zoom: 0, font_size: 0, images: 0 };
        // 100 blocks, 50 px apart; a 200 px pane.
        let m = Measure { tops: (0..100).map(|i| i as f32 * 50.0).collect(), height: 5000.0, width: 400.0, fit: Some(fit), ..Default::default() };
        let at = |y: f32| PreviewScroll { y: y + PREVIEW_PAD, view_h: 200.0, content_h: 5000.0, synced_top: None };
        // A screen above and below what shows: 1000..1200 shown, 800..1400 built.
        assert_eq!(window(&m, fit, &[], at(1000.0)), Some(16..28));
        assert_eq!(window(&m, fit, &[], at(0.0)), Some(0..8));
        // Everything in reach: build it all. Not measured for this version, or at this width: likewise.
        assert_eq!(window(&Measure { tops: vec![0.0, 50.0], height: 100.0, ..Default::default() }, fit, &[], at(0.0)), None);
        assert_eq!(window(&m, Fit { zoom: 4, ..fit }, &[], at(1000.0)), None);
        assert_eq!(window(&Measure { stale: true, ..m.clone() }, fit, &[], at(1000.0)), None);
        // Blocks an edit changed are built too, if near; far off, everything is measured again.
        assert_eq!(window(&Measure { pending: Some(30..32), ..m.clone() }, fit, &[], at(1000.0)), Some(16..32));
        assert_eq!(window(&Measure { pending: Some(95..96), ..m.clone() }, fit, &[], at(0.0)), None);
        // A row of side-by-side blocks is never split.
        let mut places = vec![Place::Flow; 100];
        for (i, p) in places.iter_mut().enumerate().take(30).skip(10) {
            *p = Place::Cell { row: 0, col: i % 2 };
        }
        assert_eq!(window(&m, fit, &places, at(1000.0)), Some(10..30));
    }

    #[test]
    fn an_edit_keeps_the_heights_of_the_blocks_it_did_not_touch() {
        let fit = Fit { zoom: 0, font_size: 0, images: 0 };
        let m = Measure { tops: vec![0.0, 50.0, 100.0, 150.0], height: 200.0, width: 400.0, fit: Some(fit), ..Default::default() };
        // Block 1 edited: its top is a guess, it and the next are pending.
        let r = m.clone().remap(&[1, 2, 3, 4], &[1, 9, 3, 4]);
        assert_eq!((r.tops, r.pending), (vec![0.0, 50.0, 100.0, 150.0], Some(1..3)));
        // A block added after block 1: the new one goes in the gap, what follows keeps its tops.
        let r = m.clone().remap(&[1, 2, 3, 4], &[1, 2, 7, 3, 4]);
        assert_eq!((r.tops, r.pending), (vec![0.0, 50.0, 100.0, 100.0, 150.0], Some(2..4)));
        // The last block removed.
        let r = m.clone().remap(&[1, 2, 3, 4], &[1, 2, 3]);
        assert_eq!((r.tops, r.pending), (vec![0.0, 50.0, 100.0], Some(2..3)));
        // Never measured, or too much changed: measure it all again.
        assert!(Measure::default().remap(&[1], &[2]).fit.is_none());
        let many: Vec<u64> = (100..200).collect();
        assert!(m.remap(&[1, 2, 3, 4], &many).fit.is_none());
    }

    #[test]
    fn a_picture_gives_its_pixels_to_copy() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8 * 50, y as u8 * 100, 7, 255]));
        image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let (w, h, px) = PreviewImage::decode("a.png", png).unwrap().rgba().unwrap();
        assert_eq!((w, h, px), (3, 2, img.into_raw()));
    }

    #[test]
    fn an_svg_is_drawn_at_twice_its_size_to_copy() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="4"><rect width="10" height="4" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
        let (w, h, px) = PreviewImage::decode("a.svg", svg.to_vec()).unwrap().rgba().unwrap();
        assert_eq!((w, h, px.len()), (20, 8, 20 * 8 * 4));
        // Straight alpha, not premultiplied: full red at half opacity.
        assert_eq!(&px[..4], &[255, 0, 0, 128]);
    }
}
