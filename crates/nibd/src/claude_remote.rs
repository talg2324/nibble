//! Remote Control for a Claude Code chat: the same session, reachable from the Claude app and
//! claude.ai/code as well as from nib, with the user's own Claude login.
//!
//! # What Claude Code does (seen on 2.1.319, 2026-12-01)
//!
//! None of this is in Claude Code's documentation for the `-p` / stream-json mode nib runs it in
//! (its docs cover Remote Control for interactive sessions only), so a later release may change
//! it. The lines it was learned from are in `tests/fixtures/claude-remote/`.
//!
//! - **Turning it on.** `--remote-control` is ignored with `-p`. A control request on stdin
//!   does it, before or after the first message:
//!   `{"type":"control_request","request_id":…,"request":{"subtype":"remote_control","enabled":true}}`.
//!   The reply (`control_response`, `subtype: "success"`) carries `session_url`
//!   (`https://claude.ai/code/session_…`) and `bridge_session_id`; `system` / `bridge_state`
//!   says `ready`, then `connected`. Asked again while on: the same URL, nothing else.
//! - **When it can't.** A `bridge_state` `failed` with a readable `detail` and
//!   `failure_kind: "terminal"`, and an error reply (`subtype: "error"`, `error`) with the same
//!   text: an API key (`ANTHROPIC_API_KEY`), a setup token, Bedrock / Vertex / a gateway, an
//!   organization that has it turned off. `policy_disabled` is the organization turning it off
//!   while it is on.
//! - **Turning it off.** `enabled: false`: a success reply, no `bridge_state`. The web session is
//!   archived; turned on again later, it is a new one, empty.
//! - **Another process for the same conversation** (`--resume`, then on again), with no off in
//!   between: the same web session, history and all. So nib never turns it off when it replaces
//!   or ends a process, only when the user does.
//! - **The title.** `--name` at start, or `{"subtype":"rename_session","title":…}` at any time
//!   (`system` / `session_title_changed` follows). Without either it is made from the host name.
//! - **Messages typed there** come out on stdout only with `--replay-user-messages`: a `user`
//!   line with `isReplay: true` and `origin: {"kind":"human"}`, its content a string, or blocks
//!   (`text`, and `image` with base64 `source`). With that flag nib's own messages come back too,
//!   with the `uuid` nib gave them and no `origin`: nib puts a fresh one on every message it
//!   writes, and drops the echo. A message sent mid-turn is replayed at once and joins the
//!   running turn.
//! - **Answered there.** A permission prompt, an `AskUserQuestion` or a plan (`ExitPlanMode`)
//!   still comes to nib as `can_use_tool`; answered on the web, nib gets
//!   `{"type":"control_cancel_request","request_id":…}` for it, and the turn goes on. (Answered
//!   in nib, the web's copy closes.)
//! - **Changed there.** The mode: `system` / `status` with `permissionMode`. The model: the next
//!   turn's `system` / `init`. Stop: the same as nib's `interrupt`. `/compact`: the usual
//!   `compact_boundary`, plus replayed `<command-name>` / `<local-command-stdout>` lines (no
//!   `origin`). `/clear`: `conversation_reset`, and every line after it has a new `session_id`
//!   (which `history::Recorder::session` takes, as it takes any).
//! - A finished background command can start a turn nobody sent (`result.origin.kind`
//!   `"task-notification"`): that is not Remote Control's, and comes either way.

use crate::history::Recorder;
use nib_proto::{AiEvent, AiId, AiImage, AiMode, AiRemote, AiRemoteState, ServerMsg, ServerNotify};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

/// The `uuid`s of the messages nib wrote, until their echo comes back.
pub type Sent = Arc<Mutex<HashSet<String>>>;

/// What a request of nib's is answered under: `{PREFIX}on-{id}` and so on.
const PREFIX: &str = "nib-rc-";

/// A fresh id in the shape Claude Code takes for a message's `uuid` (a version 4 UUID).
pub fn uuid() -> String {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let seed = format!("{}-{now}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let mut b: [u8; 16] = Sha256::digest(seed.as_bytes())[..16].try_into().expect("16 of 32");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

/// One Claude Code chat's side of Remote Control: what nib writes to its stdin for it.
pub struct Link {
    sent: Sent,
    /// Keeps whether it is on, with the conversation.
    rec: Arc<Mutex<Recorder>>,
    tx: Sender<ServerMsg>,
    id: AiId,
    /// The project's folder name: the title starts with it.
    project: String,
    /// What the agent is called (after its task), once it is.
    name: Mutex<Option<String>>,
}

impl Link {
    pub fn new(rec: Arc<Mutex<Recorder>>, tx: Sender<ServerMsg>, id: AiId, root: &Path) -> Link {
        let project = root.file_name().map_or_else(|| root.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
        Link { sent: Sent::default(), rec, tx, id, project, name: Mutex::new(None) }
    }

    pub fn sent(&self) -> Sent {
        Arc::clone(&self.sent)
    }

    /// What the session is called there: the project, then the agent.
    pub fn title(&self) -> String {
        match self.name.lock().unwrap().as_deref() {
            Some(n) => format!("{} · {n}", self.project),
            None => self.project.clone(),
        }
    }

    /// A message from nib (`content`: a string, or blocks), with a `uuid` of its own so its echo
    /// is known.
    pub fn user(&self, out: &mut impl Write, content: Value) {
        let uuid = uuid();
        self.sent.lock().unwrap().insert(uuid.clone());
        let msg = json!({ "type": "user", "uuid": uuid, "message": { "role": "user", "content": content } });
        let _ = writeln!(out, "{msg}").and_then(|_| out.flush());
    }

    /// The user turned it on or off. Kept with the conversation; the chat hears at once.
    pub fn set(&self, out: &mut impl Write, on: bool) {
        self.rec.lock().unwrap().set_remote(on);
        if on {
            self.request(out, "rename", json!({ "subtype": "rename_session", "title": self.title() }));
            self.request(out, "on", json!({ "subtype": "remote_control", "enabled": true }));
        } else {
            self.request(out, "off", json!({ "subtype": "remote_control", "enabled": false }));
        }
        let state = if on { AiRemoteState::Connecting } else { AiRemoteState::Off };
        self.tell(AiRemote { state, message: None });
    }

    /// A new process for the conversation (another model, reopened, restarted): on again if it
    /// was, as the same session there. `name`: what the agent is called now.
    pub fn started(&self, out: &mut impl Write, name: Option<&str>) {
        *self.name.lock().unwrap() = name.map(str::to_string);
        if self.rec.lock().unwrap().remote() {
            self.set(out, true);
        }
    }

    /// The agent was named (after its task): the title there follows, if it is on.
    pub fn renamed(&self, out: &mut impl Write, name: &str) {
        *self.name.lock().unwrap() = Some(name.to_string());
        if self.rec.lock().unwrap().remote() {
            self.request(out, "rename", json!({ "subtype": "rename_session", "title": self.title() }));
        }
    }

    fn request(&self, out: &mut impl Write, what: &str, request: Value) {
        let msg = json!({ "type": "control_request", "request_id": format!("{PREFIX}{what}-{}", self.id), "request": request });
        let _ = writeln!(out, "{msg}").and_then(|_| out.flush());
    }

    fn tell(&self, remote: AiRemote) {
        let event = AiEvent::Remote(remote);
        let _ = self.tx.send(ServerMsg::Notify(ServerNotify::AiEvent { id: self.id, event }));
    }
}

/// Claude Code's name for a mode, read back.
pub fn mode_named(m: &str) -> Option<AiMode> {
    match m {
        "default" | "manual" => Some(AiMode::Manual),
        "acceptEdits" => Some(AiMode::AcceptEdits),
        "plan" => Some(AiMode::Plan),
        "auto" => Some(AiMode::Auto),
        _ => None,
    }
}

/// The lines of Claude Code's stream that are Remote Control's, as `AiEvent`s: `None` for a line
/// that is not (the caller reads it as ever). `sent`: `Link::sent`; `asks`: the session's
/// pending prompts (`Session::Stream`), one answered elsewhere leaves them.
pub fn read(v: &Value, sent: &Sent, asks: &Mutex<HashMap<String, Value>>) -> Option<Vec<AiEvent>> {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let kind = v.get("type").and_then(Value::as_str)?;
    let subtype = s(v, "subtype");
    match (kind, subtype.as_deref()) {
        ("user", _) if v.get("isReplay").and_then(Value::as_bool) == Some(true) => {
            let content = v.pointer("/message/content");
            let blocks = content.and_then(Value::as_array);
            // A tool's result is the turn's, whatever it is marked.
            if blocks.into_iter().flatten().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) {
                return None;
            }
            if s(v, "uuid").is_some_and(|u| sent.lock().unwrap().remove(&u)) {
                return Some(vec![]);
            }
            // Typed by a person elsewhere. Anything else replayed (the lines a slash command
            // leaves) says nothing new.
            if v.pointer("/origin/kind").and_then(Value::as_str) != Some("human") {
                return Some(vec![]);
            }
            let mut text: Vec<String> = Vec::new();
            let mut images: Vec<AiImage> = Vec::new();
            match content {
                Some(Value::String(t)) => text.push(t.clone()),
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => text.extend(s(b, "text")),
                            Some("image") if b.pointer("/source/type").and_then(Value::as_str) == Some("base64") => {
                                let media_type = b.pointer("/source/media_type").and_then(Value::as_str).unwrap_or("image/png").to_string();
                                if let Some(data) = b.pointer("/source/data").and_then(Value::as_str).and_then(crate::web::unbase64) {
                                    images.push(AiImage { media_type, data });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            Some(vec![AiEvent::RemoteUser { text: text.join("\n"), images }])
        }
        // nib never clears a conversation this way: it was done there.
        ("conversation_reset", _) => Some(vec![AiEvent::RemoteUser { text: "/clear".into(), images: vec![] }]),
        // A prompt answered there.
        ("control_cancel_request", _) => {
            let request = s(v, "request_id")?;
            asks.lock().unwrap().remove(&request);
            Some(vec![AiEvent::AskResolved { request }])
        }
        // Its mode, changed there (or here: the answer to `set_mode` says it too).
        ("system", Some("status")) => Some(v.get("permissionMode").and_then(Value::as_str).and_then(mode_named).map(AiEvent::Mode).into_iter().collect()),
        ("system", Some("bridge_state")) => {
            let detail = s(v, "detail");
            let remote = match s(v, "state").as_deref() {
                Some("ready") => AiRemote { state: AiRemoteState::Connecting, message: None },
                Some("connected") => AiRemote { state: AiRemoteState::Connected, message: None },
                // It gives up for good: off.
                Some("failed") if s(v, "failure_kind").is_none_or(|k| k == "terminal") => AiRemote { state: AiRemoteState::Failed, message: detail.or_else(|| Some("Remote Control failed".into())) },
                Some("policy_disabled") => AiRemote { state: AiRemoteState::Failed, message: detail.or_else(|| Some("Remote Control was turned off by your organization's policy".into())) },
                // Anything else is on the way to connected (again).
                other => AiRemote { state: AiRemoteState::Connecting, message: detail.or(other.map(str::to_string)) },
            };
            Some(vec![AiEvent::Remote(remote)])
        }
        ("control_response", _) => {
            let id = v.pointer("/response/request_id").and_then(Value::as_str)?.strip_prefix(PREFIX)?;
            let error = (v.pointer("/response/subtype").and_then(Value::as_str) == Some("error")).then(|| v.pointer("/response/error").and_then(Value::as_str).unwrap_or("Remote Control could not be turned on").to_string());
            let event = match (id.split('-').next(), error) {
                (Some("on"), Some(message)) => Some(AiRemote { state: AiRemoteState::Failed, message: Some(message) }),
                (Some("off"), _) => Some(AiRemote { state: AiRemoteState::Off, message: None }),
                // On: `bridge_state` says how it goes. A rename: nothing to show.
                _ => None,
            };
            Some(event.map(AiEvent::Remote).into_iter().collect())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines in `tests/fixtures/claude-remote/NAME.jsonl`.
    fn fixture(name: &str) -> Vec<Value> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-remote").join(format!("{name}.jsonl"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn all(lines: &[Value], sent: &Sent, asks: &Mutex<HashMap<String, Value>>) -> Vec<AiEvent> {
        lines.iter().filter_map(|v| read(v, sent, asks)).flatten().collect()
    }

    #[test]
    fn uuids_are_version_4_and_differ() {
        let (a, b) = (uuid(), uuid());
        assert_ne!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "4");
        assert!("89ab".contains(&a[19..20]), "{a}");
    }

    #[test]
    fn turning_it_on_then_off() {
        let (sent, asks) = (Sent::default(), Mutex::default());
        let got = all(&fixture("enable"), &sent, &asks);
        let states: Vec<AiRemoteState> = got.iter().filter_map(|e| if let AiEvent::Remote(r) = e { Some(r.state) } else { None }).collect();
        assert_eq!(states, [AiRemoteState::Connecting, AiRemoteState::Connected, AiRemoteState::Off]);
    }

    #[test]
    fn an_api_key_fails_with_claudes_words() {
        let (sent, asks) = (Sent::default(), Mutex::default());
        let got = all(&fixture("api-key"), &sent, &asks);
        assert_eq!(got.len(), 2, "{got:?}");
        for e in got {
            let AiEvent::Remote(r) = e else { panic!("{e:?}") };
            assert_eq!(r.state, AiRemoteState::Failed);
            assert!(r.message.unwrap().starts_with("Remote Control requires claude.ai subscription auth"));
        }
    }

    #[test]
    fn nibs_own_message_comes_back_and_is_dropped_once() {
        let sent = Sent::default();
        sent.lock().unwrap().insert("11111111-2222-4333-8444-555555555555".into());
        let echo = &fixture("echo")[0];
        assert_eq!(read(echo, &sent, &Mutex::default()), Some(vec![]));
        assert!(sent.lock().unwrap().is_empty());
        // Not nib's (any more), and no person typed it: still nothing to show.
        assert_eq!(read(echo, &sent, &Mutex::default()), Some(vec![]));
    }

    #[test]
    fn a_message_typed_there_with_a_picture() {
        let got = all(&fixture("web-messages"), &Sent::default(), &Mutex::default());
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got[0], AiEvent::RemoteUser { text: "change beta to gamma in notes.txt".into(), images: vec![] });
        let AiEvent::RemoteUser { text, images } = &got[1] else { panic!("{:?}", got[1]) };
        assert_eq!(text, "what is this?");
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/png");
        assert!(images[0].data.starts_with(b"\x89PNG"));
    }

    #[test]
    fn slash_commands_typed_there() {
        let got = all(&fixture("slash-commands"), &Sent::default(), &Mutex::default());
        // `/compact`'s own lines say nothing (its `compact_boundary` is read as ever); `/clear`
        // is said once.
        assert_eq!(got, [AiEvent::RemoteUser { text: "/clear".into(), images: vec![] }]);
    }

    #[test]
    fn a_prompt_answered_there_leaves_nibs_pending_ones() {
        let asks: Mutex<HashMap<String, Value>> = Mutex::default();
        asks.lock().unwrap().insert("64d92961-6b13-41b5-bfac-e766309d5e54".into(), json!({}));
        let lines = fixture("answered-there");
        // The prompt itself is the reader's (`can_use_tool`), not this one's.
        assert_eq!(read(&lines[0], &Sent::default(), &asks), None);
        assert_eq!(read(&lines[1], &Sent::default(), &asks), Some(vec![AiEvent::AskResolved { request: "64d92961-6b13-41b5-bfac-e766309d5e54".into() }]));
        assert!(asks.lock().unwrap().is_empty());
    }

    #[test]
    fn the_mode_changed_there() {
        let got = all(&fixture("mode"), &Sent::default(), &Mutex::default());
        assert_eq!(got, [AiEvent::Mode(AiMode::AcceptEdits), AiEvent::Mode(AiMode::Auto), AiEvent::Mode(AiMode::Plan), AiEvent::Mode(AiMode::Manual)]);
    }

    #[test]
    fn a_rename_says_nothing_and_other_replies_are_not_its() {
        let rename = json!({"type":"control_response","response":{"subtype":"success","request_id":"nib-rc-rename-4"}});
        assert_eq!(read(&rename, &Sent::default(), &Mutex::default()), Some(vec![]));
        let mode = json!({"type":"control_response","response":{"subtype":"success","request_id":"nib-mode-4","response":{"mode":"plan"}}});
        assert_eq!(read(&mode, &Sent::default(), &Mutex::default()), None);
    }

    #[test]
    fn the_title_is_the_project_then_the_agent() {
        let dir = std::env::temp_dir().join(format!("nib-remote-title-{}", std::process::id()));
        let rec = Arc::new(Mutex::new(Recorder::new(&dir, nib_proto::AiAgent::Claude, None)));
        let (tx, _rx) = std::sync::mpsc::channel();
        let link = Link::new(rec, tx, 3, Path::new("/home/ada/tidepool"));
        assert_eq!(link.title(), "tidepool");
        let mut out = Vec::new();
        link.renamed(&mut out, "fix-tide-table");
        assert_eq!(link.title(), "tidepool · fix-tide-table");
        // Off: the title there is not touched.
        assert!(out.is_empty());
    }
}
