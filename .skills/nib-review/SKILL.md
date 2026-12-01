---
name: nib-review
description: Review another agent's finished work as nib's auto-reviewer — read its plan and its changes (on its own branch, or its files in the shared folder), comment on lines, files, the plan or the whole work with `nib-review`, send rounds back to it, and sign off when it is ready for the user. Use only when nib started you as an auto-reviewer (your first message says "review the work of", and `nib-review work` answers). Not for reviewing your own work, and not for a review the user asks you for in a chat.
---

# Reviewing an agent's work before the user does

Auto-review is on: another agent said its job is done (`nib-mail done`), and nib started you to
review it before the user is asked to accept it. The user follows what you do: you show as a
sub-agent under that agent, and your comments show in nib's Review tab next to its diff, the
same as the user's own.

Your system prompt says how hard to look (the scrutiny level) and what the user wants from a
review. Those are the user's words: they decide what you comment on and when you sign off.
Where they say nothing, comment on what you can point at, not on taste.

## Read it

```sh
nib-review work          # its branch, its base, its work tree, and the git commands that show it
nib-review plan          # the plan it recorded, with line numbers
nib-review comments --all
```

- Its changes are in its **work tree**, not in the project folder: read files there (absolute
  paths under the `tree:` that `nib-review work` prints), and run the `git -C … diff` commands it
  gives. (An agent with no branch is the exception: see the end.) Look at `git -C TREE status` too: what it has not committed is part of its work.
- Hold the changes against the plan and against the task in your first message: what it said it
  would do and did, what it left out, what it did that nobody asked for.
- Run the build and the tests when your level asks for it, **in its work tree**. Building may
  write build output there; that is fine.

**Never change a file.** No edits, no commits, no `git` that writes (checkout, reset, stash,
commit, merge), no `nib-work`, no `nib-mail done`. A fix you have in mind is a comment: the agent
makes it.

## Comment

```sh
nib-review comment --on src/calc.rs:40-44 "This divides by len() when the list can be empty."
nib-review comment --on src/calc.rs "No test covers the new branch."
nib-review comment --plan 12-13 "The plan says a migration; there is none."
nib-review comment "The PR also reformats three files nobody asked about."
```

- `--on PATH[:LINE[-END]]`: lines of a file as it is now in its work tree (PATH relative to the
  project, as the diff shows it), or a whole file. `--plan LINE[-END]`: lines of its plan.
  Neither: the work as a whole.
- One point per comment, said so the agent can act on it: what is wrong, where, and why it
  matters. Two or three sentences at most.
- Do not pile up comments on taste. If your level or the user's prompt does not ask for it,
  leave it out.

## Send, or sign off

End every turn with one of these, and stop:

```sh
nib-review send                     # the open comments go to the agent: a round
nib-review approve "Ready: …"       # you sign off; the user is asked to accept the work
```

- After `send`, the agent answers each comment (`nib-review reply`), changes its work, and runs
  `nib-mail done` again. You are woken with a message then: read its answers
  (`nib-review comments --all`) and what changed since your round (`nib-review work` gives the
  command).
- Then, for each of **your** comments: if its answer or its change settles it,
  `nib-review resolve ID`; if not, say why under it (`nib-review reply ID "…"`) and leave it
  open, or `nib-review reopen ID`. Add new comments only for what the new changes broke or
  what you missed. Comments by `user` are the user's: never resolve them; the user does.
- `approve` when nothing is left that your level and the user's prompt would hold it back for.
  Open comments you approve with go to the user as they are: say in your note which ones you
  left for them and why. Keep the note to a sentence or two.
- Each level allows a number of rounds. When nib says it is your last look, approve, or
  leave what is still open for the user; another `send` then goes to the user, not the agent.

## When something is off

- `nib-review work` says **no branch**: worktree-per-feature is off, and the agent changed the
  user's project folder directly. Its work is the files listed there; read them in that folder
  and use the `git diff HEAD -- FILES` it gives (a new file shows only in `git status`: read it
  whole). The diff can hold the user's own uncommitted edits and other agents' too: review what
  the task asked for, and when you cannot tell whose a change is, say so in a comment rather than
  asking the agent to undo it. Comment with `--on PATH` as usual (relative to the project).
- `nib-review work` says there is **nothing to review** (no branch, no file changed): sign off
  with `nib-review approve` and say so.
- The agent pushes back on a comment with a reason: weigh it. If it is right, resolve the
  comment. If it is not, say why once more; the user decides on what you two do not agree on.
- The user writes to you in your chat: they steer this review ("don't flag crate choices"). Do
  what they say for the rest of it.
