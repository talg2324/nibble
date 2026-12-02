//! The CSV table: a custom widget drawing a `Table` on the code font's monospace grid, with a
//! fixed header row and row-number gutter, and scrollbars when the table doesn't fit. Like
//! `EditorView` it is stateless about the data and only draws the visible rows; the App owns
//! scroll position and sort order.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Paragraph as _};
use iced::advanced::widget::{tree, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::alignment;
use iced::{mouse, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Shadow, Size};

use crate::editor_view::Typeface;
use crate::table::Table;
use crate::theme::Theme;

#[derive(Debug, Clone, Copy)]
pub enum TableEvent {
    /// Positive = down / right, in rows and cells.
    Scroll { lines: f32, cols: f32 },
    /// A scrollbar moved: the new first row and / or first cell.
    ScrollTo { top: Option<usize>, left: Option<usize> },
    /// A header was clicked.
    Sort(usize),
    /// Visible body rows, and the body's width in whole cells.
    Resized { rows: usize, cols: usize },
}

/// Cells of padding around a value (one each side) plus the separator.
const GAP: usize = 3;
/// Thickness of a scrollbar, in pixels.
const BAR: f32 = 10.0;
/// Shortest a scrollbar thumb gets, in pixels.
const MIN_THUMB: f32 = 24.0;

pub struct TableView<'a, Message> {
    table: &'a Table,
    theme: &'a Theme,
    top: usize,
    left: usize,
    face: Typeface,
    on_event: Box<dyn Fn(TableEvent) -> Message + 'a>,
}

impl<'a, Message> TableView<'a, Message> {
    pub fn new(
        table: &'a Table,
        theme: &'a Theme,
        top: usize,
        left: usize,
        face: Typeface,
        on_event: impl Fn(TableEvent) -> Message + 'a,
    ) -> Self {
        Self { table, theme, top, left, face, on_event: Box::new(on_event) }
    }

    fn gutter_cols(&self) -> usize {
        self.table.len().to_string().len() + 2
    }

    /// Column whose cells cover horizontal cell offset `x` (in table coordinates).
    fn column_at(&self, x: usize) -> Option<usize> {
        let mut start = 0;
        for (c, w) in self.table.widths.iter().enumerate() {
            start += w + GAP;
            if x < start {
                return Some(c);
            }
        }
        None
    }

    /// Where the body and the scrollbars go in `bounds`.
    fn geometry(&self, bounds: Rectangle, cw: f32, lh: f32) -> Geometry {
        let gutter = self.gutter_cols() as f32 * cw;
        let total_rows = self.table.len();
        let total_cells = total_cols(self.table);
        let fit = |w: f32, h: f32| {
            let rows = ((h / lh).floor() as usize).saturating_sub(1);
            let cells = ((w - gutter).max(0.0) / cw).floor() as usize;
            (rows, cells)
        };
        // Each bar takes room from the other direction, so a second pass settles it.
        let (mut hbar, mut vbar) = (false, false);
        for _ in 0..2 {
            let (rows, cells) = fit(bounds.width - if vbar { BAR } else { 0.0 }, bounds.height - if hbar { BAR } else { 0.0 });
            hbar = total_cells > cells;
            vbar = total_rows > rows;
        }
        let w = bounds.width - if vbar { BAR } else { 0.0 };
        let h = bounds.height - if hbar { BAR } else { 0.0 };
        let (rows, cells) = fit(w, h);
        let body = Rectangle { x: bounds.x + gutter, y: bounds.y, width: (w - gutter).max(0.0), height: h.max(0.0) };
        let v = vbar.then(|| Bar {
            rail: Rectangle { x: bounds.x + w, y: bounds.y + lh, width: BAR, height: (h - lh).max(0.0) },
            total: total_rows,
            visible: rows.max(1),
            offset: self.top,
        });
        let hz = hbar.then(|| Bar {
            rail: Rectangle { x: body.x, y: bounds.y + h, width: body.width, height: BAR },
            total: total_cells,
            visible: cells.max(1),
            offset: self.left,
        });
        Geometry { body, rows: rows.max(1), cells, v, h: hz }
    }
}

/// Total width of the table in cells.
pub fn total_cols(table: &Table) -> usize {
    table.widths.iter().map(|w| w + GAP).sum()
}

struct Geometry {
    /// Where the cells are drawn (right of the gutter, above the horizontal bar).
    body: Rectangle,
    rows: usize,
    cells: usize,
    v: Option<Bar>,
    h: Option<Bar>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Axis {
    Vertical,
    Horizontal,
}

/// One scrollbar: its rail, and the range it scrolls over (rows or cells).
struct Bar {
    rail: Rectangle,
    total: usize,
    visible: usize,
    offset: usize,
}

impl Bar {
    fn len(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Vertical => self.rail.height,
            Axis::Horizontal => self.rail.width,
        }
    }

    fn start(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Vertical => self.rail.y,
            Axis::Horizontal => self.rail.x,
        }
    }

    fn max_offset(&self) -> usize {
        self.total.saturating_sub(self.visible)
    }

    /// The thumb's start and length along the rail, in pixels from the rail's start.
    fn thumb_span(&self, axis: Axis) -> (f32, f32) {
        let len = self.len(axis);
        let thumb = (len * self.visible as f32 / self.total.max(1) as f32).max(MIN_THUMB).min(len);
        let max = self.max_offset();
        let at = if max == 0 { 0.0 } else { (len - thumb) * self.offset.min(max) as f32 / max as f32 };
        (at, thumb)
    }

    fn thumb(&self, axis: Axis) -> Rectangle {
        let (at, thumb) = self.thumb_span(axis);
        match axis {
            Axis::Vertical => Rectangle { y: self.rail.y + at, height: thumb, ..self.rail },
            Axis::Horizontal => Rectangle { x: self.rail.x + at, width: thumb, ..self.rail },
        }
    }

    /// The offset that puts the thumb's start at `pos` pixels from the rail's start.
    fn offset_at(&self, axis: Axis, pos: f32) -> usize {
        let (_, thumb) = self.thumb_span(axis);
        let room = self.len(axis) - thumb;
        if room <= 0.0 {
            return 0;
        }
        ((pos / room).clamp(0.0, 1.0) * self.max_offset() as f32).round() as usize
    }
}

fn along(axis: Axis, p: Point) -> f32 {
    match axis {
        Axis::Vertical => p.y,
        Axis::Horizontal => p.x,
    }
}

#[derive(Default)]
struct State {
    /// Wheel movement not yet a whole line / column (`zoom::whole_lines`).
    wheel: (f32, f32),
    char_w: f32,
    line_h: f32,
    measured_for: Option<Typeface>,
    last_size: (usize, usize),
    /// A thumb being dragged, and where on it (pixels from its start) it was grabbed.
    drag: Option<(Axis, f32)>,
    /// The scrollbar under the pointer.
    hover: Option<Axis>,
}

/// `s` cut to `width` cells, with an ellipsis if anything was dropped.
fn fit(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for TableView<'_, Message>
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
            let probe = "M".repeat(100);
            let p = Renderer::Paragraph::with_text(text::Text {
                content: probe.as_str(),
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
        let g = self.geometry(bounds, st.char_w, st.line_h);
        if st.last_size != (g.rows, g.cells) {
            st.last_size = (g.rows, g.cells);
            shell.publish((self.on_event)(TableEvent::Resized { rows: g.rows, cols: g.cells }));
        }
        let bar = |axis: Axis| match axis {
            Axis::Vertical => g.v.as_ref(),
            Axis::Horizontal => g.h.as_ref(),
        };
        let scroll_to = |axis: Axis, offset: usize| match axis {
            Axis::Vertical => TableEvent::ScrollTo { top: Some(offset), left: None },
            Axis::Horizontal => TableEvent::ScrollTo { top: None, left: Some(offset) },
        };
        let bar_under = |p: Point| {
            [Axis::Vertical, Axis::Horizontal].into_iter().find(|&a| bar(a).is_some_and(|b| b.rail.contains(p)))
        };
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(p) = cursor.position_over(bounds) else { return };
                if let Some(axis) = bar_under(p) {
                    let b = bar(axis).expect("bar under the pointer");
                    let thumb = b.thumb(axis);
                    let grab = along(axis, p) - along(axis, thumb.position());
                    if thumb.contains(p) {
                        st.drag = Some((axis, grab));
                    } else {
                        // A click on the rail moves a page toward it.
                        let page = b.visible.saturating_sub(1).max(1);
                        let offset = if grab < 0.0 { b.offset.saturating_sub(page) } else { b.offset + page };
                        shell.publish((self.on_event)(scroll_to(axis, offset.min(b.max_offset()))));
                    }
                    shell.request_redraw();
                } else if p.y - bounds.y < st.line_h && p.x >= g.body.x && p.x < g.body.x + g.body.width {
                    let cell = self.left + ((p.x - g.body.x) / st.char_w) as usize;
                    if let Some(c) = self.column_at(cell) {
                        shell.publish((self.on_event)(TableEvent::Sort(c)));
                    }
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some((axis, grab)) = st.drag {
                    if let Some(b) = bar(axis) {
                        let offset = b.offset_at(axis, along(axis, *position) - b.start(axis) - grab);
                        if offset != b.offset {
                            shell.publish((self.on_event)(scroll_to(axis, offset)));
                        }
                    }
                    shell.capture_event();
                    return;
                }
                let hover = cursor.position_over(bounds).and_then(bar_under);
                if hover != st.hover {
                    st.hover = hover;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if st.drag.is_some() => {
                st.drag = None;
                shell.request_redraw();
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let (lines, cols) = match *delta {
                    mouse::ScrollDelta::Lines { x, y } => (-y * 3.0, -x * 3.0),
                    mouse::ScrollDelta::Pixels { x, y } => (-y / st.line_h, -x / st.char_w),
                };
                let (lines, cols) = (crate::zoom::whole_lines(&mut st.wheel.0, lines), crate::zoom::whole_lines(&mut st.wheel.1, cols));
                if lines == 0.0 && cols == 0.0 {
                    shell.capture_event();
                    return;
                }
                shell.publish((self.on_event)(TableEvent::Scroll { lines, cols }));
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _v: &Rectangle,
        _r: &Renderer,
    ) -> mouse::Interaction {
        let st = tree.state.downcast_ref::<State>();
        let b = layout.bounds();
        if st.drag.is_some() || st.hover.is_some() {
            return mouse::Interaction::default();
        }
        match cursor.position_over(b) {
            Some(p) if p.y - b.y < st.line_h => mouse::Interaction::Pointer,
            _ => mouse::Interaction::default(),
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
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

        let table = self.table;
        let size = self.face.size;
        let mk_text = |content: String| text::Text {
            content,
            bounds: Size::new(f32::INFINITY, lh),
            size: Pixels(size),
            line_height: text::LineHeight::Absolute(Pixels(lh)),
            font: self.face.font,
            align_x: text::Alignment::Left,
            align_y: alignment::Vertical::Top,
            shaping: text::Shaping::Basic,
            wrapping: text::Wrapping::None,
        };

        let g = self.geometry(bounds, cw, lh);
        let gcols = self.gutter_cols();
        let body = g.body;
        let body_x = body.x;
        let rows = ((body.height / lh).ceil() as usize).saturating_sub(1);
        let first = self.top.min(table.len().saturating_sub(1));
        let last = (first + rows).min(table.len());

        // Header band.
        quad(renderer, Rectangle { height: lh, ..bounds }, th.panel);

        // Columns: x in cells relative to the body's left edge, skipping those scrolled out.
        let mut x_cells = 0isize - self.left as isize;
        let visible_cells = (body.width / cw).ceil() as isize;
        for (c, &w) in table.widths.iter().enumerate() {
            let col_cells = (w + GAP) as isize;
            if x_cells + col_cells > 0 && x_cells < visible_cells {
                let x = body_x + (x_cells as f32 + 1.0) * cw;
                let right_align = table.numeric[c];
                let place = |s: &str| {
                    let n = s.chars().count();
                    if right_align {
                        x + (w.saturating_sub(n)) as f32 * cw
                    } else {
                        x
                    }
                };

                let arrow = match table.sort {
                    Some(s) if s.col == c => {
                        if s.descending {
                            " ▼"
                        } else {
                            " ▲"
                        }
                    }
                    _ => "",
                };
                let sorted = !arrow.is_empty();
                let head = format!("{}{arrow}", fit(&table.header[c], w.saturating_sub(arrow.chars().count())));
                let hc = if sorted { th.accent } else { th.foreground };
                renderer.fill_text(mk_text(head.clone()), Point::new(place(&head), bounds.y), hc, body);

                for (row, i) in (first..last).enumerate() {
                    let Some((_, cells)) = table.row(i) else { break };
                    let Some(cell) = cells.get(c).filter(|s| !s.is_empty()) else { continue };
                    let s = fit(cell, w);
                    let y = bounds.y + (row + 1) as f32 * lh;
                    let color = if right_align { th.scope("constant.numeric") } else { th.foreground };
                    renderer.fill_text(mk_text(s.clone()), Point::new(place(&s), y), color, body);
                }

                // Separator after the column.
                let sx = body_x + (x_cells + col_cells) as f32 * cw - cw / 2.0;
                if let Some(r) = (Rectangle { x: sx, y: bounds.y, width: 1.0, height: body.height }).intersection(&body) {
                    quad(renderer, r, th.divider);
                }
            }
            x_cells += col_cells;
        }

        // Row numbers (the row's position in the file, so a sort doesn't hide where it came from).
        let gutter = Rectangle { x: bounds.x, width: gcols as f32 * cw, ..body };
        for (row, i) in (first..last).enumerate() {
            let Some((n, _)) = table.row(i) else { break };
            let y = bounds.y + (row + 1) as f32 * lh;
            let num = format!("{:>w$}", n, w = gcols - 1);
            renderer.fill_text(mk_text(num), Point::new(bounds.x, y), th.gutter, gutter);
        }
        quad(renderer, Rectangle { y: bounds.y + lh - 1.0, height: 1.0, ..bounds }, th.divider);

        // Scrollbars, coloured like `theme::scrollbar`: faint rail, bright thumb that brightens on
        // hover and turns accent-coloured while dragged.
        let rounded = |r: &mut Renderer, rect: Rectangle, c: Color| {
            let border = Border { radius: 3.0.into(), ..Border::default() };
            r.fill_quad(Quad { bounds: rect, border, shadow: Shadow::default(), snap: true }, c);
        };
        for (axis, bar) in [(Axis::Vertical, &g.v), (Axis::Horizontal, &g.h)] {
            let Some(bar) = bar else { continue };
            let inset = |r: Rectangle| Rectangle { x: r.x + 2.0, y: r.y + 2.0, width: (r.width - 4.0).max(0.0), height: (r.height - 4.0).max(0.0) };
            rounded(renderer, inset(bar.rail), th.foreground.scale_alpha(0.08));
            let thumb = if st.drag.is_some_and(|(a, _)| a == axis) {
                th.accent
            } else if st.hover == Some(axis) {
                th.foreground.scale_alpha(0.75)
            } else {
                th.foreground.scale_alpha(0.5)
            };
            rounded(renderer, inset(bar.thumb(axis)), thumb);
        }
    }
}

impl<'a, Message: 'a, Theme, Renderer> From<TableView<'a, Message>> for Element<'a, Message, Theme, Renderer>
where
    Renderer: text::Renderer<Font = Font> + 'a,
{
    fn from(w: TableView<'a, Message>) -> Self {
        Element::new(w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_with_ellipsis() {
        assert_eq!(fit("abc", 3), "abc");
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(fit("añb", 3), "añb");
    }

    #[test]
    fn thumb_spans_the_rail_by_offset() {
        let rail = Rectangle { x: 0.0, y: 0.0, width: 200.0, height: BAR };
        let bar = |offset| Bar { rail, total: 400, visible: 100, offset };
        let h = Axis::Horizontal;
        assert_eq!(bar(0).thumb_span(h), (0.0, 50.0));
        assert_eq!(bar(300).thumb_span(h), (150.0, 50.0));
        assert_eq!(bar(150).thumb_span(h), (75.0, 50.0));
        // Dragging the thumb's start to a position gives back the offset that put it there.
        assert_eq!(bar(0).offset_at(h, 75.0), 150);
        assert_eq!(bar(0).offset_at(h, 500.0), 300);
        assert_eq!(bar(0).offset_at(h, -5.0), 0);
    }
}
