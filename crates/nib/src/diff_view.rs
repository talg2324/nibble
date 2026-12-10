//! The diff view: a custom Iced widget drawing a diff as rows on a monospace grid (a file's
//! header, a hunk's header, then its lines with both line numbers and a tint for added and
//! removed ones). Like `EditorView` it keeps no state of the diff: the App owns the rows, the
//! scroll position and the cursor row, and applies the events this publishes.
//!
//! Split, a change's old and new lines sit side by side (`Row::Pair`). With room for it, the
//! review's comments are cards in a margin on the right (`Card`), each beside the line it is
//! on, scrolling with the code; without, they are rows under their lines (`Row::Talk`).

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Paragraph as _};
use iced::advanced::widget::{tree, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::alignment;
use iced::{mouse, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Shadow, Size};
use nib_editor::document::char_width;
use nib_proto::{DiffFile, DiffLineKind, DiffStatus};
use std::ops::Range;

use crate::editor_view::Typeface;
use crate::theme::Theme;

/// One row of the view. Indexes are into the diff's files, a file's hunks and a hunk's lines.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// A file's header. `open`: its hunks follow.
    File { file: usize, open: bool },
    Hunk { file: usize, hunk: usize },
    /// `old` / `new`: the line's number on each side (1-based), where it exists.
    Line { file: usize, hunk: usize, line: usize, old: Option<u32>, new: Option<u32> },
    /// Split: a hunk's line on the old side (`left`: removed or unchanged) beside one on the
    /// new side (`right`: added or unchanged; the same line as `left` when unchanged), either
    /// missing where one side has more lines than the other. `old` / `new`: their numbers.
    Pair { file: usize, hunk: usize, left: Option<usize>, right: Option<usize>, old: Option<u32>, new: Option<u32> },
    /// Something to say instead of lines ("binary file").
    Note { file: usize, text: &'static str },
    /// Empty, between two files.
    Gap,
    /// One row of a review comment, under the line (or file) it is on; `file: None`: above the
    /// files (about the work as a whole, or on a file that is no longer in the diff).
    /// `comment`: its id (`None`: the one being written).
    Talk { file: Option<usize>, comment: Option<String>, kind: Talk, text: String },
}

/// What a row of a comment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Talk {
    /// Who, where, and how it stands.
    Head,
    /// The same, of a resolved comment.
    Settled,
    Body,
    Reply,
    /// The text and replies of a resolved comment (dimmer).
    Faded,
    /// Being typed.
    Draft,
    /// The keys that act on the draft.
    Hint,
}

impl Row {
    pub fn file(&self) -> Option<usize> {
        match self {
            Row::File { file, .. } | Row::Hunk { file, .. } | Row::Line { file, .. } | Row::Pair { file, .. } | Row::Note { file, .. } => Some(*file),
            Row::Talk { file, .. } => *file,
            Row::Gap => None,
        }
    }
}

/// A comment in the margin: its rows of text, drawn from row `top` down, beside row `anchor`
/// (the line it ends on) and tinting rows `span` (the lines it is on).
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    /// Its id (`None`: the one being written).
    pub comment: Option<String>,
    pub anchor: usize,
    pub top: usize,
    pub span: Option<(usize, usize)>,
    pub settled: bool,
    pub lines: Vec<(Talk, String)>,
}

impl Card {
    /// The row under its last.
    pub fn end(&self) -> usize {
        self.top + self.lines.len()
    }
}

/// A coloured stretch of a line: bytes of its text, and the syntax scope's name.
pub type Paint = (Range<usize>, &'static str);

#[derive(Debug, Clone, Copy)]
pub enum DiffEvent {
    /// `right`: on the new side of a split view.
    Click { row: usize, right: bool },
    /// On card `card` of the margin.
    Card { card: usize },
    /// Positive = down, in rows.
    Scroll { rows: f32 },
    /// Rows and columns that fit.
    Resized { rows: usize, cols: usize },
}

pub struct DiffView<'a, Message> {
    files: &'a [DiffFile],
    rows: &'a [Row],
    /// Per row: how to colour a line's text (empty: plain).
    paint: &'a [Vec<Paint>],
    theme: &'a Theme,
    top: usize,
    cursor: usize,
    focused: bool,
    /// A marked row: the rows from it to the cursor are picked (for a comment).
    mark: Option<usize>,
    face: Typeface,
    /// Old and new side by side, and the cursor on the new side.
    split: bool,
    right: bool,
    /// Per row: a split row's new-side colours (`paint` has the old side's).
    paint_r: &'a [Vec<Paint>],
    /// The margin's width in columns (0: none), its cards and the one picked.
    margin: usize,
    cards: &'a [Card],
    picked: Option<usize>,
    on_event: Box<dyn Fn(DiffEvent) -> Message + 'a>,
}

impl<'a, Message> DiffView<'a, Message> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        files: &'a [DiffFile],
        rows: &'a [Row],
        paint: &'a [Vec<Paint>],
        theme: &'a Theme,
        top: usize,
        cursor: usize,
        focused: bool,
        face: Typeface,
        on_event: impl Fn(DiffEvent) -> Message + 'a,
    ) -> Self {
        Self { files, rows, paint, theme, top, cursor, focused, mark: None, face, split: false, right: false, paint_r: &[], margin: 0, cards: &[], picked: None, on_event: Box::new(on_event) }
    }

    pub fn split(mut self, split: bool, right: bool, paint_r: &'a [Vec<Paint>]) -> Self {
        (self.split, self.right, self.paint_r) = (split, right, paint_r);
        self
    }

    pub fn margin(mut self, cols: usize, cards: &'a [Card], picked: Option<usize>) -> Self {
        (self.margin, self.cards, self.picked) = (cols, cards, picked);
        self
    }

    pub fn mark(mut self, mark: Option<usize>) -> Self {
        self.mark = mark;
        self
    }

    /// Columns the two line-number columns take, each.
    fn number_cols(&self) -> usize {
        let most = self
            .files
            .iter()
            .flat_map(|f| f.hunks.iter())
            .map(|h| (h.old_start + h.old_len).max(h.new_start + h.new_len))
            .max()
            .unwrap_or(0);
        most.to_string().len().max(3)
    }
}

#[derive(Default)]
struct State {
    /// Wheel movement not yet a whole row (`zoom::whole_lines`).
    wheel: f32,
    char_w: f32,
    line_h: f32,
    measured_for: Option<Typeface>,
    last_size: (usize, usize),
}

/// Tabs in a diff line are shown this wide.
const TAB: usize = 4;

pub fn status_word(s: DiffStatus) -> &'static str {
    match s {
        DiffStatus::Added => "new",
        DiffStatus::Modified => "changed",
        DiffStatus::Deleted => "deleted",
        DiffStatus::Renamed => "renamed",
    }
}

/// `c` laid over `under` at `alpha`: a tint that stays readable on any background.
pub fn blend(under: Color, c: Color, alpha: f32) -> Color {
    let mix = |a: f32, b: f32| a + (b - a) * alpha;
    Color::from_rgb(mix(under.r, c.r), mix(under.g, c.g), mix(under.b, c.b))
}

impl<Message, Th, Renderer> Widget<Message, Th, Renderer> for DiffView<'_, Message>
where
    Renderer: text::Renderer<Font = Font>,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let st = tree.state.downcast_mut::<State>();
        if st.measured_for != Some(self.face) {
            let probe = "MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM";
            let p = Renderer::Paragraph::with_text(text::Text {
                content: probe,
                bounds: Size::INFINITE,
                size: Pixels(self.face.size),
                line_height: text::LineHeight::Relative(self.face.line_height),
                font: self.face.font,
                align_x: text::Alignment::Left,
                align_y: alignment::Vertical::Top,
                shaping: text::Shaping::Basic,
                wrapping: text::Wrapping::None,
            });
            let b = p.min_bounds();
            st.char_w = b.width / probe.len() as f32;
            st.line_h = b.height;
            st.measured_for = Some(self.face);
        }
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let st = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        if st.char_w <= 0.0 {
            return;
        }
        let rows = (bounds.height / st.line_h).floor().max(1.0) as usize;
        let cols = (bounds.width / st.char_w).floor().max(1.0) as usize;
        if st.last_size != (rows, cols) {
            st.last_size = (rows, cols);
            shell.publish((self.on_event)(DiffEvent::Resized { rows, cols }));
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(p) = cursor.position_over(bounds) {
                    let row = self.top + ((p.y - bounds.y) / st.line_h).max(0.0) as usize;
                    let code_w = bounds.width - self.margin as f32 * st.char_w;
                    if p.x >= bounds.x + code_w {
                        if let Some(card) = self.cards.iter().position(|c| (c.top..c.end()).contains(&row)) {
                            shell.publish((self.on_event)(DiffEvent::Card { card }));
                        }
                    } else if row < self.rows.len() {
                        let right = self.split && p.x >= bounds.x + code_w / 2.0;
                        shell.publish((self.on_event)(DiffEvent::Click { row, right }));
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let rows = match *delta {
                    mouse::ScrollDelta::Lines { y, .. } => -y * 3.0,
                    mouse::ScrollDelta::Pixels { y, .. } => -y / st.line_h,
                };
                let rows = crate::zoom::whole_lines(&mut st.wheel, rows);
                if rows == 0.0 {
                    shell.capture_event();
                    return;
                }
                shell.publish((self.on_event)(DiffEvent::Scroll { rows }));
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Th,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let st = tree.state.downcast_ref::<State>();
        let th = self.theme;
        let bounds = layout.bounds();
        let (cw, lh) = (st.char_w, st.line_h);
        if cw <= 0.0 {
            return;
        }
        let quad = |r: &mut Renderer, rect: Rectangle, c: Color| {
            r.fill_quad(Quad { bounds: rect, border: Border::default(), shadow: Shadow::default(), snap: true }, c);
        };
        quad(renderer, bounds, th.background);
        let mk_text = |content: String| text::Text {
            content,
            bounds: Size::new(f32::INFINITY, lh),
            size: Pixels(self.face.size),
            line_height: text::LineHeight::Absolute(Pixels(lh)),
            font: self.face.font,
            align_x: text::Alignment::Left,
            align_y: alignment::Vertical::Top,
            shaping: text::Shaping::Basic,
            wrapping: text::Wrapping::None,
        };
        let ncols = self.number_cols();
        // The code on the left, the margin of comments (if any) on the right.
        let margin_w = (self.margin as f32 * cw).min(bounds.width);
        let code_w = bounds.width - margin_w;
        let code = Rectangle { width: code_w, ..bounds };
        let half = (code_w / 2.0).floor();
        // Unified: space, old number, space, new number, space, sign, space. Split, each side:
        // space, number, space, sign, space.
        let gutter_cols = if self.split { ncols + 4 } else { 2 * ncols + 5 };
        let (add_bg, del_bg) = (blend(th.background, th.diff_add, 0.16), blend(th.background, th.diff_del, 0.16));
        let head_bg = blend(th.background, th.foreground, 0.07);
        let empty_bg = blend(th.background, th.foreground, 0.03);
        let visible = (bounds.height / lh).ceil() as usize;
        let row_y = |i: usize| bounds.y + (i as f32 - self.top as f32) * lh;

        // A line's text from `x`, in runs of one colour, clipped to `clip`; a tab goes to the
        // next multiple of TAB.
        let code_text = |r: &mut Renderer, text: &str, paint: &[Paint], x: f32, y: f32, clip: Rectangle| {
            let mut pi = 0;
            let (mut col, mut run, mut run_col, mut run_color) = (0usize, String::new(), 0usize, th.foreground);
            let flush = |r: &mut Renderer, run: &mut String, run_col: usize, color: Color| {
                if !run.trim().is_empty() {
                    r.fill_text(mk_text(std::mem::take(run)), Point::new(x + run_col as f32 * cw, y), color, clip);
                }
                run.clear();
            };
            for (byte, ch) in text.char_indices() {
                while pi < paint.len() && paint[pi].0.end <= byte {
                    pi += 1;
                }
                let color = match paint.get(pi) {
                    Some((r, scope)) if r.start <= byte => th.scope(scope),
                    _ => th.foreground,
                };
                if color != run_color {
                    flush(r, &mut run, run_col, run_color);
                    run_color = color;
                }
                if run.is_empty() {
                    run_col = col;
                }
                if ch == '\t' {
                    let w = TAB - col % TAB;
                    run.extend(std::iter::repeat_n(' ', w));
                    col += w;
                } else {
                    run.push(ch);
                    col += char_width(ch);
                }
            }
            flush(r, &mut run, run_col, run_color);
        };
        // A comment's row of text from column `col` of `x`: a thread's head starts with how it
        // stands (open, or accepted by whom), coloured.
        let talk_text = |r: &mut Renderer, kind: Talk, text: &str, filed: bool, x: f32, y: f32, clip: Rectangle| {
            let color = match kind {
                Talk::Head => th.accent,
                Talk::Settled | Talk::Hint | Talk::Faded => th.dim,
                Talk::Body | Talk::Reply | Talk::Draft => th.foreground,
            };
            let stands = text.split_once(" · ").filter(|(stands, _)| filed && matches!(kind, Talk::Head | Talk::Settled) && (*stands == "open" || stands.starts_with("accepted by ")));
            match stands {
                Some((stands, rest)) => {
                    let chip = if stands == "open" { th.warn } else { th.diff_add };
                    let n = stands.chars().count();
                    r.fill_text(mk_text(stands.to_string()), Point::new(x, y), chip, clip);
                    r.fill_text(mk_text(format!(" · {rest}")), Point::new(x + n as f32 * cw, y), color, clip);
                }
                None => r.fill_text(mk_text(text.to_string()), Point::new(x, y), color, clip),
            }
        };

        // The lines the margin's comments are on: tinted, with a mark at the left edge.
        for (ci, c) in self.cards.iter().enumerate() {
            let Some((a, b)) = c.span else { continue };
            let picked = self.picked == Some(ci);
            for i in a.max(self.top)..=b.min(self.top + visible) {
                let band = Rectangle { x: code.x, y: row_y(i), width: code_w, height: lh };
                let Some(band) = band.intersection(&code) else { continue };
                quad(renderer, band, Color { a: if picked { 0.14 } else if c.settled { 0.03 } else { 0.06 }, ..th.accent });
                quad(renderer, Rectangle { x: band.x + band.width - 3.0, width: 3.0, ..band }, if c.settled && !picked { th.dim } else { th.accent });
            }
        }

        for (i, row) in self.rows.iter().enumerate().skip(self.top).take(visible) {
            let y = row_y(i);
            let band = Rectangle { x: code.x, y, width: code_w, height: lh };
            let Some(band) = band.intersection(&code) else { continue };
            let put = |r: &mut Renderer, s: String, col: usize, c: Color| {
                r.fill_text(mk_text(s), Point::new(bounds.x + col as f32 * cw, y), c, band);
            };
            // The part of the row the cursor and the mark show on: a split row's side.
            let mut side_band = band;
            match row {
                Row::Gap => {}
                Row::File { file, open } => {
                    let Some(f) = self.files.get(*file) else { continue };
                    quad(renderer, band, head_bg);
                    let name = match &f.old_path {
                        Some(old) => format!("{old} → {}", f.path),
                        None => f.path.clone(),
                    };
                    let mut col = 1;
                    put(renderer, if *open { "▾".into() } else { "▸".into() }, col, th.dim);
                    col += 2;
                    let n = name.chars().count();
                    put(renderer, name, col, th.foreground);
                    col += n + 2;
                    let word = status_word(f.status).to_string();
                    let n = word.len();
                    put(renderer, word, col, th.dim);
                    col += n + 2;
                    if f.adds > 0 {
                        let s = format!("+{}", f.adds);
                        let n = s.len();
                        put(renderer, s, col, th.diff_add);
                        col += n + 1;
                    }
                    if f.dels > 0 {
                        put(renderer, format!("−{}", f.dels), col, th.diff_del);
                    }
                }
                Row::Hunk { file, hunk } => {
                    let Some(h) = self.files.get(*file).and_then(|f| f.hunks.get(*hunk)) else { continue };
                    let s = format!("@@ −{},{} +{},{} @@ {}", h.old_start, h.old_len, h.new_start, h.new_len, h.header);
                    put(renderer, s, gutter_cols, th.dim);
                }
                Row::Note { text, .. } => put(renderer, (*text).to_string(), gutter_cols, th.dim),
                Row::Talk { kind, text, comment, .. } => {
                    // A card under the code: tinted, with a bar down its left side.
                    let x = bounds.x + gutter_cols as f32 * cw;
                    let card = Rectangle { x, width: (code.x + code_w - x - cw).max(0.0), ..band };
                    let settled = matches!(kind, Talk::Settled | Talk::Faded);
                    quad(renderer, card, blend(th.background, th.accent, if settled { 0.05 } else { 0.10 }));
                    quad(renderer, Rectangle { width: 2.0, ..card }, if settled { th.dim } else { th.accent });
                    talk_text(renderer, *kind, text, comment.is_some(), x + 2.0 * cw, y, band);
                }
                Row::Line { file, hunk, line, old, new } => {
                    let Some(l) = self.files.get(*file).and_then(|f| f.hunks.get(*hunk)).and_then(|h| h.lines.get(*line)) else {
                        continue;
                    };
                    let (bg, sign, sign_color) = match l.kind {
                        DiffLineKind::Add => (Some(add_bg), "+", th.diff_add),
                        DiffLineKind::Del => (Some(del_bg), "−", th.diff_del),
                        DiffLineKind::Context => (None, " ", th.dim),
                    };
                    if let Some(bg) = bg {
                        quad(renderer, band, bg);
                    }
                    let num = |n: &Option<u32>| n.map_or(" ".repeat(ncols), |n| format!("{n:>ncols$}"));
                    put(renderer, format!(" {} {}", num(old), num(new)), 0, th.gutter);
                    put(renderer, sign.to_string(), 2 * ncols + 3, sign_color);
                    let text_x = bounds.x + gutter_cols as f32 * cw;
                    let clip = Rectangle { x: text_x, width: (code_w - gutter_cols as f32 * cw).max(0.0), ..band };
                    let paint = self.paint.get(i).map(Vec::as_slice).unwrap_or(&[]);
                    code_text(renderer, &l.text, paint, text_x, y, clip.intersection(&band).unwrap_or(band));
                }
                Row::Pair { file, hunk, left, right, old, new } => {
                    let Some(h) = self.files.get(*file).and_then(|f| f.hunks.get(*hunk)) else { continue };
                    let sides = [(false, *left, *old, self.paint.get(i)), (true, *right, *new, self.paint_r.get(i))];
                    for (is_right, line, number, paint) in sides {
                        let x0 = code.x + if is_right { half } else { 0.0 };
                        let w = if is_right { code_w - half } else { half };
                        let Some(sb) = Rectangle { x: x0, width: w, ..band }.intersection(&band) else { continue };
                        if is_right == self.right {
                            side_band = sb;
                        }
                        let Some(l) = line.and_then(|n| h.lines.get(n)) else {
                            // Nothing on this side: the other has more lines here.
                            quad(renderer, sb, empty_bg);
                            continue;
                        };
                        let (bg, sign, sign_color) = match l.kind {
                            DiffLineKind::Add => (Some(add_bg), "+", th.diff_add),
                            DiffLineKind::Del => (Some(del_bg), "−", th.diff_del),
                            DiffLineKind::Context => (None, " ", th.dim),
                        };
                        if let Some(bg) = bg {
                            quad(renderer, sb, bg);
                        }
                        let num = number.map_or(" ".repeat(ncols), |n| format!("{n:>ncols$}"));
                        renderer.fill_text(mk_text(format!(" {num}")), Point::new(x0, y), th.gutter, sb);
                        renderer.fill_text(mk_text(sign.to_string()), Point::new(x0 + (ncols + 2) as f32 * cw, y), sign_color, sb);
                        let text_x = x0 + gutter_cols as f32 * cw;
                        let clip = Rectangle { x: text_x, width: (w - gutter_cols as f32 * cw - cw / 2.0).max(0.0), ..sb };
                        let paint = paint.map(Vec::as_slice).unwrap_or(&[]);
                        code_text(renderer, &l.text, paint, text_x, y, clip.intersection(&sb).unwrap_or(sb));
                    }
                    // Between the two sides.
                    quad(renderer, Rectangle { x: code.x + half, width: 1.0, ..band }, th.divider);
                }
            }
            if self.mark.is_some_and(|m| (m.min(self.cursor)..=m.max(self.cursor)).contains(&i)) && matches!(row, Row::Line { .. } | Row::Pair { .. }) {
                quad(renderer, side_band, Color { a: 0.22, ..th.selection });
            }
            if i == self.cursor {
                // The row the keys act on: a bar at the left edge, brighter with the keyboard
                // here (dim while a comment in the margin has them).
                let c = if self.focused && self.picked.is_none() { th.accent } else { th.dim };
                quad(renderer, Rectangle { width: 3.0, ..side_band }, c);
                quad(renderer, side_band, Color { a: 0.06, ..th.foreground });
            }
        }

        if self.margin == 0 {
            return;
        }
        // The margin: a rule down its left, then each card beside its line, joined to it.
        let mx = bounds.x + code_w;
        quad(renderer, Rectangle { x: mx, width: 1.0, ..bounds }, th.divider);
        let card_x = mx + cw;
        let card_w = (margin_w - 2.0 * cw).max(0.0);
        let shown = self.top..self.top + visible;
        for (ci, c) in self.cards.iter().enumerate() {
            if c.end() <= shown.start || c.anchor.min(c.top) >= shown.end {
                continue;
            }
            let picked = self.picked == Some(ci);
            let edge = if picked { th.accent } else if c.settled { th.dim } else { blend(th.background, th.accent, 0.6) };
            // Joined to its line: across from the code, then down to the card when it was
            // pushed below it.
            let (ay, ty) = (row_y(c.anchor) + lh / 2.0, row_y(c.top) + lh / 2.0);
            let elbow = mx + cw / 2.0;
            for seg in [
                Rectangle { x: mx, y: ay, width: cw / 2.0, height: 1.0 },
                Rectangle { x: elbow, y: ay.min(ty), width: 1.0, height: (ty - ay).abs() + 1.0 },
                Rectangle { x: elbow, y: ty, width: card_x - elbow, height: 1.0 },
            ] {
                if let Some(seg) = seg.intersection(&bounds) {
                    quad(renderer, seg, edge);
                }
            }
            let rect = Rectangle { x: card_x, y: row_y(c.top), width: card_w, height: c.lines.len() as f32 * lh };
            let Some(visible_rect) = rect.intersection(&bounds) else { continue };
            renderer.fill_quad(
                Quad {
                    bounds: rect,
                    border: Border { color: if picked { th.accent } else { Color::TRANSPARENT }, width: if picked { 1.0 } else { 0.0 }, radius: 3.0.into() },
                    shadow: Shadow::default(),
                    snap: true,
                },
                blend(th.background, th.accent, if c.settled { 0.05 } else { 0.10 }),
            );
            quad(renderer, Rectangle { width: 2.0, ..visible_rect }, edge);
            for (k, (kind, text)) in c.lines.iter().enumerate() {
                let i = c.top + k;
                if !shown.contains(&i) {
                    continue;
                }
                let y = row_y(i);
                let Some(clip) = Rectangle { x: card_x, y, width: card_w - cw / 2.0, height: lh }.intersection(&bounds) else { continue };
                talk_text(renderer, *kind, text, c.comment.is_some(), card_x + cw, y, clip);
            }
        }
    }
}

impl<'a, Message: 'a, Th, Renderer> From<DiffView<'a, Message>> for Element<'a, Message, Th, Renderer>
where
    Renderer: text::Renderer<Font = Font> + 'a,
{
    fn from(v: DiffView<'a, Message>) -> Self {
        Element::new(v)
    }
}
