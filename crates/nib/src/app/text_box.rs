//! A text box of several lines (Shift+Enter makes them): its text, caret and selection, and the
//! keys that move and edit them, the same as in the agents' message box. What Enter, Esc and
//! the box's own keys do stays with its owner: this only edits. Positions are byte offsets into
//! the text, always on a char boundary; lines are the text's own, not where it wraps.

use iced::widget::span;
use iced::widget::text::Span;
use iced::{Background, Color, Font, Task};
use nib_editor::keymap::{Key, KeyChord};
use nib_editor::Command;

use super::ai::caret::{down, line_end, line_start, next_char, prev_char, up, word_left, word_right};
use super::line_input::{Edit, History};
use super::{App, Message};

#[derive(Debug, Clone, Default)]
pub(super) struct TextBox {
    text: String,
    caret: usize,
    /// Where the selection started; `None`: nothing selected.
    anchor: Option<usize>,
    history: History,
}

/// Two boxes are the same when they show the same text, caret and selection (history aside).
impl PartialEq for TextBox {
    fn eq(&self, other: &Self) -> bool {
        (&self.text, self.caret, self.selection()) == (&other.text, other.caret, other.selection())
    }
}

impl From<String> for TextBox {
    /// The caret at the end.
    fn from(text: String) -> Self {
        Self { caret: text.len(), text, ..Default::default() }
    }
}

impl TextBox {
    pub(super) fn as_str(&self) -> &str {
        &self.text
    }

    pub(super) fn caret(&self) -> usize {
        self.caret
    }

    /// What's selected, start to end; `None` when nothing is.
    pub(super) fn selection(&self) -> Option<(usize, usize)> {
        let (a, i) = (self.anchor?, self.caret);
        (a != i).then(|| (a.min(i), a.max(i)))
    }

    pub(super) fn selected(&self) -> Option<&str> {
        self.selection().map(|(a, b)| &self.text[a..b])
    }

    /// The caret to `i`; `extend`: the selection grows (or starts) with it, else it goes.
    pub(super) fn move_to(&mut self, i: usize, extend: bool) {
        self.history.close();
        if !extend {
            self.anchor = None;
        } else if self.anchor.is_none() {
            self.anchor = Some(self.caret);
        }
        self.caret = i.min(self.text.len());
    }

    pub(super) fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.text.len();
    }

    /// `s` pasted (or put in) at the caret, in place of what's selected; the caret ends up
    /// after it. One undo step.
    pub(super) fn insert(&mut self, s: &str) {
        self.put(&s.replace("\r\n", "\n"), false);
    }

    fn put(&mut self, s: &str, typed: bool) {
        if s.is_empty() {
            return;
        }
        let mut one = s.chars();
        let typed = match (one.next(), one.next()) {
            (Some(c), None) if typed && self.selection().is_none() => Some(c),
            _ => None,
        };
        self.history.record(&self.text, self.caret, typed);
        self.take_selection();
        self.anchor = None;
        self.text.insert_str(self.caret, s);
        self.caret += s.len();
    }

    /// Take out what's selected, if anything is (one undo step).
    pub(super) fn delete_selection(&mut self) -> bool {
        if self.selection().is_none() {
            return false;
        }
        self.history.record(&self.text, self.caret, None);
        self.take_selection()
    }

    fn take_selection(&mut self) -> bool {
        let Some((a, b)) = self.selection() else { return false };
        self.text.replace_range(a..b, "");
        self.anchor = None;
        self.caret = a;
        true
    }

    /// Take out what's between the caret and `to` (either side of it), or what's selected.
    fn delete_to(&mut self, to: usize) -> Edit {
        if self.delete_selection() {
            return Edit::Changed;
        }
        self.anchor = None;
        let (a, b) = (self.caret.min(to), self.caret.max(to));
        if a == b {
            return Edit::Moved;
        }
        self.history.record(&self.text, self.caret, None);
        self.text.replace_range(a..b, "");
        self.caret = a;
        Edit::Changed
    }

    fn restore(&mut self, to: Option<(String, usize)>) -> Edit {
        let Some((text, caret)) = to else { return Edit::Moved };
        (self.text, self.caret, self.anchor) = (text, caret, None);
        Edit::Changed
    }

    /// One key on the box: `cmd` is what the keymap makes of it (`App::box_command`). Moves
    /// (Shift: selecting), deletes, select all, undo / redo, and typed text, which goes in
    /// unless Ctrl or Cmd is held. Copy, cut and paste need the clipboard: they're the owner's.
    pub(super) fn key(&mut self, chord: &KeyChord, cmd: Option<Command>, text: Option<&str>) -> Edit {
        let (s, i) = (self.text.as_str(), self.caret);
        if let Some((to, extend)) = cmd.and_then(|c| motion(c, s, i, self.selection())) {
            self.move_to(to, extend);
            return Edit::Moved;
        }
        if let Some(to) = deletion(chord, s, i) {
            return self.delete_to(to);
        }
        match cmd {
            Some(Command::SelectAll) => {
                self.select_all();
                return Edit::Moved;
            }
            Some(Command::Undo) => {
                let back = self.history.undo(&self.text, self.caret);
                return self.restore(back);
            }
            Some(Command::Redo) => {
                let fwd = self.history.redo(&self.text, self.caret);
                return self.restore(fwd);
            }
            _ => {}
        }
        if chord.ctrl || chord.logo {
            return Edit::Ignored;
        }
        let typed: String = text.unwrap_or_default().chars().filter(|c| !c.is_control()).collect();
        if typed.is_empty() {
            return Edit::Ignored;
        }
        self.put(&typed, true);
        Edit::Changed
    }

    /// The text as spans, with the caret where it is (`focused`) and the selection on a
    /// `sel` background.
    pub(super) fn spans(&self, focused: bool, fg: Color, accent: Color, sel: Color) -> Vec<Span<'_, (), Font>> {
        spans(&self.text, self.caret, self.selection(), focused, fg, accent, sel)
    }
}

/// Where a move command takes the caret in `s` from `i`, and whether it drags the selection
/// along. With something selected (`sel`), ← / → land on its edge.
pub(super) fn motion(cmd: Command, s: &str, i: usize, sel: Option<(usize, usize)>) -> Option<(usize, bool)> {
    use Command::*;
    Some(match cmd {
        MoveLeft => (sel.map_or_else(|| prev_char(s, i), |(a, _)| a), false),
        MoveRight => (sel.map_or_else(|| next_char(s, i), |(_, b)| b), false),
        MoveUp => (up(s, i), false),
        MoveDown => (down(s, i), false),
        MoveWordLeft => (word_left(s, i), false),
        MoveWordRight => (word_right(s, i), false),
        MoveLineStart => (line_start(s, i), false),
        MoveLineEnd => (line_end(s, i), false),
        MoveDocStart => (0, false),
        MoveDocEnd => (s.len(), false),
        SelectLeft => (prev_char(s, i), true),
        SelectRight => (next_char(s, i), true),
        SelectUp => (up(s, i), true),
        SelectDown => (down(s, i), true),
        SelectWordLeft => (word_left(s, i), true),
        SelectWordRight => (word_right(s, i), true),
        SelectLineStart => (line_start(s, i), true),
        SelectLineEnd => (line_end(s, i), true),
        SelectDocStart | SelectPageUp => (0, true),
        SelectDocEnd | SelectPageDown => (s.len(), true),
        _ => return None,
    })
}

/// Where a delete key takes out text to in `s` from `i`. Cmd+Backspace: to the start of the
/// line, like a text field on macOS; Alt/Ctrl: a word, like a shell.
pub(super) fn deletion(chord: &KeyChord, s: &str, i: usize) -> Option<usize> {
    let held = chord.ctrl || chord.logo;
    match chord.key {
        Key::Backspace if chord.logo => Some(line_start(s, i)),
        Key::Backspace if held || chord.alt => Some(word_left(s, i)),
        Key::Backspace => Some(prev_char(s, i)),
        Key::Delete if chord.logo => Some(line_end(s, i)),
        Key::Delete if held || chord.alt => Some(word_right(s, i)),
        Key::Delete => Some(next_char(s, i)),
        _ => None,
    }
}

/// A key for `b` with the clipboard's too: Copy / Cut take what's selected, Paste asks for the
/// clipboard with `paste` (its answer is put in by the owner, `TextBox::insert`). `None`: not a
/// key for the box (an app-wide shortcut, say).
pub(super) fn clip_key(b: &mut TextBox, chord: &KeyChord, cmd: Option<Command>, text: Option<&str>, paste: impl FnOnce() -> Task<Message>) -> Option<Task<Message>> {
    match cmd {
        Some(Command::Paste) => Some(paste()),
        Some(c @ (Command::Copy | Command::Cut)) => {
            let Some(t) = b.selected().map(str::to_string) else { return Some(Task::none()) };
            if c == Command::Cut {
                b.delete_selection();
            }
            Some(crate::clipboard::write(t))
        }
        _ => b.key(chord, cmd, text).handled().then(Task::none),
    }
}

impl App {
    /// What the keymap makes of `chord` in a text box. Ctrl(+Shift)+←/→ on macOS isn't bound
    /// (the editor has ⌥ for words), but in a text box people reach for it the way they would
    /// elsewhere: a word.
    pub(super) fn box_command(&self, chord: &KeyChord) -> Option<Command> {
        self.keymap.lookup(chord).or_else(|| {
            let arrow = matches!(chord.key, Key::Left | Key::Right);
            (cfg!(target_os = "macos") && arrow && chord.ctrl && !chord.logo && !chord.alt)
                .then(|| self.keymap.lookup(&KeyChord { ctrl: false, alt: true, ..*chord }))
                .flatten()
        })
    }
}

/// `s` as spans, with the caret at `i` (when `focused`) and `sel` on a `sel_bg` background.
/// The caret is drawn on the text, so it stays beside its character wherever the text wraps (a
/// widget beside the text gets pushed to the right edge once it wraps). It's a stripe on the
/// left edge of the character after it, not a glyph of its own: a glyph takes a cell and pushes
/// the rest of the line over each time the caret moves.
pub(super) fn spans(s: &str, i: usize, sel: Option<(usize, usize)>, focused: bool, fg: Color, accent: Color, sel_bg: Color) -> Vec<Span<'_, (), Font>> {
    let (a, b) = sel.unwrap_or((i, i));
    let piece = |t, on: bool| {
        let p = span(t).color(fg);
        if on { p.background(sel_bg) } else { p }
    };
    let bar = |on: bool| {
        let under = if on { sel_bg } else { Color::TRANSPARENT };
        let g = iced::gradient::Linear::new(std::f32::consts::FRAC_PI_2).add_stop(0.0, accent).add_stop(0.2, accent).add_stop(0.201, under).add_stop(1.0, under);
        Background::Gradient(g.into())
    };
    let mut spans = vec![piece(&s[..a], false)];
    let mut placed = !focused;
    for (lo, hi, on) in [(a, b, true), (b, s.len(), false)] {
        let t = &s[lo..hi];
        if t.is_empty() {
            continue;
        }
        if placed || lo != i {
            spans.push(piece(t, on));
            continue;
        }
        placed = true;
        let n = next_char(t, 0);
        if &t[..n] == "\n" {
            // End of a line: nothing after it to push over, and a newline has no width to draw on.
            spans.push(span("▏").color(accent));
            spans.push(piece(t, on));
        } else {
            spans.push(piece(&t[..n], on).background(bar(on)));
            spans.push(piece(&t[n..], on));
        }
    }
    if !placed {
        // At the very end of the text.
        spans.push(span("▏").color(accent));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(b: &mut TextBox, cmd: Option<Command>, chord: &str) -> Edit {
        b.key(&KeyChord::parse(chord).unwrap(), cmd, None)
    }

    fn typed(b: &mut TextBox, s: &str) {
        for c in s.chars() {
            b.key(&KeyChord::new(Key::Char(c)), None, Some(&c.to_string()));
        }
    }

    #[test]
    fn moves_selects_and_edits_at_the_caret() {
        let mut b = TextBox::from("why a cache?\nmeasure first".to_string());
        // ⌥← twice, then type: the word lands before "measure".
        press(&mut b, Some(Command::MoveWordLeft), "alt+left");
        press(&mut b, Some(Command::MoveWordLeft), "alt+left");
        assert_eq!(b.caret(), b.as_str().find("measure").unwrap());
        typed(&mut b, "then ");
        assert_eq!(b.as_str(), "why a cache?\nthen measure first");
        // ↑ to the line above, same column; ⌘← to its start.
        press(&mut b, Some(Command::MoveUp), "up");
        assert_eq!(b.caret(), 5);
        press(&mut b, Some(Command::MoveLineStart), "cmd+left");
        assert_eq!(b.caret(), 0);
        // ⇧⌥→ selects a word; typing replaces it.
        press(&mut b, Some(Command::SelectWordRight), "alt+shift+right");
        assert_eq!(b.selected(), Some("why"));
        typed(&mut b, "is");
        assert_eq!(b.as_str(), "is a cache?\nthen measure first");
        // ← with nothing selected: one character; ⌥⌫ takes the word before the caret.
        press(&mut b, Some(Command::MoveRight), "right");
        press(&mut b, Some(Command::MoveWordRight), "alt+right");
        assert_eq!(&b.as_str()[..b.caret()], "is a");
        press(&mut b, None, "alt+backspace");
        assert_eq!(b.as_str(), "is  cache?\nthen measure first");
        // ⌘⌫ to the start of the line; ⌦ forward; a selection goes whole.
        press(&mut b, None, "cmd+backspace");
        assert_eq!((b.as_str(), b.caret()), (" cache?\nthen measure first", 0));
        press(&mut b, None, "delete");
        assert_eq!(b.as_str(), "cache?\nthen measure first");
        press(&mut b, Some(Command::SelectAll), "cmd+a");
        press(&mut b, None, "backspace");
        assert_eq!((b.as_str(), b.caret()), ("", 0));
        // Undo brings it back.
        press(&mut b, Some(Command::Undo), "cmd+z");
        assert_eq!(b.as_str(), "cache?\nthen measure first");
        // Shortcuts aren't typed.
        assert_eq!(press(&mut b, None, "cmd+k"), Edit::Ignored);
    }

    #[test]
    fn a_paste_goes_in_at_the_caret() {
        let mut b = TextBox::from("ab".to_string());
        b.move_to(1, false);
        b.insert("x\r\ny");
        assert_eq!((b.as_str(), b.caret()), ("ax\nyb", 4));
    }
}
