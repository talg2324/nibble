---
name: nib-work
description: Do a feature request or a bug fix the organized way when nib runs you as an agent — research it, write a plan the user can see, work on a branch of your own in a work tree of your own (`nib-work`), check it, and hand it over with `nib-mail done` so the user reviews it like a pull request and lands it as one commit. Required whenever you are asked to add, change or fix files in a git repository and `nib-work status` says `wpf: on` (worktree-per-feature, the default) — however small the change. With `wpf: off`, only when the user asks for a branch. Not for questions or research with no change asked for.
---

# A feature or a bug fix, on your own branch

The user sees your work in nib's Review tab as a pull request: your plan beside your changes.
When you say you are done they accept it (your branch lands on theirs as **one commit**, and
your session ends), look at it first, or write back to you. Other agents may be working in the
same project at the same time; on your own branch you cannot step on each other.

## First: is it required?

```sh
nib-work status          # its last line: wpf: on|off
```

- **`wpf: on`** (worktree-per-feature, the user's WPF switch; on unless they turned it off):
  **every** change to files goes through the steps below, a one-line fix too. Never edit the
  project folder you started in. nib holds you to it: Claude Code's edit tools are refused
  there, nib writes to you if you change a file there anyway, and `nib-mail done` refuses
  while anything you changed is still changed there. Accepting work that is not on a branch
  commits nothing, so it would sit uncommitted in the user's tree.
- **`wpf: off`**: change the project folder directly, and tell the other agents what you touch
  (the **nib-agent-mailbox** skill). Accepting commits nothing for you: say in `nib-mail done`
  which files you changed. Use the steps below only if the user asks for a branch.

Do not decide this from the size of the job or from what other agents do: `wpf:` decides.

Four steps, in this order. A bug fix is the same as a feature; where it differs is marked.

## A. Research

Read before you plan: the code involved, how it is tested, the project's notes for agents.
Find out what already exists that you can reuse.

- **Bug fix:** reproduce the bug first, and find its cause. A fix for a bug you have not seen
  fail is a guess.

Change nothing yet.

## B. Plan

**First decide: does the user approve this plan, or do you go on?** In any mode, and in auto
mode too, **hand the plan over for approval** when the request leaves choices the user would
want a say in:

- several reasonable ways to do it, or a design to pick (what the interface looks like, which
  library, where it lives);
- a scope that is not clear: "make it better", "add X" with no details, "grow this into …";
- behaviour or a look the user will see and has not described;
- a large change, or one across many parts.

The user values this: they comment on the plan line by line in the chat and you iterate before
any code is written. **When in doubt, hand it over.** Go on without approval only when the
request is already clear: it says what to change and where, a bug with a clear cause, a
decision the user already made, a small mechanical change. And only in `mode: auto`; in any
other mode the user approves every plan.

Write the plan as Markdown: a `# title` that says what will be done (it names your work),
what you found, the changes you will make and where (with a change map when it crosses a
boundary: below), and how you will check them. Short: what a reviewer needs to hold your
changes against.

### Draw the change

Steps in a list say in what order you will work; a reviewer wants to see **where the change
sits**: what it touches, which boundaries it crosses, what flows differently after. Draw that
as a Mermaid change map in the plan (a ` ```mermaid ` block; nib draws it in the chat and in
the Review tab, beside your changes).

- **When:** required when the change crosses a package (its own `Cargo.toml`, `package.json`,
  `pyproject.toml`, `go.mod`) or a process boundary. Optional inside one. Never for a
  one-file fix.
- **Two levels.** *Project level*: processes, packages, stores, services, and how they talk; no
  control flow. *Code level*: `path::symbol` nodes, with conditions and loops where the logic
  is the point. One of each at most per part; split a diagram past 20 nodes.
- **Nodes are real things, edges real relations** (calls, data flow, reads, writes, IPC). The
  steps stay in prose: a flowchart of your plan's steps is not a change map.
- **Code nodes** are plain boxes labelled with a path from the project's folder, or
  `path::symbol`, and exactly one class: `:::new`, `:::changed`, `:::removed` or `:::context`.
  Anything outside the project: `:::ext`.
- **Shapes**, only these: `cyl` data store, `cloud` remote service, `{…}` condition (exactly
  two exits, `-- true -->` and `-- false -->`), `doc` file or config on disk, `h-cyl` queue or
  stream, `("…")` / `(["…"])` process, service or actor. A loop is a `subgraph` with
  `class L loop`. A `sequenceDiagram` suits an exchange between processes.
- **No colours:** no `classDef`, `style` or `linkStyle`. nib draws the classes.

```mermaid
flowchart LR
  subgraph tided["tided (daemon)"]
    S["crates/tided/src/serve.rs::serve"]:::context
    P["crates/tided/src/pool.rs::Pool::fill"]:::changed
    D["crates/tided/src/drain.rs"]:::new
  end
  DB@{ shape: cyl, label: "pool.db" }
  U(["tide CLI"]):::ext
  U -- request --> S --> P -- writes --> DB
  P -- "when full" --> D
```

nib checks the diagrams: `nib-work plan` refuses a plan whose code nodes name paths or symbols
that are not there (or are, when marked `:::new`), that uses other shapes or colours, or that
names files in several packages with no diagram; `nib-work start` holds a plan you handed over
for approval to the same. **Before you hand a plan over, run `nib-work check FILE`** and fix
what it says.

In the Review tab, a code node whose file your branch changes can be clicked: it takes the user
to that file, at the symbol. So keep the map true to the work: `nib-mail done` holds you back
once when a node marked new, changed or removed has no changes, or a file you changed is on no
node (notes and lock files aside). Record the plan again with what you did, or, if the map is
right as it is, run `nib-mail done` again.

**To hand it over** (Claude Code): load the plan tools if they are deferred
(`ToolSearch` with `select:EnterPlanMode,ExitPlanMode`), call `EnterPlanMode`, research, then
`ExitPlanMode` with the plan. nib shows it rendered in the chat; the user approves it or sends
it back with comments. Sent back: answer every comment, revise, and hand in the whole plan
again. nib records the plan you hand over as your plan. A harness with no plan to approve
(Codex, OpenCode): record the plan (below), show it in your reply, and wait.

**To go on without approval**, record it:

```sh
nib-work status          # the mode you work in is on its `mode:` line
nib-work plan FILE       # or: nib-work plan -   (reads the plan from stdin)
```

- Put the file in `$NIB_SCRATCH`, not in the project.
- The plan changed while you worked (or after it was approved)? Run `nib-work plan` again:
  the user always sees the current one.

## C. Branch, do it, check it

```sh
nib-work start SLUG          # a feature: branch nib/feat/SLUG
nib-work start SLUG --fix    # a bug fix: branch nib/fix/SLUG
```

`SLUG` is two to four words for the job (`csv-export`, `login-timeout`). It refuses until a
plan is recorded. It prints the folder of your work tree, `$NIBDIR/worktrees/` + your name in
nib's agent list (the slug when you have none yet): **from here on, work only there.**

Already changed files in the project folder (before you knew, or by mistake)? Add `--carry`:
`nib-work start SLUG --carry` moves what you changed there into your new work tree and puts
those files back as they were. With a branch already, `nib-work carry` does the same. Check
the diff afterwards: if another agent had changed one of those files too, its change came along.

- `cd` into it at the start of each command, and use absolute paths under it for the files you
  read and edit. The project folder you started in is not yours to change any more.
- It holds the tracked files only: no build output, no dependencies folder, no `.env`, nothing
  untracked or ignored. Build or install what you need there; copy a config file if you must.
- Commit as you go, in commits that make sense. They become one commit when the work lands, so
  do not polish history.
- Do not switch branches in the work tree, and do not merge into the user's branch or push:
  landing is the user's.
- Sub-agents of your own that edit files edit in your work tree too: give them its path.
- Need another checkout (a baseline to measure against)? Make it under `$NIB_SCRATCH`
  (`git worktree add --detach "$NIB_SCRATCH/base"`): nib removes work trees there when you end.
  Never elsewhere: nothing would clean it up.

Then check your work, in the work tree: build it, run the tests that cover it, and try the
change itself.

- **Bug fix:** show that what failed in step A no longer fails, and leave a test that would
  catch it again when the project has tests.

## D. Hand it over

```sh
nib-mail done --asked "…" [--found "…"] --did "…"
```

As the **nib-finished** skill says (at most 100 words; say what is not done or not checked).
It refuses, naming the files, while anything you changed is still changed in the project
folder: `nib-work carry`, check, and run it again.
`--did` becomes the subject of the commit that lands your work, so start it with what changed.
Run it last, then stop. Your reply before it: a line or two, not the summary again, and not
"ready for you to land" (with auto-review on, a reviewer reads it first).

What comes back:

- **Nothing: you are ended.** The work landed.
- **A message from the user.** The job is not finished: go on in your work tree, then run
  `nib-mail done` again.
- **A review** (see below).
- **A message that starts with a note that your branch was landed** (`(nib: the user landed
  your branch on … as one commit …)`). The user took what you had and you go on: your branch
  and work tree are still yours, and the branch now starts from what landed, so there is nothing
  left to land yet. Do what the rest of the message asks, in the same work tree, record the
  plan again if it changes (`nib-work plan`), and run `nib-mail done` again when that part is
  done.
- **A note that your branch could not be landed.** The user's branch moved on, or the two
  conflict:

  ```sh
  nib-work sync      # merges the user's branch into yours
  ```

  Resolve what it reports (in your work tree: fix the files, `git add`, `git commit`), check
  your work again, and run `nib-mail done` again. If the note says something only the user can
  fix, say so in your reply and wait.

## A review

The user can comment on your changes line by line, and on your plan, and send the comments to
you: a message that starts `(nib: the user reviewed your work: round N …)` and lists each open
comment with its id, the file and lines (or `your plan` and its lines), and the lines' text as
they were when it was written.

With **auto-review** on, nib's reviewer reads your work first, as soon as you run
`nib-mail done`: its rounds start `(nib: nib's auto-reviewer reviewed your work: round N …)`, and
the user is asked to accept your work only once it signs off. Its comments (by `reviewer`) are
answered exactly like the user's; it resolves its own when your answer or change settles them,
and the user resolves theirs. Disagree with a reason when you think a comment is wrong: the
user decides on what you and the reviewer do not agree on.

```sh
nib-review comments            # the open comments again (--all: the resolved ones too)
nib-review reply ID "…"        # answer one
```

- Take them one by one. Make the change in your work tree, or, if you think it should not be
  made, say why. Either way **answer every comment** with `nib-review reply`: what you
  changed (and where), or your reason. One or two sentences; the user reads it under their
  comment, next to the code.
- A comment "on the work as a whole" is about no line in particular.
- A comment on `your plan:LINES` is about the plan you recorded, and quotes the lines it is
  about. If it changes what you will do: revise the plan, record it again (`nib-work plan`),
  change the work to match, then answer the comment like any other. If it is a question about
  the plan, the answer is your reply.
- Line numbers are from when the comment was written; if you have changed the file since, find
  the lines by their quoted text.
- You cannot resolve a comment: the user does, when your answer satisfies them. A comment that
  comes back in the next round was not satisfied: read what they added under it.
- A comment may change the plan. Then record the new plan (`nib-work plan`).
- When all are answered: check your work again (step C's checks), commit, and run
  `nib-mail done` again. The user then sees what changed since their review.

## Not this way

- A question, an explanation, a review with no change asked for: just answer.
- `wpf: off`, or the project is not a git repository (`nib-work start` says so): work in the
  project folder, and tell the other agents what you touch (the **nib-agent-mailbox** skill).
- The user asks you to edit in place while `wpf: on`: tell them worktree-per-feature is on and
  that the WPF switch in the agents tab turns it off; do not work around it.

If `nib-work` is not found you are not running inside nib's agents tab: plan in your reply and
work as you normally would.
