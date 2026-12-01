//! The user's review of an agent's work (after Crit): comments on lines of its diff and
//! of its plan, sent to it in rounds; it answers each one (`nib-review reply`) and the
//! user resolves them.
//!
//! An auto-reviewer (a session opened with `AiOpen::reviews`) writes in the same review, as
//! `reviewer`: it comments, sends rounds and signs off with `nib-review` too (`reviewer_run`),
//! through letters to nib that the daemon carries out (`reviewer_edit`), so a sandboxed
//! reviewer needs to write nowhere but its own outbox.
//!
//! Kept beside the agent's branch record, in its own part of the session's mailbox folder
//! (`work::kept_dir`: `work/<agent>.review.json`). Like `nib-mail` and `nib-work`, `nib-review` is this binary
//! run by the agent as a plain command.

use crate::mail::{self, Report};
use crate::work;
use nib_proto::{AiReview, Review, ReviewComment, ReviewOp, ReviewReply};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

/// Who writes what the user writes.
pub const USER: &str = "user";
/// Who writes what the auto-reviewer writes.
pub const REVIEWER: &str = "reviewer";

/// What an auto-reviewer does to the review of the work it reviews: sent to nib as a letter
/// (`mail::Report::Review`), carried out by the daemon (`reviewer_edit`).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ReviewerOp {
    Comment(ReviewComment),
    Reply { to: String, body: String },
    /// Only its own comments.
    Resolve { comment: String, resolved: bool },
    /// Send the open comments to the agent: the next round.
    Send,
    /// Sign off on the work.
    Approve { note: String },
}

/// What is kept: the review, and the work tree as it was when the review was last sent (a
/// commit made for that, `diff::snapshot`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct Kept {
    review: Review,
    #[serde(default)]
    since: Option<String>,
    /// Ids given so far.
    #[serde(default)]
    next: u32,
}

fn file(mailbox: &Path, agent: &str) -> PathBuf {
    work::kept_dir(mailbox, agent).join(format!("{agent}.review.json"))
}

fn kept(mailbox: &Path, agent: &str) -> Kept {
    fs::read(file(mailbox, agent)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn keep(mailbox: &Path, agent: &str, k: &Kept) -> std::io::Result<()> {
    fs::create_dir_all(work::kept_dir(mailbox, agent))?;
    crate::fs_ops::write_whole(&file(mailbox, agent), serde_json::to_vec_pretty(k).unwrap_or_default())
}

/// Forget the review (the agent's work landed).
pub fn forget(mailbox: &Path, agent: &str) {
    let _ = fs::remove_file(file(mailbox, agent));
}

/// A number that changes when the review does; `None`: there is none.
pub fn stamp(mailbox: &Path, agent: &str) -> Option<u64> {
    let bytes = fs::read(file(mailbox, agent)).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    Some(h.finish())
}

/// The commit `DiffScope::Since` compares with.
pub fn since(mailbox: &Path, agent: &str) -> Option<String> {
    kept(mailbox, agent).since
}

/// The review, with every comment on the file as it is now put where its lines are: `dir` is
/// where the agent works. A comment whose lines moved follows them; one whose lines are gone
/// is marked `drifted`. The same for comments on the plan, in the plan as it is recorded now.
pub fn load(mailbox: &Path, agent: &str, dir: &Path) -> Review {
    let mut k = kept(mailbox, agent);
    let before = k.review.clone();
    let plan = work::plan(mailbox, agent);
    for c in &mut k.review.comments {
        if c.plan {
            match &plan {
                Some(text) => anchor(c, text),
                None => c.drifted = true,
            }
            continue;
        }
        let Some(path) = c.path.as_deref().filter(|_| !c.old && c.start_line > 0) else { continue };
        match fs::read_to_string(dir.join(path)) {
            Ok(text) => anchor(c, &text),
            // The file is gone (or is not text any more).
            Err(_) => c.drifted = true,
        }
    }
    if k.review != before {
        let _ = keep(mailbox, agent, &k);
    }
    k.review.since = k.since.is_some();
    k.review
}

/// Put `c` on the lines of `text` that say what its anchor says.
fn anchor(c: &mut ReviewComment, text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    let want: Vec<&str> = c.anchor.lines().collect();
    // Written without its lines (`nib ctl diff comment`): they are the ones it is on now.
    if c.anchor.is_empty() {
        let (a, b) = (c.start_line as usize, (c.end_line as usize).min(lines.len()));
        if a >= 1 && a <= b {
            c.anchor = lines[a - 1..b].join("\n");
            c.end_line = b as u32;
        }
        return;
    }
    let n = want.len().max(1);
    let at = |start: usize| start >= 1 && start + n - 1 <= lines.len() && lines[start - 1..start - 1 + n] == want[..];
    if at(c.start_line as usize) {
        c.drifted = false;
        return;
    }
    // The nearest place that says the same.
    let found = (1..=lines.len().saturating_sub(n - 1)).filter(|s| at(*s)).min_by_key(|s| (*s as i64 - c.start_line as i64).abs());
    match found.filter(|_| !want.is_empty()) {
        Some(start) => {
            c.start_line = start as u32;
            c.end_line = (start + n - 1) as u32;
            c.drifted = false;
        }
        None => {
            c.drifted = true;
            // Still inside the file, so it has a line to show on.
            let last = lines.len().max(1) as u32;
            c.end_line = c.end_line.min(last);
            c.start_line = c.start_line.min(c.end_line).max(1);
        }
    }
}

/// Carry out `op` for the user. `Err`: what was wrong with it. `Send` is `send`.
pub fn edit(mailbox: &Path, agent: &str, op: ReviewOp) -> Result<(), String> {
    let mut k = kept(mailbox, agent);
    let find = |k: &mut Kept, id: &str| k.review.comments.iter().position(|c| c.id == id).ok_or(format!("no comment {id}"));
    match op {
        ReviewOp::Comment(c) => add(mailbox, agent, &mut k, c, USER)?,
        ReviewOp::Reply { to, body } => reply(&mut k, &to, &body, USER)?,
        ReviewOp::Resolve { comment, resolved } => {
            let i = find(&mut k, &comment)?;
            set_resolved(&mut k.review.comments[i], resolved, USER);
        }
        ReviewOp::Remove { comment } => {
            let i = find(&mut k, &comment)?;
            k.review.comments.remove(i);
        }
        ReviewOp::Send => return Err("sending is not an edit".to_string()),
    }
    keep(mailbox, agent, &k).map_err(|e| e.to_string())
}

/// A new comment by `author`, checked.
fn add(mailbox: &Path, agent: &str, k: &mut Kept, c: ReviewComment, author: &str) -> Result<(), String> {
    if c.body.trim().is_empty() {
        return Err("the comment is empty".to_string());
    }
    if c.plan {
        let lines = work::plan(mailbox, agent).ok_or("this agent has recorded no plan")?.lines().count() as u32;
        if c.path.is_some() || c.start_line == 0 || c.end_line < c.start_line || c.start_line > lines {
            return Err(format!("a comment on the plan is on its lines: 1 to {lines}"));
        }
    }
    k.next += 1;
    k.review.comments.push(ReviewComment { id: format!("c{}", k.next), author: author.to_string(), round: 0, resolved: false, resolved_by: String::new(), drifted: false, replies: Vec::new(), body: c.body.trim().to_string(), ..c });
    Ok(())
}

fn set_resolved(c: &mut ReviewComment, resolved: bool, by: &str) {
    c.resolved = resolved;
    c.resolved_by = if resolved { by.to_string() } else { String::new() };
}

/// How many threads the review has, and how many of them are open.
fn counts(k: &Kept) -> (u32, u32) {
    let all = &k.review.comments;
    (all.len() as u32, all.iter().filter(|c| !c.resolved).count() as u32)
}

/// Carry out `op` of the auto-reviewer of `agent`'s work. `snapshot`: for `Send`, the agent's
/// work tree as it is now, as a commit. What the client is told (`AiEvent::Review`), if
/// anything.
pub fn reviewer_edit(mailbox: &Path, agent: &str, op: ReviewerOp, snapshot: Option<String>) -> Result<Option<AiReview>, String> {
    let mut k = kept(mailbox, agent);
    match op {
        ReviewerOp::Comment(c) => add(mailbox, agent, &mut k, c, REVIEWER)?,
        ReviewerOp::Reply { to, body } => reply(&mut k, &to, &body, REVIEWER)?,
        ReviewerOp::Resolve { comment, resolved } => {
            let c = k.review.comments.iter_mut().find(|c| c.id == comment).ok_or(format!("no comment {comment}"))?;
            if c.author != REVIEWER {
                return Err(format!("{comment} is the user's: only they resolve it"));
            }
            set_resolved(c, resolved, REVIEWER);
        }
        ReviewerOp::Send => {
            let message = send(mailbox, agent, snapshot, REVIEWER)?;
            let k = kept(mailbox, agent);
            let (threads, open) = counts(&k);
            return Ok(Some(AiReview::Sent { round: k.review.round, message, threads, open }));
        }
        ReviewerOp::Approve { note } => {
            let (threads, open) = counts(&k);
            return Ok(Some(AiReview::Approved { note: note.trim().to_string(), threads, open }));
        }
    }
    keep(mailbox, agent, &k).map_err(|e| e.to_string())?;
    Ok(None)
}

fn reply(k: &mut Kept, to: &str, body: &str, author: &str) -> Result<(), String> {
    if body.trim().is_empty() {
        return Err("the reply is empty".to_string());
    }
    let c = k.review.comments.iter_mut().find(|c| c.id == to).ok_or(format!("no comment {to}"))?;
    k.next += 1;
    c.replies.push(ReviewReply { id: format!("r{}", k.next), body: body.trim().to_string(), author: author.to_string() });
    Ok(())
}

/// Where a comment is, as said to the agent: `src/a.rs:40-44`, `your plan:6-7`.
fn place(c: &ReviewComment) -> String {
    let lines = match (c.start_line, c.end_line) {
        (0, _) => String::new(),
        (a, b) if a == b => format!(":{a}"),
        (a, b) => format!(":{a}-{b}"),
    };
    let old = if c.old { " (a line you removed)" } else { "" };
    let moved = if c.drifted { " (these lines changed since; the numbers are approximate)" } else { "" };
    match &c.path {
        Some(p) => format!("{p}{lines}{old}{moved}"),
        None if c.plan => format!("your plan{lines}{moved}"),
        None => "the work as a whole".to_string(),
    }
}

/// One comment as text: its id and place, the lines it is about, what was said.
fn said(c: &ReviewComment) -> String {
    let mut out = format!("[{}] {}\n", c.id, place(c));
    // Enough of the lines to know them by.
    const QUOTED: usize = 6;
    let quoted: Vec<&str> = c.anchor.lines().collect();
    for l in quoted.iter().take(QUOTED) {
        out.push_str(&format!("  > {l}\n"));
    }
    if quoted.len() > QUOTED {
        out.push_str(&format!("  > … {} more lines\n", quoted.len() - QUOTED));
    }
    out.push_str(&format!("{}: {}\n", c.author, c.body));
    for r in &c.replies {
        out.push_str(&format!("  {}: {}\n", r.author, r.body));
    }
    out
}

/// Send the review: the next round. Gives what to say to the agent. `snapshot`: the agent's
/// work tree as it is now, as a commit (`None`: it has no work tree of its own).
/// `by`: who sends it, the user or the auto-reviewer.
pub fn send(mailbox: &Path, agent: &str, snapshot: Option<String>, by: &str) -> Result<String, String> {
    let mut k = kept(mailbox, agent);
    let open: Vec<&ReviewComment> = k.review.comments.iter().filter(|c| !c.resolved).collect();
    if open.is_empty() {
        return Err("there are no open comments to send".to_string());
    }
    let round = k.review.round + 1;
    let n = open.len();
    let who = if by == REVIEWER { "nib's auto-reviewer" } else { "the user" };
    let mut text = format!(
        "(nib: {who} reviewed your work: round {round}, {n} open comment{}. For each one: make the change, or say why not, and answer it with `nib-review reply ID \"what you did\"`. \
         Do not leave one unanswered. When all are answered and you have checked your work again, run `nib-mail done` again. `nib-review comments` lists them again. nib-work skill, \"A review\".)\n",
        if n == 1 { "" } else { "s" }
    );
    if by == REVIEWER {
        text.push_str("(The auto-reviewer reads your answers and the changes when you run `nib-mail done` again, and resolves its comments or comes back; the user sees all of it. Comments by `user` are the user's own.)\n");
    }
    if open.iter().any(|c| c.plan) {
        text.push_str(
            "(A comment on \"your plan\" is about the plan you recorded, and quotes its lines: if it changes what you will do, revise the plan and record it again with `nib-work plan FILE`, \
             change the work to match, then answer the comment.)\n",
        );
    }
    for c in open {
        text.push('\n');
        text.push_str(&said(c));
    }
    k.review.round = round;
    for c in k.review.comments.iter_mut().filter(|c| c.round == 0) {
        c.round = round;
    }
    if snapshot.is_some() {
        k.since = snapshot;
    }
    keep(mailbox, agent, &k).map_err(|e| e.to_string())?;
    Ok(text)
}

const USAGE: &str = "usage:
  nib-review comments [--all]     the user's open review comments on your work (--all: the resolved ones too)
  nib-review reply ID TEXT...     answer comment ID: what you changed, or why not";

const REVIEWER_USAGE: &str = "usage (you are an auto-reviewer: the nib-review skill):
  nib-review work                      the work you review: its branch, base, work tree, and the git commands that show it
  nib-review plan                      the plan the agent recorded, with line numbers
  nib-review comments [--all]          the open comments (--all: the resolved ones too), the agent's answers under them
  nib-review comment [--on PATH[:LINE[-END]] | --plan LINE[-END]] TEXT...
                                       a comment on lines of a file (PATH relative to the project), a whole file,
                                       lines of the plan, or (neither) the work as a whole
  nib-review reply ID TEXT...          answer under comment ID
  nib-review resolve ID                accept the answer to one of your comments (the user's are theirs)
  nib-review reopen ID                 open one of yours again
  nib-review send                      send the open comments to the agent (a round), then stop and wait
  nib-review approve [TEXT...]         sign off on the work; open comments go to the user as they are";

/// `nibd review …`, run by an agent. Returns the exit code; prints to stdout / stderr.
pub fn cli(args: &[String]) -> i32 {
    if let Some(code) = crate::cli::help(args, USAGE, false) {
        return code;
    }
    let (Some(mailbox), Ok(agent)) = (std::env::var_os("NIB_MAILBOX").map(PathBuf::from), std::env::var("NIB_AGENT")) else {
        eprintln!("nib-review: only works inside an agent that nib started (NIB_MAILBOX and NIB_AGENT are not set)");
        return 2;
    };
    // An auto-reviewer: its commands are about the work it reviews.
    if let Some(reviewed) = std::env::var("NIB_REVIEWS").ok().filter(|r| !r.is_empty()) {
        let root = std::env::var_os("NIB_ROOT").map(PathBuf::from);
        return crate::cli::print(reviewer_run(&mailbox, &agent, &reviewed, root.as_deref(), args));
    }
    crate::cli::print(run(&mailbox, &agent, args))
}

/// `nib-review LINE[-END]` and `PATH[:LINE[-END]]` parts: the lines (0, 0: none given).
fn lines_of(s: &str) -> Option<(u32, u32)> {
    match s.split_once('-') {
        Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)).filter(|(a, b)| *a >= 1 && b >= a),
        None => s.parse().ok().filter(|a| *a >= 1).map(|a| (a, a)),
    }
}

/// `cli` for an auto-reviewer with mailbox id `me`, reviewing the work of `agent`; `root`: the
/// project folder (`$NIB_ROOT`), where an agent with no branch works.
pub fn reviewer_run(mailbox: &Path, me: &str, agent: &str, root: Option<&Path>, args: &[String]) -> (String, i32) {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let k = kept(mailbox, agent);
    let rec = work::record(mailbox, agent);
    let post = |op: ReviewerOp, done: String| -> (String, i32) {
        match serde_json::to_string(&Report::Review(op)) {
            Ok(text) => match mail::post_from(mailbox, me, &mail::Letter { from: me.to_string(), to: mail::NIB.into(), text, at: mail::now() }) {
                Ok(()) => (done, 0),
                Err(e) => (format!("nib-review: {e}"), 1),
            },
            Err(e) => (format!("nib-review: {e}"), 1),
        }
    };
    let find = |id: &str| k.review.comments.iter().find(|c| c.id == id);
    match words.as_slice() {
        ["work"] => match rec {
            Some(r) => {
                let mut out = format!(
                    "branch: {}\nbase:   {}\ntree:   {}\nwhole work:  git -C {} diff {}...{}   (and git -C {} status for what is not committed: run git diff there too)\n",
                    r.branch, r.base, r.tree.display(), r.tree.display(), r.base, r.branch, r.tree.display()
                );
                if let Some(since) = &k.since {
                    out.push_str(&format!("since the last round ({}): git -C {} diff {}\n", k.review.round, r.tree.display(), since));
                }
                out.push_str("Read files there, never in the project folder. Do not change any file.");
                (out, 0)
            }
            // No branch of its own (worktree-per-feature is off): its work is the files nib saw
            // it change in the shared project folder.
            None => {
                let Some(root) = root else { return ("nib-review: NIB_ROOT is not set".to_string(), 2) };
                let files = mail::stray(mailbox, agent, root);
                if files.is_empty() {
                    return ("the agent has no branch of its own and nib saw it change no file that is still changed: there is nothing to review. Sign off with `nib-review approve` and say so.".to_string(), 0);
                }
                let list = files.join(" ");
                let mut out = format!(
                    "no branch: worktree-per-feature is off, and the agent changed the user's project folder directly.\nfolder: {}\nfiles:  {}\n        (the files nib saw it change; nib's attribution is a best guess when agents run commands at the same time)\n\
                     its work:  git -C {} diff HEAD -- {list}   (a new file shows only in git -C {} status: read it whole)\n",
                    root.display(), files.join(", "), root.display(), root.display()
                );
                if let Some(since) = &k.since {
                    out.push_str(&format!("since the last round ({}): git -C {} diff {since} -- {list}\n", k.review.round, root.display()));
                }
                out.push_str("The diff against HEAD also holds the user's own uncommitted edits to these files, and other agents': review what the task asked for, and say in a comment when you cannot tell whose a change is. Accepting commits nothing. Do not change any file.");
                (out, 0)
            }
        },
        ["plan"] => match work::plan(mailbox, agent) {
            Some(plan) => (plan.lines().enumerate().map(|(i, l)| format!("{:>4}  {l}", i + 1)).collect::<Vec<_>>().join("\n"), 0),
            None => ("the agent recorded no plan".to_string(), 0),
        },
        ["comments"] | ["comments", "--all"] => {
            let all = words.len() == 2;
            let shown: Vec<String> = k.review.comments.iter().filter(|c| all || !c.resolved).map(|c| format!("{}{}{}", if c.resolved { "(resolved) " } else { "" }, if c.round == 0 { "(not sent yet) " } else { "" }, said(c))).collect();
            (if shown.is_empty() { "no open comments".to_string() } else { shown.join("\n") }, 0)
        }
        ["comment", rest @ ..] => {
            let mut c = ReviewComment::default();
            let body = match rest {
                ["--plan", at, text @ ..] => {
                    let Some((a, b)) = lines_of(at) else { return (format!("nib-review: --plan takes LINE or LINE-END, not {at}"), 2) };
                    let lines = work::plan(mailbox, agent).map(|p| p.lines().count() as u32).unwrap_or(0);
                    if b > lines {
                        return (format!("nib-review: the plan has {lines} lines"), 1);
                    }
                    (c.plan, c.start_line, c.end_line) = (true, a, b);
                    c.anchor = work::plan(mailbox, agent).unwrap_or_default().lines().skip(a as usize - 1).take((b - a + 1) as usize).collect::<Vec<_>>().join("\n");
                    text
                }
                ["--on", at, text @ ..] => {
                    let (path, lines) = match at.rsplit_once(':') {
                        Some((p, l)) if lines_of(l).is_some() => (p, lines_of(l)),
                        _ => (*at, None),
                    };
                    // Its work tree, or (no branch) the shared project folder.
                    let Some(at) = rec.as_ref().map(|r| r.dir.clone()).or_else(|| root.map(Path::to_path_buf)) else { return ("nib-review: NIB_ROOT is not set".to_string(), 2) };
                    let file = at.join(path);
                    if lines.is_some() && !file.is_file() {
                        return (format!("nib-review: no file {path} in {}", at.display()), 1);
                    }
                    if let Some((a, b)) = lines {
                        let n = fs::read_to_string(&file).map(|t| t.lines().count() as u32).unwrap_or(0);
                        if b > n {
                            return (format!("nib-review: {path} has {n} lines"), 1);
                        }
                        (c.start_line, c.end_line) = (a, b);
                    }
                    c.path = Some(path.to_string());
                    text
                }
                text => text,
            };
            if body.is_empty() {
                return (REVIEWER_USAGE.to_string(), 2);
            }
            c.body = body.join(" ");
            post(ReviewerOp::Comment(c), "comment written (it goes to the agent with `nib-review send`)".to_string())
        }
        ["reply", id, text @ ..] if !text.is_empty() => match find(id) {
            Some(_) => post(ReviewerOp::Reply { to: id.to_string(), body: text.join(" ") }, format!("answered under {id}")),
            None => (format!("nib-review: no comment {id}"), 1),
        },
        [verb @ ("resolve" | "reopen"), id] => match find(id) {
            Some(c) if c.author != REVIEWER => (format!("nib-review: {id} is the user's: only they resolve it"), 1),
            Some(_) => post(ReviewerOp::Resolve { comment: id.to_string(), resolved: *verb == "resolve" }, format!("{id} {}", if *verb == "resolve" { "resolved" } else { "open again" })),
            None => (format!("nib-review: no comment {id}"), 1),
        },
        ["send"] => {
            let open = k.review.comments.iter().filter(|c| !c.resolved).count();
            if open == 0 {
                return ("nib-review: there are no open comments to send: comment first, or sign off with `nib-review approve`".to_string(), 1);
            }
            post(ReviewerOp::Send, format!("sent: {open} open comment(s) go to the agent. Stop here: you are woken when it has answered and run nib-mail done again."))
        }
        ["approve", note @ ..] => post(ReviewerOp::Approve { note: note.join(" ") }, "signed off: the user now sees the work and your review. Stop here.".to_string()),
        _ => (REVIEWER_USAGE.to_string(), 2),
    }
}

/// `cli` for the agent with mailbox id `agent`: what to print, and the exit code.
pub fn run(mailbox: &Path, agent: &str, args: &[String]) -> (String, i32) {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["comments"] | ["comments", "--all"] => {
            let all = words.len() == 2;
            let k = kept(mailbox, agent);
            let shown: Vec<String> = k.review.comments.iter().filter(|c| c.round > 0 && (all || !c.resolved)).map(|c| format!("{}{}", if c.resolved { "(resolved) " } else { "" }, said(c))).collect();
            (if shown.is_empty() { "no open review comments".to_string() } else { shown.join("\n") }, 0)
        }
        ["reply", id, text @ ..] if !text.is_empty() => {
            let mut k = kept(mailbox, agent);
            // What the agents call this one, if the roster knows.
            let me = mail::name_of(mailbox, agent).unwrap_or_else(|| agent.to_string());
            if !k.review.comments.iter().any(|c| c.id == *id && c.round > 0) {
                let ids: Vec<&str> = k.review.comments.iter().filter(|c| c.round > 0 && !c.resolved).map(|c| c.id.as_str()).collect();
                return (format!("nib-review: no comment {id}; the open ones are: {}", if ids.is_empty() { "none".to_string() } else { ids.join(", ") }), 1);
            }
            if let Err(e) = reply(&mut k, id, &text.join(" "), &me).and_then(|_| keep(mailbox, agent, &k).map_err(|e| e.to_string())) {
                return (format!("nib-review: {e}"), 1);
            }
            mail::report(mailbox, agent, &Report::Work);
            let left = k.review.comments.iter().filter(|c| c.round > 0 && !c.resolved && c.replies.last().is_none_or(|r| r.author == USER || r.author == REVIEWER)).count();
            (format!("answered {id}; {left} still to answer"), 0)
        }
        _ => (USAGE.to_string(), 2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(path: &str, start: u32, end: u32, anchor: &str, body: &str) -> ReviewOp {
        ReviewOp::Comment(ReviewComment { path: Some(path.into()), start_line: start, end_line: end, anchor: anchor.into(), body: body.into(), ..Default::default() })
    }

    #[test]
    fn comments_follow_their_lines_and_rounds_go_to_the_agent() {
        let dir = std::env::temp_dir().join(format!("nibd-review-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (mailbox, tree) = (dir.join("mailbox"), dir.join("tree"));
        mail::make_own(&mailbox, "claude-1").unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(tree.join("a.rs"), "fn a() {}\nfn b() {\n    1\n}\n").unwrap();
        let me = "claude-1";
        let go = |args: &[&str]| run(&mailbox, me, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>());

        assert!(stamp(&mailbox, me).is_none() && load(&mailbox, me, &tree).comments.is_empty());
        edit(&mailbox, me, comment("a.rs", 2, 3, "fn b() {\n    1", "Return 2 here.")).unwrap();
        edit(&mailbox, me, ReviewOp::Comment(ReviewComment { body: "Add a test.".into(), ..Default::default() })).unwrap();
        assert!(edit(&mailbox, me, comment("a.rs", 1, 1, "fn a() {}", "  ")).is_err());
        // Not sent yet: the agent sees nothing, and cannot answer.
        assert_eq!(go(&["comments"]), ("no open review comments".to_string(), 0));
        assert_eq!(go(&["reply", "c1", "done"]).1, 1);
        assert!(send(&mailbox, me, None, USER).is_ok());
        let text = send(&mailbox, me, Some("abc123".into()), USER).unwrap();
        assert!(text.contains("round 2, 2 open comments") && text.contains("[c1] a.rs:2-3\n  > fn b() {\n  >     1\nuser: Return 2 here.") && text.contains("[c2] the work as a whole"), "{text}");
        assert_eq!(since(&mailbox, me).as_deref(), Some("abc123"));
        let r = load(&mailbox, me, &tree);
        assert!(r.round == 2 && r.since && r.comments.iter().all(|c| c.round == 1));

        // The agent answers; the file moves under the comment, which follows it.
        let before = stamp(&mailbox, me);
        let (out, code) = go(&["reply", "c1", "now", "returns", "2"]);
        assert_eq!((out.as_str(), code), ("answered c1; 1 still to answer", 0));
        assert_ne!(stamp(&mailbox, me), before);
        assert_eq!(mail::collect(&mailbox).len(), 1);
        fs::write(tree.join("a.rs"), "// new\n// lines\nfn a() {}\nfn b() {\n    1\n}\n").unwrap();
        let c = load(&mailbox, me, &tree).comments.remove(0);
        assert_eq!((c.start_line, c.end_line, c.drifted, c.replies[0].author.as_str(), c.replies[0].body.as_str()), (4, 5, false, "claude-1", "now returns 2"));
        // Rewritten: it stays near where it was, marked.
        fs::write(tree.join("a.rs"), "fn a() {}\nfn b() {\n    2\n}\n").unwrap();
        let c = load(&mailbox, me, &tree).comments.remove(0);
        assert!(c.drifted && c.start_line <= c.end_line && c.end_line <= 4, "{c:?}");

        // Resolved comments are not sent again; with none open there is nothing to send.
        edit(&mailbox, me, ReviewOp::Reply { to: "c1".into(), body: "thanks".into() }).unwrap();
        edit(&mailbox, me, ReviewOp::Resolve { comment: "c1".into(), resolved: true }).unwrap();
        edit(&mailbox, me, ReviewOp::Remove { comment: "c2".into() }).unwrap();
        assert!(send(&mailbox, me, None, USER).is_err());
        assert!(go(&["comments", "--all"]).0.starts_with("(resolved) [c1]"));
        assert!(edit(&mailbox, me, ReviewOp::Resolve { comment: "c9".into(), resolved: true }).is_err());
        forget(&mailbox, me);
        assert!(stamp(&mailbox, me).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn comments_on_the_plan_quote_it_and_follow_it() {
        let dir = std::env::temp_dir().join(format!("nibd-review-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (mailbox, tree) = (dir.join("mailbox"), dir.join("tree"));
        mail::make_own(&mailbox, "claude-1").unwrap();
        fs::create_dir_all(&tree).unwrap();
        let me = "claude-1";
        let go = |args: &[&str]| run(&mailbox, me, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        let on_plan = |start: u32, end: u32, anchor: &str, body: &str| ReviewOp::Comment(ReviewComment { plan: true, start_line: start, end_line: end, anchor: anchor.into(), body: body.into(), ..Default::default() });

        // No plan, no lines, lines past its end: refused.
        assert!(edit(&mailbox, me, on_plan(1, 1, "", "why?")).is_err());
        work::set_plan(&mailbox, me, "# Add sum\n\n1. write it\n2. test it\n").unwrap();
        assert!(edit(&mailbox, me, on_plan(0, 0, "", "why?")).is_err() && edit(&mailbox, me, on_plan(9, 9, "", "why?")).is_err());
        // Written with its lines' text (the plan pane), and without (`nib ctl diff comment --on plan:4`).
        edit(&mailbox, me, on_plan(3, 4, "1. write it\n2. test it", "Test first.")).unwrap();
        edit(&mailbox, me, on_plan(4, 4, "", "With what?")).unwrap();
        let r = load(&mailbox, me, &tree);
        assert!(r.comments.iter().all(|c| c.plan && c.path.is_none() && !c.drifted) && r.comments[1].anchor == "2. test it", "{r:?}");

        let text = send(&mailbox, me, None, USER).unwrap();
        assert!(text.contains("`nib-work plan FILE`") && text.contains("[c1] your plan:3-4\n  > 1. write it\n  > 2. test it\nuser: Test first.") && text.contains("[c2] your plan:4\n"), "{text}");
        assert!(go(&["comments"]).0.contains("[c2] your plan:4\n  > 2. test it\nuser: With what?"));
        assert_eq!(go(&["reply", "c2", "cargo", "test"]), ("answered c2; 1 still to answer".to_string(), 0));

        // The plan is recorded again: a comment follows its lines; one whose lines are gone
        // stays, marked, still quoting what it was about.
        work::set_plan(&mailbox, me, "# Add sum\n\nWhy: asked.\n\n1. test it\n2. test it\n3. write it\n").unwrap();
        let r = load(&mailbox, me, &tree);
        let (c1, c2) = (&r.comments[0], &r.comments[1]);
        assert!(c1.drifted && c1.anchor == "1. write it\n2. test it" && c1.end_line <= 7, "{c1:?}");
        assert_eq!((c2.start_line, c2.end_line, c2.drifted, c2.replies[0].body.as_str()), (6, 6, false, "cargo test"));
        assert!(go(&["comments"]).0.contains("[c1] your plan:3-4 (these lines changed since; the numbers are approximate)"));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An auto-reviewer's `nib-review`: checked where it runs, carried out by the daemon from
    /// its letters (`reviewer_edit`); it resolves only its own comments; its rounds say who
    /// sent them and count the threads.
    #[test]
    fn a_reviewer_comments_sends_and_signs_off_through_letters() {
        let dir = std::env::temp_dir().join(format!("nibd-review-auto-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mailbox = dir.join("mailbox");
        let (agent, me) = ("claude-1", "claude-2");
        mail::make_own(&mailbox, agent).unwrap();
        mail::make_own(&mailbox, me).unwrap();
        let tree = dir.join("tree");
        fs::create_dir_all(&tree).unwrap();
        let go = |args: &[&str]| reviewer_run(&mailbox, me, agent, Some(&tree), &args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        // What it posts, carried out as the daemon would.
        let carry = || -> Vec<Option<AiReview>> {
            mail::collect(&mailbox)
                .into_iter()
                .filter_map(|l| match serde_json::from_str::<Report>(&l.text) {
                    Ok(Report::Review(op)) => Some(reviewer_edit(&mailbox, agent, op, None).unwrap()),
                    _ => None,
                })
                .collect()
        };

        // No branch, and nothing nib saw it change: nothing to review, said so.
        let (out, code) = go(&["work"]);
        assert!(code == 0 && out.contains("nothing to review"), "{out}");
        assert_eq!(go(&["comment", "--plan", "1", "why?"]).1, 1, "no plan yet");
        work::set_plan(&mailbox, agent, "# Add sum\n\n1. write it\n").unwrap();
        assert!(go(&["plan"]).0.contains("   3  1. write it"));
        assert_eq!(go(&["comment", "--plan", "3", "Test", "it", "first."]).1, 0);
        assert_eq!(go(&["comment", "Too", "much", "reformatting."]).1, 0);
        assert_eq!(go(&["send"]).1, 1, "nothing carried out yet, so nothing open to send");
        assert!(carry().iter().all(Option::is_none));
        // The user's own comment rides along with the reviewer's round.
        edit(&mailbox, agent, ReviewOp::Comment(ReviewComment { body: "And a doc line.".into(), ..Default::default() })).unwrap();
        let k = kept(&mailbox, agent);
        assert_eq!(k.review.comments.iter().map(|c| (c.id.as_str(), c.author.as_str(), c.plan)).collect::<Vec<_>>(), vec![("c1", REVIEWER, true), ("c2", REVIEWER, false), ("c3", USER, false)]);
        assert_eq!(k.review.comments[0].anchor, "1. write it");
        assert!(go(&["comments"]).0.contains("(not sent yet) [c1] your plan:3"));
        assert_eq!(go(&["send"]).1, 0);
        let Some(Some(AiReview::Sent { round: 1, message, threads: 3, open: 3 })) = carry().pop() else { panic!("a round") };
        assert!(message.starts_with("(nib: nib's auto-reviewer reviewed your work: round 1, 3 open comments") && message.contains("user: And a doc line."), "{message}");
        // The agent answers; the reviewer resolves its own, not the user's.
        assert_eq!(run(&mailbox, agent, &["reply".into(), "c1".into(), "done".into()]), ("answered c1; 2 still to answer".to_string(), 0));
        assert_eq!(go(&["resolve", "c3"]).1, 1);
        assert!(reviewer_edit(&mailbox, agent, ReviewerOp::Resolve { comment: "c3".into(), resolved: true }, None).is_err(), "nor by a letter");
        assert_eq!(go(&["resolve", "c1"]).1, 0);
        assert_eq!(go(&["reply", "c2", "Still", "there."]).1, 0);
        assert_eq!(go(&["approve", "Fine;", "c2", "is", "yours."]).1, 0);
        let out = carry();
        assert_eq!(out.last(), Some(&Some(AiReview::Approved { note: "Fine; c2 is yours.".into(), threads: 3, open: 2 })));
        let c = &kept(&mailbox, agent).review.comments;
        assert!(c[0].resolved && c[0].resolved_by == REVIEWER && c[1].replies[0].author == REVIEWER);
        // The user resolves too, as the user.
        edit(&mailbox, agent, ReviewOp::Resolve { comment: "c3".into(), resolved: true }).unwrap();
        assert_eq!(kept(&mailbox, agent).review.comments[2].resolved_by, USER);
        edit(&mailbox, agent, ReviewOp::Resolve { comment: "c3".into(), resolved: false }).unwrap();
        assert_eq!(kept(&mailbox, agent).review.comments[2].resolved_by, "");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An agent with no branch (worktree-per-feature off): the reviewer is shown the files nib
    /// saw it change in the shared folder, comments on them there, and its rounds snapshot that
    /// folder under the agent's own name, to show what changed since.
    #[test]
    fn a_reviewer_of_an_agent_with_no_branch_reviews_its_files_in_the_shared_folder() {
        let dir = std::env::temp_dir().join(format!("nibd-review-shared-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (mailbox, root) = (dir.join("mailbox"), dir.join("root"));
        fs::create_dir_all(&root).unwrap();
        let sh = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&root).args(args).output().is_ok_and(|o| o.status.success());
        if !sh(&["init", "-q", "-b", "trunk"]) {
            return; // no git on this machine
        }
        for args in [&["config", "user.name", "T"][..], &["config", "user.email", "t@example.com"], &["config", "commit.gpgsign", "false"]] {
            assert!(sh(args));
        }
        fs::write(root.join("calc.py"), "def sum(xs):\n    return 0\n").unwrap();
        fs::write(root.join("notes.md"), "mine\n").unwrap();
        assert!(sh(&["add", "-A"]) && sh(&["commit", "-q", "-m", "first"]));
        let (agent, me) = ("claude-1", "claude-2");
        mail::make_own(&mailbox, agent).unwrap();
        mail::make_own(&mailbox, me).unwrap();
        // It changed calc.py; the user changed notes.md, which is not its.
        fs::write(root.join("calc.py"), "def sum(xs):\n    return sum(xs)\n").unwrap();
        fs::write(root.join("notes.md"), "mine, edited\n").unwrap();
        let entry = |id: &str, files: Vec<String>| mail::Entry { id: id.into(), name: id.into(), assistant: "Claude Code".into(), model: None, task: "t".into(), busy: false, files, mode: "auto".into() };
        mail::write_roster(&mailbox, &[entry(agent, vec!["calc.py".into()]), entry(me, vec![])]);
        let go = |args: &[&str]| reviewer_run(&mailbox, me, agent, Some(&root), &args.iter().map(|a| a.to_string()).collect::<Vec<_>>());

        let (out, code) = go(&["work"]);
        assert!(code == 0 && out.starts_with("no branch: worktree-per-feature is off") && out.contains("files:  calc.py\n") && out.contains("diff HEAD -- calc.py") && !out.contains("notes.md"), "{out}");
        assert!(!out.contains("since the last round"));
        assert_eq!(go(&["comment", "--on", "calc.py:2", "Recursion."]).1, 0);
        assert_eq!(go(&["comment", "--on", "gone.py:2", "?"]).1, 1);
        // Carried out, then sent with the folder as it is, kept under the agent's name.
        for l in mail::collect(&mailbox) {
            if let Ok(Report::Review(op)) = serde_json::from_str::<Report>(&l.text) {
                reviewer_edit(&mailbox, agent, op, None).unwrap();
            }
        }
        let snap = crate::diff::snapshot(&root, &crate::diff::shared_label(agent)).expect("a snapshot");
        assert!(sh(&["rev-parse", "--verify", "-q", "refs/nib/rounds/shared/claude-1"]));
        assert!(matches!(reviewer_edit(&mailbox, agent, ReviewerOp::Send, Some(snap.clone())).unwrap(), Some(AiReview::Sent { round: 1, .. })));
        assert!(go(&["work"]).0.contains(&format!("since the last round (1): git -C {} diff {snap} -- calc.py", root.display())));
        let c = load(&mailbox, agent, &root).comments.remove(0);
        assert_eq!((c.path.as_deref(), c.anchor.as_str()), (Some("calc.py"), "    return sum(xs)"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
