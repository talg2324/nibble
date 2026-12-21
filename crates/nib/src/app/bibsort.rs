//! Sort a BibTeX / BibLaTeX file by citation key (the name used in `\cite{…}`), keeping each
//! entry's text as written. Comments right above an entry move with it; `@string`, `@preamble`
//! and `@comment` and the file's opening comments stay on top.

use std::cmp::Ordering;

/// One `@type{key, …}` and the comment lines right above it.
struct Entry<'a> {
    lead: &'a str,
    body: &'a str,
    key: Option<&'a str>,
}

/// `text` with its entries in key order (case-insensitive, numbers by value). `None`: no
/// entries, or braces that don't balance (nothing is changed then).
pub fn sort(text: &str) -> Option<String> {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (head, mut entries, tail) = parse(text)?;
    if entries.is_empty() {
        return None;
    }
    let (special, mut regular): (Vec<_>, Vec<_>) = entries.drain(..).partition(|e| e.key.is_none());
    regular.sort_by(|a, b| natural(a.key.unwrap_or(""), b.key.unwrap_or("")));
    let mut chunks: Vec<String> = Vec::new();
    let head = head.trim_end();
    if !head.is_empty() {
        chunks.push(head.to_string());
    }
    for e in special.iter().chain(&regular) {
        chunks.push(format!("{}{}", e.lead, e.body));
    }
    let sep = format!("{nl}{nl}");
    let mut out = chunks.join(&sep);
    let rest = tail.trim();
    if !rest.is_empty() {
        out.push_str(&sep);
        out.push_str(rest);
    }
    out.push_str(nl);
    Some(out)
}

/// The text before the first entry, the entries, and the text after the last.
fn parse(text: &str) -> Option<(&str, Vec<Entry<'_>>, &str)> {
    let b = text.as_bytes();
    let mut entries = Vec::new();
    let mut head = "";
    // End of the last entry: what follows, up to the next `@`, is the next one's lead.
    let mut after = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            // A comment line outside entries (may hold an e-mail address with an `@`).
            b'%' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'@' => {
                let (end, key) = entry_at(text, i)?;
                let between = &text[after..i];
                let lead = if entries.is_empty() {
                    // Comments touching the first entry are its own; above a blank line, the file's.
                    let (h, l) = split_at_blank(between);
                    head = h;
                    l
                } else {
                    trim_blank_lines(between)
                };
                entries.push(Entry { lead, body: &text[i..end], key });
                after = end;
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    Some((head, entries, &text[after..]))
}

/// From the `@` at `at`: where the entry ends (after its closing brace) and its key (`None` for
/// `@string`, `@preamble`, `@comment`).
fn entry_at(text: &str, at: usize) -> Option<(usize, Option<&str>)> {
    let b = text.as_bytes();
    let mut i = at + 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'-') {
        i += 1;
    }
    let kind = text[at + 1..i].to_ascii_lowercase();
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let (open, close) = match b.get(i)? {
        b'{' => (b'{', b'}'),
        b'(' => (b'(', b')'),
        _ => return None,
    };
    let body = i + 1;
    let mut depth = 0usize;
    let mut j = i;
    while j < b.len() {
        let c = b[j];
        if c == b'{' || c == open {
            depth += 1;
        } else if c == b'}' || c == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                break;
            }
        }
        j += 1;
    }
    if j >= b.len() {
        return None;
    }
    let special = matches!(kind.as_str(), "string" | "preamble" | "comment");
    let key = (!special).then(|| text[body..j].split(',').next().unwrap_or("").trim());
    Some((j + 1, key))
}

/// `s` split at its last blank line: (above, below without leading blank lines).
fn split_at_blank(s: &str) -> (&str, &str) {
    let lines: Vec<(usize, &str)> = line_spans(s);
    match lines.iter().rposition(|(_, l)| l.trim().is_empty()) {
        Some(k) if lines[..=k].iter().any(|(_, l)| !l.trim().is_empty()) => {
            let cut = lines[k].0;
            (&s[..cut], trim_blank_lines(&s[cut..]))
        }
        _ => ("", trim_blank_lines(s)),
    }
}

/// Each line of `s` with its start offset (the last one may lack a newline).
fn line_spans(s: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in s.char_indices() {
        if c == '\n' {
            out.push((start, &s[start..=i]));
            start = i + 1;
        }
    }
    if start < s.len() {
        out.push((start, &s[start..]));
    }
    out
}

/// `s` without the blank lines it starts with, and without the indentation before the entry.
fn trim_blank_lines(s: &str) -> &str {
    let mut start = 0;
    for (i, l) in line_spans(s) {
        if l.trim().is_empty() && l.ends_with('\n') {
            start = i + l.len();
        } else {
            break;
        }
    }
    let rest = &s[start..];
    // Whatever is left on the entry's own line before its `@` (spaces) goes.
    match rest.rfind('\n') {
        Some(k) => &rest[..=k],
        None if rest.trim().is_empty() => "",
        None => rest,
    }
}

/// Case-insensitive, with runs of digits compared by value: `ada2` < `ada10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let n: String = std::iter::from_fn(|| x.next_if(|c| c.is_ascii_digit())).collect();
                let m: String = std::iter::from_fn(|| y.next_if(|c| c.is_ascii_digit())).collect();
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_go_in_key_order_with_their_comments() {
        let bib = "% refs for the tidepool paper\n\n@string{jt = {Journal of Tides}}\n\n\
                   @article{Zeta2020,\n  title = {Waves {and} more},\n  journal = jt\n}\n\n\
                   % checked by ada@tidepool.org\n@book{ada10, title={B}}\n  @misc{ada2,\n note = {a}\n}\n";
        let out = sort(bib).unwrap();
        assert_eq!(
            out,
            "% refs for the tidepool paper\n\n@string{jt = {Journal of Tides}}\n\n\
             @misc{ada2,\n note = {a}\n}\n\n% checked by ada@tidepool.org\n@book{ada10, title={B}}\n\n\
             @article{Zeta2020,\n  title = {Waves {and} more},\n  journal = jt\n}\n"
        );
        // Sorted already: the same text.
        assert_eq!(sort(&out).unwrap(), out);
    }

    #[test]
    fn crlf_parens_and_a_comment_touching_the_first_entry() {
        let bib = "% about b\r\n@article(b, x={1})\r\n\r\n@article{A,\r\n y={2}}\r\n";
        assert_eq!(sort(bib).unwrap(), "@article{A,\r\n y={2}}\r\n\r\n% about b\r\n@article(b, x={1})\r\n");
    }

    #[test]
    fn unbalanced_or_empty_is_left_alone() {
        assert_eq!(sort("@article{a, title={x}\n"), None);
        assert_eq!(sort("% nothing here\n"), None);
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["b", "a10", "A2", "a1"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a1", "A2", "a10", "b"]);
    }
}
