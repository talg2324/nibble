//! Auto-review: when an agent on its own branch says its job is done (`nib-mail done`), the
//! user is not asked yet. A reviewer agent is started (or woken) instead: a chat of its own,
//! shown as a sub-agent of the agent it reviews, opened with `AiOpen::reviews` so its
//! `nib-review` writes in that agent's review. It comments and sends rounds, which go to the
//! agent like the user's own review; the agent answers and says it is done again, which wakes
//! the reviewer with what changed. Only when the reviewer signs off (or the user skips it, or
//! it has sent as many rounds as its level allows) is the agent's word shown to the user, with
//! what the review came to.
//!
//! What a level means is the user's (`[ai.review]`, `ReviewConfig`); nib only carries the
//! prompts and counts the rounds.

use super::{Chat, Msg, Session, Turn, Who};
use crate::app::{App, Message};
use iced::Task;
use nib_editor::config::{ReviewConfig, REVIEW_LEVEL_NAMES};
use nib_proto::{AiAgent, AiFinished, AiId, AiMode, AiReview};

/// One agent's auto-review: as the reviewed agent (`level`, `reviewer`, `held`, the counts)
/// or as the reviewer (`reviews`).
#[derive(Debug, Default, Clone)]
pub struct Auto {
    /// `off`, `low`, `medium` or `high`: this agent's level (`R` cycles it).
    pub level: String,
    /// It is a reviewer: the key of the chat whose work it reviews.
    pub reviews: Option<u64>,
    /// Its reviewer's chat, once there is one.
    pub reviewer: Option<u64>,
    /// Its word that the job is done, held while the reviewer works on it.
    pub held: Option<AiFinished>,
    /// Rounds the reviewer sent in this review.
    pub rounds: u32,
    /// The agent has the reviewer's last round and has not said it is done again.
    pub answering: bool,
    /// The work reviewed has no branch: its files in the shared project folder.
    pub shared: bool,
    /// The review's threads, and how many are open, as last heard.
    pub threads: u32,
    pub open: u32,
    /// How the last review ended.
    pub end: Option<End>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The reviewer signed off, saying this.
    Approved(String),
    /// The user skipped it.
    Skipped,
    /// It sent as many rounds as its level allows and still did not sign off.
    Limit,
}

impl Auto {
    /// The agent's word is held: the reviewer has it ("under review").
    pub fn under_review(&self) -> bool {
        self.held.is_some()
    }

    /// What the review came to, for the finish dialog and the chat.
    pub fn summary(&self) -> Option<String> {
        let end = self.end.as_ref()?;
        let rounds = match self.rounds {
            0 => "no rounds".to_string(),
            1 => "1 round".to_string(),
            n => format!("{n} rounds"),
        };
        // Its comments, when it wrote any.
        let threads = match self.threads {
            0 => String::new(),
            n => format!(" · {n} thread{} · {} accepted · {} open", if n == 1 { "" } else { "s" }, n - self.open.min(n), self.open),
        };
        let s = match end {
            End::Approved(_) if self.rounds == 0 && self.threads == 0 => format!("Auto-reviewed ({}): signed off, no comments", self.level),
            End::Approved(_) => format!("Auto-reviewed ({}): signed off after {rounds}{threads}", self.level),
            End::Skipped => format!("Auto-review ({}) skipped by you after {rounds}{threads}", self.level),
            End::Limit => format!("Auto-review ({}): not signed off after {rounds}{threads}: you decide", self.level),
        };
        // No branch: what was reviewed is the files nib saw it change in the user's folder.
        Some(if self.shared { format!("{s} · reviewed in your folder: the files nib saw it change; your own and other agents' edits there may show") } else { s })
    }
}

/// What the reviewer's sessions add to its assistant's system prompt: its role and the level's
/// prompt (the user's, else nib's).
fn reviewer_prompt(cfg: &ReviewConfig, level: &str) -> String {
    let mut p = String::from(
        "You are nib's auto-reviewer. Another agent says it finished a job; before the user sees it, you review its work: \
         its plan and its changes, against the task it was given. Load the nib-review skill (nib:nib-review) first. \
         You read and you run checks; you never change a file (no edits, no commits, no git commands that write). \
         Everything you say about the work goes through `nib-review` (comment, send, approve): the agent and the user read it there. \
         End every turn with `nib-review send` (your comments go to the agent) or `nib-review approve` (you sign off).",
    );
    if let Some(level) = cfg.level_prompt(level) {
        p.push_str("\n\n");
        p.push_str(&level);
    }
    p
}

impl App {
    /// The chat with key `key`.
    fn ai_chat_ix(&self, key: u64) -> Option<usize> {
        self.ai.chats.iter().position(|c| c.key == key)
    }

    fn ai_session_of(c: &Chat) -> Option<AiId> {
        match c.session {
            Session::Ready(id) => Some(id),
            _ => None,
        }
    }

    /// Chat `i` said its job is done (`f`): hold it for its reviewer instead of asking the user,
    /// when auto-review is on for it and its work is on a branch of its own. `None`: not held.
    pub(super) fn ai_review_hold(&mut self, i: usize, id: AiId, f: &AiFinished) -> Option<Task<Message>> {
        let c = &self.ai.chats[i];
        if c.auto.reviews.is_some() || c.auto.level == "off" {
            return None;
        }
        // Its work: on a branch of its own, or (worktree-per-feature off) the files it changed in
        // the shared folder. With it on, files left there are refused at accepting instead.
        let branch = self.diff_branch(id).is_some();
        let shared = !branch && !self.ai.wpf && !f.stray.is_empty();
        if !branch && !shared {
            // Nothing to review: said so, and asked as before.
            if f.stray.is_empty() {
                self.ai.chats[i].turns.push(Turn::new(Who::Review, "not auto-reviewed: it changed no files nib knows of".to_string()));
            }
            return None;
        }
        if branch && !f.stray.is_empty() {
            return None;
        }
        let level = c.auto.level.clone();
        let c = &mut self.ai.chats[i];
        if c.auto.held.is_none() {
            // A new review (the first, or after the user sent it back to work): counted afresh.
            (c.auto.rounds, c.auto.end) = (0, None);
        }
        c.auto.shared = shared;
        c.auto.held = Some(f.clone());
        c.auto.answering = false;
        // Handed over, not finished: it turns into the finish when the review ends.
        c.turns.push(Turn::new(Who::Handed, f.text()));
        let reviewer = c.auto.reviewer.and_then(|k| self.ai_chat_ix(k)).filter(|j| Self::ai_session_of(&self.ai.chats[*j]).is_some());
        match reviewer {
            Some(j) => {
                let rid = Self::ai_session_of(&self.ai.chats[j]).expect("filtered");
                let rounds = self.ai.chats[i].auto.rounds;
                let last = match self.ai.review.round_limit() {
                    Some(limit) if rounds >= limit => format!(" This is your last look ({limit} round(s)): sign off, or what is open goes to the user as it is."),
                    _ => String::new(),
                };
                let text = if rounds == 0 {
                    format!("(nib: the agent said its job is done again:\n{}\nReview its work as it is now (`nib-review work`), at {level}.{last})", f.text())
                } else {
                    format!("(nib: the agent answered round {rounds} and says it is done again:\n{}\nRead its answers (`nib-review comments --all`) and what changed since your round (`nib-review work` has the command). Resolve what is settled, reopen or add what is not, then send or approve.{last})", f.text())
                };
                self.ai_tell(rid, text);
                Some(Task::none())
            }
            None => Some(self.ai_review_open(i, &level, f)),
        }
    }

    /// Start chat `i`'s reviewer at `level`, with `f` (what it said it did) in its brief.
    fn ai_review_open(&mut self, i: usize, level: &str, f: &AiFinished) -> Task<Message> {
        let cfg = self.ai.review.clone();
        let c = &self.ai.chats[i];
        let agent = cfg.agent.as_deref().and_then(AiAgent::from_id).or(c.agent).unwrap_or(AiAgent::Claude);
        // A model picked with no assistant of its own counts only when this agent's assistant has
        // it (it was picked from another agent's list).
        let picked = cfg.model.clone().filter(|m| cfg.agent.is_some() || self.ai_models(agent).iter().any(|x| &x.id == m));
        let chosen = picked.or_else(|| (Some(agent) == c.agent).then(|| c.chosen.clone()).flatten());
        let effort = cfg.effort.clone().or_else(|| c.effort.clone());
        let task = c.turns.iter().find(|t| t.who == Who::User).map(|t| t.text.clone()).unwrap_or_default();
        let name = super::stage::agent_name(c).unwrap_or_else(|| "the agent".to_string());
        let reviewed = c.key;
        let key = self.ai.next_key;
        self.ai.next_key += 1;
        let place = if c.auto.shared {
            format!("\n\nIt has no branch of its own (worktree-per-feature is off): its work is the files nib saw it change in the user's project folder ({}), where the user's own and other agents' edits may show too.", f.stray.join(", "))
        } else {
            String::new()
        };
        let brief = format!(
            "(nib: review the work of {name} at scrutiny {level}.)\n\nThe task it was given:\n{task}\n\nWhat it says it did:\n{}{place}\n\n\
             Start with `nib-review work` (where its work is, and the git commands that show it) and `nib-review plan`. \
             Comment with `nib-review comment`, then `nib-review send`, or sign off with `nib-review approve`.",
            f.text()
        );
        let mut r = Chat {
            key,
            agent: Some(agent),
            chosen,
            effort,
            mode: AiMode::Auto,
            name: Some(format!("review-{name}")),
            auto: Auto { level: level.to_string(), reviews: Some(reviewed), ..Default::default() },
            ..Default::default()
        };
        r.prompt = iced::widget::text_editor::Content::with_text(&reviewer_prompt(&cfg, level));
        r.turns.push(Turn::new(Who::User, brief.clone()));
        r.queued = Some(brief);
        r.busy = true;
        self.ai.chats.push(r);
        let j = self.ai.chats.len() - 1;
        let c = &mut self.ai.chats[i];
        c.auto.reviewer = Some(key);
        self.ai_as(j, |a| a.ai_start(agent))
    }

    /// The reviewer in chat `j` sent a round or signed off.
    pub(super) fn ai_review_event(&mut self, j: usize, r: AiReview) -> Task<Message> {
        let Some(i) = self.ai.chats[j].auto.reviews.and_then(|k| self.ai_chat_ix(k)) else { return Task::none() };
        match r {
            AiReview::Sent { round, message, threads, open } => {
                let limit = self.ai.review.round_limit();
                let c = &mut self.ai.chats[i];
                c.auto.rounds += 1;
                (c.auto.threads, c.auto.open) = (threads, open);
                // Past the round limit: the user decides on what is open.
                if let Some(limit) = limit.filter(|l| c.auto.rounds > *l) {
                    c.auto.rounds = limit;
                    return self.ai_review_release(i, End::Limit);
                }
                c.turns.push(Turn::new(Who::Review, format!("auto-review round {round}: {open} open comment{}", if open == 1 { "" } else { "s" })));
                let Some(id) = Self::ai_session_of(c) else { return Task::none() };
                // Its word stays held: it is still under review while it answers.
                let held = c.auto.held.clone();
                c.auto.answering = true;
                self.ai_tell(id, message);
                self.ai.chats[i].auto.held = held;
                Task::none()
            }
            AiReview::Approved { note, threads, open } => {
                let c = &mut self.ai.chats[i];
                (c.auto.threads, c.auto.open) = (threads, open);
                self.ai_review_release(i, End::Approved(note))
            }
        }
    }

    /// Chat `i`'s review is over: its word that the job is done goes to the user, with what the
    /// review came to.
    fn ai_review_release(&mut self, i: usize, end: End) -> Task<Message> {
        let c = &mut self.ai.chats[i];
        let Some(f) = c.auto.held.take() else { return Task::none() };
        let note = match &end {
            End::Approved(n) if !n.trim().is_empty() => format!("\nThe reviewer: {}", n.trim().replace('\n', " ")),
            _ => String::new(),
        };
        c.auto.end = Some(end);
        c.auto.answering = false;
        // The word it handed over is its finish now, with what the review came to: told once,
        // in the finish (the card shows it while it is asked; the chat keeps it after).
        let summary = c.auto.summary().unwrap_or_default();
        let text = format!("{}\nReview: {summary}{note}", f.text());
        match c.turns.iter().rposition(|t| t.who == Who::Handed) {
            Some(k) => (c.turns[k].who, c.turns[k].text) = (Who::Done, text),
            None => c.turns.push(Turn::new(Who::Done, text)),
        }
        c.finished = Some(f);
        if i == self.ai.cur && self.ai.front {
            self.ai.accepting = true;
        }
        Task::none()
    }

    /// Skip chat `i`'s review (or, `i` being a reviewer, the review it does): the reviewer is
    /// ended, its comments stay, and the agent's word goes to the user now.
    pub(super) fn ai_review_skip(&mut self, i: usize) -> Task<Message> {
        let i = match self.ai.chats.get(i).and_then(|c| c.auto.reviews) {
            Some(k) => match self.ai_chat_ix(k) {
                Some(i) => i,
                None => return Task::none(),
            },
            None => i,
        };
        if !self.ai.chats[i].auto.under_review() {
            return self.flash_info("no review under way for this agent");
        }
        let t = self.ai_review_release(i, End::Skipped);
        let k = self.ai.chats[i].auto.reviewer.take();
        let kill = match k.and_then(|k| self.ai_chat_ix(k)) {
            Some(j) => self.ai_kill(j),
            None => Task::none(),
        };
        Task::batch([t, kill])
    }

    /// The agent in chat `key` is ended or its work landed: every reviewer of it is ended (the
    /// one it knows of, and any it lost track of, one replaced while it was starting), and its
    /// review starts afresh the next time it says it is done.
    pub(super) fn ai_review_end(&mut self, key: u64) -> Task<Message> {
        if let Some(i) = self.ai_chat_ix(key) {
            let a = &mut self.ai.chats[i].auto;
            (a.reviewer, a.held, a.rounds, a.answering, a.end) = (None, None, 0, false, None);
        }
        let mut kills = Vec::new();
        while let Some(j) = self.ai.chats.iter().position(|c| c.auto.reviews == Some(key)) {
            // Not its reviewer any more: ending it leaves the agent alone.
            self.ai.chats[j].auto.reviews = None;
            kills.push(self.ai_kill(j));
        }
        Task::batch(kills)
    }

    /// Chat `i`'s scrutiny level, saved as the one new agents start with.
    pub(super) fn ai_review_level(&mut self, i: usize, level: String) -> Task<Message> {
        if !REVIEW_LEVEL_NAMES.contains(&level.as_str()) {
            return self.flash_warn(format!("auto-review levels: {}", REVIEW_LEVEL_NAMES.join(", ")));
        }
        let Some(c) = self.ai.chats.get_mut(i).filter(|c| c.auto.reviews.is_none()) else { return Task::none() };
        c.auto.level = level.clone();
        self.ai.review.level = level.clone();
        Task::batch([self.ai_save_review(), self.flash_info(format!("auto-review: {level}"))])
    }

    /// The round limit one step up or down (1 … 5, then none), for every level: saved.
    pub(super) fn ai_review_rounds(&mut self, up: bool) -> Task<Message> {
        self.ai.review.step_rounds(up);
        self.ai_save_review()
    }

    /// The round limit is now `n` (`0`: none), from `nib ctl ai review rounds`: saved.
    pub(in crate::app) fn ai_review_rounds_set(&mut self, n: u32) -> Task<Message> {
        self.ai.review.rounds = (n != nib_editor::config::DEFAULT_REVIEW_ROUNDS).then_some(n);
        self.ai_save_review()
    }

    /// The shown agent's level (a reviewer's: the level it reviews at).
    pub(in crate::app) fn ai_review_level_shown(&self) -> String {
        self.ai.auto.level.clone()
    }

    /// `level`'s review prompt is now `text` (empty: nib's), from `nib ctl ai review prompt` or
    /// the pane's reset: saved.
    pub(in crate::app) fn ai_review_prompt_set(&mut self, level: &str, text: String) -> Task<Message> {
        if !REVIEW_LEVEL_NAMES[1..].contains(&level) {
            return self.flash_warn(format!("auto-review prompts: {}", REVIEW_LEVEL_NAMES[1..].join(", ")));
        }
        // An edit waiting to be saved in another level goes with this one.
        self.ai.take_review_editors();
        self.ai.review.set_level_prompt(level, &text);
        let shown = self.ai.review.level_prompt(level).unwrap_or_default();
        self.ai.review_prompts.insert(level.to_string(), iced::widget::text_editor::Content::with_text(&shown));
        self.ai.review_save_seq += 1;
        self.ai_save_review()
    }

    /// The reviewer's assistant (`None`: the reviewed agent's): its model and thinking level go
    /// back to that assistant's own, as the ones picked may not be its. Saved.
    pub(super) fn ai_review_agent(&mut self, agent: Option<String>) -> Task<Message> {
        (self.ai.picking, self.ai.pick_reviewer) = (false, false);
        if self.ai.review.agent != agent {
            (self.ai.review.agent, self.ai.review.model, self.ai.review.effort) = (agent, None, None);
        }
        self.ai_save_review()
    }

    /// The reviewer's model (`None`: the reviewed agent's, or its assistant's own). Saved.
    pub(super) fn ai_review_model(&mut self, model: Option<String>) -> Task<Message> {
        self.ai.review.model = model;
        self.ai_save_review()
    }

    /// The reviewer's thinking level (`None`: the reviewed agent's). Saved.
    pub(super) fn ai_review_effort(&mut self, effort: Option<String>) -> Task<Message> {
        self.ai.review.effort = effort;
        self.ai_save_review()
    }

    /// The `[ai.review]` choices to config.toml, off the UI thread.
    pub(super) fn ai_save_review(&self) -> Task<Message> {
        let r = self.ai.review.clone();
        Task::perform(
            async move { nib_editor::Config::save_ai_review(&r).err().map(|e| format!("{e:#}")) },
            |e| Message::Ai(Msg::Saved(e)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_say_how_it_ended() {
        let mut a = Auto { level: "medium".into(), rounds: 2, threads: 3, open: 1, ..Default::default() };
        assert_eq!(a.summary(), None);
        a.end = Some(End::Approved("fine".into()));
        assert_eq!(a.summary().unwrap(), "Auto-reviewed (medium): signed off after 2 rounds · 3 threads · 2 accepted · 1 open");
        a.end = Some(End::Limit);
        assert!(a.summary().unwrap().ends_with("you decide"));
        a.shared = true;
        assert!(a.summary().unwrap().contains("· reviewed in your folder"));
        assert!(reviewer_prompt(&ReviewConfig::default(), "low").ends_with("Sign off as soon as nothing like that is left."));
        let mut cfg = ReviewConfig { prompt: Some("Left from an old config.".into()), ..Default::default() };
        cfg.set_level_prompt("low", "Bugs only. No Rust idioms.");
        let p = reviewer_prompt(&cfg, "low");
        assert!(p.ends_with("Bugs only. No Rust idioms.") && !p.contains("Scrutiny: low") && !p.contains("old config"));
        assert!(reviewer_prompt(&cfg, "high").contains("Scrutiny: high"));
        cfg.set_level_prompt("low", ReviewConfig::default_level_prompt("low").unwrap());
        assert!(!cfg.level_prompt_is_own("low") && cfg.levels.is_empty(), "nib's again: nothing of the user's left");
    }
}
