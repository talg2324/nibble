//! Recent folders: the projects windows on this machine were opened on, most recent first. The
//! Dock menu (dock.rs), the Windows jump list (jumplist.rs) and Open Recent Folder (the palette)
//! offer them; picking one opens a new window there.
//!
//! One small file beside config.toml, shared by every window and read fresh each time, so a
//! folder one window opens shows in the others' menus. A line is a path on this machine, or
//! `@profile path` for a saved connection (the path as the profile writes it, `~/…`).

use std::path::PathBuf;
use std::sync::Mutex;

/// Folders kept.
pub const MAX: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The saved connection; None: this machine.
    pub profile: Option<String>,
    pub root: String,
}

impl Entry {
    fn parse(line: &str) -> Option<Entry> {
        let line = line.trim();
        if line.is_empty() {
            return None;
        }
        match line.strip_prefix('@') {
            Some(rest) => {
                let (name, root) = rest.split_once(' ')?;
                let root = root.trim();
                (!name.is_empty() && !root.is_empty()).then(|| Entry { profile: Some(name.to_owned()), root: root.to_owned() })
            }
            None => Some(Entry { profile: None, root: line.to_owned() }),
        }
    }

    fn line(&self) -> String {
        match &self.profile {
            Some(p) => format!("@{p} {}", self.root),
            None => self.root.clone(),
        }
    }

    /// The arguments that open it in a new window (`nib <args>`).
    pub fn args(&self) -> Vec<String> {
        match &self.profile {
            Some(p) => vec![format!("@{p}"), self.root.clone()],
            None => vec![self.root.clone()],
        }
    }

    /// The folder's own name: `tidepool`.
    pub fn name(&self) -> String {
        let r = self.root.trim_end_matches(['/', '\\']);
        match r.rsplit(['/', '\\']).next() {
            Some(n) if !n.is_empty() => n.to_owned(),
            _ => self.root.clone(),
        }
    }

    /// Where it is, as people read it: `~/src/tidepool` here, `@gpu ~/tidepool` on a connection.
    pub fn place(&self) -> String {
        match &self.profile {
            Some(p) => format!("@{p}  {}", self.root),
            None => tilde(&self.root, home().as_deref()),
        }
    }
}

/// `abs` with the home folder written `~`.
fn tilde(abs: &str, home: Option<&str>) -> String {
    let Some(h) = home.map(|h| h.trim_end_matches(['/', '\\'])).filter(|h| !h.is_empty()) else { return abs.to_owned() };
    match abs.strip_prefix(h) {
        Some("") => "~".into(),
        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => abs.to_owned(),
    }
}

fn home() -> Option<String> {
    std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok()
}

/// The home folder is where windows start, not a project: never listed.
fn is_home(e: &Entry) -> bool {
    match &e.profile {
        Some(_) => matches!(e.root.trim_end_matches('/'), "~" | ""),
        None => tilde(&e.root, home().as_deref()) == "~" || e.root.is_empty(),
    }
}

/// Beside config.toml (so `NIB_CONFIG` moves it too).
fn path() -> Option<PathBuf> {
    Some(nib_editor::Config::path()?.with_file_name("recent"))
}

fn parse(text: &str) -> Vec<Entry> {
    let mut v: Vec<Entry> = Vec::new();
    for e in text.lines().filter_map(Entry::parse) {
        if !v.contains(&e) {
            v.push(e);
        }
    }
    v.truncate(MAX);
    v
}

/// `e` first, then the others as they were; home is never added.
fn put_first(list: Vec<Entry>, e: Entry) -> Vec<Entry> {
    let mut v = Vec::with_capacity(MAX);
    if !is_home(&e) {
        v.push(e.clone());
    }
    v.extend(list.into_iter().filter(|x| *x != e));
    v.truncate(MAX);
    v
}

/// This window's own folder (None: one that can't be listed), left out of what it offers.
static CURRENT: Mutex<Option<Entry>> = Mutex::new(None);

pub fn set_current(e: Option<Entry>) {
    *CURRENT.lock().unwrap() = e;
}

/// The folders to offer from this window, most recent first: all but its own.
pub fn others() -> Vec<Entry> {
    let current = CURRENT.lock().unwrap().clone();
    list().into_iter().filter(|e| Some(e) != current.as_ref()).collect()
}

/// The folders, most recent first.
pub fn list() -> Vec<Entry> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| parse(&t)).unwrap_or_default()
}

/// A window was opened on `e`: put it first. Returns the new list.
pub fn record(e: Entry) -> Vec<Entry> {
    set_current(Some(e.clone()));
    let v = put_first(list(), e);
    let Some(p) = path() else { return v };
    let mut text: String = v.iter().map(|e| e.line() + "\n").collect();
    if text.is_empty() {
        text.push('\n');
    }
    let saved = p.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
        // Whole or not at all: another window may be reading it.
        let tmp = p.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, &text).and_then(|()| std::fs::rename(&tmp, &p))
    });
    if let Err(e) = saved {
        crate::control::log("warn", &format!("couldn't save recent folders ({}): {e}", p.display()));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here(r: &str) -> Entry {
        Entry { profile: None, root: r.into() }
    }

    #[test]
    fn lines_round_trip() {
        let gpu = Entry { profile: Some("gpu".into()), root: "~/tidepool".into() };
        assert_eq!(Entry::parse(&gpu.line()), Some(gpu.clone()));
        assert_eq!(Entry::parse("/home/ada/my project"), Some(here("/home/ada/my project")));
        assert_eq!(Entry::parse("@gpu"), None);
        assert_eq!(Entry::parse("   "), None);
        assert_eq!(gpu.args(), ["@gpu", "~/tidepool"]);
        assert_eq!(here("/srv/tidepool").args(), ["/srv/tidepool"]);
    }

    #[test]
    fn newest_first_no_repeats_capped() {
        let mut v = parse("/a\n/b\n/a\n");
        assert_eq!(v, [here("/a"), here("/b")]);
        v = put_first(v, here("/b"));
        assert_eq!(v, [here("/b"), here("/a")]);
        for i in 0..20 {
            v = put_first(v, here(&format!("/p{i}")));
        }
        assert_eq!(v.len(), MAX);
        assert_eq!(v[0], here("/p19"));
    }

    #[test]
    fn home_is_never_listed() {
        let gpu_home = Entry { profile: Some("gpu".into()), root: "~".into() };
        assert_eq!(put_first(vec![here("/a")], gpu_home), [here("/a")]);
        if let Some(h) = home() {
            assert_eq!(put_first(vec![here("/a")], here(&h)), [here("/a")]);
        }
    }

    #[test]
    fn names_and_places() {
        assert_eq!(here("/home/ada/tidepool/").name(), "tidepool");
        assert_eq!(here(r"C:\Users\ada\tidepool").name(), "tidepool");
        assert_eq!(here("/").name(), "/");
        assert_eq!(tilde("/home/ada/tidepool", Some("/home/ada")), "~/tidepool");
        assert_eq!(tilde("/home/adam", Some("/home/ada")), "/home/adam");
        assert_eq!(tilde(r"C:\Users\ada\x", Some(r"C:\Users\ada")), r"~\x");
        assert_eq!(Entry { profile: Some("gpu".into()), root: "~/t".into() }.place(), "@gpu  ~/t");
    }
}
