//! The code view: a custom Iced widget drawing a `nib_editor::Document` on a monospace grid.
//!
//! The widget is stateless w.r.t. the document (the App owns it); it only keeps font metrics and
//! input state (drag, modifiers). It publishes high-level messages (click at line/col, scroll,
//! resized) and the App applies them. Only visible lines are drawn; the CPU renderer's damage
//! tracking then repaints only what changed (the Horizon requirement).

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Paragraph as _};
use iced::advanced::widget::{tree, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::alignment;
use iced::{
    mouse, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Shadow, Size,
};
use nib_editor::document::{char_at_visual_col, char_width, line_end};
use helix_core::RopeSlice;
use nib_editor::Document;

use crate::theme::Theme;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub enum ViewEvent {
    /// Click at a (line, visual column) in document coordinates.
    Click {
        line: usize,
        col: usize,
        extend: bool,
        /// Cmd-click (Ctrl elsewhere): go to the definition.
        jump: bool,
        /// The second press of a double click: select the word there.
        double: bool,
    },
    Drag {
        line: usize,
        col: usize,
    },
    /// The right button at (line, visual column); `at`: the pointer and `area`: the view, in
    /// window coordinates (to place the menu).
    RightClick {
        line: usize,
        col: usize,
        at: Point,
        area: Rectangle,
    },
    /// Positive = down, in lines.
    Scroll {
        lines: f32,
        cols: f32,
    },
    /// The scrollbar moved: the new first line.
    ScrollTo {
        top: usize,
    },
    /// The mouse moved onto the text cell at (line, visual column). `cell`: that cell, and
    /// `area`: the text area, in window coordinates (for placing a popup).
    Hover {
        line: usize,
        col: usize,
        cell: Rectangle,
        area: Rectangle,
    },
    /// The mouse left the text (to the gutter, past the last line, off the view, onto an overlay).
    HoverEnd,
    /// Visible text area in rows/columns; `area`: the view and `cell`: one character's box,
    /// in window coordinates (to place popups at the cursor).
    Resized {
        rows: usize,
        cols: usize,
        area: Rectangle,
        cell: Size,
    },
}

/// A tinted stretch of text, drawn behind it: what a followed agent is reading or just wrote.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    /// Char range in the document.
    pub from: usize,
    pub to: usize,
    pub color: Color,
    /// Tint the whole rows it touches, edge to edge (lines being read), not just the characters.
    pub rows: bool,
    /// A line through the text too (deleted text).
    pub strike: bool,
}

/// Code font: family, size in px, line height as a multiple of size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Typeface {
    pub font: Font,
    pub size: f32,
    pub line_height: f32,
}

/// Cells between a line's end and its blame.
const BLAME_GAP: usize = 4;

/// Lines longer than this (bytes) are drawn without syntax colours, as VS Code does: minified
/// JSON or JS, where colouring would cost more than it shows.
const LONG_LINE: usize = 20_000;

/// The part of a line in view: chars `start..end` (char indices in the document); `cols[i]` is
/// the visual column of char `start + i`, and the last one that of `end`.
struct Window {
    lstart: usize,
    lend: usize,
    start: usize,
    end: usize,
    cols: Vec<usize>,
    /// The last visual column this row shows.
    right: usize,
    /// The visual column at the text's left edge (horizontal scroll, or a wrapped row's start
    /// less its indent).
    org: usize,
    /// The line's first row (where its number goes).
    first: bool,
}

impl Window {
    /// The visual column of `pos` on this line, as far as the view goes: left of the window
    /// is column 0, right of it past `right`.
    fn col(&self, pos: usize, right: usize) -> usize {
        if pos < self.start {
            0
        } else if pos > self.end {
            right + 1
        } else {
            self.cols[pos - self.start]
        }
    }
}

/// Cells `c` takes at visual column `col`.
fn cell_width(c: char, col: usize, tab: usize) -> usize {
    if c == '\t' {
        tab - col % tab
    } else {
        char_width(c)
    }
}

/// From char `from` (at visual column `col`) towards `to`: the first char whose cells reach past
/// column `goal`, and its column.
fn advance(t: RopeSlice, from: usize, to: usize, mut col: usize, goal: usize, tab: usize) -> (usize, usize) {
    let mut pos = from;
    for c in t.slice(from..to).chars() {
        let w = cell_width(c, col, tab);
        if col + w > goal {
            break;
        }
        col += w;
        pos += 1;
    }
    (pos, col)
}

pub struct EditorView<'a, Message> {
    doc: &'a Document,
    theme: &'a Theme,
    top: usize,
    left: usize,
    face: Typeface,
    /// Sorted by `from`.
    marks: Vec<Mark>,
    /// The longest mark's length: how far before a line a mark reaching it can start.
    mark_len: usize,
    /// Someone else drives this editor: their name on a flag at the cursor, and its colour.
    tag: Option<(String, Color)>,
    /// Git blame for the selection: dim text after the end of this 0-based line.
    blame: Option<(usize, String)>,
    /// Compiler errors and warnings: text in their colour after the end of each 0-based line
    /// (a blame on the same line wins).
    notes: Vec<(usize, String, Color)>,
    on_event: Box<dyn Fn(ViewEvent) -> Message + 'a>,
}

impl<'a, Message> EditorView<'a, Message> {
    pub fn new(
        doc: &'a Document,
        theme: &'a Theme,
        top: usize,
        left: usize,
        face: Typeface,
        on_event: impl Fn(ViewEvent) -> Message + 'a,
    ) -> Self {
        Self {
            doc,
            theme,
            top,
            left,
            face,
            marks: Vec::new(),
            mark_len: 0,
            tag: None,
            blame: None,
            notes: Vec::new(),
            on_event: Box::new(on_event),
        }
    }

    pub fn marks(mut self, mut marks: Vec<Mark>) -> Self {
        // Usually built in order already, and then this is a single pass.
        marks.sort_by_key(|m| m.from);
        self.mark_len = marks.iter().map(|m| m.to.saturating_sub(m.from)).max().unwrap_or(0);
        self.marks = marks;
        self
    }

    pub fn tag(mut self, tag: Option<(String, Color)>) -> Self {
        self.tag = tag;
        self
    }

    pub fn blame(mut self, blame: Option<(usize, String)>) -> Self {
        self.blame = blame;
        self
    }

    pub fn notes(mut self, notes: Vec<(usize, String, Color)>) -> Self {
        self.notes = notes;
        self
    }
}

#[derive(Default)]
struct State {
    /// Wheel movement not yet a whole line / column (`zoom::whole_lines`).
    wheel: (f32, f32),
    char_w: f32,
    line_h: f32,
    measured_for: Option<Typeface>,
    dragging: bool,
    shift: bool,
    /// Cmd on macOS, Ctrl elsewhere.
    command: bool,
    last_size: (usize, usize),
    last_area: Rectangle,
    /// The word under the mouse last reported with `Hover` (line, first char), `None` after a
    /// `HoverEnd`. Moving within a word, or from one non-word cell to another, says nothing.
    hover: Option<(usize, usize)>,
    /// When and where the last left press was (for double clicks).
    last_press: Option<(Instant, (usize, usize))>,
    /// The scrollbar's thumb being dragged, and where on it (pixels from its top) it was grabbed.
    bar_drag: Option<f32>,
    /// The pointer is over the scrollbar.
    bar_hover: bool,
}

/// The scrollbar: a thin thumb at the right edge, there only when the file is taller than the
/// view. `HIT` wide to grab, drawn `THUMB` wide.
const BAR_HIT: f32 = 10.0;
const BAR_THUMB: f32 = 6.0;
const BAR_MIN: f32 = 24.0;

/// The scrollbar's rail and what it scrolls over: the first line goes from 0 to the last line,
/// as far as the wheel scrolls.
struct VBar {
    rail: Rectangle,
    rows: usize,
    lines: usize,
    top: usize,
}

impl VBar {
    fn new(bounds: Rectangle, line_h: f32, lines: usize, top: usize) -> Option<Self> {
        let rows = (bounds.height / line_h).floor().max(1.0) as usize;
        let rail = Rectangle { x: bounds.x + bounds.width - BAR_HIT, width: BAR_HIT, ..bounds };
        (line_h > 0.0 && lines > rows).then_some(Self { rail, rows, lines, top })
    }

    fn max_top(&self) -> usize {
        self.lines - 1
    }

    /// The thumb's start (from the rail's top) and length.
    fn span(&self) -> (f32, f32) {
        let len = self.rail.height;
        let total = self.max_top() + self.rows;
        let thumb = (len * self.rows as f32 / total as f32).max(BAR_MIN).min(len);
        let at = (len - thumb) * self.top.min(self.max_top()) as f32 / self.max_top() as f32;
        (at, thumb)
    }

    fn thumb(&self) -> Rectangle {
        let (at, h) = self.span();
        Rectangle { y: self.rail.y + at, height: h, ..self.rail }
    }

    /// The first line that puts the thumb's start `y` pixels below the rail's top.
    fn top_at(&self, y: f32) -> usize {
        let (_, thumb) = self.span();
        let room = self.rail.height - thumb;
        if room <= 0.0 {
            return 0;
        }
        ((y / room).clamp(0.0, 1.0) * self.max_top() as f32).round() as usize
    }
}

/// Two presses on one cell within this are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

pub fn gutter_cols(doc: &Document) -> usize {
    doc.text.len_lines().to_string().len() + 3
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for EditorView<'_, Message>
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

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let st = tree.state.downcast_mut::<State>();
        if st.measured_for != Some(self.face) {
            // Measure the monospace advance once per typeface.
            let probe = "MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM";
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
        let gutter_w = gutter_cols(self.doc) as f32 * st.char_w;
        let rows = (bounds.height / st.line_h).floor().max(1.0) as usize;
        let cols = ((bounds.width - gutter_w) / st.char_w).floor().max(1.0) as usize;
        if st.last_size != (rows, cols) || st.last_area != bounds {
            st.last_size = (rows, cols);
            st.last_area = bounds;
            let cell = Size::new(st.char_w, st.line_h);
            shell.publish((self.on_event)(ViewEvent::Resized { rows, cols, area: bounds, cell }));
        }
        let to_doc = |p: Point, st: &State| {
            let row = ((p.y - bounds.y) / st.line_h).max(0.0) as usize;
            let x = ((p.x - bounds.x - gutter_w) / st.char_w).round().max(0.0) as usize;
            self.hit(row, x)
        };
        // The scrollbar first: a press, drag or hover there is not the text's.
        let bar = VBar::new(bounds, st.line_h, self.doc.text.len_lines(), self.top);
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let (Some(b), Some(p)) = (&bar, cursor.position_over(bounds)) {
                    if b.rail.contains(p) {
                        let thumb = b.thumb();
                        let grab = p.y - thumb.y;
                        if thumb.contains(p) {
                            st.bar_drag = Some(grab);
                        } else {
                            // A click on the rail moves a page toward it.
                            let page = b.rows.saturating_sub(1).max(1);
                            let top = if grab < 0.0 { b.top.saturating_sub(page) } else { b.top + page };
                            shell.publish((self.on_event)(ViewEvent::ScrollTo { top: top.min(b.max_top()) }));
                        }
                        shell.request_redraw();
                        shell.capture_event();
                        return;
                    }
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Some(grab) = st.bar_drag {
                    if let Some(b) = &bar {
                        let top = b.top_at(position.y - b.rail.y - grab);
                        if top != b.top {
                            shell.publish((self.on_event)(ViewEvent::ScrollTo { top }));
                        }
                    }
                    shell.capture_event();
                    return;
                }
                let hover = bar.as_ref().is_some_and(|b| cursor.position_over(b.rail).is_some());
                if hover != st.bar_hover {
                    st.bar_hover = hover;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if st.bar_drag.is_some() => {
                st.bar_drag = None;
                shell.request_redraw();
                shell.capture_event();
                return;
            }
            _ => {}
        }
        match event {
            Event::Keyboard(iced::keyboard::Event::ModifiersChanged(m)) => {
                st.shift = m.shift();
                st.command = m.command();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(p) = cursor.position_over(bounds) {
                    let (line, col) = to_doc(p, st);
                    let now = Instant::now();
                    let double = !st.shift
                        && !st.command
                        && st.last_press.is_some_and(|(t, at)| {
                            at == (line, col) && now.duration_since(t) < DOUBLE_CLICK
                        });
                    // A third press starts over rather than counting as another double click.
                    st.last_press = (!double).then_some((now, (line, col)));
                    st.dragging = !st.command && !double;
                    st.hover = None;
                    shell.publish((self.on_event)(ViewEvent::Click {
                        line,
                        col,
                        extend: st.shift,
                        jump: st.command,
                        double,
                    }));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if let Some(p) = cursor.position_over(bounds) {
                    let (line, col) = to_doc(p, st);
                    st.hover = None;
                    shell.publish((self.on_event)(ViewEvent::RightClick { line, col, at: p, area: bounds }));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if st.dragging => {
                let (line, col) = to_doc(*position, st);
                shell.publish((self.on_event)(ViewEvent::Drag { line, col }));
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => st.dragging = false,
            // `cursor`, not the event's position: it is levitated when an overlay is on top.
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
                let area = Rectangle { x: bounds.x + gutter_w, width: bounds.width - gutter_w, ..bounds };
                let hit = cursor.position_over(area).and_then(|p| {
                    let row = ((p.y - bounds.y) / st.line_h).floor() as usize;
                    let x = ((p.x - area.x) / st.char_w).floor() as usize;
                    let (line, col, past) = self.hit_row(row, x);
                    (line < self.doc.text.len_lines() && !past).then_some((line, col, row, x))
                });
                let now = hit.and_then(|(line, col, _, _)| self.word_at(line, col));
                if now != st.hover {
                    st.hover = now;
                    let ev = match hit.filter(|_| now.is_some()) {
                        Some((line, col, row, x)) => {
                            let cell = Rectangle {
                                x: area.x + x as f32 * st.char_w,
                                y: bounds.y + row as f32 * st.line_h,
                                width: st.char_w,
                                height: st.line_h,
                            };
                            ViewEvent::Hover { line, col, cell, area }
                        }
                        None => ViewEvent::HoverEnd,
                    };
                    shell.publish((self.on_event)(ev));
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                // What's under the mouse changes: the next move reports it again.
                st.hover = None;
                let (lines, cols) = match *delta {
                    mouse::ScrollDelta::Lines { x, y } => (-y * 3.0, -x * 3.0),
                    mouse::ScrollDelta::Pixels { x, y } => (-y / st.line_h, -x / st.char_w),
                };
                let (lines, cols) = (crate::zoom::whole_lines(&mut st.wheel.0, lines), crate::zoom::whole_lines(&mut st.wheel.1, cols));
                if lines == 0.0 && cols == 0.0 {
                    shell.capture_event();
                    return;
                }
                shell.publish((self.on_event)(ViewEvent::Scroll { lines, cols }));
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
        let bar = VBar::new(layout.bounds(), st.line_h, self.doc.text.len_lines(), self.top);
        if st.bar_drag.is_some() || bar.is_some_and(|b| cursor.is_over(b.rail)) {
            mouse::Interaction::default()
        } else if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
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
        let t0 = std::time::Instant::now();
        let st = tree.state.downcast_ref::<State>();
        let th = self.theme;
        let bounds = layout.bounds();
        let (cw, lh) = (st.char_w, st.line_h);
        if cw <= 0.0 {
            return;
        }
        let quad = |r: &mut Renderer, rect: Rectangle, c: Color| {
            r.fill_quad(
                Quad {
                    bounds: rect,
                    border: Border::default(),
                    shadow: Shadow::default(),
                    snap: true,
                },
                c,
            );
        };
        quad(renderer, bounds, th.background);

        let doc = self.doc;
        let t = doc.text.slice(..);
        let nlines = t.len_lines();
        let gcols = gutter_cols(doc);
        let gutter_w = gcols as f32 * cw;
        let text_x = bounds.x + gutter_w;
        let text_clip = Rectangle {
            x: text_x,
            width: bounds.width - gutter_w,
            ..bounds
        };
        let rows = (bounds.height / lh).ceil() as usize;
        let first = self.top.min(nlines.saturating_sub(1));
        let ranges = doc.selection.ranges();
        let (cur_line, _) = doc.cursor_line_col();
        let tab = doc.tab_width;
        let no_selection = ranges.iter().all(|r| r.is_empty());
        // Whether `pos` is selected: helix keeps ranges sorted and disjoint.
        let selected_at = |pos: usize| {
            let i = ranges.partition_point(|r| r.to() <= pos);
            ranges.get(i).is_some_and(|r| r.from() <= pos)
        };
        // Columns in view: only these are walked, coloured and drawn, however long the line.
        let right = self.left + (text_clip.width / cw).ceil().max(0.0) as usize + 1;

        // Each visible row's window: from the char at column `left` to past column `right`, or
        // with soft wrap, one row of a line.
        let mut windows: Vec<Window> = Vec::new();
        let mut row_lines: Vec<usize> = Vec::new();
        let mut line = first;
        while windows.len() < rows && line < nlines {
            let lstart = t.line_to_char(line);
            let lend = line_end(t, line);
            if doc.wrap_cols.is_some() {
                let lr = doc.line_rows(line);
                for r in 0..lr.count() {
                    if windows.len() >= rows {
                        break;
                    }
                    let start = lr.starts[r];
                    let end = lr.starts.get(r + 1).copied().unwrap_or(lend);
                    let mut col = lr.cols[r];
                    let mut cols = vec![col];
                    for c in t.slice(start..end).chars() {
                        col += cell_width(c, col, tab);
                        cols.push(col);
                    }
                    let org = lr.cols[r] - if r > 0 { lr.indent.min(lr.cols[r]) } else { 0 };
                    windows.push(Window { lstart, lend, start, end, cols, right: col, org, first: r == 0 });
                    row_lines.push(line);
                }
            } else {
                let (start, start_col) = advance(t, lstart, lend, 0, self.left, tab);
                let mut cols = vec![start_col];
                let mut col = start_col;
                let mut end = start;
                for c in t.slice(start..lend).chars() {
                    if col >= right {
                        break;
                    }
                    col += cell_width(c, col, tab);
                    end += 1;
                    cols.push(col);
                }
                windows.push(Window { lstart, lend, start, end, cols, right, org: self.left, first: true });
                row_lines.push(line);
            }
            line += 1;
        }
        let last = line;

        // Highlight only those windows (adjacent ones in one go), and not lines too long to be
        // worth colouring.
        let spans = match &doc.syntax {
            Some(syn) => {
                let mut wanted: Vec<std::ops::Range<usize>> = Vec::new();
                for w in &windows {
                    if t.char_to_byte(w.lend) - t.char_to_byte(w.lstart) > LONG_LINE {
                        continue;
                    }
                    let r = t.char_to_byte(w.start)..t.char_to_byte(w.end);
                    match wanted.last_mut() {
                        Some(prev) if r.start <= prev.end + 4096 => prev.end = r.end,
                        _ => wanted.push(r),
                    }
                }
                let mut v = Vec::new();
                for r in wanted.into_iter().filter(|r| !r.is_empty()) {
                    v.extend(syn.spans(&doc.text, r));
                }
                v
            }
            None => Vec::new(),
        };
        let mut si = 0;

        let mk_text = |content: String, size: f32| text::Text {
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

        for (row, (&line, w)) in row_lines.iter().zip(&windows).enumerate() {
            let y = bounds.y + row as f32 * lh;
            let (lstart, lend) = (w.lstart, w.lend);
            let (org, right) = (w.org, w.right);

            if line == cur_line && no_selection {
                quad(
                    renderer,
                    Rectangle {
                        x: bounds.x,
                        y,
                        width: bounds.width,
                        height: lh,
                    },
                    th.current_line,
                );
            }

            // Marks are sorted by start: only those that can reach this line are looked at.
            let lo = self.marks.partition_point(|m| m.from + self.mark_len < lstart);
            for m in self.marks[lo..]
                .iter()
                .take_while(|m| m.from <= lend)
                .filter(|m| m.from <= lend && m.to > lstart || m.from == m.to && m.from == lstart)
            {
                let rect = if m.rows {
                    Some(Rectangle { x: bounds.x, y, width: bounds.width, height: lh })
                } else {
                    let a = w.col(m.from.max(lstart), right);
                    // Past the end of the line: its newline, one cell.
                    let b = if m.to > lend { w.col(lend, right) + 1 } else { w.col(m.to, right) };
                    let x0 = text_x + (a as f32 - org as f32) * cw;
                    let x1 = text_x + (b as f32 - org as f32) * cw;
                    Rectangle { x: x0, y, width: x1 - x0, height: lh }.intersection(&text_clip)
                };
                if let Some(r) = rect {
                    quad(renderer, r, m.color);
                    if m.strike {
                        let line = Rectangle { x: r.x, y: r.y + r.height * 0.55, width: r.width, height: 1.0 };
                        quad(renderer, line, Color { a: 0.9, ..m.color });
                    }
                }
            }

            // Line number (on a wrapped line's first row only)
            let num = if w.first { format!("{:>w$}", line + 1, w = gcols - 2) } else { String::new() };
            let nc = if line == cur_line {
                th.gutter_current
            } else {
                th.gutter
            };
            renderer.fill_text(
                mk_text(num, self.face.size),
                Point::new(bounds.x, y),
                nc,
                bounds,
            );

            // Walk the window once: visual columns, selection runs, highlight runs.
            let mut col = w.cols[0];
            let mut byte = t.char_to_byte(w.start);
            let mut run = String::new();
            let mut run_col = col;
            let mut run_color = th.foreground;
            let mut sel_start: Option<usize> = None;
            let mut ri = ranges.partition_point(|r| r.to() <= w.start);
            let flush =
                |renderer: &mut Renderer, run: &mut String, run_col: usize, color: Color| {
                    if !run.is_empty()
                        && !run.trim().is_empty()
                        && run_col + run.chars().count() > org
                    {
                        let x = text_x + (run_col as f32 - org as f32) * cw;
                        renderer.fill_text(
                            mk_text(std::mem::take(run), self.face.size),
                            Point::new(x, y),
                            color,
                            text_clip,
                        );
                    }
                    run.clear();
                };
            for (i, ch) in t.slice(w.start..w.end).chars().enumerate() {
                let pos = w.start + i;
                while si < spans.len() && spans[si].bytes.end <= byte {
                    si += 1;
                }
                let color = match spans.get(si) {
                    Some(s) if s.bytes.start <= byte => s.scope.map_or(th.foreground, |h| th.highlight(h)),
                    _ => th.foreground,
                };
                while ri < ranges.len() && ranges[ri].to() <= pos {
                    ri += 1;
                }
                let selected = ranges.get(ri).is_some_and(|r| r.from() <= pos);
                match (selected, sel_start) {
                    (true, None) => sel_start = Some(col),
                    (false, Some(s)) => {
                        self.sel_quad(renderer, &quad, text_x, org, y, s, col, cw, lh, text_clip);
                        sel_start = None;
                    }
                    _ => {}
                }
                let cw_ = cell_width(ch, col, tab);
                if color != run_color {
                    flush(renderer, &mut run, run_col, run_color);
                    run_col = col;
                    run_color = color;
                }
                if run.is_empty() {
                    run_col = col;
                }
                if ch == '\t' {
                    run.extend(std::iter::repeat_n(' ', cw_));
                } else if !ch.is_control() {
                    run.push(ch);
                }
                col += cw_;
                byte += ch.len_utf8();
            }
            // Selected newline shows as one extra cell (when the line's end is in view).
            let at_end = w.end == lend;
            let nl_selected = at_end && lend < t.len_chars() && selected_at(lend);
            match (sel_start, nl_selected) {
                (Some(s), true) => {
                    self.sel_quad(renderer, &quad, text_x, org, y, s, col + 1, cw, lh, text_clip)
                }
                (Some(s), false) => {
                    self.sel_quad(renderer, &quad, text_x, org, y, s, col, cw, lh, text_clip)
                }
                (None, true) => {
                    self.sel_quad(renderer, &quad, text_x, org, y, col, col + 1, cw, lh, text_clip)
                }
                _ => {}
            }
            flush(renderer, &mut run, run_col, run_color);

            // Git blame: past the line's end (and its selected newline), a few cells apart.
            // A compiler's note likewise, in its own colour. Not when the end is off to the right.
            let after_end = self
                .blame
                .as_ref()
                .filter(|(l, _)| *l == line)
                .map(|(_, label)| (label, th.gutter))
                .or_else(|| self.notes.iter().find(|(l, _, _)| *l == line).map(|(_, label, c)| (label, *c)))
                .filter(|_| at_end);
            if let Some((label, color)) = after_end {
                let at = col + BLAME_GAP;
                if at >= org {
                    let x = text_x + (at - org) as f32 * cw;
                    renderer.fill_text(mk_text(label.clone(), self.face.size), Point::new(x, y), color, text_clip);
                } else if at + label.chars().count() > org {
                    let shown: String = label.chars().skip(org - at).collect();
                    renderer.fill_text(mk_text(shown, self.face.size), Point::new(text_x, y), color, text_clip);
                }
            }
        }

        // Cursors: thin bars, no blinking (blinking forces a repaint twice a second, bad on VDI).
        let lo = t.line_to_char(first);
        let hi = if last >= nlines { t.len_chars() } else { t.line_to_char(last) };
        for r in ranges.iter().filter(|r| (lo..=hi).contains(&r.head)) {
            let line = t.char_to_line(r.head);
            if line < first || line >= last {
                continue;
            }
            // Its row: the one it is in (a wrapped row's end is the next row's start), else
            // off to the left or the right of the view.
            let wrapped = doc.wrap_cols.is_some();
            let Some(idx) = windows.iter().zip(&row_lines).position(|(w, &l)| {
                l == line && w.start <= r.head && (r.head < w.end || r.head == w.end && (!wrapped || w.end == w.lend))
            }) else {
                continue;
            };
            let w = &windows[idx];
            let col = w.col(r.head, w.right);
            if col < w.org {
                continue;
            }
            let x = text_x + (col - w.org) as f32 * cw;
            let y = bounds.y + idx as f32 * lh;
            let (color, w) = self.tag.as_ref().map_or((th.cursor, 2.0), |(_, c)| (*c, 2.5));
            quad(
                renderer,
                Rectangle {
                    x: x - w / 2.0,
                    y,
                    width: w,
                    height: lh,
                },
                color,
            );
            // The flag with the driver's name: above the cursor, below it on the top row.
            if let Some((name, c)) = &self.tag {
                let size = (self.face.size * 0.8).max(9.0);
                let fh = lh * 0.85;
                let fw = name.chars().count() as f32 * cw * 0.8 + 8.0;
                let fy = if idx > 0 { y - fh } else { y + lh };
                let flag = Rectangle { x: x - 1.25, y: fy, width: fw, height: fh };
                renderer.fill_quad(
                    Quad {
                        bounds: flag,
                        border: Border { radius: 3.0.into(), ..Border::default() },
                        shadow: Shadow::default(),
                        snap: true,
                    },
                    *c,
                );
                renderer.fill_text(
                    text::Text {
                        content: name.clone(),
                        bounds: Size::new(f32::INFINITY, fh),
                        size: Pixels(size),
                        line_height: text::LineHeight::Absolute(Pixels(fh)),
                        font: self.face.font,
                        align_x: text::Alignment::Left,
                        align_y: alignment::Vertical::Top,
                        shaping: text::Shaping::Basic,
                        wrapping: text::Wrapping::None,
                    },
                    Point::new(x + 3.0, fy),
                    th.background,
                    bounds,
                );
            }
        }
        // The scrollbar, coloured like `theme::scrollbar` but fainter and with no rail: brighter
        // under the pointer, accent-coloured while dragged.
        if let Some(b) = VBar::new(bounds, lh, nlines, self.top) {
            let thumb = b.thumb();
            let rect = Rectangle {
                x: b.rail.x + (BAR_HIT - BAR_THUMB) / 2.0,
                y: thumb.y + 2.0,
                width: BAR_THUMB,
                height: (thumb.height - 4.0).max(0.0),
            };
            let color = if st.bar_drag.is_some() {
                th.accent
            } else if st.bar_hover {
                th.foreground.scale_alpha(0.5)
            } else {
                th.foreground.scale_alpha(0.25)
            };
            renderer.fill_quad(
                Quad {
                    bounds: rect,
                    border: Border { radius: (BAR_THUMB / 2.0).into(), ..Border::default() },
                    shadow: Shadow::default(),
                    snap: true,
                },
                color,
            );
        }
        crate::timing::record_draw(t0.elapsed());
    }
}

impl<Message> EditorView<'_, Message> {
    /// The (line, visual column) shown at screen row `row`, cell `x` of the text area.
    fn hit(&self, row: usize, x: usize) -> (usize, usize) {
        let (line, col, _) = self.hit_row(row, x);
        (line, col)
    }

    /// As `hit`, and whether the row is past the end of the text.
    fn hit_row(&self, row: usize, x: usize) -> (usize, usize, bool) {
        if self.doc.wrap_cols.is_none() {
            return (self.top + row, self.left + x, false);
        }
        let n = self.doc.text.len_lines();
        let (mut line, mut r) = (self.top.min(n.saturating_sub(1)), row);
        loop {
            let lr = self.doc.line_rows(line);
            if r < lr.count() || line + 1 >= n {
                let past = r >= lr.count();
                let r = r.min(lr.count() - 1);
                return (line, lr.vcol_at(r, x), past);
            }
            r -= lr.count();
            line += 1;
        }
    }

    /// The word at (line, visual column): its line and first char. Not on a word: `None`.
    fn word_at(&self, line: usize, col: usize) -> Option<(usize, usize)> {
        let t = self.doc.text.slice(..);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let p = char_at_visual_col(t, line, col, self.doc.tab_width);
        if !t.get_char(p).is_some_and(is_word) {
            return None;
        }
        let lstart = t.line_to_char(line);
        // Back to the word's start (not further than a long token's worth).
        let start = (lstart.max(p.saturating_sub(256))..p).rev().take_while(|&i| is_word(t.char(i))).last().unwrap_or(p);
        Some((line, start))
    }

    #[allow(clippy::too_many_arguments)]
    fn sel_quad<R: iced::advanced::Renderer>(
        &self,
        renderer: &mut R,
        quad: &impl Fn(&mut R, Rectangle, Color),
        text_x: f32,
        org: usize,
        y: f32,
        c0: usize,
        c1: usize,
        cw: f32,
        lh: f32,
        clip: Rectangle,
    ) {
        let x0 = text_x + (c0 as f32 - org as f32) * cw;
        let x1 = text_x + (c1 as f32 - org as f32) * cw;
        if let Some(r) = (Rectangle {
            x: x0,
            y,
            width: x1 - x0,
            height: lh,
        })
        .intersection(&clip)
        {
            quad(renderer, r, self.theme.selection);
        }
    }
}

impl<'a, Message: 'a, Theme, Renderer> From<EditorView<'a, Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: text::Renderer<Font = Font> + 'a,
{
    fn from(w: EditorView<'a, Message>) -> Self {
        Element::new(w)
    }
}
