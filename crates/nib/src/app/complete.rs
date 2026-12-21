//! Completion: the language server's suggestions in a list under the cursor. It opens on a
//! character that starts something (`\` in LaTeX, `@` / `#` in Typst, `.`, `{` …) or on
//! Ctrl+Space, narrows as you type, ↑/↓ choose, Enter or Tab insert, Esc closes. Moving off the
//! word closes it.

use super::code::has_lsp;
use super::{App, Message};
use crate::editor_view::gutter_cols;
use iced::widget::{column, container, row, space, text};
use iced::{Border, Color, Element, Length, Padding, Task};
use nib_editor::keymap::{Key, KeyChord};
use nib_proto::{Completion, LspOp, Response, RpcError};
use std::path::Path;

/// Rows shown at once.
const ROWS: usize = 10;
const WIDTH: f32 = 460.0;

pub struct Complete {
    tab: u64,
    line: usize,
    /// Where the word being completed starts (char index): before it, the list closes.
    anchor: usize,
    items: Vec<Completion>,
    /// Typing more asks the server again.
    incomplete: bool,
    /// `items` that match what is typed, best first.
    shown: Vec<usize>,
    selected: usize,
    /// Asked, no answer yet.
    waiting: bool,
}

/// Characters that start something to complete, for a file with extension `ext`.
fn triggers(ext: &str) -> &'static [char] {
    match ext {
        "tex" | "bib" | "sty" | "cls" => &['\\', '{', ',', '@'],
        "typ" => &['#', '@', '.', '<'],
        _ => &['.'],
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == ':' || c == '-'
}

/// How well `typed` matches `filter`: `None` not at all; lower is better (prefix before
/// letters-in-order).
fn score(filter: &str, typed: &str) -> Option<u8> {
    if typed.is_empty() {
        return Some(0);
    }
    let f = filter.to_lowercase();
    let t = typed.to_lowercase();
    if f.starts_with(&t) {
        return Some(if filter.starts_with(typed) { 0 } else { 1 });
    }
    // The typed letters in order, anywhere.
    let mut it = f.chars();
    t.chars().all(|c| it.any(|d| d == c)).then_some(2)
}

impl Complete {
    /// Narrow to what `typed(item)` matches.
    fn refilter(&mut self, typed: impl Fn(&Completion) -> String) {
        let mut v: Vec<(u8, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let t = typed(c);
                // The server's filter text may include the trigger (`\frac`) or not (`frac`).
                let s = score(&c.filter, &t).or_else(|| score(&c.filter, t.trim_start_matches(['\\', '#', '@', '.'])))?;
                Some((s, i))
            })
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| self.items[a.1].sort.cmp(&self.items[b.1].sort)));
        let keep = self.shown.get(self.selected).copied();
        self.shown = v.into_iter().map(|(_, i)| i).collect();
        self.selected = keep.and_then(|k| self.shown.iter().position(|&i| i == k)).unwrap_or(0);
    }
}

impl App {
    fn active_ext(&self) -> Option<String> {
        let t = self.tab()?;
        Some(t.doc.path.as_deref().and_then(Path::extension)?.to_str()?.to_ascii_lowercase())
    }

    /// Ask for completions at the cursor (`Ctrl+Space`, or a trigger character was typed).
    pub(super) fn complete_ask(&mut self) -> Task<Message> {
        let Some(t) = self.tab() else { return Task::none() };
        if !has_lsp(t, &self.code.lsp_extensions) || t.doc.selection.len() > 1 {
            return Task::none();
        }
        let head = t.doc.selection.primary().head;
        let text = t.doc.text.slice(..);
        let line = text.char_to_line(head);
        let lstart = text.line_to_char(line);
        let anchor = (lstart..head).rev().take_while(|&i| is_word(text.char(i))).last().unwrap_or(head);
        let (id, keep) = (t.id, self.code.complete.as_ref().filter(|c| c.tab == t.id && c.line == line));
        let (items, shown, selected) = match keep {
            Some(c) => (c.items.clone(), c.shown.clone(), c.selected),
            None => (Vec::new(), Vec::new(), 0),
        };
        self.code.complete = Some(Complete { tab: id, line, anchor, items, incomplete: false, shown, selected, waiting: true });
        self.lsp_query(head, LspOp::Completion)
    }

    pub(super) fn on_completions(&mut self, tab: u64, result: Result<Response, RpcError>) -> Task<Message> {
        let Some(c) = self.code.complete.as_mut().filter(|c| c.tab == tab && c.waiting) else { return Task::none() };
        c.waiting = false;
        match result {
            Ok(Response::Completions { items, incomplete }) => {
                c.items = items;
                c.incomplete = incomplete;
                c.shown.clear();
                c.selected = 0;
                self.complete_follow();
            }
            // No server: its bar above the file says so; nothing more on every keystroke.
            _ => self.code.complete = None,
        }
        Task::none()
    }

    /// Text was typed: open, ask again, or narrow the list.
    pub(super) fn complete_typed(&mut self, typed: &str) -> Task<Message> {
        let Some(ext) = self.active_ext() else { return Task::none() };
        let Some(last) = typed.chars().last() else { return Task::none() };
        if triggers(&ext).contains(&last) {
            return self.complete_ask();
        }
        match &self.code.complete {
            Some(c) if is_word(last) && c.incomplete && !c.waiting => self.complete_ask(),
            Some(_) if is_word(last) => {
                self.complete_follow();
                Task::none()
            }
            Some(_) => {
                self.code.complete = None;
                Task::none()
            }
            // The first letter of a word right after a trigger (typed before the answer came).
            None if is_word(last) => {
                let Some(t) = self.tab() else { return Task::none() };
                let head = t.doc.selection.primary().head;
                let text = t.doc.text.slice(..);
                let lstart = text.line_to_char(text.char_to_line(head));
                let start = (lstart..head).rev().take_while(|&i| is_word(text.char(i))).last().unwrap_or(head);
                if start > lstart && head - start == 1 && triggers(&ext).contains(&text.char(start - 1)) {
                    return self.complete_ask();
                }
                Task::none()
            }
            None => Task::none(),
        }
    }

    /// After every update: still on the word? Narrow to what is typed now; else close.
    pub(super) fn complete_follow(&mut self) {
        let Some(c) = &self.code.complete else { return };
        let Some(t) = self.tabs.get(self.active).filter(|t| t.id == c.tab && t.doc.selection.len() == 1) else {
            self.code.complete = None;
            return;
        };
        let head = t.doc.selection.primary().head;
        let text = t.doc.text.slice(..);
        if head < c.anchor || text.char_to_line(head) != c.line || !t.doc.selection.primary().is_empty() {
            self.code.complete = None;
            return;
        }
        let lstart = text.line_to_char(c.line);
        let col = head - lstart;
        let line: String = text.line(c.line).chars().take(col).collect();
        let typed = |it: &Completion| line.chars().skip(it.start.col as usize).collect::<String>();
        let c = self.code.complete.as_mut().unwrap();
        // What the server started from may be before our word (a `\`): keep its own start.
        if !c.waiting || !c.items.is_empty() {
            c.refilter(typed);
            if c.shown.is_empty() && !c.waiting {
                self.code.complete = None;
            }
        }
    }

    /// Keys while the list is open: `Some` if the list took it.
    pub(super) fn complete_key(&mut self, chord: &KeyChord) -> Option<Task<Message>> {
        let c = self.code.complete.as_mut()?;
        let plain = !(chord.ctrl || chord.logo || chord.alt || chord.shift);
        if c.shown.is_empty() {
            return (chord.key == Key::Esc).then(|| {
                self.code.complete = None;
                Task::none()
            });
        }
        let n = c.shown.len();
        match chord.key {
            Key::Up if plain => c.selected = (c.selected + n - 1) % n,
            Key::Down if plain => c.selected = (c.selected + 1) % n,
            Key::PageUp if plain => c.selected = c.selected.saturating_sub(ROWS),
            Key::PageDown if plain => c.selected = (c.selected + ROWS).min(n - 1),
            Key::Enter | Key::Tab if plain => {
                let item = c.items[c.shown[c.selected]].clone();
                self.code.complete = None;
                self.complete_insert(item);
            }
            Key::Esc => self.code.complete = None,
            _ => return None,
        }
        Some(Task::none())
    }

    fn complete_insert(&mut self, item: Completion) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let head = t.doc.selection.primary().head;
        let a = t.doc.char_at(item.start.line as usize, item.start.col as usize);
        // The edit's end as the server saw it, or where the cursor is now (typed since).
        let b = t.doc.char_at(item.end.line as usize, item.end.col as usize).max(head);
        let at = a + item.cursor.map_or(item.text.chars().count(), |c| c as usize);
        t.doc.apply_edits(vec![(a, b, item.text)]);
        t.doc.set_cursor(at, false);
        self.follow_cursor();
    }

    /// The list, under the cursor (above it near the bottom of the editor).
    pub(super) fn complete_view(&self) -> Option<Element<'_, Message>> {
        let c = self.code.complete.as_ref().filter(|c| !c.shown.is_empty())?;
        let t = self.tab().filter(|t| t.id == c.tab)?;
        let (area, cell) = (self.code.view_area, self.code.cell);
        if cell.width <= 0.0 {
            return None;
        }
        let th = &self.theme;
        let (line, _) = t.doc.line_col_of(c.anchor);
        let vcol = nib_editor::document::visual_col(t.doc.text.slice(..), c.anchor, t.doc.tab_width);
        let row = t.doc.screen_rows(t.top, line) + t.doc.row_in_line(c.anchor);
        let x = area.x + gutter_cols(&t.doc) as f32 * cell.width + (t.doc.col_in_row(c.anchor, vcol) as f32 - t.left as f32) * cell.width - 6.0;
        let y_top = area.y + row as f32 * cell.height;
        let n = c.shown.len();
        let start = c.selected.saturating_sub(ROWS - 1).min(n.saturating_sub(ROWS));
        let rows = c.shown.iter().enumerate().skip(start).take(ROWS).map(|(k, &i)| -> Element<'_, Message> {
            let it = &c.items[i];
            let sel = k == c.selected;
            let bg = if sel { th.selection } else { Color::TRANSPARENT };
            let detail: String = it.detail.lines().next().unwrap_or_default().chars().take(60).collect();
            container(
                row![
                    text(kind_icon(it.kind)).size(11).font(crate::fonts::mono()).color(th.dim).width(18),
                    text(it.label.clone()).size(self.face.size.min(14.0)).font(self.face.font).color(th.foreground),
                    space::horizontal(),
                    text(detail).size(11.5).color(th.dim),
                ]
                .spacing(6)
                .align_y(iced::Alignment::Center),
            )
            .padding([2, 8])
            .width(Length::Fill)
            .style(move |_| container::Style::default().background(bg))
            .into()
        });
        let foot = text(format!("{} / {n}   ↑↓ choose · ↵ / tab insert · esc close", c.selected + 1)).size(10.5).color(th.dim);
        let (panel, border) = (th.panel, th.divider);
        let h = (n.min(ROWS) as f32) * (self.face.size.min(14.0) * 1.3 + 4.0) + 30.0;
        let card = container(column![column(rows), container(foot).padding([2, 8])].spacing(2))
            .padding([4, 0])
            .width(WIDTH)
            .style(move |_| container::Style {
                background: Some(panel.into()),
                border: Border { color: border, width: 1.0, radius: 5.0.into() },
                shadow: iced::Shadow { color: Color { a: 0.45, ..Color::BLACK }, offset: iced::Vector::new(0.0, 3.0), blur_radius: 12.0 },
                ..Default::default()
            });
        let below = y_top + cell.height;
        let top = if below + h <= area.y + area.height { below } else { (y_top - h).max(area.y) };
        let left = x.min(area.x + area.width - WIDTH).max(area.x);
        Some(container(card).padding(Padding { top, left, ..Padding::ZERO }).into())
    }
}

#[cfg(test)]
impl App {
    /// The labels the list shows, in order (empty: closed).
    pub(super) fn completion_labels(&self) -> Vec<String> {
        self.code.complete.as_ref().map(|c| c.shown.iter().map(|&i| c.items[i].label.clone()).collect()).unwrap_or_default()
    }
}

/// A short mark for an LSP `CompletionItemKind`.
fn kind_icon(kind: u8) -> &'static str {
    match kind {
        2..=4 => "ƒ",
        5 | 10 => "·",
        6 => "x",
        7 | 22 => "◇",
        9 => "▣",
        14 => "k",
        15 => "{}",
        17 => "▤",
        18 => "→",
        21 => "π",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_first_then_letters_in_order() {
        assert_eq!(score("frac", "fr"), Some(0));
        assert_eq!(score("Frac", "fr"), Some(1));
        assert_eq!(score("fig:tide-pool", "ftp"), Some(2));
        assert_eq!(score("frac", "x"), None);
        assert_eq!(score("anything", ""), Some(0));
    }
}
