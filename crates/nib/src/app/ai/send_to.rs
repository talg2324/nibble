//! Text selected in a file, to an agent. ⌘L (`send_to_agent`) puts `@path:12-30` in an agent's
//! message box, at its caret, and brings the agents tab forward: the user writes the rest and
//! sends it. ⌘K (`ask_agent_here`) asks in the file instead, in a card under the lines (see
//! `inline`). Both pick the agent here: a short list under the selection, the agent last sent
//! to on top (Enter), the others by when they were last used, 1–9 for one of the first nine, N
//! for a new agent, Esc to let it be. With no agent to pick, ⌘L opens a new one straight away.

use super::compose::line_mention;
use super::stage::{agent_name, state_of};
use super::Chat;
use crate::app::{App, Focus, Message};
use iced::widget::{button, column, container, row, space, text};
use iced::{Alignment, Border, Color, Element, Length, Task};
use nib_editor::keymap::{Key, KeyChord};

/// Agents the picker shows at most (and 1–9 reach).
const ROWS: usize = 9;

/// The picker, open under a selection.
#[derive(Debug, Clone)]
pub(in crate::app) struct Picker {
    /// The tab the lines are in.
    pub tab: u64,
    /// The file, as a mention names it (from the project's folder when it is in it).
    pub path: String,
    /// 1-based, both included.
    pub lines: (u32, u32),
    /// The chats offered, by key, in order; the row after them is "New agent".
    pub rows: Vec<u64>,
    /// The row the keyboard is on.
    pub sel: usize,
    /// For the tab's card (⌘K), not a message box (⌘L).
    pub card: bool,
}

impl Picker {
    pub fn mention(&self) -> String {
        line_mention(&self.path, self.lines)
    }
}

/// A row clicked, or picked with the keys.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Pick {
    Chat(u64),
    New,
    Cancel,
}

/// What a picker row says about an agent: its name, its model, what it is doing.
pub(super) fn describe(c: &Chat) -> (String, String, String) {
    let name = agent_name(c).unwrap_or_else(|| if c.turns.is_empty() { "new agent".into() } else { "agent".into() });
    let model = c.model.clone().or_else(|| c.chosen.clone()).unwrap_or_else(|| c.agent.map_or_else(String::new, |a| a.name().to_string()));
    (name, model, state_of(c).0)
}

impl App {
    /// The lines selected in the file in front (the caret's line when nothing is): its tab, the
    /// path a mention names it by, and the lines. `None`: no text file is in front.
    pub(in crate::app) fn ai_selected_lines(&self) -> Option<(u64, String, (u32, u32))> {
        if self.ai.front || self.focus != Focus::Main {
            return None;
        }
        let tab = self.tab()?;
        if tab.diff || tab.web.is_some() || tab.media.is_some() || tab.passive() {
            return None;
        }
        let path = tab.doc.path.as_ref()?.to_string_lossy().replace('\\', "/");
        let root = self.root.trim_end_matches('/');
        let rel = path.strip_prefix(root).and_then(|r| r.strip_prefix('/')).map_or(path.clone(), str::to_string);
        let t = &tab.doc.text;
        let r = tab.doc.selection.primary();
        let (from, to) = (r.from(), r.to());
        let (a, mut b) = (t.char_to_line(from), t.char_to_line(to));
        // A selection of whole lines ends at the start of the next one: that line isn't in it.
        if b > a && to == t.line_to_char(b) {
            b -= 1;
        }
        Some((tab.id, rel, (a as u32 + 1, b as u32 + 1)))
    }

    /// The picker is shown: it is open, over its tab in front, with the keyboard in the editor.
    /// One left behind (another tab came forward, the agents tab, a terminal or a panel took
    /// the keyboard) is closed here, so it never takes keys it isn't shown for.
    fn ai_send_to_shown(&mut self) -> bool {
        let Some(p) = &self.ai.send_to else { return false };
        let shown = !self.ai.front && self.focus == Focus::Main && self.tab().is_some_and(|t| t.id == p.tab);
        if !shown {
            self.ai.send_to = None;
        }
        shown
    }

        /// The agent `key` was just sent something: it goes to the top of the picker.
    pub(super) fn ai_touch(&mut self, key: u64) {
        self.ai.recent.retain(|k| *k != key);
        self.ai.recent.insert(0, key);
    }

    /// The agents to offer, by key: the ones last sent to first, then the rest in the list's
    /// order. Reviewers aren't offered: they are their agent's.
    pub(super) fn ai_send_rows(&self) -> Vec<u64> {
        // A blank chat is what "New agent" opens: it isn't offered as an agent of its own.
        let offer = |c: &&Chat| c.auto.reviews.is_none() && !c.blank();
        let live: Vec<u64> = self.ai.chats.iter().filter(offer).map(|c| c.key).collect();
        let mut rows: Vec<u64> = self.ai.recent.iter().copied().filter(|k| live.contains(k)).collect();
        let rest: Vec<u64> = live.into_iter().filter(|k| !rows.contains(k)).collect();
        rows.extend(rest);
        rows.truncate(ROWS);
        rows
    }

    /// ⌘L / ⌘K: the picker under the selection. `card`: for the tab's card.
    pub(in crate::app) fn ai_send_to_open(&mut self, card: bool) -> Task<Message> {
        let Some((tab, path, lines)) = self.ai_selected_lines() else {
            return self.flash_info("select lines in a file first");
        };
        let rows = self.ai_send_rows();
        let p = Picker { tab, path, lines, rows, sel: 0, card };
        if !card && p.rows.is_empty() {
            // Nobody to pick: a new agent, with the lines in its message box.
            let draft = format!("{} ", p.mention());
            let t = self.ai_new_agent_with_draft(draft);
            let key = self.ai.chats[self.ai.cur].key;
            self.ai_touch(key);
            return t;
        }
        if card {
            return self.ai_card_open(p);
        }
        self.ai.send_to = Some(p);
        Task::none()
    }

    /// A key for the picker while it is shown; `None`: not its key, and it goes on where it
    /// would have gone (a shortcut the picker has no use for closes it first).
    pub(in crate::app) fn ai_send_to_key(&mut self, chord: KeyChord, text: Option<&str>) -> Option<Task<Message>> {
        if !self.ai_send_to_shown() {
            return None;
        }
        let p = self.ai.send_to.as_mut()?;
        let n = p.rows.len() + 1;
        let pick = match chord.key {
            Key::Esc => Pick::Cancel,
            Key::Up => {
                p.sel = p.sel.saturating_sub(1);
                return Some(Task::none());
            }
            Key::Down => {
                p.sel = (p.sel + 1).min(n - 1);
                return Some(Task::none());
            }
            Key::Enter => p.rows.get(p.sel).map_or(Pick::New, |k| Pick::Chat(*k)),
            _ if chord.ctrl || chord.logo || chord.alt => {
                // Its own keys again close it; any other shortcut closes it and does its job.
                let own = matches!(self.keymap.lookup(&chord), Some(nib_editor::Command::SendToAgent | nib_editor::Command::AskAgentHere));
                self.ai.send_to = None;
                return own.then(Task::none);
            }
            _ => match text.and_then(|t| t.chars().next()) {
                Some('n' | 'N') => Pick::New,
                Some(c @ '1'..='9') => match p.rows.get(c as usize - '1' as usize) {
                    Some(k) => Pick::Chat(*k),
                    None => return Some(Task::none()),
                },
                // Other keys do nothing while it is up (it is small and in the way of the text).
                _ => return Some(Task::none()),
            },
        };
        Some(self.ai_send_to_pick(pick))
    }

    /// What the picker was for, done with the agent picked.
    pub(in crate::app) fn ai_send_to_pick(&mut self, pick: Pick) -> Task<Message> {
        let Some(p) = self.ai.send_to.take() else { return Task::none() };
        if p.card {
            return self.ai_card_picked(pick);
        }
        let mention = p.mention();
        match pick {
            Pick::Cancel => Task::none(),
            Pick::New => {
                let t = self.ai_new_agent_with_draft(format!("{mention} "));
                let key = self.ai.chats[self.ai.cur].key;
                self.ai_touch(key);
                t
            }
            Pick::Chat(key) => {
                let Some(i) = self.ai.chats.iter().position(|c| c.key == key) else { return Task::none() };
                insert_mention(&mut self.ai.chats[i], &mention);
                self.ai_touch(key);
                self.ai.open = true;
                self.ai.front = true;
                self.ai_select(i);
                Task::none()
            }
        }
    }

    /// The picker: a short list, under the lines it is about (drawn by `inline`).
    pub(super) fn ai_picker_view<'a>(&'a self, p: &'a Picker) -> Element<'a, Message> {
        let th = &self.theme;
        let (fg, dim, accent) = (th.foreground, th.dim, th.accent);
        let what = if p.card { "Ask about" } else { "Send" };
        let head = row![
            text(what).size(11).color(dim),
            text(p.mention()).size(11).font(crate::fonts::mono()).color(accent),
            text("to…").size(11).color(dim),
        ]
        .spacing(5)
        .padding([2, 10]);
        let mut rows = column![].spacing(1);
        let row_button = |i: usize, key: String, label: Element<'a, Message>, pick: Pick| {
            let bg = if i == p.sel { th.selection } else { Color::TRANSPARENT };
            let line = row![text(key).size(12).font(crate::fonts::mono()).color(accent).width(Length::Fixed(14.0)), label].spacing(10).align_y(Alignment::Center);
            button(line)
                .on_press(Message::Ai(super::Msg::SendTo(pick)))
                .width(Length::Fill)
                .padding([3, 10])
                .style(move |_, _| button::Style { background: Some(bg.into()), ..Default::default() })
        };
        for (i, key) in p.rows.iter().enumerate() {
            let Some(c) = self.ai.chats.iter().find(|c| c.key == *key) else { continue };
            let (name, model, state) = describe(c);
            let label = row![
                text(name).size(13).color(fg),
                space::horizontal(),
                text(model).size(11).color(dim),
                text(state).size(11).color(dim).width(Length::Fixed(170.0)),
            ]
            .spacing(12)
            .align_y(Alignment::Center);
            rows = rows.push(row_button(i, (i + 1).to_string(), label.into(), Pick::Chat(*key)));
        }
        let new = text("New agent").size(13).color(fg);
        rows = rows.push(row_button(p.rows.len(), "N".into(), new.into(), Pick::New));
        let hints = row![self.hint("↵", "pick"), self.hint("1–9", "agent"), self.hint("N", "new"), self.hint("esc", "close")].spacing(18).padding([4, 10]);
        let (panel, border) = (th.panel, th.divider);
        container(column![head, rows, hints].spacing(4))
            .padding(6)
            .width(Length::Fixed(560.0))
            .style(move |_| container::Style {
                background: Some(panel.into()),
                border: Border { color: border, width: 1.0, radius: 6.0.into() },
                shadow: iced::Shadow { color: Color { a: 0.45, ..Color::BLACK }, offset: iced::Vector::new(0.0, 3.0), blur_radius: 12.0 },
                ..Default::default()
            })
            .into()
    }
}

/// `mention` into `c`'s message box at its caret: a space before it unless one is there, and
/// one after; the caret after it.
fn insert_mention(c: &mut Chat, mention: &str) {
    let i = c.caret();
    let before = c.input[..i].chars().next_back();
    let lead = if before.is_none_or(char::is_whitespace) { "" } else { " " };
    // `back` counts from the end: text put in before the caret leaves the caret after it.
    c.input.insert_str(i, &format!("{lead}{mention} "));
    c.anchor = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mention_goes_in_at_the_caret() {
        let mut c = Chat { input: "look at".into(), ..Default::default() };
        insert_mention(&mut c, "@a.rs:3-4");
        assert_eq!(c.input, "look at @a.rs:3-4 ");
        assert_eq!(c.caret(), c.input.len());
        insert_mention(&mut c, "@b.rs:9");
        assert_eq!(c.input, "look at @a.rs:3-4 @b.rs:9 ");
    }
}
