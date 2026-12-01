//! Startup / frame timing. `NIB_TIMING=1` prints time-to-first-frame; `nib --bench FILE` scrolls a
//! file one line per frame and reports frames/s (the number to check on the Horizon VM).
//! Slow operations go to `nib.log` as `slow  …` lines; `NIB_TIMING=all` logs every one as
//! `time  …` (see `nib_proto::timing`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static START: OnceLock<Instant> = OnceLock::new();
static FIRST: AtomicBool = AtomicBool::new(false);
static DRAWS: AtomicU64 = AtomicU64::new(0);
static DRAW_NS: AtomicU64 = AtomicU64::new(0);

pub fn start() {
    START.get_or_init(Instant::now);
}

pub fn since_start() -> Duration {
    START.get().map(|s| s.elapsed()).unwrap_or_default()
}

/// Log `what name` taking `d` when it was slow (over `slow`, or `NIB_SLOW_MS`), or always under
/// `NIB_TIMING=all`.
pub fn report(what: &str, name: &str, d: Duration, slow: Duration) {
    if let Some(kind) = nib_proto::timing::verdict(d, slow) {
        crate::control::log(kind, &nib_proto::timing::line(what, name, d));
    }
}

pub fn record_draw(d: Duration) {
    report("draw", "editor", d, nib_proto::timing::SLOW_UI);
    DRAWS.fetch_add(1, Ordering::Relaxed);
    DRAW_NS.fetch_add(d.as_nanos() as u64, Ordering::Relaxed);
    if !FIRST.swap(true, Ordering::Relaxed) && std::env::var_os("NIB_TIMING").is_some() {
        eprintln!(
            "nib: first editor frame built at {:.1} ms after start",
            since_start().as_secs_f64() * 1e3
        );
    }
}

/// (draw calls, mean CPU time building the editor's primitives).
pub fn draw_stats() -> (u64, Duration) {
    let n = DRAWS.load(Ordering::Relaxed);
    let ns = DRAW_NS.load(Ordering::Relaxed);
    (n, Duration::from_nanos(ns.checked_div(n).unwrap_or(0)))
}

pub fn reset_draw_stats() {
    DRAWS.store(0, Ordering::Relaxed);
    DRAW_NS.store(0, Ordering::Relaxed);
}

/// A widget's whole cost, not only building it: wraps `content` and logs its tree diff, layout,
/// event handling and drawing as `diff NAME`, `layout NAME`, `event NAME`, `draw NAME`. Adds no
/// layout node and no state of its own.
pub struct Timed<'a, Message> {
    name: &'static str,
    content: iced::Element<'a, Message>,
}

impl<'a, Message> Timed<'a, Message> {
    pub fn new(name: &'static str, content: impl Into<iced::Element<'a, Message>>) -> Self {
        Self { name, content: content.into() }
    }
}

impl<'a, Message: 'a> From<Timed<'a, Message>> for iced::Element<'a, Message> {
    fn from(t: Timed<'a, Message>) -> Self {
        iced::Element::new(t)
    }
}

mod timed_widget {
    use super::Timed;
    use iced::advanced::widget::{tree, Operation, Tree, Widget};
    use iced::advanced::{layout, mouse, overlay, renderer, Clipboard, Layout, Shell};
    use iced::{Event, Length, Rectangle, Size, Vector};
    use std::time::Instant;

    fn time<T>(what: &str, name: &str, f: impl FnOnce() -> T) -> T {
        let t0 = Instant::now();
        let out = f();
        super::report(what, name, t0.elapsed(), nib_proto::timing::SLOW_UI);
        out
    }

    impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Timed<'_, Message> {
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
            time("diff", self.name, || self.content.as_widget().diff(tree));
        }
        fn size(&self) -> Size<Length> {
            self.content.as_widget().size()
        }
        fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
            let name = self.name;
            time("layout", name, || self.content.as_widget_mut().layout(tree, renderer, limits))
        }
        fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &iced::Renderer, operation: &mut dyn Operation) {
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
            let name = self.name;
            time("event", name, || self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport));
        }
        fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &iced::Renderer) -> mouse::Interaction {
            self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
        }
        fn draw(&self, tree: &Tree, renderer: &mut iced::Renderer, theme: &iced::Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
            time("draw", self.name, || self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport));
        }
        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &iced::Renderer,
            viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
            self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
        }
    }
}
