//! The command palette (`command_palette`, Cmd/Ctrl+Shift+P): every command by its title, its
//! keys beside it; typing narrows the list, Enter runs the one chosen. The way to reach the
//! commands with no key, and to learn the keys of the others.
//!
//! Open Recent Folder (Cmd/Ctrl+Shift+O) is the same list with the recent folders (recent.rs)
//! instead: Enter opens the one chosen in a new window. On WSL it is the only way to them (the
//! taskbar menu there isn't nib's).

use super::line_input::LineInput;
use super::{App, Message};
use crate::recent::Entry;
use iced::widget::{button, column, container, rich_text, row, space, text};
use iced::{Alignment, Border, Color, Element, Length, Task};
use nib_editor::keymap::{Key, KeyChord};
use nib_editor::Command;

/// Rows shown at once.
const ROWS: usize = 12;

#[derive(Debug, Default)]
pub struct Palette {
    query: LineInput,
    sel: usize,
    /// Open Recent Folder: these folders instead of the commands.
    folders: Option<Vec<Entry>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// A row was clicked.
    Run(Command),
    /// A folder row was clicked (index into `Palette::folders`).
    Open(usize),
}

/// Each word of `query` is in the folder's name or where it is (any case).
fn folder_matches(e: &Entry, query: &str) -> bool {
    let hay = format!("{} {}", e.name(), e.place()).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

/// Each word of `query` is in the command's title, category or name (any case).
fn matches(c: Command, query: &str) -> bool {
    let hay = format!("{} {} {}", c.title(), c.category(), c.name().replace('_', " ")).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

impl App {
    /// The commands the palette offers for what is typed: those whose title starts with it first.
    fn palette_items(&self) -> Vec<Command> {
        let q = self.palette.as_ref().map_or("", |p| p.query.as_str());
        let mut v: Vec<Command> = Command::ALL.iter().copied().filter(|c| *c != Command::CommandPalette && matches(*c, q)).collect();
        let q = q.trim().to_lowercase();
        v.sort_by_key(|c| !(!q.is_empty() && c.title().to_lowercase().starts_with(&q)));
        v
    }

    /// The folders Open Recent offers for what is typed (indexes into `Palette::folders`).
    fn palette_folders(&self) -> Vec<usize> {
        let Some(p) = &self.palette else { return Vec::new() };
        let q = p.query.as_str();
        p.folders.iter().flatten().enumerate().filter(|(_, e)| folder_matches(e, q)).map(|(i, _)| i).collect()
    }

    /// Rows shown for what is typed, in either mode.
    fn palette_len(&self) -> usize {
        match self.palette.as_ref().map(|p| p.folders.is_some()) {
            Some(true) => self.palette_folders().len(),
            _ => self.palette_items().len(),
        }
    }

    pub(super) fn palette_open(&mut self) -> Task<Message> {
        match self.palette.take() {
            Some(p) if p.folders.is_none() => {}
            _ => {
                self.search.open = false;
                self.palette = Some(Palette::default());
            }
        }
        Task::none()
    }

    /// Open Recent Folder: the palette, with the recent folders but this window's own.
    pub(super) fn palette_open_recent(&mut self) -> Task<Message> {
        match self.palette.take() {
            Some(p) if p.folders.is_some() => {}
            _ => {
                self.search.open = false;
                self.palette = Some(Palette { folders: Some(crate::recent::others()), ..Default::default() });
            }
        }
        Task::none()
    }

    pub(super) fn on_palette_msg(&mut self, m: Msg) -> Task<Message> {
        match m {
            Msg::Run(c) => {
                self.palette = None;
                self.exec(c)
            }
            Msg::Open(i) => {
                let Some(e) = self.palette.take().and_then(|p| p.folders?.get(i).cloned()) else { return Task::none() };
                self.open_recent_window(&e)
            }
        }
    }

    pub(super) fn palette_key(&mut self, chord: KeyChord, text: Option<String>) -> Task<Message> {
        let n = self.palette_len();
        let Some(p) = self.palette.as_mut() else { return Task::none() };
        let own = if p.folders.is_some() { Command::OpenRecent } else { Command::CommandPalette };
        match chord.key {
            Key::Esc => self.palette = None,
            Key::Up => p.sel = p.sel.saturating_sub(1),
            Key::Down => p.sel = (p.sel + 1).min(n.saturating_sub(1)),
            Key::PageUp => p.sel = p.sel.saturating_sub(ROWS),
            Key::PageDown => p.sel = (p.sel + ROWS).min(n.saturating_sub(1)),
            Key::Enter if p.folders.is_some() => {
                let sel = p.sel;
                if let Some(i) = self.palette_folders().get(sel).copied() {
                    return self.on_palette_msg(Msg::Open(i));
                }
            }
            Key::Enter => {
                let sel = p.sel;
                if let Some(c) = self.palette_items().get(sel).copied() {
                    return self.on_palette_msg(Msg::Run(c));
                }
            }
            // Its own key again closes it.
            _ if self.keymap.lookup(&chord) == Some(own) => self.palette = None,
            _ => {
                if p.query.key(&chord, text.as_deref()).changed() {
                    p.sel = 0;
                }
            }
        }
        Task::none()
    }

    pub(super) fn palette_view(&self) -> Element<'_, Message> {
        let th = &self.theme;
        let (accent, dim, fg) = (th.accent, th.dim, th.foreground);
        let Some(p) = &self.palette else { return space().into() };
        if p.folders.is_some() {
            return self.recent_view(p);
        }
        let items = self.palette_items();
        let header = row![text("Commands").size(11).color(dim), space::horizontal(), text(format!("{}", items.len())).size(11).color(dim)]
            .spacing(8)
            .align_y(Alignment::Center)
            .padding([2, 10]);
        let n = items.len();
        let start = p.sel.saturating_sub(ROWS / 2).min(n.saturating_sub(ROWS));
        let mut rows = column![];
        for (i, c) in items.iter().enumerate().skip(start).take(ROWS) {
            let keys = self.keymap.chords_for(*c).first().map(|k| k.to_string()).unwrap_or_default();
            let line = row![
                text(c.title()).size(13).color(fg),
                space::horizontal(),
                text(c.category()).size(11).color(dim),
                text(keys).size(11).font(crate::fonts::mono()).color(accent).width(Length::Fixed(150.0)),
            ]
            .spacing(14)
            .align_y(Alignment::Center);
            let bg = if i == p.sel { th.selection } else { Color::TRANSPARENT };
            rows = rows.push(
                button(line)
                    .on_press(Message::Palette(Msg::Run(*c)))
                    .width(Length::Fill)
                    .padding([3, 10])
                    .style(move |_, _| button::Style { background: Some(bg.into()), ..Default::default() }),
            );
        }
        if n == 0 {
            rows = rows.push(container(text("no command matches").size(12).color(dim)).padding([3, 10]));
        }
        let hints = row![self.hint("↑↓", "choose"), self.hint("↵", "run"), self.hint("esc", "close")].spacing(18).padding([4, 10]);
        column![header, self.palette_field(p), rows, hints].spacing(6).into()
    }

    /// The typed words, in a box.
    fn palette_field<'a>(&self, p: &'a Palette) -> Element<'a, Message> {
        let accent = self.theme.accent;
        let typed = p.query.spans(self.theme.foreground, accent);
        let field = container(rich_text(typed).font(self.face.font).size(self.face.size).width(Length::Fill))
            .padding([5, 8])
            .width(Length::Fill)
            .style(move |_| container::Style { border: Border { color: accent, width: 1.0, radius: 4.0.into() }, ..Default::default() });
        container(field).padding([0, 10]).width(Length::Fixed(720.0)).into()
    }

    /// Open Recent Folder: each folder's name, and where it is.
    fn recent_view<'a>(&self, p: &'a Palette) -> Element<'a, Message> {
        let th = &self.theme;
        let (dim, fg) = (th.dim, th.foreground);
        let folders = p.folders.as_deref().unwrap_or_default();
        let shown = self.palette_folders();
        let header = row![text("Recent folders").size(11).color(dim), space::horizontal(), text(format!("{}", shown.len())).size(11).color(dim)]
            .spacing(8)
            .align_y(Alignment::Center)
            .padding([2, 10]);
        let n = shown.len();
        let start = p.sel.saturating_sub(ROWS / 2).min(n.saturating_sub(ROWS));
        let mut rows = column![];
        for (k, &i) in shown.iter().enumerate().skip(start).take(ROWS) {
            let e = &folders[i];
            let line = row![text(e.name()).size(13).color(fg), space::horizontal(), text(e.place()).size(11).font(crate::fonts::mono()).color(dim)]
                .spacing(14)
                .align_y(Alignment::Center);
            let bg = if k == p.sel { th.selection } else { Color::TRANSPARENT };
            rows = rows.push(
                button(line)
                    .on_press(Message::Palette(Msg::Open(i)))
                    .width(Length::Fill)
                    .padding([3, 10])
                    .style(move |_, _| button::Style { background: Some(bg.into()), ..Default::default() }),
            );
        }
        if n == 0 {
            let why = if folders.is_empty() { "no recent folders yet: folders you open show here" } else { "no folder matches" };
            rows = rows.push(container(text(why).size(12).color(dim)).padding([3, 10]));
        }
        let hints = row![self.hint("↑↓", "choose"), self.hint("↵", "open in a new window"), self.hint("esc", "close")].spacing(18).padding([4, 10]);
        column![header, self.palette_field(p), rows, hints].spacing(6).into()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::app;
    use super::*;

    #[test]
    fn words_find_commands_and_enter_runs_one() {
        let mut a = app();
        let _ = a.update(Message::Control(Command::CommandPalette));
        assert!(a.palette.is_some());
        for ch in "fold agents".chars() {
            let _ = a.palette_key(KeyChord::new(Key::Char(ch)), Some(ch.to_string()));
        }
        assert_eq!(a.palette_items().first(), Some(&Command::FoldAgents));
        // A command with no key at all is reachable: the beginner cheat sheet.
        a.palette = Some(Palette::default());
        for ch in "beginner".chars() {
            let _ = a.palette_key(KeyChord::new(Key::Char(ch)), Some(ch.to_string()));
        }
        let before = a.beginner;
        let _ = a.palette_key(KeyChord::new(Key::Enter), None);
        assert!(a.palette.is_none() && a.beginner != before);
        assert!(!a.palette_items().contains(&Command::CommandPalette));
    }

    #[test]
    fn recent_folders_narrow_by_name_or_place() {
        let mut a = app();
        let _ = a.update(Message::Control(Command::OpenRecent));
        assert!(a.palette.as_ref().is_some_and(|p| p.folders.is_some()));
        let here = |r: &str| Entry { profile: None, root: r.into() };
        let gpu = Entry { profile: Some("gpu".into()), root: "~/reef".into() };
        a.palette.as_mut().unwrap().folders = Some(vec![here("/srv/tidepool"), gpu, here("/srv/kelp")]);
        assert_eq!(a.palette_folders(), [0, 1, 2]);
        for ch in "gpu".chars() {
            let _ = a.palette_key(KeyChord::new(Key::Char(ch)), Some(ch.to_string()));
        }
        assert_eq!(a.palette_folders(), [1]);
        // Its key again closes it; the command palette's key turns it into that.
        let _ = a.update(Message::Control(Command::CommandPalette));
        assert!(a.palette.as_ref().is_some_and(|p| p.folders.is_none()));
        let _ = a.update(Message::Control(Command::OpenRecent));
        let _ = a.update(Message::Control(Command::OpenRecent));
        assert!(a.palette.is_none());
    }
}
