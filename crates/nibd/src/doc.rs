//! `nib-doc`: an agent reads a Word (.docx) or PDF document a reviewer sent back — its text by
//! line with the tracked changes and comments in CriticMarkup, the comments, the changes — and
//! answers it: replies, resolves, comments, accepts or rejects a change. The document work is
//! in the `nib-doc` crate; this is the command.

use nib_doc::{critic, Doc, Edit, Format, View};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
usage: nib-doc text FILE [--lines A-B] [--pages A-B] [--plain | --original]
       nib-doc comments FILE [--lines A-B] [--open]
       nib-doc changes FILE [--lines A-B]
       nib-doc info FILE
       nib-doc reply FILE ID TEXT
       nib-doc resolve FILE ID
       nib-doc comment FILE --line N [--anchor TEXT] TEXT
       nib-doc accept FILE ID
       nib-doc reject FILE ID

A Word document (.docx) or a PDF, as a reviewer sent it back.

Lines: a .docx has one line per paragraph (a table row is one line; footnotes, endnotes,
headers and footers come after the body); a PDF has its printed lines, PAGE:LINE (3:12).
--lines takes a line or a range of them (42, 40-80, 3:1-3:20); --pages a page or a range.

text      the text, numbered, with changes and comments in CriticMarkup:
            {++inserted++}  {--deleted--}  {~~old~>new~~}  {==anchor==}{>>c3 ada: comment<<}
          --plain: every change accepted, no comments; --original: before any change.
comments  each comment: its id, line, author, date, state, the text it is on, its replies.
          --open: only threads not resolved.
changes   each tracked change (a PDF: each strike-out, insertion, replacement): its id, line,
          author, kind, and the text.
info      pages / lines, title, authors, how many comments and changes.

reply     answer comment ID.          resolve   mark comment ID's thread done.
comment   a new comment on line N: on TEXT within it with --anchor (as the line reads with
          every change accepted: `text --plain`), else on the whole line.
accept / reject
          a .docx: the change is made (or undone) in the text, as Word does.
          a PDF: its mark gets the review state Accepted / Rejected (the text stays as printed).

Writes go to FILE itself; the file as it was before the first write is kept as FILE.bak (not
overwritten by later writes). -o OUT writes OUT instead.
The author is git's user.name where FILE is (else the login name); --author NAME says another.
Ids (c3, t12) stay the same when other comments and changes are added, accepted or rejected.";

pub fn cli(args: &[String]) -> i32 {
    if let Some(code) = crate::cli::help(args, USAGE, true) {
        return code;
    }
    match run(args) {
        Ok(out) => {
            print!("{out}");
            0
        }
        Err(e) => {
            eprintln!("nib-doc: {e:#}");
            1
        }
    }
}

struct Opts {
    positional: Vec<String>,
    lines: Option<String>,
    pages: Option<String>,
    view: View,
    open: bool,
    line: Option<String>,
    anchor: Option<String>,
    out: Option<PathBuf>,
    author: Option<String>,
}

fn parse(args: &[String]) -> anyhow::Result<Opts> {
    let mut o = Opts { positional: Vec::new(), lines: None, pages: None, view: View::Markup, open: false, line: None, anchor: None, out: None, author: None };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or_else(|| anyhow::anyhow!("{name} needs a value"));
        match a.as_str() {
            "--lines" => o.lines = Some(val("--lines")?),
            "--pages" => o.pages = Some(val("--pages")?),
            "--line" => o.line = Some(val("--line")?),
            "--anchor" => o.anchor = Some(val("--anchor")?),
            "-o" | "--out" => o.out = Some(PathBuf::from(val("-o")?)),
            "--author" => o.author = Some(val("--author")?),
            "--plain" => o.view = View::Accepted,
            "--original" => o.view = View::Original,
            "--open" => o.open = true,
            "--" => o.positional.extend(it.by_ref().cloned()),
            s if s.starts_with("--") => anyhow::bail!("unknown option {s} (nib-doc --help)"),
            _ => o.positional.push(a.clone()),
        }
    }
    Ok(o)
}

fn run(args: &[String]) -> anyhow::Result<String> {
    let o = parse(args)?;
    let (cmd, rest) = o.positional.split_first().ok_or_else(|| anyhow::anyhow!("{USAGE}"))?;
    let file = PathBuf::from(rest.first().ok_or_else(|| anyhow::anyhow!("nib-doc {cmd} needs a FILE"))?);
    let args = &rest[1..];
    let need = |n: usize, what: &str| -> anyhow::Result<()> {
        if args.len() < n {
            anyhow::bail!("usage: nib-doc {cmd} FILE {what}");
        }
        Ok(())
    };
    let edit = match cmd.as_str() {
        "text" | "comments" | "changes" | "info" => {
            let (format, doc) = nib_doc::read_file(&file)?;
            let range = range(&doc, format, o.lines.as_deref(), o.pages.as_deref())?;
            return Ok(match cmd.as_str() {
                "text" => critic::render_text(&doc, o.view, range),
                "comments" => comments(&doc, &range, o.open),
                "changes" => changes(&doc, &range),
                _ => doc.info.iter().map(|(k, v)| format!("{k}: {v}\n")).collect(),
            });
        }
        "reply" => {
            need(2, "ID TEXT")?;
            Edit::Reply { id: args[0].clone(), text: args[1..].join(" ") }
        }
        "resolve" => {
            need(1, "ID")?;
            Edit::Resolve { id: args[0].clone() }
        }
        "accept" | "reject" => {
            need(1, "ID")?;
            let id = args[0].clone();
            if cmd == "accept" {
                Edit::Accept { id }
            } else {
                Edit::Reject { id }
            }
        }
        "comment" => {
            need(1, "--line N [--anchor TEXT] TEXT")?;
            let line = o.line.clone().ok_or_else(|| anyhow::anyhow!("nib-doc comment needs --line N"))?;
            Edit::Comment { line, anchor: o.anchor.clone(), text: args.join(" ") }
        }
        other => anyhow::bail!("no command {other:?} (nib-doc --help)"),
    };
    write(&file, &edit, o.out.as_deref(), o.author.clone())
}

/// The lines asked for, as indices.
fn range(doc: &Doc, format: Format, lines: Option<&str>, pages: Option<&str>) -> anyhow::Result<std::ops::Range<usize>> {
    let n = doc.lines.len();
    if let Some(p) = pages {
        if format != Format::Pdf {
            anyhow::bail!("--pages is for PDFs: a .docx has no pages of its own (use --lines)");
        }
        let (a, b) = p.split_once('-').unwrap_or((p, p));
        let (a, b): (u32, u32) = (a.trim().parse()?, b.trim().parse()?);
        let from = doc.lines.iter().position(|l| l.page.is_some_and(|x| x >= a)).unwrap_or(n);
        let to = doc.lines.iter().rposition(|l| l.page.is_some_and(|x| x <= b)).map_or(from, |i| i + 1);
        return Ok(from..to.max(from));
    }
    let Some(l) = lines else { return Ok(0..n) };
    let find = |label: &str| doc.line_index(label.trim()).ok_or_else(|| anyhow::anyhow!("no line {label} (lines go {} to {})", first(doc), last(doc)));
    let (a, b) = match l.split_once('-') {
        Some((a, b)) => (a, b),
        None => (l, l),
    };
    let from = find(a)?;
    // A range past the end: up to the end.
    let to = find(b).unwrap_or(n.saturating_sub(1));
    Ok(from..(to + 1).max(from))
}

fn first(doc: &Doc) -> &str {
    doc.lines.first().map_or("1", |l| l.label.as_str())
}

fn last(doc: &Doc) -> &str {
    doc.lines.last().map_or("1", |l| l.label.as_str())
}

fn line_name(doc: &Doc, li: Option<usize>) -> String {
    match li.and_then(|i| doc.lines.get(i)) {
        Some(l) => match &l.part {
            Some(p) => format!("line {} ({p})", l.label),
            None => format!("line {}", l.label),
        },
        None => "no line".into(),
    }
}

fn comments(doc: &Doc, range: &std::ops::Range<usize>, open_only: bool) -> String {
    let mut out = String::new();
    let roots = (0..doc.comments.len()).filter(|&i| doc.comments[i].parent.is_none());
    for i in roots {
        let c = &doc.comments[i];
        if open_only && c.resolved {
            continue;
        }
        if c.line.is_some_and(|l| !range.contains(&l)) {
            continue;
        }
        let state = if c.resolved { "resolved".to_string() } else { c.state.clone().map(|s| s.to_lowercase()).unwrap_or_else(|| "open".into()) };
        out.push_str(&format!("{}  {}  {}  {}  {state}\n", c.id, line_name(doc, c.line), or_dash(&c.author), or_dash(&c.date)));
        if !c.anchor.is_empty() {
            out.push_str(&format!("    on \"{}\"\n", c.anchor));
        }
        for t in c.text.lines() {
            out.push_str(&format!("    {t}\n"));
        }
        for r in doc.replies(i) {
            let r = &doc.comments[r];
            out.push_str(&format!("    ↳ {}  {}  {}: {}\n", r.id, or_dash(&r.author), or_dash(&r.date), r.text.replace('\n', " / ")));
        }
    }
    if out.is_empty() {
        out = if open_only { "no open comments\n".into() } else { "no comments\n".into() };
    }
    out
}

fn changes(doc: &Doc, range: &std::ops::Range<usize>) -> String {
    let mut list: Vec<&nib_doc::Change> = doc.changes.iter().filter(|c| c.line.is_none_or(|l| range.contains(&l))).collect();
    list.sort_by_key(|c| c.line);
    let mut out = String::new();
    for c in list {
        let what = match c.kind {
            nib_doc::ChangeKind::Replace => format!("\"{}\" → \"{}\"", c.old, c.new),
            nib_doc::ChangeKind::Delete | nib_doc::ChangeKind::MoveFrom => format!("\"{}\"", c.old),
            nib_doc::ChangeKind::Insert | nib_doc::ChangeKind::MoveTo => format!("\"{}\"", c.new),
            nib_doc::ChangeKind::Format if !c.new.is_empty() => format!("on \"{}\"", c.new),
            _ => String::new(),
        };
        let state = c.state.as_ref().map(|s| format!("  ({})", s.to_lowercase())).unwrap_or_default();
        out.push_str(&format!("{}  {}  {}  {}  {}  {what}{state}\n", c.id, line_name(doc, c.line), or_dash(&c.author), or_dash(&c.date), c.kind.name()).replace("   \n", "\n").replace("  \n", "\n"));
    }
    if out.is_empty() {
        out = "no tracked changes\n".into();
    }
    out
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() {
        "-"
    } else {
        s
    }
}

/// Apply `edit`, writing the result in place (the old file kept as FILE.bak) or to `out`.
fn write(file: &Path, edit: &Edit, out: Option<&Path>, author: Option<String>) -> anyhow::Result<String> {
    let Some(format) = Format::of(file) else { anyhow::bail!("{}: not a Word (.docx) or PDF file", file.display()) };
    let data = std::fs::read(file).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let dir = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let author = author.unwrap_or_else(|| nib_doc::author(dir));
    let before = nib_doc::read(format, data.clone())?;
    let bytes = nib_doc::apply(format, data.clone(), edit, &author)?;
    let after = nib_doc::read(format, bytes.clone())?;
    let target = out.unwrap_or(file);
    let mut kept = String::new();
    if out.is_none() {
        // The file as it came, before nib-doc first changed it: kept once, not overwritten.
        let bak = PathBuf::from(format!("{}.bak", file.display()));
        if !bak.exists() {
            std::fs::write(&bak, &data).map_err(|e| anyhow::anyhow!("keeping {}: {e}", bak.display()))?;
        }
        kept = format!(" (as it came: {})", bak.display());
    }
    let tmp = PathBuf::from(format!("{}.nib-doc-tmp", target.display()));
    std::fs::write(&tmp, &bytes).map_err(|e| anyhow::anyhow!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        anyhow::anyhow!("{}: {e}", target.display())
    })?;
    let new_id = after.comments.iter().map(|c| c.id.as_str()).find(|id| before.comment(id).is_none());
    let what = match edit {
        Edit::Reply { id, .. } => format!("{} replies to {id}", new_id.unwrap_or("a reply")),
        Edit::Resolve { id } => format!("{id}'s thread resolved"),
        Edit::Comment { line, .. } => format!("{} on line {line}", new_id.unwrap_or("a comment")),
        Edit::Accept { id } => format!("{id} accepted"),
        Edit::Reject { id } => format!("{id} rejected"),
    };
    Ok(format!("{what}, as {author}: {}{kept}\n", target.display()))
}
