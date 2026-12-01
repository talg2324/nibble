//! One shape for a reviewed document, whatever the file: numbered lines of text with the
//! tracked changes and comment anchors inside them, the comments, the changes, and facts about
//! the file.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Docx,
    Pdf,
}

#[derive(Debug, Clone, Default)]
pub struct Doc {
    pub lines: Vec<Line>,
    pub comments: Vec<Comment>,
    pub changes: Vec<Change>,
    /// Facts about the file, in order: ("pages", "4"), ("title", "…").
    pub info: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default)]
pub struct Line {
    /// What the line is called: `42` (a .docx paragraph), `3:12` (page 3, printed line 12).
    pub label: String,
    /// The PDF page (1-based).
    pub page: Option<u32>,
    /// Not the body: `footnote 2`, `header`.
    pub part: Option<String>,
    /// A PDF line's top, in points from the top of its page.
    pub y: Option<f32>,
    pub segs: Vec<Seg>,
    /// Where the line is in the file, for writing.
    pub(crate) at: Key,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Text(String),
    /// Text a change inserts / deletes (`change` indexes `Doc::changes`). A deletion followed by
    /// an insertion of the same change is a replacement.
    Ins(usize, String),
    Del(usize, String),
    /// A change with no text of its own here (formatting, a paragraph break, a table row).
    Note(usize),
    /// Where comment `n` (indexes `Doc::comments`) starts and ends.
    Start(usize),
    End(usize),
}

#[derive(Debug, Clone, Default)]
pub struct Comment {
    /// `c3`: what the commands take.
    pub id: String,
    pub author: String,
    pub date: String,
    pub text: String,
    /// The text it is anchored to.
    pub anchor: String,
    /// Index in `Doc::lines`.
    pub line: Option<usize>,
    /// The comment this one answers (index in `Doc::comments`).
    pub parent: Option<usize>,
    pub resolved: bool,
    /// A PDF review state other than done (`Accepted`, `Rejected`, …).
    pub state: Option<String>,
    pub(crate) key: Key,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Insert,
    Delete,
    Replace,
    MoveFrom,
    MoveTo,
    Format,
    ParagraphFormat,
    /// A paragraph break inserted / deleted (deleting one joins two paragraphs).
    BreakInsert,
    BreakDelete,
    RowInsert,
    RowDelete,
}

impl ChangeKind {
    pub fn name(self) -> &'static str {
        match self {
            ChangeKind::Insert => "insert",
            ChangeKind::Delete => "delete",
            ChangeKind::Replace => "replace",
            ChangeKind::MoveFrom => "moved from",
            ChangeKind::MoveTo => "moved to",
            ChangeKind::Format => "formatting",
            ChangeKind::ParagraphFormat => "paragraph formatting",
            ChangeKind::BreakInsert => "paragraph break inserted",
            ChangeKind::BreakDelete => "paragraphs joined",
            ChangeKind::RowInsert => "table row inserted",
            ChangeKind::RowDelete => "table row deleted",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Change {
    /// `t5`: what the commands take.
    pub id: String,
    pub kind: ChangeKind,
    pub author: String,
    pub date: String,
    /// Deleted text (delete, replace, moved from).
    pub old: String,
    /// Inserted text (insert, replace, moved to); the changed text for formatting.
    pub new: String,
    pub line: Option<usize>,
    /// A PDF review state set on it (`Accepted`, `Rejected`, …).
    pub state: Option<String>,
    pub(crate) keys: Vec<Key>,
}

/// What a comment or a change is in the file, for writing.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum Key {
    #[default]
    None,
    /// A `.docx` comment's `w:id`.
    DocxComment(String),
    /// The n-th tracked-change element of a part (pre-order), and the part.
    DocxElem(String, usize),
    /// The n-th element of a part (pre-order, every element), and the part.
    DocxNode(String, usize),
    /// A PDF annotation object.
    PdfObj(u32, i32),
}

impl Doc {
    pub fn comment(&self, id: &str) -> Option<&Comment> {
        self.comments.iter().find(|c| c.id == id)
    }

    pub fn change(&self, id: &str) -> Option<&Change> {
        self.changes.iter().find(|c| c.id == id)
    }

    /// The index of the line called `label`.
    pub fn line_index(&self, label: &str) -> Option<usize> {
        self.lines.iter().position(|l| l.label == label)
    }

    /// The comment `i` belongs to: itself, or the first comment of its thread.
    pub fn root_of(&self, mut i: usize) -> usize {
        let mut guard = 0;
        while let Some(p) = self.comments[i].parent {
            i = p;
            guard += 1;
            if guard > self.comments.len() {
                break;
            }
        }
        i
    }

    /// The answers to comment `i`, in order.
    pub fn replies(&self, i: usize) -> Vec<usize> {
        (0..self.comments.len()).filter(|&j| j != i && self.comments[j].parent.is_some() && self.root_of(j) == i).collect()
    }

    /// Give comments and changes their ids (`c1`… / `t1`…) in document order, and the lines
    /// their anchors are on. Changes no segment refers to are dropped.
    pub(crate) fn finish(&mut self) {
        // Changes, ordered by where they first appear.
        let mut order: Vec<usize> = Vec::new();
        let mut at = vec![None; self.changes.len()];
        for (li, line) in self.lines.iter().enumerate() {
            for s in &line.segs {
                if let Seg::Ins(c, _) | Seg::Del(c, _) | Seg::Note(c) = s {
                    if at[*c].is_none() {
                        at[*c] = Some(li);
                        order.push(*c);
                    }
                }
            }
        }
        let mut remap = vec![usize::MAX; self.changes.len()];
        let old = std::mem::take(&mut self.changes);
        let mut seen = std::collections::HashSet::new();
        for (n, &c) in order.iter().enumerate() {
            remap[c] = n;
            let mut ch = old[c].clone();
            // Readers name changes after the file's own ids, which stay put when other changes
            // are accepted; one with none (or a clash) gets its place.
            if ch.id.is_empty() || !seen.insert(ch.id.clone()) {
                ch.id = format!("t{}x", n + 1);
                seen.insert(ch.id.clone());
            }
            ch.line = at[c];
            self.changes.push(ch);
        }
        for line in &mut self.lines {
            for s in &mut line.segs {
                if let Seg::Ins(c, _) | Seg::Del(c, _) | Seg::Note(c) = s {
                    *c = remap[*c];
                }
            }
        }
        // Comments: anchors and lines. Ids follow file order (already set by readers when the
        // file numbers them).
        let n = self.comments.len();
        let mut open: Vec<Option<String>> = vec![None; n];
        for (li, line) in self.lines.iter().enumerate() {
            for s in &line.segs {
                match s {
                    Seg::Start(c) => {
                        if self.comments[*c].line.is_none() {
                            self.comments[*c].line = Some(li);
                        }
                        open[*c] = Some(String::new());
                    }
                    Seg::End(c) => {
                        if let Some(a) = open[*c].take() {
                            if self.comments[*c].anchor.is_empty() {
                                self.comments[*c].anchor = squash(&a);
                            }
                        }
                    }
                    Seg::Text(t) | Seg::Ins(_, t) => {
                        for a in open.iter_mut().flatten() {
                            a.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
            for a in open.iter_mut().flatten() {
                a.push(' ');
            }
        }
        // A reply is shown on its thread's line.
        for i in 0..n {
            if self.comments[i].line.is_none() {
                let r = self.root_of(i);
                self.comments[i].line = self.comments[r].line;
            }
        }
    }
}

/// Runs of white space to one space, trimmed.
pub fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
