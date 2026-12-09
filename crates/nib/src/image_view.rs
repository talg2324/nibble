//! The picture in an image tab, zoomed and panned by its `Look`. A plain wheel or trackpad scroll
//! zooms toward the pointer; with the hand a drag pans; with the pointer a click is a click (an
//! animation plays / pauses). Modified wheels never get here: `ZoomRoot` takes them first.

use crate::media::{ImageEvent, Look, Tool, ZOOM_STEP};
use crate::zoom::PIXELS_PER_STEP;
use iced::advanced::image::{FilterMethod, Image, Renderer as _};
use iced::advanced::widget::{tree, Tree, Widget};
use iced::advanced::{layout, mouse, renderer, Clipboard, Layout, Shell};
use iced::mouse::ScrollDelta;
use iced::widget::image::Handle;
use iced::{Element, Event, Length, Point, Radians, Rectangle, Size};

/// Past this scale pixels are drawn as squares, so they can be looked at one by one.
const SHARP_FROM: f32 = 3.0;

pub struct ImageView<'a, Message> {
    handle: Handle,
    look: &'a Look,
    on: Box<dyn Fn(ImageEvent) -> Message + 'a>,
}

impl<'a, Message> ImageView<'a, Message> {
    pub fn new(handle: Handle, look: &'a Look, on: impl Fn(ImageEvent) -> Message + 'a) -> Self {
        Self { handle, look, on: Box::new(on) }
    }
}

#[derive(Default)]
struct State {
    /// The left button went down here (in the pane) and is still down.
    pressed: Option<Point>,
    /// Where the last drag event was.
    last: Option<Point>,
}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for ImageView<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }
    fn layout(&mut self, _tree: &mut Tree, _renderer: &iced::Renderer, limits: &layout::Limits) -> layout::Node {
        let size = limits.max();
        self.look.set_pane(size.width, size.height);
        layout::Node::new(size)
    }
    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let st = tree.state.downcast_mut::<State>();
        let b = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(at) = cursor.position_in(b) else { return };
                let steps = match *delta {
                    ScrollDelta::Lines { y, .. } => y,
                    ScrollDelta::Pixels { y, .. } => y / PIXELS_PER_STEP,
                };
                if steps != 0.0 {
                    shell.publish((self.on)(ImageEvent::Zoom(ZOOM_STEP.powf(steps), (at.x, at.y))));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(at) = cursor.position_in(b) {
                    st.pressed = Some(at);
                    st.last = cursor.position();
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if st.pressed.is_some() && self.look.tool == Tool::Hand => {
                if let Some(last) = st.last.replace(*position) {
                    shell.publish((self.on)(ImageEvent::Pan(position.x - last.x, position.y - last.y)));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let Some(_) = st.pressed.take() else { return };
                st.last = None;
                if self.look.tool == Tool::Pointer && cursor.is_over(b) {
                    shell.publish((self.on)(ImageEvent::Click));
                }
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
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let st = tree.state.downcast_ref::<State>();
        match self.look.tool {
            Tool::Hand if st.pressed.is_some() => mouse::Interaction::Grabbing,
            Tool::Hand if cursor.is_over(layout.bounds()) => mouse::Interaction::Grab,
            _ => mouse::Interaction::None,
        }
    }
    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let b = layout.bounds();
        self.look.set_pane(b.width, b.height);
        let ((x, y), (w, h)) = self.look.placement();
        let Some(clip) = b.intersection(viewport) else { return };
        let image = Image {
            handle: self.handle.clone(),
            filter_method: if self.look.scale() >= SHARP_FROM { FilterMethod::Nearest } else { FilterMethod::Linear },
            rotation: Radians(0.0),
            border_radius: Default::default(),
            opacity: 1.0,
            snap: true,
        };
        renderer.draw_image(image, Rectangle::new(Point::new(b.x + x, b.y + y), Size::new(w, h)), clip);
    }
}

impl<'a, Message: 'a> From<ImageView<'a, Message>> for Element<'a, Message> {
    fn from(v: ImageView<'a, Message>) -> Self {
        Element::new(v)
    }
}
