//! A syntax tree kept up to date off the UI thread.
//!
//! An edit only records its changes; a worker thread brings a tree up to the new text and the
//! editor swaps it in when it lands. Until then highlighting comes from the last tree, its spans
//! mapped through the changes made since (Helix highlights from the previous tree the same way).
//!
//! tree-house's `Syntax` can't be cloned, so there are two trees: the one shown and a spare. The
//! worker updates the spare (from its own text, through every change since) while the shown one
//! keeps drawing; when it lands they trade places. Edits made during a parse go into the next one.

use crate::{generate_edits, Span, Syntax};
use helix_core::{Assoc, ChangeSet, Rope};
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tree_house::Language;

/// Off the UI thread a slow parse only delays colours, so it may take longer than the UI's.
const BACKGROUND_TIMEOUT: Duration = Duration::from_secs(5);

type Waker = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Slot {
    /// `Some(None)`: the parse failed (timed out).
    done: Option<Option<Syntax>>,
    waker: Option<Waker>,
}

struct Job {
    slot: Arc<(Mutex<Slot>, Condvar)>,
    /// The text being parsed.
    target: Rope,
    /// From `target` to the current text: edits made while it parses.
    since: ChangeSet,
}

pub struct LiveSyntax {
    pub lang: Language,
    shown: Syntax,
    /// The text `shown` was parsed from.
    shown_text: Rope,
    /// From `shown_text` to `current`.
    since_shown: ChangeSet,
    /// The idle tree, its text, and the changes from that to `current`.
    spare: Option<(Syntax, Rope, ChangeSet)>,
    job: Option<Job>,
    current: Rope,
}

/// The parse could not keep up (it timed out even off the UI thread): highlighting is off.
#[derive(Debug)]
pub struct Failed;

impl LiveSyntax {
    /// Parses `text` on this thread.
    pub fn new(text: &Rope, lang: Language) -> anyhow::Result<Self> {
        let shown = Syntax::new(text, lang)?;
        Ok(Self {
            lang,
            shown,
            shown_text: text.clone(),
            since_shown: ChangeSet::new(text.slice(..)),
            spare: None,
            job: None,
            current: text.clone(),
        })
    }

    /// `changes` took the text from `old` to `new`. Starts a parse unless one is running (that
    /// one is followed by another when it lands).
    pub fn edit(&mut self, old: &Rope, new: &Rope, changes: &ChangeSet) {
        debug_assert_eq!(old.len_chars(), self.current.len_chars());
        let compose = |cs: &mut ChangeSet| *cs = std::mem::take(cs).compose(changes.clone());
        compose(&mut self.since_shown);
        if let Some((_, _, cs)) = &mut self.spare {
            compose(cs);
        }
        if let Some(job) = &mut self.job {
            compose(&mut job.since);
        }
        self.current = new.clone();
        if self.job.is_none() {
            self.start();
        }
    }

    /// Whether the shown tree is behind the text.
    pub fn stale(&self) -> bool {
        !self.since_shown.is_empty()
    }

    /// A parse is running.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn start(&mut self) {
        let slot: Arc<(Mutex<Slot>, Condvar)> = Arc::default();
        let target = self.current.clone();
        let spare = self.spare.take();
        let lang = self.lang;
        let (s, t) = (slot.clone(), target.clone());
        std::thread::Builder::new()
            .name("nib-syntax".into())
            .spawn(move || {
                let parsed = match spare {
                    Some((mut syn, old, cs)) => {
                        let edits = generate_edits(old.slice(..), &cs);
                        match syn.inner.update(t.slice(..), BACKGROUND_TIMEOUT, &edits, crate::registry()) {
                            Ok(()) => Some(syn),
                            Err(_) => Syntax::with_timeout(&t, lang, BACKGROUND_TIMEOUT).ok(),
                        }
                    }
                    None => Syntax::with_timeout(&t, lang, BACKGROUND_TIMEOUT).ok(),
                };
                let (lock, cv) = &*s;
                let waker = {
                    let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
                    slot.done = Some(parsed);
                    slot.waker.take()
                };
                cv.notify_all();
                if let Some(w) = waker {
                    w();
                }
            })
            .expect("spawn syntax thread");
        self.job = Some(Job { slot, since: ChangeSet::new(target.slice(..)), target });
    }

    /// Takes a parse that landed: it becomes the shown tree. Starts the next one if the text moved
    /// on meanwhile. `Ok(true)`: the shown tree changed.
    pub fn poll(&mut self) -> Result<bool, Failed> {
        let Some(job) = &self.job else { return Ok(false) };
        let done = job.slot.0.lock().unwrap_or_else(|e| e.into_inner()).done.take();
        let Some(parsed) = done else { return Ok(false) };
        let job = self.job.take().expect("job");
        let syn = parsed.ok_or(Failed)?;
        let old = std::mem::replace(&mut self.shown, syn);
        let old_text = std::mem::replace(&mut self.shown_text, job.target);
        let old_since = std::mem::replace(&mut self.since_shown, job.since);
        self.spare = Some((old, old_text, old_since));
        if self.stale() {
            self.start();
        }
        Ok(true)
    }

    /// Calls `f` (on the worker thread) when the running parse lands; at once if it already has.
    /// `false`, and `f` is dropped: nothing is running.
    pub fn when_parsed(&self, f: impl FnOnce() + Send + 'static) -> bool {
        let Some(job) = &self.job else { return false };
        let mut slot = job.slot.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.done.is_some() {
            drop(slot);
            f();
        } else {
            slot.waker = Some(Box::new(f));
        }
        true
    }

    /// Blocks until the shown tree matches the current text.
    pub fn wait(&mut self) -> Result<(), Failed> {
        while let Some(job) = &self.job {
            {
                let (lock, cv) = &*job.slot;
                let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
                while slot.done.is_none() {
                    slot = cv.wait(slot).unwrap_or_else(|e| e.into_inner());
                }
            }
            self.poll()?;
        }
        Ok(())
    }

    /// Highlight spans covering `bytes` of `text` (the current text). From a tree that is behind,
    /// they are computed on its text and mapped through the changes made since.
    pub fn spans(&self, text: &Rope, bytes: Range<usize>) -> Vec<Span> {
        if !self.stale() {
            return self.shown.spans(text, bytes);
        }
        let old = &self.shown_text;
        // The same stretch in the shown tree's text.
        let back = self.since_shown.invert(old);
        let mut lo = text.byte_to_char(bytes.start.min(text.len_bytes()));
        let mut hi = text.byte_to_char(bytes.end.min(text.len_bytes()));
        back.update_positions([(&mut lo, Assoc::Before), (&mut hi, Assoc::After)].into_iter());
        let (lo, hi) = (lo.min(old.len_chars()), hi.min(old.len_chars()));
        let spans = self.shown.spans(old, old.char_to_byte(lo)..old.char_to_byte(hi.max(lo)));
        // And back: each span's ends through the changes (in order, so one pass).
        let mut ends: Vec<usize> = spans.iter().flat_map(|s| [old.byte_to_char(s.bytes.start), old.byte_to_char(s.bytes.end)]).collect();
        self.since_shown.update_positions(ends.iter_mut().enumerate().map(|(i, p)| (p, if i % 2 == 0 { Assoc::After } else { Assoc::Before })));
        let mut out: Vec<Span> = Vec::with_capacity(spans.len());
        for (s, e) in spans.iter().zip(ends.chunks(2)) {
            let a = text.char_to_byte(e[0]).max(bytes.start);
            let b = text.char_to_byte(e[1]).min(bytes.end);
            let a = out.last().map_or(a, |l: &Span| a.max(l.bytes.end));
            if a < b {
                out.push(Span { bytes: a..b, scope: s.scope });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::{Selection, Transaction};

    #[test]
    fn stale_spans_follow_the_edit_and_the_parse_catches_up() {
        let src = "x=1\nfor i in 1; do echo; done\n";
        let mut rope = Rope::from(src);
        let lang = crate::registry().by_name("bash").unwrap();
        let mut live = LiveSyntax::new(&rope, lang).unwrap();
        let old = rope.clone();
        let tx = Transaction::insert(&rope, &Selection::point(2), "tidepool".into());
        tx.apply(&mut rope);
        live.edit(&old, &rope, tx.changes());
        // Not polled: the shown tree is the old one, its spans moved past the insertion.
        assert!(live.stale());
        let text = rope.to_string();
        let at = text.find("for").unwrap();
        let n = rope.len_bytes();
        let spans = live.spans(&rope, 0..n);
        let s = spans.iter().find(|s| s.bytes.contains(&at)).expect("span over `for`");
        assert!(s.scope.map(crate::scope_name).is_some_and(|n| n.starts_with("keyword")), "{spans:?}");
        assert_eq!(s.bytes, at..at + 3);
        // A window of the text maps to the same spans, clipped.
        let part = live.spans(&rope, at..at + 3);
        assert_eq!(part, vec![Span { bytes: at..at + 3, scope: s.scope }]);
        live.wait().unwrap();
        assert!(!live.stale());
        let fresh = Syntax::new(&rope, lang).unwrap();
        assert_eq!(live.spans(&rope, 0..n), fresh.spans(&rope, 0..n));
        // A second edit goes through the spare tree.
        let old = rope.clone();
        let tx = Transaction::insert(&rope, &Selection::point(0), "# ada\n".into());
        tx.apply(&mut rope);
        live.edit(&old, &rope, tx.changes());
        live.wait().unwrap();
        let n = rope.len_bytes();
        assert_eq!(live.spans(&rope, 0..n), Syntax::new(&rope, lang).unwrap().spans(&rope, 0..n));
    }
}
