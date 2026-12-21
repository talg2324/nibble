//! Source ↔ PDF: where a line of the source is in the compiled PDF, and which line a spot of
//! the PDF came from. LaTeX writes the answer down (`.synctex.gz`, read here); Typst doesn't,
//! so there the words of the source are matched against the words printed on the pages.

use crate::pdf::Word;
use std::collections::HashMap;
use std::io::Read;

/// A spot in the PDF: page (0-based) and points from its top-left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfSpot {
    pub page: usize,
    pub x: f32,
    pub y: f32,
}

/// A spot in a source file: its path as SyncTeX wrote it (or the caller's), 0-based line.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceSpot {
    pub path: String,
    pub line: usize,
    /// The column of the matched word (text matching), when known.
    pub col: Option<usize>,
}

// -----------------------------------------------------------------------------------------------
// SyncTeX
// -----------------------------------------------------------------------------------------------

/// One record of a `.synctex` file: a box or a point the engine typeset from `input:line`.
#[derive(Debug, Clone, Copy)]
struct Rec {
    page: usize,
    input: u32,
    line: usize,
    /// In points from the page's top-left: the reference point; boxes reach `w` right, `h` up
    /// and `d` down from it.
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    d: f32,
    hbox: bool,
}

pub struct Synctex {
    inputs: HashMap<u32, String>,
    recs: Vec<Rec>,
}

impl Synctex {
    /// Read a `.synctex.gz` (or a plain `.synctex`).
    pub fn parse(data: &[u8]) -> Option<Synctex> {
        let text = if data.starts_with(&[0x1f, 0x8b]) {
            let mut s = String::new();
            flate2::read::GzDecoder::new(data).read_to_string(&mut s).ok()?;
            s
        } else {
            String::from_utf8_lossy(data).into_owned()
        };
        Self::parse_text(&text)
    }

    fn parse_text(text: &str) -> Option<Synctex> {
        let mut inputs = HashMap::new();
        let mut recs = Vec::new();
        let (mut unit, mut mag, mut xoff, mut yoff) = (1.0f64, 1000.0f64, 0.0f64, 0.0f64);
        let mut page = None;
        let mut content = false;
        for l in text.lines() {
            if !content {
                if let Some(rest) = l.strip_prefix("Input:") {
                    let (id, path) = rest.split_once(':')?;
                    inputs.insert(id.parse().ok()?, path.to_string());
                } else if let Some(v) = l.strip_prefix("Unit:") {
                    unit = v.trim().parse().unwrap_or(1.0);
                } else if let Some(v) = l.strip_prefix("Magnification:") {
                    mag = v.trim().parse().unwrap_or(1000.0);
                } else if let Some(v) = l.strip_prefix("X Offset:") {
                    xoff = v.trim().parse().unwrap_or(0.0);
                } else if let Some(v) = l.strip_prefix("Y Offset:") {
                    yoff = v.trim().parse().unwrap_or(0.0);
                } else if l.starts_with("Content:") {
                    content = true;
                }
                continue;
            }
            // Inputs can also come after the content starts (files read later).
            if let Some(rest) = l.strip_prefix("Input:") {
                if let Some((id, path)) = rest.split_once(':') {
                    if let Ok(id) = id.parse() {
                        inputs.insert(id, path.to_string());
                    }
                }
                continue;
            }
            let Some(kind) = l.chars().next() else { continue };
            match kind {
                '{' => page = l[1..].parse::<usize>().ok().map(|p| p.saturating_sub(1)),
                '}' => page = None,
                '[' | '(' | 'v' | 'h' | 'x' | 'k' | 'g' | '$' => {
                    let Some(p) = page else { continue };
                    // `tag,line[,column]:x,y[:W,H,D]` (kerns: `:W` only)
                    let mut parts = l[1..].split(':');
                    let mut tl = parts.next().unwrap_or("").split(',');
                    let (Some(Ok(input)), Some(Ok(line))) = (tl.next().map(str::parse::<u32>), tl.next().map(str::parse::<usize>)) else { continue };
                    let nums = |s: Option<&str>| -> Vec<f64> { s.map(|s| s.split(',').filter_map(|n| n.trim().parse().ok()).collect()).unwrap_or_default() };
                    let xy = nums(parts.next());
                    let whd = nums(parts.next());
                    if xy.len() < 2 {
                        continue;
                    }
                    // Scaled points to PDF points (bp), as the synctex library does.
                    let k = unit / 65781.76 * mag / 1000.0;
                    let at = |v: f64, off: f64| ((v + off) * k) as f32;
                    let dim = |i: usize| whd.get(i).map_or(0.0, |v| (v * k) as f32);
                    recs.push(Rec {
                        page: p,
                        input,
                        line: line.saturating_sub(1),
                        x: at(xy[0], xoff),
                        y: at(xy[1], yoff),
                        w: dim(0),
                        h: dim(1),
                        d: dim(2),
                        hbox: kind == '(' || kind == 'h',
                    });
                }
                _ => {}
            }
        }
        (!recs.is_empty()).then_some(Synctex { inputs, recs })
    }

    /// The input ids whose path is `path` (as SyncTeX wrote it: relative to where the engine
    /// ran, or absolute); `same` compares a written path with `path`.
    fn inputs_for(&self, same: &dyn Fn(&str) -> bool) -> Vec<u32> {
        self.inputs.iter().filter(|(_, p)| same(p)).map(|(id, _)| *id).collect()
    }

    /// Where line `line` (0-based) of the source is typeset: the first page that has it, at its
    /// topmost spot. A line that made nothing (a comment, a blank) uses the next one that did.
    pub fn forward(&self, same: &dyn Fn(&str) -> bool, line: usize) -> Option<PdfSpot> {
        let ids = self.inputs_for(same);
        let of_file = || self.recs.iter().filter(|r| ids.contains(&r.input));
        let target = of_file().filter(|r| r.line >= line).map(|r| r.line).min().or_else(|| of_file().map(|r| r.line).max())?;
        let hits = || of_file().filter(|r| r.line == target);
        let page = hits().map(|r| r.page).min()?;
        let best = hits().filter(|r| r.page == page).min_by(|a, b| (a.y - a.h).total_cmp(&(b.y - b.h)))?;
        Some(PdfSpot { page, x: best.x, y: best.y - best.h })
    }

    /// The source line that made the spot (`x`, `y`) of page `page`: the smallest line box
    /// holding it, else the nearest record on the page.
    pub fn inverse(&self, page: usize, x: f32, y: f32) -> Option<SourceSpot> {
        let on = || self.recs.iter().filter(|r| r.page == page);
        let inside = on()
            .filter(|r| r.hbox && x >= r.x && x <= r.x + r.w && y >= r.y - r.h && y <= r.y + r.d)
            .min_by(|a, b| (a.w * (a.h + a.d)).total_cmp(&(b.w * (b.h + b.d))));
        let r = inside.or_else(|| {
            // Rows matter more than columns: the nearest by height first.
            on().min_by(|a, b| {
                let da = (a.y - y).abs() * 4.0 + (a.x - x).abs();
                let db = (b.y - y).abs() * 4.0 + (b.x - x).abs();
                da.total_cmp(&db)
            })
        })?;
        // Inside a box, the point records of its line give the closer column; the line is it.
        Some(SourceSpot { path: self.inputs.get(&r.input)?.clone(), line: r.line, col: None })
    }
}

/// Whether `written` (a path SyncTeX recorded, maybe relative to `dir`, maybe with `./`)
/// names `path`.
pub fn same_path(written: &str, path: &str, dir: &str) -> bool {
    let w = written.replace('\\', "/");
    let full = if w.starts_with('/') || w.get(1..2) == Some(":") { w } else { format!("{}/{}", dir.trim_end_matches('/'), w) };
    normalize(&full) == normalize(&path.replace('\\', "/"))
}

/// `a/./b/../c` → `a/c`.
pub fn normalize(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "." | "" if !out.is_empty() => {}
            ".." if out.len() > 1 => {
                out.pop();
            }
            _ => out.push(part),
        }
    }
    out.join("/")
}

// -----------------------------------------------------------------------------------------------
// Text matching (Typst, or LaTeX without SyncTeX)
// -----------------------------------------------------------------------------------------------

/// The words of `text` (letters and digits, lower case, two or more), with their char offset.
/// Commands and function calls (`\\emph`, `#strong`) are markup, not words.
pub fn words_of(text: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut start, mut markup, mut prev) = (0, false, ' ');
    let mut push = |cur: &mut String, start: usize, markup: bool| {
        if !markup && cur.chars().count() >= 2 {
            out.push((std::mem::take(cur), start));
        }
        cur.clear();
    };
    for (i, c) in text.chars().enumerate() {
        if c.is_alphanumeric() {
            if cur.is_empty() {
                start = i;
                markup = prev == '\\' || prev == '#';
            }
            cur.extend(c.to_lowercase());
        } else {
            push(&mut cur, start, markup);
        }
        prev = c;
    }
    push(&mut cur, start, markup);
    out
}

/// Where `probe[at]` is in `hay`: of the places that word (or, if it isn't there, a neighbour)
/// occurs, the one whose surroundings hold most of the other probe words in about the same
/// order (a word or two in between is fine: markup, a hyphenation). Its index and that count.
fn anchor<A: AsRef<str>, B: AsRef<str>>(probe: &[A], at: usize, hay: &[B]) -> Option<(usize, usize)> {
    let at = at.min(probe.len().checked_sub(1)?);
    let mut index: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, w) in hay.iter().enumerate() {
        index.entry(w.as_ref()).or_default().push(i);
    }
    // The cursor's word first, then outwards.
    let order = (0..probe.len()).map(|k| if k % 2 == 0 { at as isize + (k as isize + 1) / 2 } else { at as isize - (k as isize + 1) / 2 });
    for k in order.chain((0..probe.len() as isize).rev()) {
        if k < 0 || k as usize >= probe.len() {
            continue;
        }
        let k = k as usize;
        let Some(spots) = index.get(probe[k].as_ref()) else { continue };
        let best = spots
            .iter()
            .map(|&i| {
                let score = 1 + probe
                    .iter()
                    .enumerate()
                    .filter(|(j, w)| {
                        *j != k && (-2..=2).any(|d| {
                            let h = i as isize + *j as isize - k as isize + d;
                            h >= 0 && (h as usize) < hay.len() && hay[h as usize].as_ref() == w.as_ref()
                        })
                    })
                    .count();
                (i, score)
            })
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))?;
        let i = (best.0 as isize + at as isize - k as isize).clamp(0, hay.len() as isize - 1) as usize;
        return Some((i, best.1));
    }
    None
}

/// Enough agreement to trust: two words, or the only one there was.
fn enough(count: usize, probe: usize) -> bool {
    count >= 2.min(probe)
}

/// Source → PDF by words: `probe` is the words around the cursor (`at`: the index of the one at
/// the cursor), `pages` every page's words. The spot of that word in the PDF.
pub fn forward_text(probe: &[String], at: usize, pages: &[Vec<Word>]) -> Option<PdfSpot> {
    let flat: Vec<(usize, &Word)> = pages.iter().enumerate().flat_map(|(p, ws)| ws.iter().map(move |w| (p, w))).collect();
    let hay: Vec<&str> = flat.iter().map(|(_, w)| w.text.as_str()).collect();
    let (i, count) = anchor(probe, at, &hay)?;
    if !enough(count, probe.len()) {
        return None;
    }
    let (page, w) = flat[i];
    Some(PdfSpot { page, x: w.x, y: w.y })
}

/// PDF → source by words: `probe` is the words around the clicked one (`at`: its index),
/// `source` the words of a source file. The index in `source` of the clicked word, and how many
/// words agreed (to compare files).
pub fn inverse_text(probe: &[String], at: usize, source: &[(String, usize)]) -> Option<(usize, usize)> {
    let hay: Vec<&str> = source.iter().map(|(w, _)| w.as_str()).collect();
    let (i, count) = anchor(probe, at, &hay)?;
    enough(count, probe.len()).then_some((i, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNCTEX: &str = "SyncTeX Version:1\nInput:1:./paper.tex\nInput:2:./sections/intro.tex\nOutput:pdf\n\
Magnification:1000\nUnit:1\nX Offset:0\nY Offset:0\nContent:\n!100\n{1\n[1,3:4736286,4736286:30000000,40000000,0\n\
(2,5:4736286,6000000:20000000,655360,0\nx2,5:5000000,6000000\n)\n(2,7:4736286,8000000:20000000,655360,0\n)\n]\n}1\n\
{2\n(1,12:4736286,5000000:20000000,655360,0\n)\n}2\nPostamble:\n";

    #[test]
    fn synctex_forward_and_inverse() {
        let s = Synctex::parse(SYNCTEX.as_bytes()).unwrap();
        let intro = |p: &str| same_path(p, "/d/sections/intro.tex", "/d");
        // Line 7 (1-based) of intro.tex: page 1, at the top of its box (in points).
        let spot = s.forward(&intro, 6).unwrap();
        assert_eq!(spot.page, 0);
        assert!((spot.y - (8000000.0 - 655360.0) / 65781.76).abs() < 0.01, "{spot:?}");
        // A line that made nothing goes to the next that did.
        assert_eq!(s.forward(&intro, 5).unwrap().y, spot.y);
        // Line 12 of paper.tex: page 2.
        assert_eq!(s.forward(&|p| same_path(p, "/d/paper.tex", "/d"), 11).unwrap().page, 1);

        // A click inside line 5's box on page 1.
        let y = 6000000.0 / 65781.76 - 2.0;
        let x = 4736286.0 / 65781.76 + 10.0;
        assert_eq!(s.inverse(0, x, y).unwrap(), SourceSpot { path: "./sections/intro.tex".into(), line: 4, col: None });
        // Gzipped, as latexmk writes it.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, SYNCTEX.as_bytes()).unwrap();
        assert!(Synctex::parse(&gz.finish().unwrap()).is_some());
    }

    #[test]
    fn paths_as_synctex_writes_them() {
        assert!(same_path("./a/../b.tex", "/d/b.tex", "/d/"));
        assert!(same_path("/d/b.tex", "/d/b.tex", "/x"));
        assert!(!same_path("b.tex", "/d/c.tex", "/d"));
    }

    #[test]
    fn words_line_up_between_source_and_pdf() {
        let w = |t: &str, p: f32| Word { text: t.into(), x: p, y: p, w: 1.0, h: 1.0 };
        let pages = vec![
            vec![w("tide", 1.0), w("pools", 2.0)],
            vec![w("the", 3.0), w("crabs", 4.0), w("hide", 5.0), w("under", 6.0), w("rocks", 7.0)],
        ];
        let src = words_of("= Tide pools\n_The_ crabs #emph[hide] under rocks.");
        let probe: Vec<String> = src.iter().skip(3).map(|(w, _)| w.clone()).collect();
        assert_eq!(probe, ["crabs", "hide", "under", "rocks"]);
        // A word of the source missing from the PDF (here a label) is skipped over.
        let src2 = words_of("crabs <crab> hide under rocks");
        let probe2: Vec<String> = src2.iter().map(|(w, _)| w.clone()).collect();
        assert_eq!(forward_text(&probe2, 2, &pages), Some(PdfSpot { page: 1, x: 5.0, y: 5.0 }));
        assert_eq!(forward_text(&probe, 1, &pages), Some(PdfSpot { page: 1, x: 5.0, y: 5.0 }));
        // And back: "hide" clicked, with its neighbours.
        let around: Vec<String> = ["the", "crabs", "hide", "under"].map(String::from).to_vec();
        let (i, n) = inverse_text(&around, 2, &src).unwrap();
        assert_eq!((src[i].0.as_str(), n), ("hide", 4));
        assert_eq!(forward_text(&["seaweed".to_string(), "kelp".to_string()], 0, &pages), None);
    }
}

