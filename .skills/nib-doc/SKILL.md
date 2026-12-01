---
name: nib-doc
description: Read and answer a Word document (.docx) or a PDF that a reviewer sent back — its text by line number with tracked changes and comments in CriticMarkup, the list of comments (threads, replies, resolved), the list of tracked changes (insertions, deletions, replacements, formatting; in a PDF the strike-outs, carets and highlights) — and reply to a comment, resolve a thread, add a comment, accept or reject a change, with `nib-doc`. Use whenever a .docx or .pdf comes back with comments or track changes, when the user asks what a reviewer said or changed, or to carry review feedback into the source a document was made from (Typst, LaTeX, Markdown). Use instead of unzipping a .docx, pandoc, python-docx, pdftotext or a PDF library.
---

# Word and PDF documents a reviewer sent back

`nib-doc` reads a `.docx` or a `.pdf` as numbered lines of text, with what the reviewer did
inside them, and writes the few things a review needs back. It is on your PATH inside an agent
nib started. Read-only commands print text; writes print one line saying what was done.

## Lines

- **.docx**: one line per paragraph (`42`). A table row is one line, cells split by ` | `.
  Footnotes, endnotes, headers and footers come after the body, marked `[footnote 2]`.
- **PDF**: the printed lines, `PAGE:LINE` (`3:12` = page 3, line 12), as the reviewer saw them.

`--lines 40-80` (or `--lines 3:1-3:20`) and, for a PDF, `--pages 2-3` narrow any read.

## Reading

```
nib-doc info report.docx                 # lines / pages, title, reviewers, how many comments and changes
nib-doc text report.docx --lines 40-60   # the text, numbered, in CriticMarkup
nib-doc text report.docx --plain         # every change accepted, no comments
nib-doc text report.docx --original      # as it was before any change
nib-doc comments report.docx [--open]    # threads: id, line, author, date, state, anchor, replies
nib-doc changes report.docx              # tracked changes: id, line, author, kind, text
```

The markup in `text`:

| | means |
|---|---|
| `{++new++}` | inserted (a PDF: a caret's text) |
| `{--old--}` | deleted (a PDF: struck out) |
| `{~~old~>new~~}` | replaced: a deletion and an insertion together |
| `{==text==}{>>c3 ada: …<<}` | comment `c3` on `text`; replies follow ` \| c4 …`; `(resolved)` when done |
| `{>>t7 ada: formatting<<}` | a change with no text of its own (formatting, a table row) |
| `{--¶--}` / `{++¶++}` | a paragraph break deleted (two paragraphs joined) / inserted |

Ids (`c3` a comment, `t12` a change) are what the writes take. They stay the same when other
comments and changes are added, accepted or rejected, so you can work down a list.

## Writing

```
nib-doc reply report.docx c3 "Done: widened to all clinicians (a1b2c3d)."
nib-doc resolve report.docx c3
nib-doc comment report.docx --line 42 --anchor "cart-based" "Which vendors?"
nib-doc comment report.pdf --line 3:12 "Unclear"          # no --anchor: the whole line
nib-doc accept report.docx t12
nib-doc reject report.docx t13
```

- Writes change the file itself. The file as it came is kept once as `FILE.bak` (later writes
  don't overwrite it); `-o OUT` writes a new file instead.
- The author is git's `user.name` (else the login name); `--author NAME` to say otherwise.
- `--anchor` is matched against the line as it reads with every change accepted
  (`text --plain --lines N`), first occurrence.
- **accept / reject**: in a .docx the change is made (or undone), as Word does it, including
  joining paragraphs and removing table rows. In a PDF the text can't change: the mark gets the
  review state Accepted / Rejected, which the reviewer sees in Acrobat.
- No other edits to the text: to change the wording, change the source and make the document
  again.

## Carrying feedback into the source

When the document was made from a source file (a `.typ`, `.tex`, `.md`), the reviewer's
lines are not the source's lines. Find each comment's anchor, or each change's old text, in
the source by its words (`grep -n`), not by its line number. A replacement `{~~old~>new~~}` is
usually an edit you can make as it stands. A comment is a request: read the line around it
before you decide what it asks.
