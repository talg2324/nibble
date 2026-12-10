//! A plan an agent hands over (Claude Code's `ExitPlanMode`), shown as rendered Markdown that
//! can be commented on: split into blocks (a heading, a paragraph, one item of a list, a code
//! block), each drawn on its own with a gutter to comment from, the comments under the lines
//! they are on. Used by the agents tab to approve plans, and by nibdiff beside a diff.
//!
//! Comments are on the plan's source lines (`comment`), so what goes back to the agent quotes
//! the exact text it wrote.

use super::code::{DiffMarks, Links, MarkdownViewer};
use super::comment::{self, Comment, Comments, GONE};
use super::Message;
use crate::math;
use iced::advanced::widget::{operate, operation, Id as WidgetId, Operation};
use iced::widget::{column, container, markdown, mouse_area, row, space, stack, text};
use iced::{Border, Color, Element, Length, Padding, Rectangle, Task, Vector};
use pulldown_cmark::{Event, Options, Parser, Tag};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::ops::Range;

/// One row of the plan: drawn, picked and commented on by itself.
pub struct Row {
    /// 1-based, both included.
    pub start_line: u32,
    pub end_line: u32,
    /// How deep in lists it is (0: not a list item).
    depth: usize,
    md: markdown::Content,
    /// Its math and Mermaid diagrams, typeset (`crate::math`): a diagram is one row, so it is
    /// commented on whole.
    math: math::Formulas,
    /// What became of it since the version before (`since`).
    mark: Mark,
}

/// What became of a row since the version of the plan before (`Plan::since`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mark {
    #[default]
    Same,
    /// Changed: the words put in and taken out are marked in it, where they can be (not in
    /// code blocks, tables or math).
    Words,
    /// New, all of it.
    Whole,
    /// A row of the version before that is gone, drawn where it was. Its lines are that
    /// version's, past `GONE`, so comments on it are told apart.
    Gone,
}

/// Where the words a revision put in or took out link to in a row's Markdown, so the viewer
/// draws them as marks (`DiffMarks`).
pub const ADDED: &str = "nib-plan:added";
pub const REMOVED: &str = "nib-plan:removed";

/// What became of a plan the user was asked to approve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Approved,
    /// Sent back with comments or a reply, for the agent to revise.
    Revise,
    /// Refused outright (only from outside: `nib ctl ai deny`).
    Declined,
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Outcome::Approved => "approved",
            Outcome::Revise => "sent back for a revision",
            Outcome::Declined => "declined",
        }
    }
}

pub struct Plan {
    pub text: String,
    pub rows: Vec<Row>,
    pub comments: Comments,
    /// The rows picked (↑ / ↓ move, ⇧ takes in more, a click picks one): where the pick
    /// started, and the row the cursor is on.
    pub sel: Option<(usize, usize)>,
    /// Where the arrows start from when nothing is picked: the row of the last comment filed
    /// or dropped (so ↵ is free to send the plan, and ↓ goes on from there).
    home: Option<usize>,
    /// The row the comment being written was opened from (if it has no rows of its own).
    back: Option<usize>,
    /// Drawn whole; otherwise just its title (a plan that has been answered).
    pub open: bool,
    pub outcome: Option<Outcome>,
    /// The version before it (`since`), whose rows that are gone are among `rows`.
    old: String,
}

/// What the plan's view publishes.
#[derive(Debug, Clone)]
pub enum PlanMsg {
    /// A row was clicked: picked, or (picked already) commented on.
    Row(usize),
    Save,
    Cancel,
    Remove(String),
    /// Show it whole / just its title.
    Fold,
    /// A code node of a diagram in it was clicked: its path, and its symbol (`path::symbol`).
    Node(String, Option<String>),
}

impl Plan {
    pub fn new(text: &str) -> Self {
        let rows = split(text).iter().map(|p| Row::new(text, p, 0, Mark::Same)).collect();
        Plan { text: text.to_string(), rows, comments: Comments::default(), sel: None, home: None, back: None, open: true, outcome: None, old: String::new() }
    }

    /// Mark what changed since `old`, the version of it the user saw last: the rows new or
    /// changed in this one, and the rows of that one that are gone, put back where they were.
    /// Rows are matched whole (their Markdown, whitespace aside), in order, so a row moved
    /// elsewhere counts as changed. A changed row is held against the row it rewords, word by
    /// word, and the words put in and taken out are marked in it.
    pub fn since(&mut self, old: &str) {
        // An item inserted renumbers the ones after it: their numbers are not what changed.
        let key = |md: &str, p: &Part| {
            let src = p.source(md);
            let digits = src.len() - src.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let src = match src[digits..].strip_prefix(['.', ')']) {
                Some(rest) if digits > 0 && p.depth > 0 => rest,
                _ => &src,
            };
            src.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let (old_parts, new_parts) = (split(old), split(&self.text));
        let a: Vec<String> = old_parts.iter().map(|p| key(old, p)).collect();
        let b: Vec<String> = new_parts.iter().map(|p| key(&self.text, p)).collect();
        // Longest common subsequence, from the end: `lcs[i][j]` for `a[i..]` and `b[j..]`.
        let (n, m) = (a.len(), b.len());
        let mut lcs = vec![vec![0u32; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
            }
        }
        // Between two rows kept: the old rows dropped there, and the new ones put there. A row
        // put in where one was dropped that it has most of the words of rewords it; the
        // dropped row is not shown, nor one moved elsewhere.
        let shared = |x: &str, y: &str| {
            let (x, y): (HashSet<&str>, HashSet<&str>) = (x.split(' ').collect(), y.split(' ').collect());
            (x.intersection(&y).count(), x.len().max(y.len()))
        };
        let like = |x: &str, y: &str| {
            let (both, most) = shared(x, y);
            2 * both >= most
        };
        let mut kept = vec![false; m];
        let mut rewords: Vec<Option<usize>> = vec![None; m];
        let mut dropped: Vec<(Option<usize>, usize)> = vec![];
        let (mut gone, mut put): (Vec<(Option<usize>, usize)>, Vec<usize>) = (vec![], vec![]);
        let (mut i, mut j) = (0, 0);
        loop {
            let same = i < n && j < m && a[i] == b[j];
            if same || (i == n && j == m) {
                for &k in &put {
                    rewords[k] = gone.iter().map(|&(_, o)| o).filter(|&o| like(&a[o], &b[k])).max_by_key(|&o| shared(&a[o], &b[k]).0);
                }
                dropped.extend(gone.drain(..).filter(|&(_, o)| !b.contains(&a[o]) && !put.iter().any(|&k| like(&a[o], &b[k]))));
                put.clear();
            }
            if i == n && j == m {
                break;
            }
            if same {
                kept[j] = true;
                (i, j) = (i + 1, j + 1);
            } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
                put.push(j);
                j += 1;
            } else {
                gone.push((j.checked_sub(1), i));
                i += 1;
            }
        }
        let was = |o: usize| Row::new(old, &old_parts[o], GONE, Mark::Gone);
        let mut rows: Vec<Row> = dropped.iter().filter(|(at, _)| at.is_none()).map(|&(_, o)| was(o)).collect();
        for (j, mut r) in std::mem::take(&mut self.rows).into_iter().enumerate() {
            if !kept[j] {
                let src = new_parts[j].source(&self.text);
                r.mark = match rewords[j] {
                    // Marked word by word: only its words are lit.
                    Some(o) if wordy(&src) => {
                        r.md = markdown::Content::parse(&marked(&old_parts[o].source(old), &src));
                        Mark::Words
                    }
                    // A new code block, table or diagram is not lit whole either: a bar says it changed.
                    None if wordy(&src) => Mark::Whole,
                    _ => Mark::Words,
                };
            }
            rows.push(r);
            rows.extend(dropped.iter().filter(|(at, _)| *at == Some(j)).map(|&(_, o)| was(o)));
        }
        self.rows = rows;
        self.old = old.to_string();
    }

    /// How many rows are new or changed since the version before (`since`).
    pub fn changes(&self) -> usize {
        self.rows.iter().filter(|r| matches!(r.mark, Mark::Words | Mark::Whole)).count()
    }

    /// Rows of the version before were dropped (`since`).
    pub fn has_removed(&self) -> bool {
        self.rows.iter().any(|r| r.mark == Mark::Gone)
    }


    /// Its first heading, or its first line: what it is called.
    pub fn title(&self) -> &str {
        fn line(l: &str) -> &str {
            l.trim().trim_start_matches('#').trim()
        }
        let t = self.text.lines().find(|l| l.trim_start().starts_with('#')).or_else(|| self.text.lines().find(|l| !l.trim().is_empty())).map_or("", line);
        // Shown after the word "Plan" already.
        t.strip_prefix("Plan:").map_or(t, str::trim)
    }

    /// Its title as plain text (no `code` or **bold** marks).
    pub fn title_text(&self) -> String {
        self.title().chars().filter(|c| !matches!(c, '`' | '*' | '_')).collect()
    }

    /// The lines rows `a..=b` span (either order).
    fn span(&self, a: usize, b: usize) -> Option<(u32, u32)> {
        let (a, b) = (a.min(b), a.max(b));
        Some((self.rows.get(a)?.start_line, self.rows.get(b)?.end_line))
    }

    /// The row a line is on.
    fn row_of(&self, line: u32) -> Option<usize> {
        self.rows.iter().position(|r| (r.start_line..=r.end_line).contains(&line))
    }

    pub fn update(&mut self, msg: PlanMsg) {
        match msg {
            PlanMsg::Row(i) => self.click(i),
            PlanMsg::Save => self.save(),
            PlanMsg::Cancel => self.cancel(),
            PlanMsg::Remove(id) => self.comments.remove(&id),
            PlanMsg::Fold => self.open = !self.open,
            // For whoever shows it with links (the Review tab).
            PlanMsg::Node(..) => {}
        }
    }

    /// A click on a row picks it; a click on the row picked opens its comment. One being
    /// written is filed first (dropped if it has no words).
    fn click(&mut self, i: usize) {
        if self.comments.draft.is_some() {
            self.save();
        }
        if self.sel == Some((i, i)) {
            self.enter();
        } else if i < self.rows.len() {
            self.sel = Some((i, i));
        }
    }

    /// File the comment being written (a blank one is dropped); the arrows go on from its
    /// last row.
    pub fn save(&mut self) {
        self.settle();
        let (text, old) = (&self.text, &self.old);
        self.comments.save(|s, e| lines_in(text, old, s, e));
    }

    /// Drop the comment being written; the arrows go on from its last row.
    pub fn cancel(&mut self) {
        self.settle();
        self.comments.cancel();
    }

    /// Where the arrows go on from once the comment being written is put away: its last row, so
    /// ↓ leaves it (and ↵ there doesn't open it again by surprise).
    fn settle(&mut self) {
        let end = self.comments.draft.as_ref().and_then(|d| self.row_of(d.end_line));
        self.home = end.or(self.back.take());
        self.back = None;
    }

    /// ↑ (`-1`) / ↓: move the cursor a row; `more` (⇧): take that row into the pick, or, while
    /// a comment is being written, into the comment.
    pub fn step(&mut self, by: isize, more: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let at = |i: usize| (i as isize + by).clamp(0, n as isize - 1) as usize;
        // A pick or a comment takes in rows of one version only: it stops where the rows of
        // this one meet those gone from the one before.
        let gone = |i: usize| self.rows[i].mark == Mark::Gone;
        let grow = |i: usize| Some(at(i)).filter(|&t| gone(t) == gone(i)).unwrap_or(i);
        if let Some(d) = &self.comments.draft {
            if more {
                let edge = if by < 0 { d.start_line } else { d.end_line };
                let Some((s, e)) = self.row_of(edge).and_then(|i| self.span(grow(i), grow(i))) else { return };
                self.comments.draft.as_mut().unwrap().extend(s, e);
            }
            return;
        }
        self.sel = Some(match self.sel {
            None => {
                let first = match self.home {
                    Some(h) => at(h.min(n - 1)),
                    None if by < 0 => n - 1,
                    None => 0,
                };
                (first, first)
            }
            Some((from, to)) if more => (from, grow(to)),
            Some((_, to)) => (at(to), at(to)),
        });
    }

    /// ↵ on the rows picked: open a comment on them, or the one already on that row to change
    /// it. `false`: nothing is picked.
    pub fn enter(&mut self) -> bool {
        let Some((a, b)) = self.sel else { return false };
        let Some((s, e)) = self.span(a, b) else { return false };
        let Some(id) = self.comments.list().iter().find(|c| a == b && c.start_line <= s && e <= c.end_line).map(|c| c.id.clone()) else { return self.write() };
        let (text, old) = (&self.text, &self.old);
        self.comments.edit(&id, |s, e| lines_in(text, old, s, e));
        self.back = Some(b);
        self.sel = None;
        true
    }

    /// Open a new comment on the rows picked, whatever is on them already (nibdiff, where a
    /// filed comment is answered, not changed). `false`: nothing is picked.
    pub fn write(&mut self) -> bool {
        let Some((a, b)) = self.sel else { return false };
        let Some((s, e)) = self.span(a, b) else { return false };
        self.comments.open(s, e);
        self.back = Some(b);
        self.sel = None;
        true
    }

    /// The lines of the rows picked.
    pub fn picked(&self) -> Option<(u32, u32)> {
        self.sel.and_then(|(a, b)| self.span(a, b))
    }

    /// Take the comment being written, to file it elsewhere (nibdiff: in the agent's review):
    /// its lines, their text, its words. `None`: it had no words (it is dropped), or there was
    /// none.
    pub fn take(&mut self) -> Option<(u32, u32, String, String)> {
        self.comments.draft.as_ref()?;
        self.settle();
        let d = self.comments.draft.take().filter(|d| !d.blank())?;
        Some((d.start_line, d.end_line, lines_in(&self.text, &self.old, d.start_line, d.end_line), d.body.as_str().trim().to_string()))
    }

    /// Show `list` as the filed comments (nibdiff: those of the agent's review that are on the
    /// plan), each on whole rows, so that it has a row to show under whatever lines it names.
    pub fn show(&mut self, mut list: Vec<Comment>) {
        let row = |line: u32| self.rows.iter().rev().find(|r| r.start_line <= line).or(self.rows.first());
        for c in &mut list {
            c.start_line = row(c.start_line).map_or(c.start_line, |r| r.start_line);
            c.end_line = row(c.end_line).map_or(c.end_line, |r| r.end_line);
        }
        self.comments.set(list);
    }

    /// Something would go back to the agent besides a yes: comments, or a draft with words.
    pub fn has_feedback(&self) -> bool {
        !self.comments.is_empty() || self.comments.draft.as_ref().is_some_and(|d| !d.blank())
    }

    /// What the agent is told when the plan goes back with the user's comments and `reply`
    /// (either may be missing). It says what to do with them, so the agent needs no skill.
    pub fn feedback(&self, reply: &str) -> String {
        let mut out = String::from("The user reviewed your plan and is sending it back for a revision. Don't start the work yet.\n");
        let reply = reply.trim();
        if !self.comments.is_empty() {
            out.push_str("\nTheir comments, each under the lines of your plan it is about:\n");
            for (n, c) in self.comments.list().iter().enumerate() {
                out.push_str(&format!("\n{}. On {}:\n", n + 1, c.lines()));
                const MOST: usize = 12;
                let quoted: Vec<&str> = c.anchor.lines().collect();
                for l in quoted.iter().take(MOST) {
                    out.push_str(&if l.trim().is_empty() { ">\n".to_string() } else { format!("> {l}\n") });
                }
                if quoted.len() > MOST {
                    out.push_str(&format!("> … ({} more lines)\n", quoted.len() - MOST));
                }
                out.push_str(&c.body);
                out.push('\n');
            }
        }
        if !reply.is_empty() {
            out.push_str(&format!("\nWhat they say about the plan as a whole:\n{reply}\n"));
        }
        out.push_str("\nRevise the plan so it answers every comment");
        if !reply.is_empty() {
            out.push_str(" and what they said");
        }
        out.push_str(". If they ask you to drop it, do so and say what you would do instead. If a comment is a question, answer it in the plan or in your reply. Then hand in the whole revised plan again (ExitPlanMode), not only the parts that changed.");
        out
    }

    pub fn json(&self) -> Value {
        let mut v = self.comments.json();
        v["title"] = json!(self.title());
        v["outcome"] = json!(self.outcome.map(Outcome::word));
        v["rows"] = json!(self.rows.iter().map(|r| json!([r.start_line, r.end_line])).collect::<Vec<_>>());
        v["selected"] = json!(self.picked());
        let rows = |pick: fn(Mark) -> bool| self.rows.iter().enumerate().filter(|(_, r)| pick(r.mark)).map(|(i, _)| i).collect::<Vec<_>>();
        v["changed"] = json!(rows(|m| matches!(m, Mark::Words | Mark::Whole)));
        v["reworded"] = json!(rows(|m| m == Mark::Words));
        // Rows of the version before that are gone: their lines there, and how they start.
        v["removed"] = json!(self
            .rows
            .iter()
            .filter(|r| r.mark == Mark::Gone)
            .map(|r| {
                let words = lines_in(&self.text, &self.old, r.start_line, r.end_line).split_whitespace().collect::<Vec<_>>().join(" ");
                json!({ "rows": [r.start_line - GONE, r.end_line - GONE], "text": words.chars().take(120).collect::<String>() })
            })
            .collect::<Vec<_>>());
        v
    }
}

/// The text of lines `start..=end`: of the plan, or (past `GONE`) of the version before it.
fn lines_in(text: &str, old: &str, start: u32, end: u32) -> String {
    match start.checked_sub(GONE) {
        Some(s) => lines_of(old, s, end.saturating_sub(GONE)),
        None => lines_of(text, start, end),
    }
}

fn lines_of(text: &str, start: u32, end: u32) -> String {
    text.lines().skip(start.saturating_sub(1) as usize).take((end + 1).saturating_sub(start) as usize).collect::<Vec<_>>().join("\n")
}

impl Row {
    /// Part `p` of `text`, its lines moved on by `base` (`GONE` for a version before).
    fn new(text: &str, p: &Part, base: u32, mark: Mark) -> Row {
        let src = p.source(text);
        let (md, math) = if math::maybe(&src) {
            let m = math::prepare(&src);
            (markdown::Content::parse(&m.md), m.formulas)
        } else {
            (markdown::Content::parse(&src), math::Formulas::default())
        };
        Row { start_line: p.start_line + base, end_line: p.end_line + base, depth: p.depth, md, math, mark }
    }
}

const MD: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

/// A row whose words can be marked: prose (a heading, a paragraph, a list item), not a code
/// block, a table or a row with math or a diagram in it.
fn wordy(src: &str) -> bool {
    let prose = Parser::new_ext(src, MD).find_map(|e| match e {
        Event::Start(Tag::CodeBlock(_) | Tag::Table(_) | Tag::HtmlBlock) => Some(false),
        Event::Start(_) => Some(true),
        _ => None,
    });
    prose.unwrap_or(false) && math::prepare(src).formulas.is_empty()
}

/// The words of a row's Markdown: where each is in it, and whether a mark can be put around it.
/// Inline code and a link are a word each (a link cannot be marked: links do not nest); what is
/// in a code block, a table or HTML is left out.
fn words(src: &str) -> Vec<(Range<usize>, bool)> {
    let mut out = vec![];
    let (mut skip, mut link) = (0usize, 0usize);
    for (event, r) in Parser::new_ext(src, MD).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Table(_) | Tag::HtmlBlock) => skip += 1,
            Event::End(pulldown_cmark::TagEnd::CodeBlock | pulldown_cmark::TagEnd::Table | pulldown_cmark::TagEnd::HtmlBlock) => skip = skip.saturating_sub(1),
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => {
                if skip == 0 && link == 0 {
                    out.push((r, false));
                }
                link += 1;
            }
            Event::End(pulldown_cmark::TagEnd::Link | pulldown_cmark::TagEnd::Image) => link = link.saturating_sub(1),
            Event::Code(_) if skip == 0 && link == 0 => out.push((r, true)),
            Event::Text(_) if skip == 0 && link == 0 => {
                let t = &src[r.clone()];
                let mut at = 0;
                for w in t.split_whitespace() {
                    let s = at + t[at..].find(w).unwrap_or(0);
                    out.push((r.start + s..r.start + s + w.len(), true));
                    at = s + w.len();
                }
            }
            _ => {}
        }
    }
    out
}

/// `new`, a row that rewords `old`, with the words it put in marked (a link to `ADDED`) and those
/// it took out put back where they were, marked (a link to `REMOVED`, struck through).
fn marked(old: &str, new: &str) -> String {
    let (a, b) = (words(old), words(new));
    let (wa, wb): (Vec<&str>, Vec<&str>) = (a.iter().map(|(r, _)| &old[r.clone()]).collect(), b.iter().map(|(r, _)| &new[r.clone()]).collect());
    let (n, m) = (wa.len(), wb.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if wa[i] == wb[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    // What goes in where: (offset in `new`, order at that offset, text). At one offset a mark
    // closes first, then the words taken out are put back, then a mark opens.
    let mut edits: Vec<(usize, u8, String)> = vec![];
    // Between two words kept: the words taken out there (of `old`) and put in (of `new`), and
    // the first word of `new` after the last one kept.
    let mut gap = |taken: &[usize], put: &[usize], start: usize| {
        if let (Some(&first), Some(&last)) = (taken.first(), taken.last()) {
            // As they were written, but with no links in them: links do not nest.
            let mut words = String::new();
            for i in first..=last {
                let (r, _) = &a[i];
                if i > first && !old[a[i - 1].0.end..r.start].is_empty() {
                    words.push(' ');
                }
                let w = &old[r.clone()];
                if w.starts_with('`') { words.push_str(w) } else { words.push_str(&w.replace('[', "\\[").replace(']', "\\]")) }
            }
            let mark = format!("[~~{words}~~]({REMOVED})");
            match start.checked_sub(1) {
                Some(k) => edits.push((b[k].0.end, 1, format!(" {mark}"))),
                None => edits.push((b.first().map_or(new.len(), |w| w.0.start), 1, format!("{mark} "))),
            }
        }
        // One mark around each run of words put in that are only spaces apart.
        let mut run: Option<Range<usize>> = None;
        let close = |run: Option<Range<usize>>, edits: &mut Vec<(usize, u8, String)>| {
            if let Some(r) = run {
                edits.extend([(r.start, 2, "[".to_string()), (r.end, 0, format!("]({ADDED})"))]);
            }
        };
        for &k in put {
            let (r, ok) = &b[k];
            if !ok {
                close(run.take(), &mut edits);
                continue;
            }
            run = match run.take() {
                Some(o) if new[o.end..r.start].trim().is_empty() => Some(o.start..r.end),
                o => {
                    close(o, &mut edits);
                    Some(r.clone())
                }
            };
        }
        close(run, &mut edits);
    };
    let (mut taken, mut put): (Vec<usize>, Vec<usize>) = (vec![], vec![]);
    let (mut i, mut j, mut start) = (0, 0, 0);
    while i < n || j < m {
        if i < n && j < m && wa[i] == wb[j] {
            gap(&taken, &put, start);
            (taken, put) = (vec![], vec![]);
            (i, j) = (i + 1, j + 1);
            start = j;
        } else if j < m && (i == n || lcs[i][j + 1] >= lcs[i + 1][j]) {
            put.push(j);
            j += 1;
        } else {
            taken.push(i);
            i += 1;
        }
    }
    gap(&taken, &put, start);
    edits.sort_by_key(|(at, order, _)| (*at, *order));
    let mut out = String::with_capacity(new.len() + edits.len() * 20);
    let mut from = 0;
    for (at, _, s) in edits {
        out.push_str(&new[from..at]);
        out.push_str(&s);
        from = at;
    }
    out.push_str(&new[from..]);
    out
}

/// Where a row is in the plan's source.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub range: Range<usize>,
    pub start_line: u32,
    pub end_line: u32,
    /// How deep in lists (0: not a list item).
    pub depth: usize,
}

impl Part {
    /// Its Markdown on its own: a list item's later lines lose the indent it has in the plan.
    fn source(&self, md: &str) -> String {
        let col = self.range.start - md[..self.range.start].rfind('\n').map_or(0, |i| i + 1);
        let mut lines = md[self.range.clone()].lines();
        let mut out = lines.next().unwrap_or_default().to_string();
        for l in lines {
            let strip = l.len() - l.trim_start_matches(' ').len();
            out.push('\n');
            out.push_str(&l[strip.min(col)..]);
        }
        out
    }
}

/// The plan's rows: each top-level block (heading, paragraph, code block, table, quote), and
/// each item of a list at any depth (without the items nested in it, which are rows of their
/// own).
pub fn split(md: &str) -> Vec<Part> {
    enum Frame {
        List,
        /// A list item, and its row.
        Item(usize),
        Other,
    }
    let line_at = |byte: usize| md[..byte].matches('\n').count() as u32 + 1;
    // Leave out the blank lines that end some of them.
    let part = |r: Range<usize>, depth: usize| {
        let end = r.start + md[r.clone()].trim_end().len();
        (end > r.start).then(|| Part { range: r.start..end, start_line: line_at(r.start), end_line: line_at(end - 1), depth })
    };
    let mut out: Vec<Part> = vec![];
    let mut stack: Vec<Frame> = vec![];
    for (event, r) in Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                let in_lists = stack.iter().all(|f| !matches!(f, Frame::Other));
                let frame = match (&tag, stack.last()) {
                    (Tag::List(_), None) => Frame::List,
                    (_, None) => {
                        out.extend(part(r, 0));
                        Frame::Other
                    }
                    (Tag::Item, Some(Frame::List)) if in_lists => {
                        let depth = stack.iter().filter(|f| matches!(f, Frame::List)).count();
                        match part(r, depth) {
                            Some(p) => {
                                out.push(p);
                                Frame::Item(out.len() - 1)
                            }
                            None => Frame::Other,
                        }
                    }
                    // A list inside an item: the item's row ends where it starts.
                    (Tag::List(_), Some(Frame::Item(i))) => {
                        let i = *i;
                        let start = out[i].range.start;
                        if r.start > start && r.start < out[i].range.end {
                            if let Some(p) = part(start..r.start, out[i].depth) {
                                out[i] = p;
                            }
                        }
                        Frame::List
                    }
                    _ => Frame::Other,
                };
                stack.push(frame);
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Rule | Event::Html(_) if stack.is_empty() => out.extend(part(r, 0)),
            _ => {}
        }
    }
    out
}

/// How the plan is drawn.
pub struct Look {
    pub comment: comment::view::Look,
    pub markdown: markdown::Settings,
    /// For code blocks (prose is in `markdown`'s faces).
    pub mono: iced::Font,
    /// Rows picked, or in the comment being written.
    pub lit: Color,
    /// Rows changed since the version before: their bar, the tint on new ones, the mark behind
    /// the words put in.
    pub changed: Color,
    /// How long the mouse rests on a diagram before it is shown bigger.
    pub zoom: std::time::Duration,
    /// The frame on a diagram's node that can be clicked.
    pub accent: Color,
    /// What the plan is drawn on: laid over a row gone from the version before, to fade it.
    pub veil: Color,
}

impl Look {
    /// In the theme's colours: prose in the UI face, code in `mono`, at `size` (≤ 14 reads best).
    pub fn of(th: &crate::theme::Theme, mono: iced::Font, size: f32, zoom: std::time::Duration) -> Look {
        let mut style = markdown::Style::from_palette(iced::Theme::Dark.palette());
        style.link_color = th.accent;
        style.inline_code_color = th.scope("string");
        style.inline_code_font = mono;
        style.code_block_font = mono;
        Look {
            comment: comment::view::Look { fg: th.foreground, dim: th.dim, accent: th.accent, divider: th.divider, selection: th.selection, size: size - 1.0 },
            markdown: markdown::Settings::with_text_size(size, style),
            mono,
            lit: Color { a: 0.35, ..th.selection },
            changed: th.warn,
            zoom,
            accent: th.accent,
            // The plan's card: the panel colour at a third, over the background.
            veil: Color { r: th.background.r * 0.65 + th.panel.r * 0.35, g: th.background.g * 0.65 + th.panel.g * 0.35, b: th.background.b * 0.65 + th.panel.b * 0.35, a: 1.0 },
        }
    }
}

/// The files with changes, and what a click on a diagram's node naming one of them sends.
pub type NodeLinks<'a> = (&'a HashSet<String>, fn(String, Option<String>) -> Message);

/// The plan, row by row, with its comments under the lines they are on. `live`: it can be
/// picked from and commented on (otherwise the comments show as they were sent). `on`: wraps
/// what it publishes. `links`: the files with changes, whose nodes in its diagrams can be
/// clicked, and what a click sends (`None`: none can).
pub fn view<'a>(plan: &'a Plan, look: &Look, live: bool, on: impl Fn(PlanMsg) -> Message + Copy + 'a, links: Option<NodeLinks<'a>>) -> Element<'a, Message> {
    let c = look.comment;
    let draft = plan.comments.draft.as_ref().filter(|_| live);
    let sel = plan.sel.filter(|_| live).map(|(a, b)| (a.min(b), a.max(b)));
    let mut col = column![];
    let mut last_item = false;
    for (i, r) in plan.rows.iter().enumerate() {
        let in_draft = draft.is_some_and(|d| d.start_line <= r.start_line && r.end_line <= d.end_line);
        let picked = sel.is_some_and(|(a, z)| (a..=z).contains(&i));
        let commented = plan.comments.covers(r.start_line);
        // The gutter: a bar on the rows picked, a thinner one where comments are, a yellow one
        // on rows changed since the version before, a dim one on rows gone from it.
        let (mark, color) = match r.mark {
            _ if picked || in_draft => ("▌", c.accent),
            _ if commented => ("▏", Color { a: 0.7, ..c.accent }),
            Mark::Words | Mark::Whole => ("▌", look.changed),
            Mark::Gone => ("▌", Color { a: 0.5, ..c.dim }),
            Mark::Same => ("", c.dim),
        };
        let gutter = container(text(mark).size(c.size + 3.0).color(color)).width(Length::Fixed(14.0));
        let links = links.map(|(paths, on)| Links { paths, on, accent: look.accent });
        let gone = r.mark == Mark::Gone;
        // A row gone is faded whole (below), so its words are only struck.
        let removed = if gone { c.fg } else { Color { a: 0.45, ..c.fg } };
        let diff = Some(DiffMarks { added: Color { a: 0.3, ..look.changed }, removed, gone });
        let viewer = MarkdownViewer { font: look.mono, size: c.size + 1.0, color: c.fg, math: Some(&r.math), images: None, blocks: None, zoom: Some(look.zoom), links, diff };
        let body = container(markdown::view_with(r.md.items(), look.markdown, &viewer)).padding(Padding { left: r.depth.saturating_sub(1) as f32 * 22.0, ..Padding::ZERO }).width(Length::Fill);
        // Faded whole, code blocks and diagrams too: a veil in the colour behind it.
        let veil = look.veil;
        let body: Element<'a, Message> = if gone {
            stack![body, container(space()).width(Length::Fill).height(Length::Fill).style(move |_| container::Style { background: Some(Color { a: 0.55, ..veil }.into()), ..Default::default() })].into()
        } else {
            body.into()
        };
        let tint = if picked || in_draft {
            Some(look.lit)
        } else {
            (r.mark == Mark::Whole).then_some(Color { a: 0.14, ..look.changed })
        };
        // Items of one list sit close together; anything else gets room above it.
        let item = r.depth > 0;
        let above = if i == 0 { 0.0 } else if item && last_item { 1.0 } else { c.size * 0.6 };
        last_item = item;
        let block = container(row![gutter, body].spacing(4))
            .padding([1, 0])
            .width(Length::Fill)
            .style(move |_| container::Style { background: tint.map(Into::into), border: Border { radius: 3.0.into(), ..Default::default() }, ..Default::default() });
        let block: Element<'a, Message> = if live { mouse_area(block).on_press(on(PlanMsg::Row(i))).into() } else { block.into() };
        let block = container(block).padding(Padding { top: above, ..Padding::ZERO });
        // Named while live, so the keys can scroll it into view (`reveal`).
        col = col.push(if live { block.id(row_id(i)) } else { block });
        // What is said about it, under its last line.
        let indent = |e: Element<'a, Message>| -> Element<'a, Message> { container(e).padding(Padding { left: 18.0 + r.depth.saturating_sub(1) as f32 * 22.0, top: 4.0, bottom: 4.0, right: 0.0 }).into() };
        for cm in plan.comments.ending_at(r.end_line) {
            let remove = live.then(|| on(PlanMsg::Remove(cm.id.clone())));
            col = col.push(indent(comment::view::thread(cm, c, None, remove)));
            last_item = false;
        }
        if let Some(d) = draft.filter(|d| d.end_line == r.end_line) {
            col = col.push(container(indent(comment::view::draft(d, c, on(PlanMsg::Save), on(PlanMsg::Cancel)))).id(DRAFT_ID));
            last_item = false;
        }
    }
    col.into()
}

/// The name of a live plan's row `i` on screen.
fn row_id(i: usize) -> WidgetId {
    WidgetId::from(format!("plan-row-{i}"))
}

/// The name of the comment being written on a live plan.
const DRAFT_ID: &str = "plan-draft";

/// Scroll `scroll` (the scrollable the live plan is drawn in; `bottom`: anchored to its bottom)
/// just far enough that the comment being written, or else the row the cursor is on, is in
/// view. Nothing moves if it is in view already.
pub fn reveal(plan: &Plan, scroll: &'static str, bottom: bool) -> Task<Message> {
    let target = match (&plan.comments.draft, plan.sel) {
        (Some(_), _) => WidgetId::from(DRAFT_ID),
        (None, Some((_, at))) => row_id(at),
        (None, None) => return Task::none(),
    };
    operate(Measure { scroll: WidgetId::from(scroll), target, bottom, view: None, found: None })
}

/// Room left above or below what is revealed.
const MARGIN: f32 = 24.0;

/// First pass of `reveal`: where the scrollable is scrolled to, and where the target is in it.
struct Measure {
    scroll: WidgetId,
    target: WidgetId,
    bottom: bool,
    /// The scrollable's viewport and content, and how far down it is scrolled.
    view: Option<(Rectangle, Rectangle, f32)>,
    found: Option<Rectangle>,
}

impl<T: 'static> Operation<T> for Measure {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&WidgetId>, bounds: Rectangle) {
        if id == Some(&self.target) {
            self.found = Some(bounds);
        }
    }

    fn scrollable(&mut self, id: Option<&WidgetId>, bounds: Rectangle, content: Rectangle, translation: Vector, _state: &mut dyn operation::Scrollable) {
        if id == Some(&self.scroll) {
            self.view = Some((bounds, content, translation.y));
        }
    }

    fn finish(&self) -> operation::Outcome<T> {
        let (Some((view, content, at)), Some(t)) = (self.view, self.found) else { return operation::Outcome::None };
        let Some(y) = scrolled_to(view.height, content.height, at, t.y - content.y, t.height) else { return operation::Outcome::None };
        // Anchored to the bottom, offsets count up from the end.
        let y = if self.bottom { (content.height - view.height).max(0.0) - y } else { y };
        operation::Outcome::Chain(Box::new(ScrollTo { scroll: self.scroll.clone(), y }))
    }
}

/// How far down (from the top) to scroll a viewport `view` high over content `content` high,
/// scrolled to `at` now, so that what spans `top..top + height` in it is in view with a margin:
/// its top first, when it is higher than the viewport. `None`: it is in view already.
fn scrolled_to(view: f32, content: f32, at: f32, top: f32, height: f32) -> Option<f32> {
    let (top, end) = (top - MARGIN, top + height + MARGIN);
    let y = if top < at {
        top
    } else if end > at + view {
        (end - view).min(top)
    } else {
        return None;
    };
    Some(y.clamp(0.0, (content - view).max(0.0)))
}

/// Second pass of `reveal`: scroll there.
struct ScrollTo {
    scroll: WidgetId,
    y: f32,
}

impl<T> Operation<T> for ScrollTo {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn scrollable(&mut self, id: Option<&WidgetId>, _bounds: Rectangle, _content: Rectangle, _translation: Vector, state: &mut dyn operation::Scrollable) {
        if id == Some(&self.scroll) {
            state.scroll_to(operation::scrollable::AbsoluteOffset { x: None, y: Some(self.y) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAN: &str = "# Cache the fetches\n\nWhy: it is slow.\nVery slow.\n\n1. Add a cache\n   with a size cap\n   - keyed by URL\n2. Use it in `fetch()`\n\n```rust\nlet x = 1;\n```\n";

    #[test]
    fn reveal_scrolls_only_as_far_as_the_row_needs() {
        // A 100-high view over 1000, at the top: a row in view stays put.
        assert_eq!(scrolled_to(100.0, 1000.0, 0.0, 30.0, 20.0), None);
        // One below the bottom: scrolled until it (and the margin) shows at the bottom.
        assert_eq!(scrolled_to(100.0, 1000.0, 0.0, 150.0, 20.0), Some(150.0 + 20.0 + MARGIN - 100.0));
        // One above the top: scrolled until it shows at the top.
        assert_eq!(scrolled_to(100.0, 1000.0, 500.0, 400.0, 20.0), Some(400.0 - MARGIN));
        // Taller than the view: its top shows.
        assert_eq!(scrolled_to(100.0, 1000.0, 0.0, 300.0, 400.0), Some(300.0 - MARGIN));
        // Never past either end.
        assert_eq!(scrolled_to(100.0, 1000.0, 500.0, 5.0, 20.0), Some(0.0));
        assert_eq!(scrolled_to(100.0, 1000.0, 0.0, 990.0, 10.0), Some(900.0));
    }

    #[test]
    fn rows_are_blocks_and_every_list_item() {
        let parts = split(PLAN);
        let lines: Vec<(u32, u32, usize)> = parts.iter().map(|p| (p.start_line, p.end_line, p.depth)).collect();
        assert_eq!(lines, [(1, 1, 0), (3, 4, 0), (6, 7, 1), (8, 8, 2), (9, 9, 1), (11, 13, 0)], "a nested item is a row of its own");
        assert_eq!(parts[2].source(PLAN), "1. Add a cache\n   with a size cap", "without its nested list");
        assert_eq!(parts[3].source(PLAN), "- keyed by URL", "a nested item loses the indent it has in the plan");
        let deep = "- a\n  - b\n    more of b\n";
        assert_eq!(split(deep)[1].source(deep), "- b\n  more of b", "its later lines keep only their indent past the marker");
        assert_eq!(Plan::new(PLAN).title(), "Cache the fetches");
    }

    #[test]
    fn a_mermaid_block_is_one_row_drawn_as_a_diagram() {
        let p = Plan::new("# Map\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\nThen $x$.\n");
        assert_eq!(p.rows.len(), 3, "the diagram is one row");
        let diagrams: Vec<bool> = p.rows[1].math.values().map(|f| f.diagram).collect();
        assert_eq!(diagrams, [true]);
        assert!(p.rows[0].math.is_empty());
        assert_eq!(p.rows[2].math.len(), 1, "math in a row is typeset too");
    }

    #[test]
    fn arrows_pick_rows_and_enter_toggles_a_comment() {
        let mut p = Plan::new(PLAN);
        assert!(!p.enter(), "nothing picked: ↵ is not a comment");
        p.step(1, false);
        p.step(1, false);
        p.step(1, true);
        assert_eq!(p.sel, Some((1, 2)), "⇧↓ takes the next row in");
        assert!(p.enter());
        let d = p.comments.draft.as_mut().unwrap();
        assert_eq!((d.start_line, d.end_line), (3, 7));
        d.insert("why not memoize?");
        p.step(1, true);
        assert_eq!(p.comments.draft.as_ref().map(|d| d.end_line), Some(8), "⇧↓ while writing stretches the comment");
        p.save();
        assert_eq!(p.sel, None, "filed: ↵ is free to send the plan");
        p.step(1, false);
        assert_eq!(p.sel, Some((4, 4)), "↓ leaves the comment: it covers rows 1-3 now");
        let f = p.feedback("Looks fine otherwise.");
        assert!(f.contains("On lines 3–8:\n> Why: it is slow.\n> Very slow.\n>\n> 1. Add a cache"), "{f}");
        assert!(f.contains("why not memoize?") && f.contains("Looks fine otherwise.") && f.contains("ExitPlanMode"));
        // ↵ on a commented row opens that comment again; emptied, it is gone.
        p.step(-1, false);
        p.step(-1, false);
        p.enter();
        assert_eq!(p.comments.draft.as_ref().map(|d| d.body.as_str()), Some("why not memoize?"));
        p.comments.draft.as_mut().unwrap().body = Default::default();
        p.save();
        assert!(p.comments.is_empty());
        // A click picks; a second click on it opens a comment.
        p.update(PlanMsg::Row(4));
        assert_eq!(p.sel, Some((4, 4)));
        p.update(PlanMsg::Row(4));
        assert!(p.comments.draft.is_some());
    }

    #[test]
    fn a_revised_plan_marks_what_changed_since_the_last_version() {
        let mut p = Plan::new(PLAN);
        p.since(PLAN);
        assert_eq!((p.changes(), p.has_removed()), (0, false), "the same plan: nothing changed");
        // Reworded one item, added one, dropped the code block, reflowed a paragraph.
        let new = "# Cache the fetches\n\nWhy: it is slow.  Very\nslow.\n\n1. Add a cache\n   with no size cap\n   - keyed by URL\n2. Use it in `fetch()`\n3. Test it\n";
        let mut p = Plan::new(new);
        p.since(PLAN);
        let marks: Vec<Mark> = p.rows.iter().map(|r| r.mark).collect();
        use Mark::*;
        assert_eq!(marks, [Same, Same, Words, Same, Same, Whole, Gone], "whitespace is not a change; the dropped block is back where it was");
        assert_eq!(p.json()["changed"], json!([2, 5]));
        assert_eq!(p.json()["reworded"], json!([2]), "the reworded item is marked word by word; the new one whole");
        assert_eq!(p.json()["removed"], json!([{ "rows": [11, 13], "text": "```rust let x = 1; ```" }]));
        // An item put in renumbers those after it: they are not changed.
        let mut p = Plan::new("1. a\n2. new\n3. b\n");
        p.since("1. a\n2. b\n");
        assert_eq!(p.json()["changed"], json!([1]));
        // Rows moved: whichever order is kept, the one that moved is marked.
        let mut p = Plan::new("- b\n- a\n");
        p.since("- a\n- b\n");
        assert_eq!((p.changes(), p.has_removed()), (1, false), "moved is changed, not removed");
        // A row replaced by one about something else: new, and the old one back as gone.
        let mut p = Plan::new("x\n\nnew words here\n\nz\n");
        p.since("x\n\nold text there\n\nz\n");
        assert_eq!(p.rows.iter().map(|r| r.mark).collect::<Vec<_>>(), [Same, Whole, Gone, Same]);
        // A first row dropped goes before everything.
        let mut p = Plan::new("b\n");
        p.since("a\n\nb\n");
        assert_eq!(p.rows.iter().map(|r| r.mark).collect::<Vec<_>>(), [Gone, Same]);
        // A new diagram is not lit whole: only its bar says it is new.
        let mut p = Plan::new("x\n\n```mermaid\nflowchart LR\n  A --> B\n```\n");
        p.since("x\n");
        assert_eq!(p.rows.iter().map(|r| r.mark).collect::<Vec<_>>(), [Same, Words]);
    }

    #[test]
    fn a_reworded_row_marks_only_the_words_put_in_and_taken_out() {
        let (put, took) = (|w: &str| format!("[{w}]({ADDED})"), |w: &str| format!("[~~{w}~~]({REMOVED})"));
        assert_eq!(marked("1. Add a cache\nwith a size cap", "1. Add a cache\nwith no size cap"), format!("1. Add a cache\nwith {} {} size cap", took("a"), put("no")));
        // In bold, beside inline code and links: the marks never split them.
        assert_eq!(marked("**Sign-off** with 6 comments", "**Sign-off** with 6 threads"), format!("**Sign-off** with 6 {} {}", took("comments"), put("threads")));
        assert_eq!(
            marked("Use `fetch()` and [docs](http://x) now", "Use `get()` and [docs](http://x) later"),
            format!("Use {} {} and [docs](http://x) {} {}", took("`fetch()`"), put("`get()`"), took("now"), put("later"))
        );
        // Words put in side by side are one mark; words taken out first go before the rest.
        assert_eq!(marked("a b", "a x y b"), format!("a {} b", put("x y")));
        assert_eq!(marked("old a", "a"), format!("{} a", took("old")));
        // A link taken out is put back as its text, not as a link inside the mark.
        assert_eq!(marked("see [docs](http://x) here", "see here"), format!("see {} here", took("\\[docs\\](http://x)")));
        assert!(wordy("- an item") && wordy("## A heading") && !wordy("```rust\nx\n```") && !wordy("| a |\n|---|\n| b |") && !wordy("so $x^2$ it is"));
    }

    #[test]
    fn a_row_gone_from_the_version_before_can_be_commented_on() {
        let mut p = Plan::new("x\n\nnew words here\n\nz\n");
        p.since("x\n\nold text there\n\nz\n");
        // ⇧↓ from the new row stops at the gone one; plain ↓ goes onto it.
        p.update(PlanMsg::Row(1));
        p.step(1, true);
        assert_eq!(p.sel, Some((1, 1)), "a pick holds rows of one version only");
        p.step(1, false);
        assert_eq!(p.sel, Some((2, 2)));
        assert!(p.write());
        p.comments.draft.as_mut().unwrap().insert("keep this");
        p.save();
        let c = &p.comments.list()[0];
        assert_eq!((c.anchor.as_str(), c.lines()), ("old text there", "lines you removed (line 3 of your previous version)".to_string()));
        assert!(p.feedback("").contains("On lines you removed (line 3 of your previous version):\n> old text there\nkeep this\n"));
        // It shows under the gone row, not under line 3 of this version.
        assert!(p.comments.ending_at(3).next().is_none() && p.comments.ending_at(GONE + 3).next().is_some());
    }

    #[test]
    fn comments_kept_elsewhere_are_taken_out_and_shown_on_whole_rows() {
        let mut p = Plan::new(PLAN);
        assert_eq!(p.take(), None);
        p.update(PlanMsg::Row(1));
        assert_eq!(p.picked(), Some((3, 4)));
        assert!(p.write());
        assert_eq!(p.take(), None, "no words: dropped");
        p.step(0, false);
        assert_eq!(p.sel, Some((1, 1)), "the row it was on is picked again");
        p.write();
        p.comments.draft.as_mut().unwrap().insert(" how slow? ");
        assert_eq!(p.take(), Some((3, 4, "Why: it is slow.\nVery slow.".to_string(), "how slow?".to_string())));
        assert!(p.comments.is_empty() && p.comments.draft.is_none(), "filed by whoever took it");
        // Line 3 alone, and a line between two rows: each shows under a whole row.
        let c = |id: &str, a: u32, b: u32| Comment { id: id.into(), start_line: a, end_line: b, anchor: String::new(), body: "x".into(), author: "user".into(), resolved: false, drifted: false, replies: vec![] };
        p.show(vec![c("c2", 10, 10), c("c1", 3, 3)]);
        let shown: Vec<(&str, u32, u32)> = p.comments.list().iter().map(|c| (c.id.as_str(), c.start_line, c.end_line)).collect();
        assert_eq!(shown, [("c1", 3, 4), ("c2", 9, 9)]);
        // On a commented row a new comment is written: the one there is not opened.
        p.update(PlanMsg::Row(1));
        p.write();
        assert_eq!((p.comments.len(), p.comments.draft.as_ref().map(|d| d.body.as_str())), (2, Some("")));
    }
}
