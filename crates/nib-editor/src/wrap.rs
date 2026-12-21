//! Soft wrap: how a line is cut into screen rows at a width. Rows break after a space when one
//! is in reach, else mid-word; rows after the first are indented like the line (up to half the
//! width), so a wrapped paragraph or list item reads as one block.

use crate::document::{char_width, line_end};
use helix_core::RopeSlice;

/// The screen rows of one line.
#[derive(Debug, Clone, PartialEq)]
pub struct LineRows {
    /// Char index (in the document) where each row starts; the first is the line's start.
    pub starts: Vec<usize>,
    /// The visual column (from the line's start) of each row's first char.
    pub cols: Vec<usize>,
    /// Cells rows after the first are shifted right by.
    pub indent: usize,
}

impl LineRows {
    /// One row: the line unwrapped.
    fn single(start: usize) -> Self {
        LineRows { starts: vec![start], cols: vec![0], indent: 0 }
    }

    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// The row `pos` (a char of this line) is drawn on: a row's first char starts it.
    pub fn row_of(&self, pos: usize) -> usize {
        self.starts.partition_point(|&s| s <= pos).saturating_sub(1)
    }

    /// Cells from the text's left edge to visual column `vcol` on row `r`.
    pub fn x_of(&self, r: usize, vcol: usize) -> usize {
        let shift = if r > 0 { self.indent } else { 0 };
        vcol.saturating_sub(self.cols[r]) + shift
    }

    /// The visual column at cell `x` of row `r` (a cell past a row's end: its last char).
    pub fn vcol_at(&self, r: usize, x: usize) -> usize {
        let shift = if r > 0 { self.indent } else { 0 };
        let v = self.cols[r] + x.saturating_sub(shift);
        match self.cols.get(r + 1) {
            Some(&next) => v.min(next.saturating_sub(1).max(self.cols[r])),
            None => v,
        }
    }
}

/// Line `line` of `t` cut into rows `width` cells wide (`None`: not wrapped).
pub fn line_rows(t: RopeSlice, line: usize, width: Option<usize>, tab: usize) -> LineRows {
    let start = t.line_to_char(line);
    let Some(width) = width.filter(|&w| w >= 8) else { return LineRows::single(start) };
    let end = line_end(t, line);
    // Most lines fit: say so without walking them twice.
    if end - start <= width / 2 && !t.slice(start..end).chars().any(|c| c == '\t') {
        return LineRows::single(start);
    }
    let mut indent = 0;
    for c in t.slice(start..end).chars() {
        match c {
            ' ' => indent += 1,
            '\t' => indent += tab - indent % tab,
            _ => break,
        }
    }
    if indent > width / 2 {
        indent = 0;
    }
    let mut rows = LineRows { starts: vec![start], cols: vec![0], indent };
    let (mut col, mut pos) = (0usize, start);
    let mut row_col = 0usize;
    // Where the current row could break: after the last space seen in it.
    let mut brk: Option<(usize, usize)> = None;
    let mut prev_space = false;
    for c in t.slice(start..end).chars() {
        let w = if c == '\t' { tab - col % tab } else { char_width(c) };
        let room = if rows.starts.len() == 1 { width } else { width - indent };
        if prev_space && c != ' ' && c != '\t' {
            brk = Some((pos, col));
        }
        if col + w > row_col + room && col > row_col {
            let (at, at_col) = match brk.filter(|&(p, _)| p > *rows.starts.last().unwrap()) {
                Some(b) => b,
                None => (pos, col),
            };
            rows.starts.push(at);
            rows.cols.push(at_col);
            row_col = at_col;
            brk = None;
            // The rest of the row so far may still not fit when the break was far back.
            while col + w > row_col + (width - indent) && col > row_col {
                rows.starts.push(pos);
                rows.cols.push(col);
                row_col = col;
            }
        }
        prev_space = c == ' ' || c == '\t';
        col += w;
        pos += 1;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_core::Rope;

    fn rows(s: &str, width: usize) -> Vec<String> {
        let r = Rope::from(s);
        let t = r.slice(..);
        let lr = line_rows(t, 0, Some(width), 4);
        let end = line_end(t, 0);
        lr.starts.iter().enumerate().map(|(i, &a)| t.slice(a..*lr.starts.get(i + 1).unwrap_or(&end)).to_string()).collect()
    }

    #[test]
    fn breaks_after_spaces_and_indents_continuations() {
        assert_eq!(rows("The tide pool holds small crabs and anemones.", 16), ["The tide pool ", "holds small ", "crabs and ", "anemones."]);
        let r = Rope::from("  - a list item that goes on and on\n");
        let lr = line_rows(r.slice(..), 0, Some(16), 4);
        assert_eq!(lr.indent, 2);
        assert_eq!(rows("  - a list item that goes on and on", 16), ["  - a list item ", "that goes on ", "and on"]);
    }

    #[test]
    fn a_long_word_is_cut() {
        assert_eq!(rows("aaaaaaaaaaaaaaaaaaaaaaaaa", 10), ["aaaaaaaaaa", "aaaaaaaaaa", "aaaaa"]);
        assert_eq!(rows("short", 10), ["short"]);
    }

    #[test]
    fn rows_and_cells() {
        let r = Rope::from("one two three four five\nx\n");
        let lr = line_rows(r.slice(..), 0, Some(10), 4);
        assert_eq!(lr.starts, [0, 8, 14]);
        assert_eq!(lr.row_of(8), 1);
        assert_eq!(lr.row_of(7), 0);
        assert_eq!(lr.x_of(1, 10), 2);
        assert_eq!(lr.vcol_at(1, 2), 10);
        // Past a row's end: its last char, not the next row.
        assert_eq!(lr.vcol_at(0, 30), 7);
        assert_eq!(line_rows(r.slice(..), 1, Some(10), 4).count(), 1);
    }
}
