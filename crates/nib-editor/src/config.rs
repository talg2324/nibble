//! Single TOML config file. nibble's defaults live in code (the `default_*` functions and the
//! client's theme table); the file only holds what the user changed and is applied over them at
//! startup and on reload. The settings UI writes back only values that differ from the defaults.
//! Location: `$NIB_CONFIG`, else `$XDG_CONFIG_HOME/nib/config.toml`,
//! else `~/.config/nib/config.toml` (also on macOS), `%APPDATA%\nib\config.toml` on Windows.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub editor: EditorConfig,
    /// `nib @name` targets.
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    /// chord -> command name (or "none").
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// Colours as "#rrggbb". Unset keys use the built-in defaults.
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub window: WindowConfig,
    /// `[lsp.<name>]`: language servers, applied over nibd's built-in ones.
    #[serde(default)]
    pub lsp: BTreeMap<String, LspServerConfig>,
    #[serde(default)]
    pub ai: AiConfig,
    /// `[languages.<name>]`: grammars loaded at runtime (written by `nib grammar add`).
    #[serde(default)]
    pub languages: BTreeMap<String, LanguageEntry>,
    /// `[compile.<lang>]`: what runs when a file is saved (Typst, LaTeX), applied over the
    /// built-in entries.
    #[serde(default)]
    pub compile: BTreeMap<String, CompileConfig>,
}

/// `[compile.<lang>]`: a compiler run on the daemon's machine each time a file of the language is
/// saved, its output PDF shown beside the source. nib has built-in entries for `typst` and
/// `latex`; one with either name changes only the fields it sets, any other name adds one (then
/// `command` and `extensions` are needed). Placeholders, in `command` and `pdf`: `{main}` the
/// file to compile (the saved one, or the root it names on a `% !TEX root = …` /
/// `// !typst root = …` line), `{dir}` its folder, `{root}` the folder nib has open (or `{dir}`
/// when the file is outside it), `{stem}` its name without the extension, `{pdf}` the output.
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CompileConfig {
    /// argv; a bare program name is looked up on the daemon's machine. `[]` turns it off.
    pub command: Option<Vec<String>>,
    /// File extensions it compiles, without the dot.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// The PDF it writes. Default `{dir}/{stem}.pdf`.
    pub pdf: Option<String>,
}

/// `[languages.<name>]`: a language whose grammar is a shared library in `grammars/` beside
/// config.toml, with queries in `queries/<name>/`. A built-in name (bash, json, yaml, toml,
/// markdown, html) replaces the built-in.
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageEntry {
    /// `grammars/<grammar>.{dylib,so,dll}` and its `tree_sitter_<grammar>` symbol. Default: the name.
    pub grammar: Option<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Whole file names (`Makefile`).
    #[serde(default)]
    pub filenames: Vec<String>,
    /// Interpreters on a `#!` line.
    #[serde(default)]
    pub shebangs: Vec<String>,
    /// Other names a Markdown fence or an injection may use (`js`, `rs`).
    #[serde(default)]
    pub aliases: Vec<String>,
}

/// `[ai]`: the AI panel.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiConfig {
    /// List OpenCode's cloud models too. Off: only the ones whose weights are on the machine
    /// with the code (pulled with Ollama).
    #[serde(default)]
    pub cloud_models: bool,
    /// The assistant last picked (`claude`, `codex`, `grok`, `opencode`): new agents start with
    /// it. Written by nib when a model is picked.
    pub agent: Option<String>,
    /// The model last picked for `agent`; unset: the one the assistant is set up with.
    pub model: Option<String>,
    /// A new agent opens the assistant / model dropdown. Off: it starts with the last one.
    #[serde(default = "yes")]
    pub pick_model: bool,
    /// The thinking level last used (`high`, …): new agents start with it when their assistant
    /// has that level. Unset: the assistant's own. Written by nib when an agent starts.
    pub effort: Option<String>,
    /// The system prompt last used: new agents start with it. Written by nib when an agent
    /// starts.
    pub prompt: Option<String>,
    /// Seconds the mouse rests on a picture in the chat before it is shown four times bigger.
    #[serde(default = "default_image_zoom_delay")]
    pub image_zoom_delay: f32,
    /// Worktree-per-feature: an agent that changes files does it on a branch of its own
    /// that lands on yours as one commit (`nib-work`), and is held to it. Off: agents change the
    /// project folder and nothing is committed for them. The WPF switch in the agents tab.
    #[serde(default = "yes")]
    pub worktree_per_feature: bool,
    /// `[ai.review]`: auto-review.
    #[serde(default)]
    pub review: ReviewConfig,
}

/// `[ai.review]`: auto-review. When an agent on its own branch says its job is done, a
/// reviewer agent reads its plan and its changes first, comments, and goes back and forth with
/// it until it signs off; only then is the user asked to accept the work.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReviewConfig {
    /// `off`, `low`, `medium` or `high`: what new agents start with.
    #[serde(default = "default_review_level")]
    pub level: String,
    /// Left from when one prompt went with every level: accepted so an old config.toml still
    /// loads, never used, and removed the next time nib saves `[ai.review]`.
    pub prompt: Option<String>,
    /// The reviewer's assistant (`claude`, `codex`, …); unset: the reviewed agent's.
    pub agent: Option<String>,
    /// The reviewer's model; unset: the reviewed agent's when it is the same assistant, else
    /// that assistant's own.
    pub model: Option<String>,
    /// The reviewer's thinking level; unset: the reviewed agent's.
    pub effort: Option<String>,
    /// How many rounds the reviewer may send before the user is asked anyway, at every level;
    /// `0`: no limit. Unset: `DEFAULT_REVIEW_ROUNDS`.
    pub rounds: Option<u32>,
    /// `[ai.review.levels.<level>]`: the user's own prompt for a level, in place of nib's
    /// (`REVIEW_LEVELS`); the one edited in the auto-review pane.
    #[serde(default)]
    pub levels: std::collections::BTreeMap<String, ReviewLevel>,
}

/// `[ai.review.levels.<level>]`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReviewLevel {
    /// In place of nib's prompt for this level.
    pub prompt: Option<String>,
    /// Left from when each level had its own round limit (now `[ai.review] rounds`): accepted
    /// so an old config.toml still loads, never used, and removed the next time nib saves.
    pub rounds: Option<u32>,
}

fn default_review_level() -> String {
    "medium".to_string()
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self { level: default_review_level(), prompt: None, agent: None, model: None, effort: None, rounds: None, levels: Default::default() }
    }
}

/// The scrutiny levels, in order, `off` first.
pub const REVIEW_LEVEL_NAMES: [&str; 4] = ["off", "low", "medium", "high"];

/// The reviewer's round limit until the user picks one (`[ai.review] rounds`).
pub const DEFAULT_REVIEW_ROUNDS: u32 = 2;

/// The highest round limit short of none: the pane's stepper goes 1 … this, then no limit.
pub const MAX_REVIEW_ROUNDS: u32 = 5;

/// nib's own prompt for each level but `off`: what a level means until the user says otherwise
/// (`[ai.review.levels.<level>]`).
pub const REVIEW_LEVELS: [(&str, &str); 3] = [
    (
        "low",
        "Scrutiny: low. Read the plan and the diff. Comment only on what is wrong: behaviour that \
does not do what the task or the plan says, a bug you can point at, a step of the plan left out \
or something done that the plan did not mention. Do not comment on style, naming or taste. \
Sign off as soon as nothing like that is left.",
    ),
    (
        "medium",
        "Scrutiny: medium. Read the plan and the diff, and run the project's build and the tests \
that cover the change. Comment on what is wrong (behaviour against the task and the plan, bugs, \
a broken build or test) and on what is missing: tests for the new behaviour, errors not handled, \
needless complexity. Leave style and taste alone unless it hides a bug. Sign off when what is \
left is a matter of taste.",
    ),
    (
        "high",
        "Scrutiny: high. Read the plan and the diff, then the code around it. Build, run the tests, \
and try the change itself the way a user would. Comment on correctness and missing tests, then \
on design: does it fit how the codebase already does things, is something reused that exists, \
are names and structure clear, is anything slow for no reason. Make a second pass over the whole \
diff before you send. Sign off only when you would land it yourself.",
    ),
];

impl ReviewConfig {
    /// The prompt for `level`: the user's, else nib's (`None`: `off`, or no such level).
    pub fn level_prompt(&self, level: &str) -> Option<String> {
        let own = self.levels.get(level).and_then(|l| l.prompt.clone()).filter(|p| !p.trim().is_empty());
        own.or_else(|| Self::default_level_prompt(level).map(str::to_string))
    }

    /// nib's own prompt for `level` (`None`: `off`, or no such level).
    pub fn default_level_prompt(level: &str) -> Option<&'static str> {
        REVIEW_LEVELS.iter().find(|(n, _)| *n == level).map(|(_, p)| *p)
    }

    /// Whether `level`'s prompt is the user's own rather than nib's.
    pub fn level_prompt_is_own(&self, level: &str) -> bool {
        self.levels.get(level).and_then(|l| l.prompt.as_deref()).is_some_and(|p| !p.trim().is_empty())
    }

    /// `level`'s prompt is now `text`: the user's own, or back to nib's when it is empty or
    /// nib's.
    pub fn set_level_prompt(&mut self, level: &str, text: &str) {
        let text = text.trim();
        let own = (!text.is_empty() && Self::default_level_prompt(level).is_none_or(|d| d.trim() != text)).then(|| text.to_string());
        match own {
            Some(p) => self.levels.entry(level.to_string()).or_default().prompt = Some(p),
            None => {
                self.levels.remove(level);
            }
        }
    }

    /// How many rounds the reviewer may send before the user is asked anyway (`None`: no
    /// limit).
    pub fn round_limit(&self) -> Option<u32> {
        match self.rounds.unwrap_or(DEFAULT_REVIEW_ROUNDS) {
            0 => None,
            n => Some(n),
        }
    }

    /// The round limit one step up (`up`) or down the stepper: 1 … `MAX_REVIEW_ROUNDS`, then
    /// none; it stops at either end.
    pub fn step_rounds(&mut self, up: bool) {
        let next = match (self.round_limit(), up) {
            (None, true) => None,
            (None, false) => Some(MAX_REVIEW_ROUNDS),
            (Some(n), true) if n >= MAX_REVIEW_ROUNDS => None,
            (Some(n), true) => Some(n + 1),
            (Some(n), false) => Some(n.saturating_sub(1).max(1)),
        };
        self.rounds = match next {
            None => Some(0),
            Some(n) if n == DEFAULT_REVIEW_ROUNDS => None,
            n => n,
        };
    }
}

fn yes() -> bool {
    true
}

pub fn default_image_zoom_delay() -> f32 {
    1.0
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            cloud_models: false,
            agent: None,
            model: None,
            pick_model: true,
            effort: None,
            prompt: None,
            image_zoom_delay: default_image_zoom_delay(),
            worktree_per_feature: true,
            review: ReviewConfig::default(),
        }
    }
}

/// `[lsp.<name>]`: a language server. They run inside nibd, on the machine with the code. nibd
/// has built-in ones (`python`: ty, `rust`: rust-analyzer, `go`: gopls, `typescript`:
/// typescript-language-server, `c`: clangd, `typst`: tinymist, `latex`: texlab); an entry with one of those names changes only the
/// fields it sets, any other name adds a server (then `command` and `extensions` are needed).
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LspServerConfig {
    /// argv, e.g. `["rust-analyzer"]`; a bare name is looked up in `$PATH`, `~/.local/bin`,
    /// `~/.cargo/bin`, `~/go/bin` and the like (never inside the project). `[]` turns it off.
    pub command: Option<Vec<String>>,
    /// File extensions it serves, without the dot. Taken away from any other server.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Files marking a project root; the topmost directory holding one is the server's root.
    #[serde(default)]
    pub roots: Vec<String>,
}

/// `[window]`: initial size (logical pixels) and fullscreen.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowConfig {
    #[serde(default = "default_window_width")]
    pub width: f32,
    #[serde(default = "default_window_height")]
    pub height: f32,
    #[serde(default)]
    pub fullscreen: bool,
}

pub fn default_window_width() -> f32 {
    1200.0
}

pub fn default_window_height() -> f32 {
    800.0
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self { width: default_window_width(), height: default_window_height(), fullscreen: false }
    }
}

/// `[theme]`: UI colour key -> "#rrggbb" (keys are listed in the client's theme table; unknown
/// keys are reported there), plus `[theme.syntax]`.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct ThemeConfig {
    /// Syntax scope -> colour, e.g. `keyword = "#569cd6"`, `"string.regexp" = "#d16969"`.
    #[serde(default)]
    pub syntax: BTreeMap<String, String>,
    #[serde(flatten)]
    pub colors: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorConfig {
    #[serde(default = "default_tab")]
    pub tab_width: usize,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    /// "auto" (GPU, falling back to CPU; on WSL nib finds the GPU setup once and caches it, see
    /// `nib/src/gpu_pick.rs`), "cpu" (tiny-skia; use on GPU-less VMs), "gpu" (wgpu).
    #[serde(default = "default_renderer")]
    pub renderer: String,
    /// Code font family (e.g. "JetBrains Mono"). Unset = the system monospace font.
    #[serde(default)]
    pub font: Option<String>,
    /// Line height as a multiple of the font size.
    #[serde(default = "default_line_height")]
    pub line_height: f32,
    /// Show the shortcut cheat-sheet pane.
    #[serde(default)]
    pub beginner_mode: bool,
    /// Who last committed the selected lines, when and in which commit: dim, after the
    /// selection's last line.
    #[serde(default = "default_true")]
    pub blame: bool,
    /// The review tab shows a change's old and new lines side by side (`v` there switches).
    #[serde(default = "default_true")]
    pub diff_split: bool,
    /// Settings → Languages was shown once on startup (set when it closes).
    #[serde(default)]
    pub languages_offered: bool,
    /// File extensions whose long lines wrap at the pane's edge (Alt+Z switches one tab).
    #[serde(default = "default_soft_wrap")]
    pub soft_wrap: Vec<String>,
}

fn default_soft_wrap() -> Vec<String> {
    ["tex", "typ", "bib", "md"].map(String::from).to_vec()
}

fn default_true() -> bool {
    true
}

pub fn default_line_height() -> f32 {
    1.4
}

pub fn default_font_size() -> f32 {
    14.0
}

fn default_renderer() -> String {
    "auto".into()
}

fn default_tab() -> usize {
    4
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            tab_width: default_tab(),
            font_size: default_font_size(),
            renderer: default_renderer(),
            font: None,
            line_height: default_line_height(),
            beginner_mode: false,
            blame: true,
            diff_split: true,
            soft_wrap: default_soft_wrap(),
            languages_offered: false,
        }
    }
}

/// `[profiles.<name>]`: a place nib can open, as `nib @name` or from the SSH panel. The SSH panel
/// and `nib ctl ssh …` write these back with `Config::save_profile` / `Config::remove_profile`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Host alias from ~/.ssh/config, a hostname, or user@host.
    pub ssh: Option<String>,
    /// WSL distro name (Windows only).
    pub wsl: Option<String>,
    /// Project root on the target machine. `~` allowed.
    pub root: String,
    /// Use this nibd on the target instead of uploading a bundled one.
    pub nibd: Option<String>,
    /// ssh only: login name (`ssh -l`). Leave unset to use ~/.ssh/config or `user@` in `ssh`.
    pub user: Option<String>,
    /// ssh only: port (`ssh -p`).
    pub port: Option<u16>,
    /// ssh only: private key file (`ssh -i`).
    pub identity: Option<String>,
    /// ssh only: jump host(s) (`ssh -J`), e.g. `bastion` or `me@bastion:2222`.
    pub jump: Option<String>,
    /// Folders opened as the root on this machine, most recent first (`root` is the first).
    /// The SSH panel offers them when connecting again.
    #[serde(default)]
    pub roots: Vec<String>,
}

/// Roots remembered per profile.
pub const MAX_ROOTS: usize = 8;

impl Profile {
    /// Make `root` the current root and the first remembered one.
    pub fn use_root(&mut self, root: &str) {
        // A profile written by hand has only `root`: that one was used too.
        if self.roots.is_empty() && !is_home(&self.root) {
            self.roots.push(self.root.clone());
        }
        self.root = root.to_owned();
        // Home is where every connection starts, not a project: never remembered.
        self.roots.retain(|r| r != root && !is_home(r));
        if !is_home(root) {
            self.roots.insert(0, root.to_owned());
        }
        self.roots.truncate(MAX_ROOTS);
    }

    /// The project folders used here, most recent first. Home only when there is nothing else.
    pub fn all_roots(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for r in std::iter::once(&self.root).chain(&self.roots) {
            if !is_home(r) && !v.contains(r) {
                v.push(r.clone());
            }
        }
        if v.is_empty() {
            v.push(self.root.clone());
        }
        v
    }
}

/// `~` (or `~/`): the home folder, which is no project.
fn is_home(root: &str) -> bool {
    matches!(root.trim_end_matches('/'), "~" | "")
}

/// How to reach an ssh host: what `ssh` gets on its command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshHost {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<String>,
    pub jump: Option<String>,
}

impl SshHost {
    /// The options before the host on ssh's command line. Values never start with `-`
    /// (`Profile::check`), so none of them can be read as another option.
    pub fn args(&self) -> Vec<String> {
        let mut a = Vec::new();
        let mut push = |flag: &str, v: &Option<String>| {
            if let Some(v) = v {
                a.push(flag.to_owned());
                a.push(v.clone());
            }
        };
        push("-l", &self.user);
        push("-p", &self.port.map(|p| p.to_string()));
        push("-i", &self.identity);
        push("-J", &self.jump);
        a
    }

    /// `user@host:port`, as people write it.
    pub fn display(&self) -> String {
        let user = self.user.as_ref().map(|u| format!("{u}@")).unwrap_or_default();
        let port = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{user}{}{port}", self.host)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Local {
        nibd: Option<String>,
    },
    Ssh {
        ssh: SshHost,
        nibd: Option<String>,
    },
    Wsl {
        distro: String,
        nibd: Option<String>,
    },
}

/// A profile name: what follows `@` on the command line and the key under `[profiles]`.
pub fn check_profile_name(name: &str) -> anyhow::Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(['-', '.'])
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok {
        anyhow::bail!("profile name {name:?}: use letters, digits, '-', '_' or '.' (not first), up to 64");
    }
    Ok(())
}

/// A value that ends up as one argument of `ssh`: one word that can't pass for an option.
fn check_word(field: &str, v: &str) -> anyhow::Result<()> {
    if v.is_empty() {
        anyhow::bail!("{field} is empty");
    }
    if v.starts_with('-') {
        anyhow::bail!("{field} {v:?} can't start with '-'");
    }
    if v.chars().any(|c| c.is_whitespace() || c.is_control()) {
        anyhow::bail!("{field} {v:?} can't contain spaces or control characters");
    }
    Ok(())
}

/// A path: may contain spaces, but not line breaks, and can't pass for an option.
fn check_path(field: &str, v: &str) -> anyhow::Result<()> {
    if v.trim().is_empty() {
        anyhow::bail!("{field} is empty");
    }
    if v.starts_with('-') {
        anyhow::bail!("{field} {v:?} can't start with '-'");
    }
    if v.chars().any(char::is_control) {
        anyhow::bail!("{field} can't contain control characters");
    }
    Ok(())
}

impl Profile {
    pub fn target(&self) -> anyhow::Result<Target> {
        self.check()?;
        Ok(match (&self.ssh, &self.wsl) {
            (Some(h), _) => Target::Ssh {
                ssh: SshHost {
                    host: h.clone(),
                    user: self.user.clone(),
                    port: self.port,
                    identity: self.identity.clone(),
                    jump: self.jump.clone(),
                },
                nibd: self.nibd.clone(),
            },
            (None, Some(d)) => Target::Wsl {
                distro: d.clone(),
                nibd: self.nibd.clone(),
            },
            (None, None) => Target::Local {
                nibd: self.nibd.clone(),
            },
        })
    }

    /// "ssh", "wsl" or "local".
    pub fn kind(&self) -> &'static str {
        match (&self.ssh, &self.wsl) {
            (Some(_), _) => "ssh",
            (None, Some(_)) => "wsl",
            (None, None) => "local",
        }
    }

    /// Everything a profile has to be before nib runs anything with it. Profiles also come from
    /// agents (`nib ctl ssh add`), so nothing in here may become an extra ssh option.
    pub fn check(&self) -> anyhow::Result<()> {
        if self.ssh.is_some() && self.wsl.is_some() {
            anyhow::bail!("a profile sets `ssh` or `wsl`, not both");
        }
        if self.ssh.is_none() {
            for (k, set) in [("user", self.user.is_some()), ("port", self.port.is_some()), ("identity", self.identity.is_some()), ("jump", self.jump.is_some())] {
                if set {
                    anyhow::bail!("`{k}` only applies to ssh profiles");
                }
            }
        }
        if let Some(h) = &self.ssh {
            check_word("host", h)?;
        }
        if let Some(d) = &self.wsl {
            check_word("wsl distro", d)?;
        }
        if let Some(u) = &self.user {
            check_word("user", u)?;
        }
        if let Some(j) = &self.jump {
            check_word("jump", j)?;
        }
        if self.port == Some(0) {
            anyhow::bail!("port 0 is not a port");
        }
        if let Some(i) = &self.identity {
            check_path("identity", i)?;
        }
        if let Some(n) = &self.nibd {
            check_path("nibd", n)?;
        }
        for r in &self.roots {
            check_path("roots", r)?;
        }
        check_path("root", &self.root)
    }

    /// Write this profile into `t`. Keys this profile doesn't set are removed; a key whose value
    /// changes keeps its trailing comment.
    fn write_into(&self, t: &mut toml_edit::Table) {
        use toml_edit::Value;
        let fields: [(&str, Option<Value>); 9] = [
            ("ssh", self.ssh.as_deref().map(Value::from)),
            ("wsl", self.wsl.as_deref().map(Value::from)),
            ("user", self.user.as_deref().map(Value::from)),
            ("port", self.port.map(|p| Value::from(i64::from(p)))),
            ("identity", self.identity.as_deref().map(Value::from)),
            ("jump", self.jump.as_deref().map(Value::from)),
            ("root", Some(Value::from(self.root.as_str()))),
            ("nibd", self.nibd.as_deref().map(Value::from)),
            ("roots", (self.roots.len() > 1 || self.roots.first().is_some_and(|r| *r != self.root)).then(|| Value::from_iter(self.roots.iter().map(String::as_str)))),
        ];
        for (k, v) in fields {
            match (v, t.get_mut(k).and_then(|i| i.as_value_mut())) {
                (None, _) => {
                    t.remove(k);
                }
                (Some(v), Some(old)) => {
                    if old.to_string().trim() != v.to_string().trim() {
                        let decor = old.decor().clone();
                        *old = v;
                        *old.decor_mut() = decor;
                    }
                }
                (Some(v), None) => t[k] = toml_edit::value(v),
            }
        }
    }
}

impl Config {
    pub fn path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("NIB_CONFIG") {
            return Some(PathBuf::from(p));
        }
        if cfg!(windows) {
            return std::env::var_os("APPDATA")
                .map(|a| PathBuf::from(a).join("nib").join("config.toml"));
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("nib").join("config.toml"))
    }

    /// Missing file = defaults. Parse errors are returned (don't silently ignore a typo).
    pub fn load() -> anyhow::Result<Self> {
        let Some(path) = Self::path() else {
            return Ok(Self::default());
        };
        match std::fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).map_err(|e| anyhow::anyhow!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(anyhow::anyhow!("{}: {e}", path.display())),
        }
    }
}

/// Everything the settings UI edits. Written back into config.toml with `Config::save_settings`.
#[derive(Debug, Clone)]
pub struct UserSettings {
    pub font_size: f32,
    pub font: Option<String>,
    pub line_height: f32,
    pub beginner_mode: bool,
    pub window: WindowConfig,
    pub theme: ThemeConfig,
    /// `[keys]` entries: chord -> command name or "none".
    pub keys: Vec<(String, String)>,
}

/// Set `doc[table][key]`, or remove it when `v` is None (the built-in default applies).
/// The table is only created when there is something to put in it.
/// `[ai.review]` in `doc` as `r` says (see `UserSettings::save_ai_review`).
pub fn put_review(doc: &mut toml_edit::DocumentMut, r: &ReviewConfig) {
    let ai = table(doc, "ai");
    let fields: [(&str, Option<toml_edit::Item>); 6] = [
        ("level", Some(r.level.as_str()).filter(|l| *l != default_review_level()).map(toml_edit::value)),
        ("prompt", None),
        ("agent", r.agent.as_deref().map(toml_edit::value)),
        ("model", r.model.as_deref().map(toml_edit::value)),
        ("effort", r.effort.as_deref().map(toml_edit::value)),
        ("rounds", r.rounds.map(|n| toml_edit::value(n as i64))),
    ];
    let own: Vec<(&str, Option<&str>)> = REVIEW_LEVEL_NAMES[1..].iter().map(|l| (*l, r.levels.get(*l).and_then(|v| v.prompt.as_deref()))).collect();
    if !ai.get("review").is_some_and(|i| i.is_table()) {
        if fields.iter().all(|(_, v)| v.is_none()) && own.iter().all(|(_, v)| v.is_none()) {
            return;
        }
        ai["review"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let t = ai["review"].as_table_mut().expect("just ensured");
    for (k, v) in fields {
        match v {
            Some(v) => t[k] = v,
            None => {
                t.remove(k);
            }
        }
    }
    for (level, prompt) in own {
        match prompt {
            Some(p) => {
                if !t.get("levels").is_some_and(|i| i.is_table()) {
                    let mut levels = toml_edit::Table::new();
                    levels.set_implicit(true);
                    t["levels"] = toml_edit::Item::Table(levels);
                }
                let levels = t["levels"].as_table_mut().expect("just ensured");
                if !levels.get(level).is_some_and(|i| i.is_table()) {
                    levels[level] = toml_edit::Item::Table(toml_edit::Table::new());
                }
                let l = levels[level].as_table_mut().expect("just ensured");
                l["prompt"] = toml_edit::value(p);
                l.remove("rounds");
            }
            None => {
                let Some(levels) = t.get_mut("levels").and_then(|i| i.as_table_mut()) else { continue };
                levels.remove(level);
                if levels.is_empty() {
                    t.remove("levels");
                }
            }
        }
    }
}

fn set_or_default(doc: &mut toml_edit::DocumentMut, tbl: &str, key: &str, v: Option<toml_edit::Item>) {
    match v {
        Some(v) => table(doc, tbl)[key] = v,
        None => {
            if let Some(t) = doc.get_mut(tbl).and_then(|t| t.as_table_mut()) {
                t.remove(key);
            }
        }
    }
}

fn num(f: f32) -> toml_edit::Item {
    let r = (f as f64 * 100.0).round() / 100.0;
    if r.fract() == 0.0 {
        toml_edit::value(r as i64)
    } else {
        toml_edit::value(r)
    }
}

/// `Some(num(v))` unless `v` equals the default (compared at the precision written).
fn non_default(v: f32, default: f32) -> Option<toml_edit::Item> {
    ((v * 100.0).round() != (default * 100.0).round()).then(|| num(v))
}

impl UserSettings {
    /// Update `doc` in place. Only the keys the settings UI owns are touched, so comments,
    /// profiles and unrelated settings survive. Values equal to nibble's defaults are removed
    /// rather than written, so changing a default in code reaches users who never touched it.
    pub fn apply_to(&self, doc: &mut toml_edit::DocumentMut, ui_colors: &[&str]) {
        use toml_edit::{value, Item, Table};

        set_or_default(doc, "editor", "font_size", non_default(self.font_size, default_font_size()));
        set_or_default(doc, "editor", "line_height", non_default(self.line_height, default_line_height()));
        set_or_default(doc, "editor", "font", self.font.as_deref().map(value));
        set_or_default(doc, "editor", "beginner_mode", self.beginner_mode.then(|| value(true)));
        set_or_default(doc, "window", "width", non_default(self.window.width, default_window_width()));
        set_or_default(doc, "window", "height", non_default(self.window.height, default_window_height()));
        set_or_default(doc, "window", "fullscreen", self.window.fullscreen.then(|| value(true)));

        for k in ui_colors {
            set_or_default(doc, "theme", k, self.theme.colors.get(*k).map(|v| value(v.as_str())));
        }
        if self.theme.syntax.is_empty() {
            if let Some(t) = doc.get_mut("theme").and_then(|t| t.as_table_mut()) {
                t.remove("syntax");
            }
        } else {
            let theme = table(doc, "theme");
            let mut syn = Table::new();
            for (k, v) in &self.theme.syntax {
                syn[k.as_str()] = value(v.as_str());
            }
            // Keep the comment block above an existing [theme.syntax] header.
            if let Some(old) = theme.get("syntax").and_then(Item::as_table) {
                *syn.decor_mut() = old.decor().clone();
            }
            theme["syntax"] = Item::Table(syn);
        }

        if !self.keys.is_empty() || doc.contains_key("keys") {
            let keys = table(doc, "keys");
            keys.clear();
            for (k, c) in &self.keys {
                keys[k.as_str()] = value(c.as_str());
            }
        }
    }
}

/// The table at `doc[name]`, created if missing.
fn table<'a>(doc: &'a mut toml_edit::DocumentMut, name: &str) -> &'a mut toml_edit::Table {
    if !doc.as_table().get(name).is_some_and(|i| i.is_table()) {
        doc[name] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    doc[name].as_table_mut().expect("just ensured")
}

/// Add or replace `[profiles.<name>]` in `doc`. `previous`: the name it had (a rename keeps the
/// old table's place and comments). Refuses to overwrite a different profile already called `name`.
pub fn put_profile(doc: &mut toml_edit::DocumentMut, name: &str, p: &Profile, previous: Option<&str>) -> anyhow::Result<()> {
    check_profile_name(name)?;
    p.check()?;
    let profiles = table(doc, "profiles");
    if !profiles.contains_key("ssh") && profiles.iter().all(|(_, v)| v.is_table()) {
        // Only `[profiles.x]` headers, never a bare `[profiles]` one.
        profiles.set_implicit(true);
    }
    let from = previous.unwrap_or(name);
    if from != name && profiles.contains_key(name) {
        anyhow::bail!("a profile called {name:?} already exists");
    }
    let mut t = match profiles.remove(from) {
        Some(toml_edit::Item::Table(t)) => t,
        Some(_) => anyhow::bail!("[profiles] {from:?} is not a table"),
        None if previous.is_some() => anyhow::bail!("no profile called {from:?}"),
        None => {
            let mut t = toml_edit::Table::new();
            // New profiles go after the existing ones rather than at the end of the file.
            let last = profiles.iter().filter_map(|(_, v)| v.as_table()?.position()).max();
            if let Some(pos) = last {
                t.set_position(pos);
            }
            t
        }
    };
    p.write_into(&mut t);
    profiles.insert(name, toml_edit::Item::Table(t));
    Ok(())
}

/// Remove `[profiles.<name>]` from `doc`.
pub fn delete_profile(doc: &mut toml_edit::DocumentMut, name: &str) -> anyhow::Result<()> {
    let removed = doc.get_mut("profiles").and_then(|p| p.as_table_mut()).and_then(|p| p.remove(name));
    if removed.is_none() {
        anyhow::bail!("no profile called {name:?}");
    }
    Ok(())
}

impl Config {
    /// Read config.toml, let `f` change it, and write it back (created if missing), preserving
    /// everything `f` didn't touch. Atomic: a crash mid-write never leaves a truncated config.
    fn edit(f: impl FnOnce(&mut toml_edit::DocumentMut) -> anyhow::Result<()>) -> anyhow::Result<PathBuf> {
        // One read-modify-write at a time: the settings, the AI panel's choices and profiles are
        // saved from threads of their own, and two at once would lose one's change.
        static EDITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = EDITING.lock().unwrap_or_else(|e| e.into_inner());
        let path = Self::path().ok_or_else(|| anyhow::anyhow!("no config location (HOME unset)"))?;
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => anyhow::bail!("{}: {e}", path.display()),
        };
        let mut doc: toml_edit::DocumentMut =
            src.parse().map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        f(&mut doc)?;
        let out = doc.to_string();
        // Never write a file nib itself couldn't load.
        toml::from_str::<Config>(&out).map_err(|e| anyhow::anyhow!("refusing to write an invalid config: {e}"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, out)?;
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Add or replace `[languages.<name>]` (`nib grammar add`).
    pub fn save_language(name: &str, l: &LanguageEntry) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            let langs = table(doc, "languages");
            langs.set_implicit(true);
            let mut t = toml_edit::Table::new();
            if let Some(g) = l.grammar.as_deref().filter(|g| *g != name) {
                t["grammar"] = toml_edit::value(g);
            }
            for (k, v) in [
                ("extensions", &l.extensions),
                ("filenames", &l.filenames),
                ("shebangs", &l.shebangs),
                ("aliases", &l.aliases),
            ] {
                if !v.is_empty() {
                    t[k] = toml_edit::value(v.iter().collect::<toml_edit::Array>());
                }
            }
            langs.insert(name, toml_edit::Item::Table(t));
            Ok(())
        })
    }

    /// Add or replace `[compile.<lang>]` (Settings → Languages). An entry with nothing set is
    /// removed, so the built-in one applies.
    pub fn save_compile(lang: &str, c: &CompileConfig) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            let mut t = toml_edit::Table::new();
            if let Some(cmd) = &c.command {
                t["command"] = toml_edit::value(cmd.iter().collect::<toml_edit::Array>());
            }
            if !c.extensions.is_empty() {
                t["extensions"] = toml_edit::value(c.extensions.iter().collect::<toml_edit::Array>());
            }
            if let Some(pdf) = &c.pdf {
                t["pdf"] = toml_edit::value(pdf.as_str());
            }
            let all = table(doc, "compile");
            all.set_implicit(true);
            if t.is_empty() {
                all.remove(lang);
            } else {
                all.insert(lang, toml_edit::Item::Table(t));
            }
            Ok(())
        })
    }

    /// `[editor] languages_offered = true`: the first-run Languages page was shown.
    pub fn mark_languages_offered() -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            table(doc, "editor")["languages_offered"] = toml_edit::value(true);
            Ok(())
        })
    }

    /// Remove `[languages.<name>]` (`nib grammar remove`).
    pub fn remove_language(name: &str) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            let removed = doc.get_mut("languages").and_then(|p| p.as_table_mut()).and_then(|p| p.remove(name));
            if removed.is_none() {
                anyhow::bail!("no [languages.{name}] in the config");
            }
            Ok(())
        })
    }

    /// Write the settings UI's state into config.toml.
    pub fn save_settings(s: &UserSettings, ui_colors: &[&str]) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            s.apply_to(doc, ui_colors);
            Ok(())
        })
    }

    /// Add or replace a profile in config.toml (see `put_profile`).
    pub fn save_profile(name: &str, p: &Profile, previous: Option<&str>) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| put_profile(doc, name, p, previous))
    }

    /// Remove a profile from config.toml.
    pub fn remove_profile(name: &str) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| delete_profile(doc, name))
    }

    /// Write the AI panel's remembered choice into `[ai]`: the assistant and model last picked,
    /// and whether a new agent asks for one (only written when off, the default being on).
    /// `pick`: `None` leaves the assistant and model as they are.
    pub fn save_ai_choice(pick: Option<(&str, Option<&str>)>, pick_model: bool) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            if let Some((agent, model)) = pick {
                set_or_default(doc, "ai", "agent", Some(toml_edit::value(agent)));
                set_or_default(doc, "ai", "model", model.map(toml_edit::value));
            }
            set_or_default(doc, "ai", "pick_model", (!pick_model).then(|| toml_edit::value(false)));
            Ok(())
        })
    }

    /// Write `[editor] diff_split` (only when off, the default being on).
    pub fn save_diff_split(on: bool) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            set_or_default(doc, "editor", "diff_split", (!on).then(|| toml_edit::value(false)));
            Ok(())
        })
    }

    /// Write `[ai] worktree_per_feature` (only when off, the default being on).
    pub fn save_ai_wpf(on: bool) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            set_or_default(doc, "ai", "worktree_per_feature", (!on).then(|| toml_edit::value(false)));
            Ok(())
        })
    }

    /// Write `[ai.review]`'s `level`, `rounds` and the reviewer's `agent`, `model`, `effort` (a
    /// default or `None`: removed), and each level's `prompt` (`[ai.review.levels.<level>]`;
    /// nib's: the level's table removed). Leftovers of older configs (`[ai.review] prompt`, a
    /// level's `rounds`) are removed.
    pub fn save_ai_review(r: &ReviewConfig) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            put_review(doc, r);
            Ok(())
        })
    }

    /// Write the thinking level and system prompt an agent last started with into `[ai]`
    /// (`None`: removed).
    pub fn save_ai_tuning(effort: Option<&str>, prompt: Option<&str>) -> anyhow::Result<PathBuf> {
        Self::edit(|doc| {
            set_or_default(doc, "ai", "effort", effort.map(toml_edit::value));
            set_or_default(doc, "ai", "prompt", prompt.map(toml_edit::value));
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A config.toml as a user's grows: comments, saved connections, then the rest. (The shipped
    /// example has every line commented out, so it can't stand in for one.)
    const LIVED_IN: &str = r##"# my nib config
[editor]
tab_width = 4
font_size = 14

[window]
# width = 1200

# `nib @name [path]` opens a profile. Paths are relative to `root` on the target machine.
[profiles.gpu]
ssh = "gpu-box"          # Host alias from ~/.ssh/config (ProxyJump etc. are honored)
root = "~/projects/seg"

[profiles.ubuntu]
wsl = "Ubuntu-24.04"     # Windows only
root = "~/code"

[theme]
# background = "#000000"

[ai]
# cloud_models = true

[keys]
# "mod+y" = "none"
"##;

    #[test]
    fn review_prompts_and_rounds_are_written_and_reset() {
        // An old config: a prompt for every level and a round limit per level, under comments.
        let old = "# mine\n[ai]\nagent = \"claude\"\n\n[ai.review]\nlevel = \"high\"\nprompt = \"old base\"\n\n[ai.review.levels.low]\nrounds = 3\n\n[ai.review.levels.high]\nprompt = \"Bugs.\"\nrounds = 4\n";
        let mut doc: toml_edit::DocumentMut = old.parse().unwrap();
        let mut r = toml::from_str::<Config>(old).unwrap().ai.review;
        r.set_level_prompt("medium", "Tests first.");
        r.step_rounds(false);
        put_review(&mut doc, &r);
        let back: Config = toml::from_str(&doc.to_string()).unwrap();
        let b = &back.ai.review;
        assert!(b.prompt.is_none() && b.levels.values().all(|l| l.rounds.is_none()), "leftovers gone:\n{doc}");
        assert!(!b.levels.contains_key("low"), "a level with nothing of the user's left goes:\n{doc}");
        assert_eq!((b.level_prompt("medium").as_deref(), b.level_prompt("high").as_deref(), b.round_limit()), (Some("Tests first."), Some("Bugs."), Some(1)));
        assert!(doc.to_string().starts_with("# mine\n") && !doc.to_string().contains("[ai.review.levels]\n"), "comments kept, levels implicit:\n{doc}");
        // Back to nib's everywhere, no limit: the levels table goes, rounds = 0 stays.
        r.set_level_prompt("medium", "");
        r.set_level_prompt("high", ReviewConfig::default_level_prompt("high").unwrap());
        r.rounds = Some(0);
        put_review(&mut doc, &r);
        let t = doc.to_string();
        assert!(!t.contains("levels") && t.contains("rounds = 0") && t.contains("level = \"high\""), "{t}");
        assert_eq!(toml::from_str::<Config>(&t).unwrap().ai.review.round_limit(), None);
        // From nothing: only what differs from the defaults is written.
        let mut empty = toml_edit::DocumentMut::new();
        put_review(&mut empty, &ReviewConfig::default());
        assert!(!empty.to_string().contains("review"), "{empty}");
        let mut one = ReviewConfig::default();
        one.set_level_prompt("low", "Only bugs.");
        put_review(&mut empty, &one);
        assert!(empty.to_string().trim().ends_with("\n[ai.review.levels.low]\nprompt = \"Only bugs.\""), "{empty}");
    }

    #[test]
    fn parse_example() {
        // The shipped example parses, and copying it as is changes nothing: no connections.
        let shipped: Config = toml::from_str(include_str!("../../../config/config.example.toml")).unwrap();
        assert!(shipped.profiles.is_empty(), "the example adds no connections");
        assert!(shipped.ai.worktree_per_feature && shipped.ai.pick_model, "defaults, untouched");
        assert_eq!(shipped.ai.review, ReviewConfig::default(), "auto-review: medium, nib's prompts");
        let own: Config = toml::from_str("[ai.review]\nagent = \"codex\"\nmodel = \"gpt-6\"\nrounds = 3\n[ai.review.levels.low]\nprompt = \"Bugs only.\"\nrounds = 3\n").unwrap();
        assert_eq!((own.ai.review.agent.as_deref(), own.ai.review.model.as_deref(), own.ai.review.round_limit()), (Some("codex"), Some("gpt-6"), Some(3)));
        assert_eq!((own.ai.review.level_prompt("low").as_deref(), own.ai.review.level_prompt("high").as_deref()), (Some("Bugs only."), ReviewConfig::default_level_prompt("high")));
        let mut r = ReviewConfig::default();
        let steps: Vec<Option<u32>> = (0..6).map(|_| { r.step_rounds(true); r.round_limit() }).collect();
        assert_eq!(steps, [Some(3), Some(4), Some(5), None, None, None], "up to 5, then no limit, and it stays");
        r.step_rounds(false);
        assert_eq!((r.round_limit(), r.rounds), (Some(5), Some(5)));
        (0..6).for_each(|_| r.step_rounds(false));
        assert_eq!(r.round_limit(), Some(1), "1 at the bottom");
        r.step_rounds(true);
        assert_eq!(r.rounds, None, "the default is not written");
        let c: Config = toml::from_str(LIVED_IN).unwrap();
        assert_eq!(
            c.profiles["gpu"].target().unwrap(),
            Target::Ssh {
                ssh: SshHost { host: "gpu-box".into(), ..Default::default() },
                nibd: None
            }
        );
        assert!(matches!(
            c.profiles["ubuntu"].target().unwrap(),
            Target::Wsl { .. }
        ));
        assert!(!c.ai.cloud_models, "only downloaded models unless asked");
        let on: Config = toml::from_str("[ai]\ncloud_models = true").unwrap();
        assert!(on.ai.cloud_models);
        assert!(c.ai.pick_model, "a new agent asks for its model unless told not to");
        let last: Config = toml::from_str("[ai]\nagent = \"codex\"\nmodel = \"gpt-6\"\npick_model = false").unwrap();
        assert_eq!((last.ai.agent.as_deref(), last.ai.model.as_deref(), last.ai.pick_model), (Some("codex"), Some("gpt-6"), false));
        assert_eq!(c.ai.image_zoom_delay, 1.0);
        let quick: Config = toml::from_str("[ai]\nimage_zoom_delay = 0.3").unwrap();
        assert_eq!(quick.ai.image_zoom_delay, 0.3);
    }

    #[test]
    fn settings_round_trip_keeps_comments() {
        let mut doc: toml_edit::DocumentMut = LIVED_IN.parse().unwrap();
        let mut theme = ThemeConfig::default();
        theme.colors.insert("background".into(), "#101010".into());
        theme.syntax.insert("string.regexp".into(), "#ff0000".into());
        let s = UserSettings {
            font_size: 15.5,
            font: Some("Menlo".into()),
            line_height: 1.5,
            beginner_mode: true,
            window: WindowConfig { width: 1440.0, ..Default::default() },
            theme,
            keys: vec![("cmd+d".into(), "duplicate_line".into()), ("cmd+y".into(), "none".into())],
        };
        s.apply_to(&mut doc, &["background", "foreground"]);
        let out = doc.to_string();
        assert!(out.contains("# `nib @name [path]` opens a profile"), "comments kept");
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.editor.font_size, 15.5);
        assert_eq!(c.editor.font.as_deref(), Some("Menlo"));
        assert!(c.editor.beginner_mode);
        assert_eq!(c.theme.colors["background"], "#101010");
        assert_eq!(c.theme.syntax["string.regexp"], "#ff0000");
        assert_eq!(c.keys["cmd+y"], "none");
        assert!(c.profiles.contains_key("gpu"));

        // Clearing everything removes the keys again.
        let empty = UserSettings { theme: ThemeConfig::default(), keys: vec![], font: None, ..s };
        empty.apply_to(&mut doc, &["background", "foreground"]);
        let c: Config = toml::from_str(&doc.to_string()).unwrap();
        assert!(c.theme.colors.is_empty() && c.theme.syntax.is_empty() && c.keys.is_empty());
        assert!(c.editor.font.is_none());
    }

    fn ssh(host: &str) -> Profile {
        Profile { ssh: Some(host.into()), root: "~/code".into(), ..Default::default() }
    }

    #[test]
    fn profiles_are_written_beside_the_others_keeping_comments() {
        let mut doc: toml_edit::DocumentMut = LIVED_IN.parse().unwrap();
        let lab = Profile { user: Some("ada".into()), port: Some(2222), ..ssh("10.0.0.7") };
        put_profile(&mut doc, "lab", &lab, None).unwrap();
        // Changing a value keeps the comment after it.
        let gpu = Profile { root: "~/projects/other".into(), ..ssh("gpu-box") };
        put_profile(&mut doc, "gpu", &gpu, None).unwrap();
        let out = doc.to_string();
        assert!(out.contains("ssh = \"gpu-box\"          # Host alias"), "comment kept:\n{out}");
        assert!(!out.contains("[profiles]\n"), "no bare [profiles] header:\n{out}");
        assert!(out.find("\n[profiles.lab]").unwrap() < out.find("\n[theme]").unwrap(), "next to the other profiles:\n{out}");
        let c: Config = toml::from_str(&out).unwrap();
        assert_eq!(c.profiles["lab"], lab);
        assert_eq!(c.profiles["gpu"].root, "~/projects/other");

        // Rename, then delete.
        put_profile(&mut doc, "lab2", &lab, Some("lab")).unwrap();
        assert!(put_profile(&mut doc, "gpu", &lab, Some("lab2")).is_err(), "won't overwrite another profile");
        delete_profile(&mut doc, "lab2").unwrap();
        let c: Config = toml::from_str(&doc.to_string()).unwrap();
        assert!(!c.profiles.contains_key("lab") && !c.profiles.contains_key("lab2"));
        assert!(delete_profile(&mut doc, "nope").is_err());

        // Into an empty file.
        let mut empty = toml_edit::DocumentMut::new();
        put_profile(&mut empty, "a", &ssh("h"), None).unwrap();
        assert_eq!(empty.to_string(), "[profiles.a]\nssh = \"h\"\nroot = \"~/code\"\n");
    }

    #[test]
    fn nothing_from_a_profile_can_become_an_ssh_option() {
        for bad in [
            ssh("-oProxyCommand=touch /tmp/x"),
            ssh("host name"),
            Profile { user: Some("-oX=y".into()), ..ssh("h") },
            Profile { jump: Some("-J".into()), ..ssh("h") },
            Profile { identity: Some("-i".into()), ..ssh("h") },
            Profile { port: Some(0), ..ssh("h") },
            Profile { root: "".into(), ..ssh("h") },
            Profile { user: Some("me".into()), ..Default::default() },
            Profile { wsl: Some("Ubuntu".into()), ..ssh("h") },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
        for name in ["", "-x", ".x", "a b", "a/b"] {
            assert!(check_profile_name(name).is_err(), "{name:?}");
        }
        let ok = Profile { identity: Some("~/.ssh/my key".into()), jump: Some("me@bastion:22".into()), ..ssh("ada@gpu") };
        assert!(ok.check().is_ok());
        let Target::Ssh { ssh, .. } = Profile { port: Some(2222), ..ok.clone() }.target().unwrap() else { panic!() };
        assert_eq!(ssh.args(), ["-p", "2222", "-i", "~/.ssh/my key", "-J", "me@bastion:22"]);
    }

    #[test]
    fn roots_are_remembered_most_recent_first() {
        let mut p = ssh("h"); // root ~/code, written by hand
        p.use_root("~/a");
        p.use_root("~/b");
        p.use_root("~/a");
        assert_eq!((p.root.as_str(), p.all_roots()), ("~/a", vec!["~/a".to_owned(), "~/b".into(), "~/code".into()]));
        // Home is never remembered, but a host with nothing else still offers it.
        p.use_root("~");
        assert_eq!((p.root.as_str(), p.all_roots()), ("~", vec!["~/a".to_owned(), "~/b".into(), "~/code".into()]));
        assert!(!p.roots.contains(&"~".to_owned()));
        let mut home = ssh("h");
        home.root = "~".into();
        home.use_root("~");
        assert_eq!(home.all_roots(), ["~"]);
        let mut doc = toml_edit::DocumentMut::new();
        put_profile(&mut doc, "h", &p, None).unwrap();
        let c: Config = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(c.profiles["h"], p);
        // A single root needs no list.
        let mut q = ssh("h");
        q.use_root("~/code");
        put_profile(&mut doc, "q", &q, None).unwrap();
        assert!(!doc.to_string().split("[profiles.q]").nth(1).unwrap().contains("roots"));
    }

    #[test]
    fn defaults_are_not_written() {
        let s = UserSettings {
            font_size: default_font_size(),
            font: None,
            line_height: default_line_height(),
            beginner_mode: false,
            window: WindowConfig::default(),
            theme: ThemeConfig::default(),
            keys: vec![],
        };
        let mut doc = toml_edit::DocumentMut::new();
        s.apply_to(&mut doc, &["background"]);
        assert_eq!(doc.to_string().trim(), "", "nothing but defaults -> empty file");

        // A user value is written; going back to the default removes it again.
        let mut big = s.clone();
        big.font_size = 18.0;
        big.window.fullscreen = true;
        big.apply_to(&mut doc, &["background"]);
        let c: Config = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(c.editor.font_size, 18.0);
        assert!(c.window.fullscreen);
        assert_eq!(c.window.width, default_window_width());
        s.apply_to(&mut doc, &["background"]);
        assert!(!doc.to_string().contains("font_size") && !doc.to_string().contains("fullscreen"));
    }
}
