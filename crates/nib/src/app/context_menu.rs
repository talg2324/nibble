//! The editor's right-click menu: the usual edits, the language features, and what the file's
//! kind adds (a `.bib` file sorts its entries; a source with a compiled PDF shows its spot
//! there). Each item runs a `Command`, so it does what its shortcut does.

use super::{App, Message};
use iced::widget::{button, column, container, mouse_area, row, space, text};
use iced::{mouse, Alignment, Border, Color, Element, Length, Padding, Point, Rectangle, Task};
use nib_editor::document::char_at_visual_col;
use nib_editor::keymap::{Key, KeyChord};
use nib_editor::Command;
use std::path::Path;

const WIDTH: f32 = 280.0;
const ROW_H: f32 = 24.0;

#[derive(Debug, Clone)]
pub enum Msg {
    Pick(usize),
    Hover(usize),
    Close,
}

pub struct Menu {
    /// Where the button was pressed, and the editor's area (window coordinates).
    at: Point,
    area: Rectangle,
    /// `None` rows are separators.
    items: Vec<Option<(&'static str, Command)>>,
    selected: Option<usize>,
}

impl Menu {
    fn height(&self) -> f32 {
        self.items.iter().map(|i| if i.is_some() { ROW_H } else { 9.0 }).sum::<f32>() + 12.0
    }

    fn step(&mut self, down: bool) {
        let n = self.items.len();
        let mut i = self.selected.unwrap_or(if down { n - 1 } else { 0 });
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if self.items[i].is_some() {
                self.selected = Some(i);
                return;
            }
        }
    }
}

/// The items for a file at `path`; `pdf`: it has a compiled PDF to show.
pub fn items(path: Option<&Path>, pdf: bool) -> Vec<Option<(&'static str, Command)>> {
    let ext = path.and_then(Path::extension).and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let mut v = vec![
        Some(("Go to definition", Command::GoToDefinition)),
        Some(("Find all references", Command::FindReferences)),
        Some(("Rename symbol", Command::RenameSymbol)),
        None,
        Some(("Cut", Command::Cut)),
        Some(("Copy", Command::Copy)),
        Some(("Paste", Command::Paste)),
    ];
    let mut extra = Vec::new();
    if ext.as_deref() == Some("bib") {
        extra.push(Some(("Sort entries by key", Command::SortBibEntries)));
    }
    if pdf {
        extra.push(Some(("Show in PDF", Command::ShowInPdf)));
    }
    if !extra.is_empty() {
        v.push(None);
        v.extend(extra);
    }
    v.push(None);
    v.push(Some(("Soft wrap", Command::ToggleSoftWrap)));
    v
}

impl App {
    /// The right button went down on the text at (`line`, `col`).
    pub(super) fn open_context_menu(&mut self, line: usize, col: usize, at: Point, area: Rectangle) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
        // On the selection: keep it (to cut or copy it). Elsewhere: the cursor goes there first.
        let text = t.doc.text.slice(..);
        let p = char_at_visual_col(text, line.min(text.len_lines().saturating_sub(1)), col, t.doc.tab_width);
        let inside = t.doc.selection.ranges().iter().any(|r| !r.is_empty() && r.from() <= p && p < r.to());
        if !inside {
            t.doc.set_cursor(p, false);
        }
        let pdf = t.out.is_some();
        let items = items(t.doc.path.as_deref(), pdf);
        self.code.picker = None;
        self.code.rename = None;
        self.code.menu = Some(Menu { at, area, items, selected: None });
        Task::none()
    }

    /// A `.bib` file's entries in citation-key order: one edit, one undo step, not saved.
    pub(super) fn sort_bib(&mut self) -> Task<Message> {
        let Some(t) = self.tabs.get_mut(self.active) else { return Task::none() };
        let is_bib = t.doc.path.as_deref().and_then(Path::extension).is_some_and(|e| e.eq_ignore_ascii_case("bib"));
        if !is_bib {
            return self.flash_info("sorting entries is for .bib files");
        }
        let old = t.doc.text.to_string();
        let Some(new) = super::bibsort::sort(&old) else {
            return self.flash_warn("no entries to sort, or a brace that doesn't close");
        };
        if new == old {
            return self.flash_info("already sorted by key");
        }
        let n = t.doc.text.len_chars();
        t.doc.apply_edits(vec![(0, n, new)]);
        t.doc.set_cursor(0, false);
        self.follow_cursor();
        self.flash_info("entries sorted by key (undo to put them back)")
    }

    pub(super) fn on_context_menu(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::Close => self.code.menu = None,
            Msg::Hover(i) => {
                if let Some(m) = &mut self.code.menu {
                    m.selected = Some(i);
                }
            }
            Msg::Pick(i) => {
                let cmd = self.code.menu.take().and_then(|m| m.items.get(i).copied().flatten()).map(|(_, c)| c);
                if let Some(c) = cmd {
                    return self.exec(c);
                }
            }
        }
        Task::none()
    }

    /// Keys while the menu is open: ↑↓ choose, Enter runs, Esc (or any other key) closes.
    pub(super) fn context_menu_key(&mut self, chord: KeyChord) -> Task<Message> {
        let Some(m) = &mut self.code.menu else { return Task::none() };
        match chord.key {
            Key::Up => m.step(false),
            Key::Down => m.step(true),
            Key::Enter => {
                if let Some(i) = m.selected {
                    return self.on_context_menu(Msg::Pick(i));
                }
            }
            _ => self.code.menu = None,
        }
        Task::none()
    }

    pub(super) fn context_menu_view(&self) -> Option<Element<'_, Message>> {
        let m = self.code.menu.as_ref()?;
        let th = &self.theme;
        let rows = m.items.iter().enumerate().map(|(i, item)| -> Element<'_, Message> {
            let Some((label, cmd)) = item else {
                let c = th.divider;
                return container(container(space()).height(1.0).width(Length::Fill).style(move |_| container::Style::default().background(c)))
                    .padding([4, 8])
                    .into();
            };
            let keys = self.keymap.chords_for(*cmd).first().map(|c| c.to_string()).unwrap_or_default();
            let on = m.selected == Some(i);
            let (fg, dim, sel) = (th.foreground, th.dim, th.selection);
            let line = row![text(*label).size(13).color(fg), space::horizontal(), text(keys).size(11).font(crate::fonts::mono()).color(dim)]
                .align_y(Alignment::Center);
            let b = button(line)
                .on_press(Message::Menu(Msg::Pick(i)))
                .width(Length::Fill)
                .height(ROW_H)
                .padding([3, 10])
                .style(move |_, status| button::Style {
                    background: (on || matches!(status, button::Status::Hovered)).then_some(sel.into()),
                    text_color: fg,
                    ..Default::default()
                });
            mouse_area(b).on_enter(Message::Menu(Msg::Hover(i))).into()
        });
        let (panel, border) = (th.panel, th.divider);
        let card = container(column(rows).width(WIDTH))
            .padding([6, 0])
            .style(move |_| container::Style {
                background: Some(panel.into()),
                border: Border { color: border, width: 1.0, radius: 6.0.into() },
                shadow: iced::Shadow { color: Color { a: 0.5, ..Color::BLACK }, offset: iced::Vector::new(0.0, 4.0), blur_radius: 14.0 },
                ..Default::default()
            });
        // Below the pointer when it fits in the editor, else above; kept inside it sideways.
        let (a, h) = (m.area, m.height());
        let left = m.at.x.min(a.x + a.width - WIDTH - 4.0).max(a.x);
        let top = if m.at.y + h <= a.y + a.height { m.at.y } else { (m.at.y - h).max(a.y) };
        let placed = container(mouse_area(card).interaction(mouse::Interaction::Idle))
            .padding(Padding { top, left, ..Padding::ZERO })
            .width(Length::Fill)
            .height(Length::Fill);
        // A press anywhere else closes it.
        Some(
            mouse_area(placed)
                .on_press(Message::Menu(Msg::Close))
                .on_right_press(Message::Menu(Msg::Close))
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bib_file_can_be_sorted_and_a_compiled_source_shown_in_its_pdf() {
        let cmds = |p: &str, pdf: bool| items(Some(Path::new(p)), pdf).into_iter().flatten().map(|(_, c)| c).collect::<Vec<_>>();
        assert!(cmds("/d/refs.bib", false).contains(&Command::SortBibEntries));
        assert!(!cmds("/d/paper.tex", true).contains(&Command::SortBibEntries));
        assert!(cmds("/d/paper.tex", true).contains(&Command::ShowInPdf));
        assert!(!cmds("/d/notes.py", false).contains(&Command::ShowInPdf));
    }
}
