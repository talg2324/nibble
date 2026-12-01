# Claude Code's stream-json lines for Remote Control

What `claude -p --input-format stream-json --output-format stream-json --replay-user-messages`
printed while a session was driven from claude.ai/code (Claude Code 2.1.319, 2026-12-01). They
pin down the contract described in `crates/nibd/src/claude_remote.rs`, which no Claude Code
documentation covers; `claude_remote`'s tests read them.

Changed from what was recorded: paths and session ids (ada / tidepool), the claude.ai session
URL, request ids (to the ones nib sends: `nib-rc-on-N` and so on), and the screenshot in
`web-messages.jsonl` (a 1×1 PNG). `echo.jsonl`, `web-messages.jsonl` and the `/compact` half of `slash-commands.jsonl` were
written back from the session's output as it was shown, the log itself being gone; the `/clear`
half was recorded again (2026-12-01), with its session ids as they came: the new one first appears
on `system` / `init`, and `new_conversation_id` is not it.

| File | What happened |
|---|---|
| `enable.jsonl` | on (`ready`, the reply, `connected`), a rename, then off |
| `api-key.jsonl` | on, with `ANTHROPIC_API_KEY` set: refused |
| `echo.jsonl` | nib's own message, coming back with the `uuid` nib gave it |
| `web-messages.jsonl` | typed on the web: a message, then a picture with a question |
| `slash-commands.jsonl` | `/compact`, then `/clear`, typed on the web; each ends with a `result` |
| `answered-there.jsonl` | an `AskUserQuestion`, answered on the web |
| `mode.jsonl` | the mode changed from nib and from the web |
