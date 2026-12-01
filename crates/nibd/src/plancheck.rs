//! The Mermaid diagrams in an agent's plan, checked against the project (`nib-work plan` and
//! `nib-work check`, and a plan handed over with `ExitPlanMode`).
//!
//! A diagram in a plan is a change map: its nodes are real things (a file, `file::symbol`, a
//! process, a store) and its edges real relations. What can be checked without understanding
//! the code is: a code node names a path that is there (or is marked new, and is not there), and
//! a symbol that is in that file; only shapes from a fixed set are used; a condition has a
//! `true` and a `false` exit; control flow only in a code-level diagram; no colours of the
//! agent's own (nib draws the classes); not too big to read. A plan that names files in more
//! than one package must carry a diagram. Whether an edge is true (A calls B) is not checked.

use merman_model::families::flowchart::FlowchartModel;
use merman_model::semantic::SemanticDiagramModel;
use std::collections::BTreeSet;
use std::path::Path;

/// The most nodes a diagram may have before it is too big to read.
const MAX_NODES: usize = 20;

/// The classes a code node carries: what the change does to it.
const CHANGES: [&str; 4] = ["new", "changed", "removed", "context"];

/// The shapes, what each stands for, and how to write it (shown when a shape is refused).
const VOCABULARY: &str = "shapes a plan diagram may use:
  plain box   code: a path or path::symbol, with :::new, :::changed, :::removed or :::context   W[\"src/work.rs::run\"]:::changed
  cyl         data store / database                                                         D@{ shape: cyl, label: \"…\" }
  cloud       remote service                                                                S@{ shape: cloud, label: \"…\" }
  diamond     condition: exactly two exits, labelled true and false                         C{\"…\"}  C -- true --> X  C -- false --> Y
  doc         file on disk / config                                                         F@{ shape: doc, label: \"…\" }
  h-cyl       queue / stream                                                                Q@{ shape: h-cyl, label: \"…\" }
  rounded     process / service / actor                                                     P(\"…\")  or  P([\"…\"])
  a loop is a subgraph with `class L loop`; anything that is not in the project: :::ext";

/// What is wrong with `plan`, one line each (empty: nothing). `root`: the project's folder, the
/// one the paths in it are relative to.
pub fn check(root: &Path, plan: &str) -> Vec<String> {
    let blocks = mermaid_blocks(plan);
    let mut out = vec![];
    for (i, (line, src)) in blocks.iter().enumerate() {
        let at = |what: String| format!("diagram {} (line {line}): {what}", i + 1);
        out.extend(diagram(root, src).into_iter().map(at));
    }
    if out.iter().any(|p| p.ends_with(NOT_A_SHAPE)) {
        out.push(VOCABULARY.to_string());
    }
    if blocks.is_empty() {
        let packages = packages(root, plan);
        if packages.len() > 1 {
            let names: Vec<&str> = packages.iter().map(|p| if p.is_empty() { "(the project's root)" } else { p.as_str() }).collect();
            out.push(format!(
                "the plan names files in {} packages ({}) and has no diagram: a change across packages needs a ```mermaid change map (nib-work skill, \"Draw the change\")",
                names.len(),
                names.join(", ")
            ));
        }
    }
    out
}

/// Where the plan's diagrams and the branch's changes disagree: a code node marked new, changed
/// or removed whose file has no changes, and a changed file on no code node (notes and lock
/// files aside). `changed`: the branch's files with changes, relative to the project's folder.
/// Nothing when the plan has no flowchart.
pub fn drift(plan: &str, changed: &[String]) -> Vec<String> {
    let mut nodes: Vec<(String, String)> = Vec::new();
    let mut any = false;
    for (_, src) in mermaid_blocks(plan) {
        let Ok(p) = merman_core::SemanticParser::new().parse_diagram_sync(&src) else { continue };
        let SemanticDiagramModel::Flowchart(f) = p.model else { continue };
        any = true;
        for n in f.nodes.iter().filter(|n| n.shape.as_deref() == Some("square")) {
            let Some(class) = n.classes.iter().find(|c| CHANGES.contains(&c.as_str())) else { continue };
            let label = n.label.as_deref().unwrap_or(&n.id).trim().trim_matches('"').trim();
            let path = label.split("::").next().unwrap_or_default().trim();
            nodes.push((path.to_string(), class.clone()));
        }
    }
    if !any {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut said = BTreeSet::new();
    for (path, class) in &nodes {
        if class != "context" && !changed.contains(path) && said.insert(path.as_str()) {
            out.push(format!("`{path}` is :::{class} on the map, but your branch does not change it"));
        }
    }
    const LOCKS: [&str; 5] = ["Cargo.lock", "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "uv.lock"];
    for file in changed {
        let name = file.rsplit('/').next().unwrap_or(file);
        if file.ends_with(".md") || LOCKS.contains(&name) || nodes.iter().any(|(p, _)| p == file) {
            continue;
        }
        out.push(format!("`{file}` changed, but is on no node of the map"));
    }
    out
}

/// The ```` ```mermaid ```` (or `~~~mermaid`) blocks of `md`: the line each starts on (1-based)
/// and what is in it.
fn mermaid_blocks(md: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut open: Option<(String, usize, String)> = None;
    for (n, l) in md.lines().enumerate() {
        let t = l.trim_start();
        match &mut open {
            None => {
                let fence: String = t.chars().take_while(|c| *c == '`' || *c == '~').collect();
                if fence.len() >= 3 && fence.chars().all(|c| c == fence.chars().next().unwrap_or('`')) && t[fence.len()..].trim() == "mermaid" {
                    open = Some((fence, n + 1, String::new()));
                }
            }
            Some((fence, start, body)) => {
                if t.starts_with(fence.as_str()) && t.trim_end().chars().all(|c| fence.starts_with(c)) {
                    out.push((*start, std::mem::take(body)));
                    open = None;
                } else {
                    body.push_str(l);
                    body.push('\n');
                }
            }
        }
    }
    out
}

/// How a refused shape ends (the table of shapes follows the problems then).
const NOT_A_SHAPE: &str = "which a plan diagram does not use";

const WRONG_KIND: &str = "use a flowchart (structure, control flow) or a sequenceDiagram (an exchange between processes)";

/// What is wrong with one diagram.
fn diagram(root: &Path, src: &str) -> Vec<String> {
    let mut out = vec![];
    for l in src.lines().map(str::trim) {
        if ["classDef ", "style ", "linkStyle "].iter().any(|k| l.starts_with(k)) {
            out.push(format!("`{l}`: no colours or styles of your own; nib draws the classes (:::new, :::changed, …)"));
        }
    }
    // Only these are parsed here (the parsers built in); anything else is the wrong kind.
    let kind = src.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("%%")).and_then(|l| l.split_whitespace().next()).unwrap_or_default();
    if !matches!(kind, "flowchart" | "graph" | "sequenceDiagram") {
        out.push(WRONG_KIND.to_string());
        return out;
    }
    match merman_core::SemanticParser::new().parse_diagram_sync(src) {
        Err(e) => out.push(format!("does not parse: {e}")),
        Ok(p) => match p.model {
            SemanticDiagramModel::Flowchart(f) => out.extend(flowchart(root, &f)),
            SemanticDiagramModel::Sequence(_) => {}
            _ => out.push(WRONG_KIND.to_string()),
        },
    }
    out
}

fn flowchart(root: &Path, f: &FlowchartModel) -> Vec<String> {
    let mut out = vec![];
    if f.nodes.len() > MAX_NODES {
        out.push(format!("{} nodes: at most {MAX_NODES} read well; split it (a project-level map, and a code-level one per part)", f.nodes.len()));
    }
    let mut code_level = false;
    let mut control = vec![];
    for n in &f.nodes {
        let label = n.label.as_deref().unwrap_or(&n.id).trim().trim_matches('"').trim();
        let ext = n.classes.iter().any(|c| c == "ext");
        match n.shape.as_deref() {
            None => out.push(format!("`{}` is used in an edge but never declared: give it a label and a shape", n.id)),
            Some("square") if !ext => {
                let changes: Vec<&String> = n.classes.iter().filter(|c| CHANGES.contains(&c.as_str())).collect();
                let [change] = changes.as_slice() else {
                    out.push(format!(
                        "`{}` (\"{label}\") is a plain box, which is code: give it exactly one of :::new, :::changed, :::removed, :::context (or :::ext if it is not in the project)",
                        n.id
                    ));
                    continue;
                };
                if label.contains("::") {
                    code_level = true;
                }
                out.extend(code_node(root, &n.id, label, change));
            }
            Some("square") => {}
            Some("diamond") => control.push(format!("condition `{}`", n.id)),
            Some("cyl" | "cloud" | "doc" | "h-cyl" | "round" | "rounded" | "stadium") => {}
            Some(other) => out.push(format!("`{}` has the shape `{other}`, {NOT_A_SHAPE}", n.id)),
        }
    }
    for n in f.nodes.iter().filter(|n| n.shape.as_deref() == Some("diamond")) {
        let exits: Vec<String> = f.edges.iter().filter(|e| e.from == n.id).map(|e| e.label.as_deref().unwrap_or("").trim().to_lowercase()).collect();
        let mut sorted = exits.clone();
        sorted.sort();
        if sorted != ["false", "true"] {
            out.push(format!(
                "condition `{}` has {} exit{} ({}): it needs exactly two, `-- true -->` and `-- false -->`",
                n.id,
                exits.len(),
                if exits.len() == 1 { "" } else { "s" },
                if exits.is_empty() { "none".to_string() } else { exits.iter().map(|e| if e.is_empty() { "unlabelled" } else { e.as_str() }).collect::<Vec<_>>().join(", ") }
            ));
        }
    }
    control.extend(f.subgraphs.iter().filter(|s| s.classes.iter().any(|c| c == "loop")).map(|s| format!("loop `{}`", s.id)));
    if !control.is_empty() && !code_level {
        out.push(format!(
            "{} in a project-level diagram: conditions and loops belong in a code-level one (with path::symbol nodes); keep this one structural",
            control.join(", ")
        ));
    }
    out
}

/// What is wrong with code node `id`: `label` is `path` or `path::symbol`, `change` its class.
fn code_node(root: &Path, id: &str, label: &str, change: &str) -> Vec<String> {
    let (path, symbol) = match label.split_once("::") {
        Some((p, s)) => (p.trim(), Some(s.trim())),
        None => (label, None),
    };
    let bad = |what: &str| vec![format!("`{id}` (\"{label}\"): {what}")];
    if path.is_empty() || Path::new(path).is_absolute() || path.split(['/', '\\']).any(|c| c == "..") {
        return bad("a code node is a path relative to the project's folder, or path::symbol");
    }
    let file = root.join(path);
    let new = change == "new";
    let Some(symbol) = symbol.filter(|s| !s.is_empty()) else {
        return match (file.exists(), new) {
            (false, false) => bad(&format!("`{path}` is not in the project (a file that will be made is :::new)")),
            (true, true) => bad(&format!("`{path}` is already there: it is :::changed (or :::context), not :::new")),
            _ => vec![],
        };
    };
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(_) if new => return vec![],
        Err(_) if file.is_dir() => return bad(&format!("`{path}` is a folder: a symbol is in a file")),
        Err(_) => return bad(&format!("`{path}` is not in the project (a file that will be made is :::new)")),
    };
    let missing: Vec<&str> = symbol.split("::").map(str::trim).filter(|s| !s.is_empty() && !has_word(&text, s)).collect();
    match (missing.is_empty(), new) {
        (false, false) => bad(&format!("`{}` is not in `{path}` (one that will be added is :::new)", missing.join("`, `"))),
        (true, true) => bad(&format!("`{symbol}` is already in `{path}`: it is :::changed (or :::context), not :::new")),
        _ => vec![],
    }
}

/// Whether `word` is in `text` as a whole word (not inside a longer name).
fn has_word(text: &str, word: &str) -> bool {
    let name = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(word).any(|(i, w)| {
        let before = text[..i].chars().next_back();
        let after = text[i + w.len()..].chars().next();
        !before.is_some_and(name) && !after.is_some_and(name)
    })
}

/// The packages of the paths the plan names in backticks that are in the project (Markdown
/// files aside: notes, not code): each one's nearest folder with a manifest, relative to `root`
/// (`""`: the root's own), or else its first folder.
fn packages(root: &Path, plan: &str) -> BTreeSet<String> {
    const MANIFESTS: [&str; 4] = ["Cargo.toml", "package.json", "pyproject.toml", "go.mod"];
    let mut out = BTreeSet::new();
    for span in plan.split('`').skip(1).step_by(2) {
        let path = span.split("::").next().unwrap_or_default().trim();
        // `file.rs:12` or `file.rs:12-30`: the file.
        let path = match path.rsplit_once(':') {
            Some((p, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit() || c == '-') => p,
            _ => path,
        };
        if !path.contains('/') || path.ends_with(".md") || path.contains(char::is_whitespace) || Path::new(path).is_absolute() || path.split('/').any(|c| c == "..") {
            continue;
        }
        if !root.join(path).exists() {
            continue;
        }
        let mut dir = Path::new(path).parent();
        let package = loop {
            match dir {
                Some(d) if MANIFESTS.iter().any(|m| root.join(d).join(m).is_file()) => break Some(d.to_string_lossy().into_owned()),
                Some(d) if d.as_os_str().is_empty() => break None,
                Some(d) => dir = d.parent(),
                None => break None,
            }
        };
        let package = package.or_else(|| MANIFESTS.iter().any(|m| root.join(m).is_file()).then(String::new));
        out.insert(package.unwrap_or_else(|| path.split('/').next().unwrap_or_default().to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A made-up project: two packages, a few files.
    fn tidepool() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("nib-plancheck-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&root);
        for (path, text) in [
            ("Cargo.toml", "[workspace]\n"),
            ("crates/tide/Cargo.toml", "[package]\n"),
            ("crates/tide/src/pool.rs", "pub struct Pool;\nimpl Pool {\n    pub fn fill(&self) {}\n}\n"),
            ("crates/tided/Cargo.toml", "[package]\n"),
            ("crates/tided/src/serve.rs", "pub fn serve() {}\n"),
            ("docs/notes.md", "notes\n"),
        ] {
            let p = root.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        root
    }

    fn plan(diagram: &str) -> String {
        format!("# Fill the pool\n\n```mermaid\n{diagram}```\n")
    }

    #[test]
    fn a_good_change_map_passes() {
        let root = tidepool();
        let ok = plan(
            "flowchart LR
  P[\"crates/tide/src/pool.rs::Pool::fill\"]:::changed
  S[\"crates/tided/src/serve.rs::serve\"]:::context
  N[\"crates/tide/src/drain.rs\"]:::new
  D@{ shape: cyl, label: \"pool.db\" }
  C@{ shape: cloud, label: \"tide API\" }
  U([\"user\"]):::ext
  subgraph L[\"for each tide\"]
    F{\"full?\"}
  end
  class L loop
  U --> S --> P --> D
  F -- true --> N
  F -- false --> P
  P --> C
",
        );
        assert_eq!(check(&root, &ok), Vec::<String>::new());
    }

    #[test]
    fn made_up_paths_and_symbols_are_refused() {
        let root = tidepool();
        let got = check(&root, &plan("flowchart LR\n  A[\"crates/tide/src/nope.rs\"]:::changed\n  B[\"crates/tide/src/pool.rs::drain\"]:::changed\n  C[\"crates/tide/src/pool.rs\"]:::new\n  E[\"crates/tide/src/pool.rs::fill\"]:::new\n  F[\"../etc/passwd\"]:::context\n"));
        assert_eq!(got.len(), 5, "{got:#?}");
        assert!(got[0].contains("`crates/tide/src/nope.rs` is not in the project"), "{}", got[0]);
        assert!(got[1].contains("`drain` is not in"), "{}", got[1]);
        assert!(got[2].contains("already there"), "{}", got[2]);
        assert!(got[3].contains("already in"), "{}", got[3]);
        assert!(got[4].contains("relative to the project"), "{}", got[4]);
        // A symbol only as part of a longer name is not there.
        assert!(!has_word("fn fill_up()", "fill") && has_word("fn fill()", "fill"));
    }

    #[test]
    fn code_nodes_need_one_change_class() {
        let root = tidepool();
        let got = check(&root, &plan("flowchart LR\n  A[\"crates/tide/src/pool.rs\"]\n  B[\"crates/tide/src/pool.rs\"]\n  class B changed,context\n  C[\"browser\"]:::ext\n  A --> Z\n"));
        assert_eq!(got.len(), 3, "{got:#?}");
        assert!(got[0].contains("`A`") && got[1].contains("`B`"), "{got:#?}");
        assert!(got[2].contains("`Z` is used in an edge but never declared"), "{}", got[2]);
    }

    #[test]
    fn shapes_outside_the_vocabulary_are_refused_with_the_table() {
        let root = tidepool();
        let got = check(&root, &plan("flowchart LR\n  A@{ shape: hex, label: \"x\" }\n"));
        assert!(got[0].contains("the shape `hex`"), "{got:#?}");
        assert!(got.last().unwrap().starts_with("shapes a plan diagram may use"));
    }

    #[test]
    fn conditions_need_a_true_and_a_false_exit() {
        let root = tidepool();
        let base = "flowchart LR\n  P[\"crates/tide/src/pool.rs::fill\"]:::changed\n  F{\"full?\"}\n";
        let got = check(&root, &plan(&format!("{base}  F -- true --> P\n  F --> P\n  F -- false --> P\n")));
        assert_eq!(got.len(), 1, "{got:#?}");
        assert!(got[0].contains("3 exits (true, unlabelled, false)"), "{}", got[0]);
        assert!(check(&root, &plan(&format!("{base}  F -- yes --> P\n  F -- no --> P\n")))[0].contains("exactly two"));
    }

    #[test]
    fn control_flow_only_in_a_code_level_diagram() {
        let root = tidepool();
        let got = check(&root, &plan("flowchart LR\n  P[\"crates/tide/src/pool.rs\"]:::changed\n  subgraph L[\"each\"]\n    D@{ shape: cyl, label: \"db\" }\n  end\n  class L loop\n  F{\"ok?\"}\n  F -- true --> P\n  F -- false --> D\n"));
        assert_eq!(got.len(), 1, "{got:#?}");
        assert!(got[0].contains("condition `F`, loop `L` in a project-level diagram"), "{}", got[0]);
    }

    #[test]
    fn no_colours_no_huge_diagrams_and_it_must_parse() {
        let root = tidepool();
        let got = check(&root, &plan("flowchart LR\n  D@{ shape: cyl, label: \"db\" }\n  classDef hot fill:#f00\n  style D fill:#0f0\n"));
        assert_eq!(got.len(), 2, "{got:#?}");
        assert!(got.iter().all(|p| p.contains("no colours")));
        let big: String = (0..21).map(|i| format!("  N{i}@{{ shape: cyl, label: \"db{i}\" }}\n")).collect();
        assert!(check(&root, &plan(&format!("flowchart LR\n{big}")))[0].contains("21 nodes"));
        assert!(check(&root, &plan("flowchart LR\n  A[x --> \n"))[0].contains("does not parse"));
        assert!(check(&root, &plan("pie\n  \"a\" : 1\n"))[0].contains("use a flowchart"));
        assert_eq!(check(&root, &plan("sequenceDiagram\n  nib->>nibd: plan\n")), Vec::<String>::new());
        assert!(check(&root, "# T\n\n```mermaid\nflowchart LR\n  A[x --> \n```\n")[0].starts_with("diagram 1 (line 3): "));
    }

    #[test]
    fn drift_is_what_the_map_and_the_branch_disagree_on() {
        let p = plan("flowchart LR\n  A[\"crates/tide/src/pool.rs::fill\"]:::changed\n  B[\"crates/tide/src/drain.rs\"]:::new\n  C[\"crates/tided/src/serve.rs\"]:::context\n  D[\"crates/tide/src/pool.rs::Pool\"]:::changed\n");
        let changed = |fs: &[&str]| fs.iter().map(|f| f.to_string()).collect::<Vec<_>>();
        assert_eq!(drift(&p, &changed(&["crates/tide/src/pool.rs", "crates/tide/src/drain.rs", "Cargo.lock", "docs/notes.md"])), Vec::<String>::new());
        let got = drift(&p, &changed(&["crates/tide/src/drain.rs", "crates/tide/Cargo.toml", "crates/tided/src/serve.rs"]));
        assert_eq!(
            got,
            [
                "`crates/tide/src/pool.rs` is :::changed on the map, but your branch does not change it",
                "`crates/tide/Cargo.toml` changed, but is on no node of the map",
            ],
            "a context node may change; a file is named once"
        );
        assert_eq!(drift("# No map\n", &changed(&["anything.rs"])), Vec::<String>::new());
    }

    #[test]
    fn a_plan_across_packages_needs_a_diagram() {
        let root = tidepool();
        let across = "# Serve the pool\n\nChange `crates/tide/src/pool.rs:3` and `crates/tided/src/serve.rs::serve`.\n";
        let got = check(&root, across);
        assert_eq!(got.len(), 1, "{got:#?}");
        assert!(got[0].contains("2 packages (crates/tide, crates/tided)"), "{}", got[0]);
        let one = "# Fill\n\nChange `crates/tide/src/pool.rs`, see `docs/notes.md` and `crates/nope/x.rs`.\n";
        assert_eq!(check(&root, one), Vec::<String>::new(), "one package; notes and paths not there do not count");
    }
}
