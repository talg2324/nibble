//! Word (.docx) and PDF documents as reviewers return them: their text as numbered lines with
//! tracked changes and comments in CriticMarkup, their comments and changes, and the few
//! writes a review needs (reply, resolve, comment, accept / reject a change). No UI: used by
//! `nib-doc` (nibd) and by the window's tabs.

pub mod critic;
pub mod docx;
mod docx_write;
pub mod model;
mod package;
pub mod pdf;
mod pdf_write;
mod xml;

#[cfg(test)]
mod fixtures;

pub use critic::View;
pub use model::{Change, ChangeKind, Comment, Doc, Format, Line, Seg};

use anyhow::{bail, Result};
use std::path::Path;

impl Format {
    /// By the file's name; `None`: neither.
    pub fn of(path: &Path) -> Option<Format> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "docx" | "docm" | "dotx" => Some(Format::Docx),
            "pdf" => Some(Format::Pdf),
            _ => None,
        }
    }
}

/// Read a document.
pub fn read(format: Format, data: Vec<u8>) -> Result<Doc> {
    match format {
        Format::Docx => docx::read(data),
        Format::Pdf => pdf::read(data),
    }
}

pub fn read_file(path: &Path) -> Result<(Format, Doc)> {
    let Some(format) = Format::of(path) else {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("doc")) {
            bail!("{}: an old Word file (.doc): save it as .docx in Word first", path.display());
        }
        bail!("{}: not a Word (.docx) or PDF file", path.display());
    };
    let data = std::fs::read(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    Ok((format, read(format, data)?))
}

/// A write a review needs.
#[derive(Debug, Clone)]
pub enum Edit {
    /// Answer comment `id`.
    Reply { id: String, text: String },
    /// Mark comment `id`'s thread done.
    Resolve { id: String },
    /// A new comment on line `line` (its label), on `anchor` within it (else the whole line).
    Comment { line: String, anchor: Option<String>, text: String },
    /// Accept / reject change `id`.
    Accept { id: String },
    Reject { id: String },
}

/// Apply `edit` to the document `data`, as `author`; the new file's bytes. The result is read
/// back before it is returned, so a write that leaves a file this can't read fails here.
pub fn apply(format: Format, data: Vec<u8>, edit: &Edit, author: &str) -> Result<Vec<u8>> {
    let out = match format {
        Format::Docx => docx_write::apply(data, edit, author)?,
        Format::Pdf => pdf_write::apply(data, edit, author)?,
    };
    read(format, out.clone()).map_err(|e| anyhow::anyhow!("the changed file could not be read back ({e}): nothing was written"))?;
    Ok(out)
}

/// Who writes: git's `user.name` where `dir` is, else the login name.
pub fn author(dir: &Path) -> String {
    let git = std::process::Command::new("git")
        .args(["config", "user.name"])
        .current_dir(dir)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    git.or_else(|| std::env::var("USER").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("USERNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "nib".to_string())
}

/// Now, as ISO 8601 UTC (`2026-12-01T09:30:00Z`).
pub(crate) fn now_iso() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Seconds since 1970 to a UTC date and time (Howard Hinnant's days-from-civil, inverted).
pub(crate) fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32)
}

#[cfg(test)]
mod tests {
    #[test]
    fn civil_dates() {
        assert_eq!(super::civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(super::civil(1_796_115_600), (2026, 12, 1, 9, 0, 0));
    }
}
