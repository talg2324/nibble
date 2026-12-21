//! Asking an agent about lines of a file without leaving it (⌘K, `ask_agent_here`): a card
//! under the lines, in the editor, with a field to ask in and the rounds asked from it so far,
//! each with the agent's reply. One card per tab; ⌘K on other lines moves it there.
//!
//! The card has no conversation of its own. What is asked goes to the agent picked in its
//! header (the one last sent to, to start with; or a new one), as a message of its real chat
//! with `@path:12-30` in front, so it shows in the agents tab like anything else said there.
//! The card shows only its own rounds: the turns it sent, and the replies after them.
//!
//! While the agent works, the newest round says what it is doing; when it asks for something
//! (leave to do a thing, a question, a plan), the card says so, with the way to the agents tab
//! where that is answered. ⌘K in the card picks who it goes to. Esc puts the card away (the
//! lines stay tinted, with a button to bring it back); ✕ closes it. The agent goes on either
//! way.
//!
//! The card is drawn over the editor, placed by line (`ai_line_top`): the editor itself knows
//! nothing of it.

use super::send_to::{describe, Pick, Picker};
use super::{Chat, Msg, Who};
use crate::app::code::MarkdownViewer;
use crate::app::text_box::{self, TextBox};
use crate::app::{App, Focus, Message, Tab};
use crate::editor_view::Mark;
use iced::widget::{button, column, container, markdown, mouse_area, rich_text, row, scrollable, space, stack, text};
use iced::{Alignment, Border, Color, Element, Length, Padding, Task};
use helix_core::Rope;
use nib_editor::keymap::{Key, KeyChord};

/// Room the card wants below its lines before it goes above them instead.
const ROOM: f32 = 180.0;
/// The tallest the rounds get before they scroll.
const THREAD_MAX: f32 = 280.0;
/// Lines above and below a card's lines it remembers, to find them again.
const CONTEXT: usize = 3;

/// A line of `t` (0-based) without its line break.
fn line_of(t: &Rope, i: usize) -> String {
    t.line(i).to_string().trim_end_matches(['\n', '\r']).to_string()
}

/// Where a card's lines are, by what they say: the lines themselves, and the few around them.
/// Line numbers go stale as soon as the file changes above them (the agent's edit, the user's
/// typing, a reload from disk); the text finds them again.
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::app) struct Anchor {
    above: Vec<String>,
    body: Vec<String>,
    below: Vec<String>,
}

impl Anchor {
    /// Lines `from`–`to` (1-based) of `t`, and what is around them.
    pub fn capture(t: &Rope, (from, to): (u32, u32)) -> Self {
        let n = t.len_lines();
        let (a, b) = ((from as usize - 1).min(n.saturating_sub(1)), (to as usize).min(n));
        let lines = |r: std::ops::Range<usize>| r.map(|i| line_of(t, i)).collect();
        Self { above: lines(a.saturating_sub(CONTEXT)..a), body: lines(a..b), below: lines(b..(b + CONTEXT).min(n)) }
    }

    /// Where `block` starts in `t`, the place nearest `near` where it does (0-based).
    fn find(t: &Rope, block: &[String], near: usize) -> Option<usize> {
        let n = t.len_lines();
        if block.is_empty() || block.len() > n {
            return None;
        }
        (0..=n - block.len())
            .filter(|&s| block.iter().enumerate().all(|(k, l)| line_of(t, s + k) == *l))
            .min_by_key(|&s| s.abs_diff(near))
    }

    /// Where the lines are now in `t`, last known at `old` (1-based, both included). The same
    /// lines, nearest the old place; else (they were changed) what is between the lines that
    /// were around them; else moved as far as one of those moved; else where they were.
    pub fn locate(&self, t: &Rope, old: (u32, u32)) -> (u32, u32) {
        let (a, len) = (old.0 as usize - 1, (old.1 - old.0 + 1) as usize);
        let at = |s: usize, len: usize| (s as u32 + 1, (s + len.max(1)) as u32);
        if let Some(s) = Self::find(t, &self.body, a) {
            return at(s, len);
        }
        let above = (!self.above.is_empty()).then(|| Self::find(t, &self.above, a.saturating_sub(self.above.len()))).flatten().map(|s| s + self.above.len());
        let below = (!self.below.is_empty()).then(|| Self::find(t, &self.below, a + len)).flatten();
        match (above, below) {
            (Some(s), Some(e)) if e > s => at(s, e - s),
            (Some(s), _) => at(s, len),
            (None, Some(e)) => at(e.saturating_sub(len), len),
            _ => old,
        }
    }
}

/// Where a card's lines were found, for which text: its version and length, and the lines.
type Found = ((u64, usize), (u32, u32));

/// The card on a tab.
#[derive(Debug, Clone)]
pub(in crate::app) struct Card {
    /// The file, as a mention names it.
    pub path: String,
    /// 1-based, both included.
    pub lines: (u32, u32),
    /// Who what is asked goes to, by chat key; `None`: a new agent.
    pub chat: Option<u64>,
    pub rounds: Vec<Round>,
    pub input: TextBox,
    /// Put away (Esc): only the tint and its button show.
    pub hidden: bool,
    /// What `lines` say, to find them again when the file changes (`App::ai_card_lines`).
    pub anchor: Anchor,
    /// Where they were found last, for which text (`Document::version`, length): worked out
    /// again only when the text changes, not each frame.
    pub at: std::cell::Cell<Option<Found>>,
}

impl Card {
    fn new(path: String, lines: (u32, u32), chat: Option<u64>, t: &Rope) -> Self {
        Card { path, lines, chat, rounds: Vec::new(), input: TextBox::default(), hidden: false, anchor: Anchor::capture(t, lines), at: Default::default() }
    }
}

/// One thing asked from the card.
#[derive(Debug, Clone)]
pub(in crate::app) struct Round {
    /// The chat it went to, and the number of the turn it is there.
    pub chat: u64,
    pub turn: usize,
    /// What was asked, as typed (the turn has the mention in front).
    pub ask: String,
}

/// The replies to the user turn `turn` of `c`: what the assistant said up to the next thing the
/// user said.
fn replies(c: &Chat, turn: usize) -> impl Iterator<Item = &super::Turn> {
    c.turns.iter().skip(turn + 1).take_while(|t| t.who != Who::User).filter(|t| t.who == Who::Assistant && !t.text.trim().is_empty())
}

/// The round is the chat's latest: nothing was said to it since.
fn latest(c: &Chat, turn: usize) -> bool {
    !c.turns.iter().skip(turn + 1).any(|t| t.who == Who::User)
}

impl App {
    /// The card on the tab in front, when it is shown.
    fn ai_card_shown(&self) -> Option<&Card> {
        let tab = self.tab()?;
        self.ai.cards.get(&tab.id).filter(|c| !c.hidden && !self.ai.front)
    }

    /// Where line `line` (0-based) of `tab` starts, down from the editor's top; `None`: it is
    /// not in view.
    pub(in crate::app) fn ai_line_top(&self, tab: &Tab, line: usize) -> Option<f32> {
        // Lines past the screen are not counted (a line takes at least one row); with soft
        // wrap, the lines above take as many rows as they wrap to.
        let rows = self.rows.max(1);
        if line.checked_sub(tab.top)? >= rows {
            return None;
        }
        let row = tab.doc.screen_rows(tab.top, line);
        (row < rows).then_some(row as f32 * self.face.size * self.face.line_height)
    }

    /// Where `card`'s lines are in `tab` now (see `Anchor`).
    pub(in crate::app) fn ai_card_lines(&self, tab: &Tab, card: &Card) -> (u32, u32) {
        let t = &tab.doc.text;
        let key = (tab.doc.version(), t.len_chars());
        match card.at.get() {
            Some((k, lines)) if k == key => lines,
            _ => {
                let lines = card.anchor.locate(t, card.lines);
                card.at.set(Some((key, lines)));
                lines
            }
        }
    }

    /// The card of tab `id` caught up with its file: its lines where they are now, and what
    /// they say now (an agent may have rewritten them), to be found from there next time.
    fn ai_card_resync(&mut self, id: u64) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else { return };
        let Some(card) = self.ai.cards.get(&id) else { return };
        let lines = self.ai_card_lines(tab, card);
        let anchor = Anchor::capture(&tab.doc.text, lines);
        let card = self.ai.cards.get_mut(&id).unwrap();
        (card.lines, card.anchor) = (lines, anchor);
        card.at.set(None);
    }

    /// The text was clicked: the keyboard is the editor's again, and an open picker goes.
    pub(in crate::app) fn ai_editor_clicked(&mut self) {
        self.ai.card_focus = false;
        self.ai.send_to = None;
    }

    /// ⌘K: the card under the lines picked (it moves there, if it was elsewhere in the tab),
    /// with the keyboard in it.
    pub(super) fn ai_card_open(&mut self, p: Picker) -> Task<Message> {
        self.ai_card_resync(p.tab);
        if let Some(c) = self.ai.cards.get_mut(&p.tab) {
            // ⌘K again in the card: pick who it goes to, without the mouse.
            if !c.hidden && self.ai.card_focus {
                return self.on_card_msg(Msg::CardPick);
            }
            // On (some of) its lines: the same card, brought back.
            if c.path == p.path && p.lines.0 <= c.lines.1 && c.lines.0 <= p.lines.1 {
                c.hidden = false;
                self.ai.card_focus = true;
                return Task::none();
            }
        }
        // Other lines: a card of their own, to the same agent (or the one sent to last).
        let Some(text) = self.tabs.iter().find(|t| t.id == p.tab).map(|t| t.doc.text.clone()) else { return Task::none() };
        let chat = self.ai.cards.get(&p.tab).and_then(|c| c.chat).or(p.rows.first().copied());
        self.ai.cards.insert(p.tab, Card::new(p.path, p.lines, chat, &text));
        self.ai.card_focus = true;
        Task::none()
    }

    /// The agent picked in the card's header.
    pub(super) fn ai_card_picked(&mut self, pick: Pick) -> Task<Message> {
        let Some(card) = self.tab().map(|t| t.id).and_then(|id| self.ai.cards.get_mut(&id)) else { return Task::none() };
        match pick {
            Pick::Chat(k) => card.chat = Some(k),
            Pick::New => card.chat = None,
            Pick::Cancel => {}
        }
        self.ai.card_focus = true;
        Task::none()
    }

    pub(super) fn on_card_msg(&mut self, m: Msg) -> Task<Message> {
        let Some(id) = self.tab().map(|t| t.id) else { return Task::none() };
        match m {
            Msg::CardFocus => {
                self.ai.card_focus = true;
                self.focus = Focus::Main;
            }
            Msg::CardShow => {
                if let Some(c) = self.ai.cards.get_mut(&id) {
                    c.hidden = false;
                    self.ai.card_focus = true;
                }
            }
            Msg::CardClose => {
                self.ai.cards.remove(&id);
                self.ai.card_focus = false;
            }
            Msg::CardPick => {
                self.ai_card_resync(id);
                let Some(c) = self.ai.cards.get(&id) else { return Task::none() };
                let rows = self.ai_send_rows();
                let sel = c.chat.and_then(|k| rows.iter().position(|r| *r == k)).unwrap_or(rows.len());
                self.ai.send_to = Some(Picker { tab: id, path: c.path.clone(), lines: c.lines, rows, sel, card: true });
            }
            Msg::CardOpen => {
                let Some(key) = self.ai.cards.get(&id).and_then(|c| c.chat) else { return Task::none() };
                let Some(i) = self.ai.chats.iter().position(|c| c.key == key) else { return Task::none() };
                self.ai.card_focus = false;
                self.ai.open = true;
                self.ai.front = true;
                self.ai_select(i);
            }
            Msg::CardPasted(Some(t)) => {
                if let Some(c) = self.ai.cards.get_mut(&id) {
                    c.input.insert(&t);
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// A key for the card, while it has the keyboard; `None`: not the card's (it goes on).
    pub(in crate::app) fn ai_card_key(&mut self, chord: KeyChord, text: Option<&str>) -> Option<Task<Message>> {
        if !self.ai.card_focus || self.focus != Focus::Main || self.ai_card_shown().is_none() {
            return None;
        }
        let id = self.tab()?.id;
        let cmd = self.box_command(&chord);
        let plain = !(chord.ctrl || chord.logo || chord.alt);
        match chord.key {
            Key::Esc => {
                if let Some(c) = self.ai.cards.get_mut(&id) {
                    c.hidden = true;
                }
                self.ai.card_focus = false;
                return Some(Task::none());
            }
            Key::Enter if plain && !chord.shift => return Some(self.ai_card_send(id)),
            Key::Enter if plain => {
                self.ai.cards.get_mut(&id)?.input.insert("\n");
                return Some(Task::none());
            }
            _ => {}
        }
        // ⌘K / ⌘L work from the card too.
        if matches!(cmd, Some(nib_editor::Command::AskAgentHere | nib_editor::Command::SendToAgent)) {
            return None;
        }
        let paste = || crate::clipboard::read().map(|t| Message::Ai(Msg::CardPasted(t)));
        text_box::clip_key(&mut self.ai.cards.get_mut(&id)?.input, &chord, cmd, text, paste)
    }

    /// What is typed in the card, to its agent.
    fn ai_card_send(&mut self, id: u64) -> Task<Message> {
        // The lines as they are now: the file may have changed since it was last asked.
        self.ai_card_resync(id);
        let Some(card) = self.ai.cards.get(&id) else { return Task::none() };
        let ask = card.input.as_str().trim().to_string();
        if ask.is_empty() {
            return Task::none();
        }
        let mention = super::compose::line_mention(&card.path, card.lines);
        let known = card.chat.and_then(|k| self.ai.chats.iter().position(|c| c.key == k));
        let i = match known {
            Some(i) => i,
            None => self.ai_blank_chat(),
        };
        let key = self.ai.chats[i].key;
        let c = &self.ai.chats[i];
        if c.ask.is_some() || c.asked_plan().is_some() {
            return self.flash_info("the agent is waiting for you: answer it in the agents tab first");
        }
        let (turn, t) = self.ai_send_text(i, format!("{mention} {ask}"));
        if let Some(turn) = turn {
            self.ai_touch(key);
            if let Some(card) = self.ai.cards.get_mut(&id) {
                card.chat = Some(key);
                card.rounds.push(Round { chat: key, turn, ask });
                card.input = TextBox::default();
            }
        }
        t
    }

    /// `text` to chat `i`, as if typed in its message box and sent, without showing it or
    /// touching what is typed there. The number of the turn it made, if it went.
    fn ai_send_text(&mut self, i: usize, text: String) -> (Option<usize>, Task<Message>) {
        let (cur, thread, focus, front) = (self.ai.cur, self.ai.thread.take(), self.focus, self.ai.front);
        self.ai.cur = i;
        let c = &mut self.ai.chats[i];
        let draft = (std::mem::replace(&mut c.input, text), c.back, c.anchor.take(), std::mem::take(&mut c.images));
        c.back = 0;
        let before = c.turns.len();
        let t = self.ai_submit();
        let c = &mut self.ai.chats[i];
        let sent = (c.turns.len() > before).then(|| c.turns.len() - 1);
        (c.input, c.back, c.anchor, c.images) = draft;
        self.ai.cur = cur;
        (self.ai.thread, self.focus, self.ai.front) = (thread, focus, front);
        (sent, t)
    }

    /// Tints for the tab's card: its lines (fainter when it is put away), and the lines its
    /// agent changed in this file since it was last asked.
    pub(in crate::app) fn ai_card_marks(&self, tab: &Tab) -> Vec<Mark> {
        let Some(card) = self.ai.cards.get(&tab.id) else { return Vec::new() };
        let t = &tab.doc.text;
        let n = t.len_lines();
        let row = |line: usize, color: Color| {
            let l = line.min(n.saturating_sub(1));
            Mark { from: t.line_to_char(l), to: t.line_to_char((l + 1).min(n)), color, rows: true, strike: false }
        };
        let accent = self.theme.accent;
        let tint = Color { a: if card.hidden { 0.035 } else { 0.08 }, ..accent };
        let (from, to) = self.ai_card_lines(tab, card);
        let mut marks: Vec<Mark> = (from..=to).map(|l| row(l as usize - 1, tint)).collect();
        let (Some(round), Some(path)) = (card.rounds.last(), tab.doc.path.as_ref()) else { return marks };
        let path = path.to_string_lossy();
        let Some(c) = self.ai.chats.iter().find(|c| c.key == round.chat) else { return marks };
        let changed = Color { a: 0.22, ..self.theme.scope("string") };
        for s in c.turns.iter().skip(round.turn + 1).filter_map(|t| t.step.as_ref()) {
            let here = s.acts.iter().any(|a| a.writes() && a.path() == path);
            if let (true, Some(line)) = (here, s.done.as_ref().and_then(|d| d.line)) {
                marks.push(row(line.saturating_sub(1) as usize, changed));
            }
        }
        marks
    }

    /// The editor of `tab` with what goes over it here: the picker, the card, or the button that
    /// brings a card put away back.
    pub(in crate::app) fn ai_editor_layer<'a>(&'a self, tab: &'a Tab, editor: Element<'a, Message>) -> Element<'a, Message> {
        let picker = self.ai.send_to.as_ref().filter(|p| p.tab == tab.id && !self.ai.front);
        let card = self.ai.cards.get(&tab.id).filter(|_| !self.ai.front);
        let (from, to) = match (picker, card) {
            (Some(p), _) => p.lines,
            (None, Some(c)) => self.ai_card_lines(tab, c),
            (None, None) => return stack![editor].into(),
        };
        let (from, to) = (from as usize - 1, to as usize - 1);
        let digits = tab.doc.text.len_lines().to_string().len().max(3);
        let left = (digits + 3) as f32 * self.face.size * 0.6;
        let lh = self.face.size * self.face.line_height;
        let height = self.rows as f32 * lh;
        let over: Element<'a, Message> = match (picker, card) {
            (Some(p), _) => self.ai_picker_view(p),
            (None, Some(c)) if c.hidden => {
                // Put away: a button on its first line's right brings it back.
                let Some(y) = self.ai_line_top(tab, from) else { return stack![editor].into() };
                let name = c.chat.and_then(|k| self.ai.chats.iter().find(|x| x.key == k)).map_or("agent".to_string(), |x| describe(x).0);
                let accent = self.theme.accent;
                let b = button(text(format!("◆ {name}")).size(11).color(accent)).on_press(Message::Ai(Msg::CardShow)).padding([0, 6]).style(move |_, _| button::Style {
                    border: Border { color: Color { a: 0.5, ..accent }, width: 1.0, radius: 3.0.into() },
                    ..Default::default()
                });
                let placed = container(b).width(Length::Fill).align_x(Alignment::End).padding(Padding { top: y, right: 18.0, ..Padding::ZERO });
                return stack![editor, placed].into();
            }
            (None, Some(c)) => self.ai_card_view(tab, c),
            (None, None) => unreachable!(),
        };
        let over = mouse_area(over).on_press(Message::Ai(Msg::CardFocus));
        let below = self.ai_line_top(tab, to + 1).filter(|y| y + ROOM < height || tab.top + self.rows > tab.doc.text.len_lines());
        let placed: Element<'a, Message> = match (below, self.ai_line_top(tab, from)) {
            (Some(y), _) => container(over).padding(Padding { top: y + 2.0, left, right: 24.0, bottom: 0.0 }).into(),
            // No room under the lines: over them, its bottom on their top.
            (None, Some(y)) if y > ROOM => container(over).padding(Padding { left, right: 24.0, ..Padding::ZERO }).height(y - 2.0).align_y(Alignment::End).into(),
            // The lines are out of view: the card stays at the top.
            _ => container(over).padding(Padding { top: 4.0, left, right: 24.0, bottom: 0.0 }).into(),
        };
        stack![editor, placed].into()
    }

    fn ai_card_view<'a>(&'a self, tab: &'a Tab, card: &'a Card) -> Element<'a, Message> {
        let th = &self.theme;
        let (fg, dim, accent, panel, border) = (th.foreground, th.dim, th.accent, th.panel, th.divider);
        let chat = card.chat.and_then(|k| self.ai.chats.iter().find(|c| c.key == k));
        let (name, model) = match chat {
            Some(c) => {
                let (n, m, _) = describe(c);
                (n, m)
            }
            None => ("a new agent".to_string(), String::new()),
        };
        let small = |s: &'a str, color: Color, m: Msg| button(text(s).size(11).color(color)).on_press(Message::Ai(m)).padding([1, 6]).style(|_, _| button::Style::default());
        let who = if model.is_empty() { format!("to {name} ▾") } else { format!("to {name} · {model} ▾") };
        let chip = button(text(who).size(11).color(accent)).on_press(Message::Ai(Msg::CardPick)).padding([1, 6]).style(move |_, _| button::Style {
            border: Border { color: Color { a: 0.5, ..accent }, width: 1.0, radius: 3.0.into() },
            ..Default::default()
        });
        let mention = super::compose::line_mention(&card.path, self.ai_card_lines(tab, card));
        let mut head = row![chip, text(mention).size(11).font(crate::fonts::mono()).color(dim), space::horizontal()].spacing(8).align_y(Alignment::Center);
        if chat.is_some() {
            head = head.push(small("⤢ agents tab", dim, Msg::CardOpen));
        }
        head = head.push(small("✕", dim, Msg::CardClose));

        let mut thread = column![].spacing(6);
        for r in &card.rounds {
            thread = thread.push(row![text("›").size(13).color(accent), text(r.ask.as_str()).size(13).color(fg)].spacing(6));
            let Some(c) = self.ai.chats.iter().find(|c| c.key == r.chat) else {
                thread = thread.push(text("(the agent has ended)").size(12).color(dim));
                continue;
            };
            let mut any = false;
            for t in replies(c, r.turn) {
                any = true;
                thread = thread.push(self.ai_card_markdown(t));
            }
            if latest(c, r.turn) && c.busy {
                thread = thread.push(text(format!("● {}", super::stage::state_of(c).0)).size(12).color(dim));
            } else if !any {
                thread = thread.push(text("(no reply)").size(12).color(dim));
            }
        }
        let mut body = column![head].spacing(6);
        if !card.rounds.is_empty() {
            body = body.push(scrollable(container(thread).padding(Padding { right: 10.0, ..Padding::ZERO })).style(crate::theme::scrollbar).anchor_bottom().height(Length::Shrink));
        }
        if let Some(c) = chat.filter(|c| c.ask.is_some() || c.asked_plan().is_some()) {
            let warn = th.scope("keyword");
            body = body.push(
                row![text(format!("{} needs you", describe(c).0)).size(12).color(warn), small("answer in the agents tab", accent, Msg::CardOpen)]
                    .spacing(8)
                    .align_y(Alignment::Center),
            );
        }
        let focused = self.ai.card_focus && self.focus == Focus::Main;
        let field: Element<'a, Message> = if card.input.as_str().is_empty() && !focused {
            text(if card.rounds.is_empty() { format!("Ask {name} about these lines…") } else { "Follow up…".to_string() }).size(13).color(dim).into()
        } else {
            rich_text(card.input.spans(focused, fg, accent, th.selection)).font(self.face.font).size(13.0_f32.min(self.face.size)).width(Length::Fill).into()
        };
        let edge = if focused { accent } else { border };
        let field = container(field).padding([5, 8]).width(Length::Fill).style(move |_| container::Style { border: Border { color: edge, width: 1.0, radius: 4.0.into() }, ..Default::default() });
        let hints = row![self.hint("↵", "send"), self.hint("⇧↵", "new line"), self.hint("esc", "put away")].spacing(16);
        body = body.push(field).push(hints);
        container(body)
            .padding(8)
            .max_width(760)
            .max_height(THREAD_MAX + 140.0)
            .style(move |_| container::Style {
                background: Some(panel.into()),
                border: Border { color: Color { a: 0.6, ..accent }, width: 1.0, radius: 6.0.into() },
                shadow: iced::Shadow { color: Color { a: 0.45, ..Color::BLACK }, offset: iced::Vector::new(0.0, 3.0), blur_radius: 12.0 },
                ..Default::default()
            })
            .into()
    }

    /// A reply, as Markdown.
    fn ai_card_markdown<'a>(&'a self, t: &'a super::Turn) -> Element<'a, Message> {
        let th = &self.theme;
        let mut style = markdown::Style::from_palette(iced::Theme::Dark.palette());
        style.link_color = th.accent;
        style.inline_code_color = th.scope("string");
        style.inline_code_font = self.face.font;
        style.code_block_font = self.face.font;
        let settings = markdown::Settings::with_text_size(self.face.size.min(13.0), style);
        let viewer = MarkdownViewer { font: self.face.font, size: self.face.size, color: th.foreground, math: None, images: None, blocks: None, zoom: None, links: None, diff: None };
        markdown::view_with(t.md.items(), settings, &viewer)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::app;
    use super::super::{Session, Turn};
    use super::*;
    use helix_core::{Rope, Selection};
    use nib_editor::document::Document;
    use nib_proto::AiAgent;
    use std::path::PathBuf;

    /// A window with `/tmp/src/x.rs` open, its lines 2–3 selected, and two agents at work.
    fn window(agents: bool) -> App {
        let mut a = app();
        let mut doc = Document::new(Rope::from("a\nb\nc\nd\n"), Some(PathBuf::from("/tmp/src/x.rs")));
        doc.selection = Selection::single(2, 6);
        a.put_doc(doc, true);
        // A frame passes: the file tab coming forward has been seen.
        let _ = a.update(Message::KeyUp(Key::Esc));
        a.focus = Focus::Main;
        a.ai.front = false;
        if agents {
            let chat = |key| Chat { key, agent: Some(AiAgent::Claude), session: Session::Ready(key as u32 + 6), turns: vec![Turn::new(Who::User, "hi".into())], ..Default::default() };
            a.ai.chats = vec![chat(1), chat(2)];
            a.ai.next_key = 3;
        }
        a
    }
    fn key(a: &mut App, s: &str, text: Option<&str>) {
        let chord = KeyChord::parse(s).unwrap();
        let _ = a.update(Message::Key { chord, text: text.map(str::to_string), repeat: false });
        let _ = a.update(Message::KeyUp(chord.key));
    }
    fn type_str(a: &mut App, s: &str) {
        for c in s.chars() {
            let _ = a.update(Message::Key { chord: KeyChord::new(Key::Char(c)), text: Some(c.to_string()), repeat: false });
            let _ = a.update(Message::KeyUp(Key::Char(c)));
        }
    }

    #[test]
    fn send_to_agent_puts_the_lines_in_the_message_box_of_the_one_picked() {
        let mut a = window(true);
        key(&mut a, "mod+l", None);
        let p = a.ai.send_to.as_ref().expect("the picker is open");
        assert_eq!((p.path.as_str(), p.lines, p.rows.clone()), ("src/x.rs", (2, 3), vec![1, 2]));
        type_str(&mut a, "2");
        assert!(a.ai.send_to.is_none());
        assert_eq!(a.ai.chats[1].input, "@src/x.rs:2-3 ");
        assert!(a.ai.front && a.ai.cur == 1 && a.focus == Focus::Ai, "the agents tab, on that agent, keyboard in its box");
        // Again: the one sent to last is first, Enter picks it, and the draft grows.
        a.ai.front = false;
        a.focus = Focus::Main;
        key(&mut a, "mod+l", None);
        assert_eq!(a.ai.send_to.as_ref().unwrap().rows, vec![2, 1]);
        key(&mut a, "enter", None);
        assert_eq!(a.ai.chats[1].input, "@src/x.rs:2-3 @src/x.rs:2-3 ");
        assert!(a.ai.chats[1].turns.len() == 1, "nothing is sent");
    }

    #[test]
    fn send_to_agent_with_none_opens_a_new_one() {
        let mut a = window(false);
        key(&mut a, "mod+l", None);
        assert!(a.ai.send_to.is_none() && a.ai.front);
        assert_eq!(a.ai.input, "@src/x.rs:2-3 ");
    }

    #[test]
    fn the_card_asks_in_the_file_and_shows_only_its_own_rounds() {
        let mut a = window(true);
        a.ai.chats[0].input = "half a thought".into();
        key(&mut a, "mod+k", None);
        let tab = a.tab().unwrap().id;
        assert_eq!(a.ai.cards[&tab].chat, Some(1), "to the first agent");
        type_str(&mut a, "why?");
        key(&mut a, "enter", None);
        let c = &a.ai.chats[0];
        assert_eq!(c.turns.last().unwrap().text, "@src/x.rs:2-3 why?");
        assert_eq!(c.input, "half a thought", "what was typed in its box stays");
        assert!(!a.ai.front && a.focus == Focus::Main, "still in the file");
        let card = &a.ai.cards[&tab];
        assert_eq!((card.rounds.len(), card.rounds[0].turn, card.input.as_str()), (1, 1, ""));

        // Its reply, then something said to it in the agents tab: the card keeps to its own.
        let c = &mut a.ai.chats[0];
        c.turns.push(Turn::new(Who::Assistant, "because".into()));
        c.turns.push(Turn::new(Who::User, "elsewhere".into()));
        c.busy = false;
        let replies: Vec<&str> = replies(&a.ai.chats[0], 1).map(|t| t.text.as_str()).collect();
        assert_eq!(replies, ["because"]);
        assert!(!latest(&a.ai.chats[0], 1));

        // Esc puts it away; ⌘K on the same lines brings it back with its rounds.
        key(&mut a, "esc", None);
        assert!(a.ai.cards[&tab].hidden && !a.ai.card_focus);
        key(&mut a, "mod+k", None);
        assert!(!a.ai.cards[&tab].hidden && a.ai.cards[&tab].rounds.len() == 1);
        // ⌘K once more, in the card: its agent picker, on the agent it goes to.
        key(&mut a, "mod+k", None);
        let p = a.ai.send_to.as_ref().expect("the picker");
        assert!(p.card && p.rows[p.sel] == 1);
        type_str(&mut a, "2");
        assert_eq!(a.ai.cards[&tab].chat, Some(2));
    }

    #[test]
    fn the_picker_takes_keys_only_while_it_is_shown() {
        // The keyboard goes elsewhere (the agents tab, a terminal, a panel): it closes, and a
        // digit typed there is not a pick.
        let mut a = window(true);
        key(&mut a, "mod+l", None);
        assert!(a.ai.send_to.is_some());
        a.focus = Focus::Ai;
        type_str(&mut a, "2");
        assert!(a.ai.send_to.is_none());
        assert!(a.ai.chats.iter().all(|c| !c.input.contains("@src/x.rs")), "the 2 was typed, not a pick");

        // Another tab comes forward: likewise.
        let mut a = window(true);
        key(&mut a, "mod+l", None);
        a.put_doc(Document::new(Rope::from("x\n"), Some(PathBuf::from("/tmp/src/y.rs"))), true);
        a.focus = Focus::Main;
        type_str(&mut a, "1");
        assert!(a.ai.send_to.is_none() && a.ai.chats.iter().all(|c| !c.input.contains("@src/x.rs")));

        // A shortcut it has no use for closes it and still does its job.
        let mut a = window(true);
        key(&mut a, "mod+l", None);
        key(&mut a, "mod+shift+p", None);
        assert!(a.ai.send_to.is_none());
        assert!(a.palette.is_some(), "the command palette opened");
    }

    #[test]
    fn the_cards_lines_follow_the_file() {
        let mut a = window(true);
        key(&mut a, "mod+k", None);
        let tab = a.tab().unwrap().id;
        // A line typed above them: they are a line further down.
        let t = a.tab_mut().unwrap();
        t.doc.selection = Selection::point(0);
        t.doc.insert("new\n", nib_editor::document::EditKind::Discrete);
        let card = &a.ai.cards[&tab];
        assert_eq!(a.ai_card_lines(a.tab().unwrap(), card), (3, 4));
        // What goes out names them where they are now.
        type_str(&mut a, "why?");
        key(&mut a, "enter", None);
        assert_eq!(a.ai.chats[0].turns.last().unwrap().text, "@src/x.rs:3-4 why?");
        assert_eq!(a.ai.cards[&tab].lines, (3, 4));
    }

    #[test]
    fn an_anchor_finds_its_lines_again() {
        let t = |s: &str| Rope::from(s);
        let before = t("p\nq\nr\nbody1\nbody2\ns\nt\nu\n");
        let anchor = Anchor::capture(&before, (4, 5));
        assert_eq!(anchor.locate(&before, (4, 5)), (4, 5));
        // Lines added above: the same lines, further down.
        assert_eq!(anchor.locate(&t("x\ny\np\nq\nr\nbody1\nbody2\ns\nt\nu\n"), (4, 5)), (6, 7));
        // The lines themselves rewritten (three now): what is between the lines around them.
        assert_eq!(anchor.locate(&t("x\np\nq\nr\nnew1\nnew2\nnew3\ns\nt\nu\n"), (4, 5)), (5, 7));
        // Everything around gone too: where they were.
        assert_eq!(anchor.locate(&t("a\nb\nc\nd\ne\nf\n"), (4, 5)), (4, 5));
        // Repeated lines: the place nearest where they were.
        let twice = t("body1\nbody2\nzz\nbody1\nbody2\n");
        assert_eq!(Anchor::capture(&twice, (4, 5)).locate(&twice, (4, 5)), (4, 5));
    }

    #[test]
    fn the_card_can_start_a_new_agent() {
        let mut a = window(false);
        let claude = nib_proto::AiAgentInfo { agent: AiAgent::Claude, installed: true, signed_in: Some(true), can_install: true, models: Vec::new(), gpus: Vec::new(), ollama: None };
        a.ai.agents = Some(vec![claude]);
        key(&mut a, "mod+k", None);
        let tab = a.tab().unwrap().id;
        assert_eq!(a.ai.cards[&tab].chat, None, "nobody yet: a new agent");
        type_str(&mut a, "explain");
        key(&mut a, "enter", None);
        let card = &a.ai.cards[&tab];
        let key = card.chat.expect("the new agent");
        let c = a.ai.chats.iter().find(|c| c.key == key).unwrap();
        assert_eq!(c.turns.last().unwrap().text, "@src/x.rs:2-3 explain");
        assert!(!a.ai.front);
    }
}
