//! Tracing business rules to the code that implements them. Code cites a rule as `rule:<id>` in
//! a comment: in the migration, in the code that enforces it, in its test. This module reads the
//! files under some folders and says which rules nothing cites and which citations name no rule.
//! Given a git revision it also lists the rules that differ since then with the places that cite
//! them: the code to look at again.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::diff::{self, Status};
use crate::export::{VERSION, counted, shown, to_json};
use crate::model::Diagram;
use crate::rules::{self, Kind, Rule, Severity};
use crate::vcs::{self, Rev};

/// Folders that hold what was built or fetched, not what was written.
const BUILT: [&str; 4] = ["node_modules", "target", "dist", "build"];

/// Prose: writing about a rule is not implementing it. The diagram itself is of this kind.
const PROSE: [&str; 5] = ["md", "markdown", "mdx", "mmd", "mermaid"];

/// Larger files are not read: they are data, or were generated.
const MAX_BYTES: u64 = 1 << 20;

/// What `ernuance trace` is asked.
pub struct Request<'a> {
    /// Folders and files to read. None: the current folder.
    pub roots: &'a [PathBuf],
    /// What stands in front of the id of a rule in code: `rule:`.
    pub marker: &'a str,
    /// A git revision: also list the rules that differ since then.
    pub since: Option<&'a str>,
    /// A rule that nothing cites is an error, not a warning. With `since`: only a rule that was
    /// added or changed since then, so that a project can start with rules nobody cites yet.
    pub strict: bool,
    /// Also print where each rule is cited.
    pub places: bool,
}

/// A line of a file. The file is as printed: under its root as given, with `/`.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Place {
    file: String,
    /// 1-based.
    line: usize,
}

#[derive(Debug, Serialize)]
struct Traced {
    id: String,
    kind: &'static str,
    /// 1-based, in the diagram.
    line: usize,
    tags: Vec<String>,
    /// Needs no citation: a definition, or tagged `#untraced` or `#draft`.
    exempt: bool,
    places: Vec<Place>,
}

/// A citation of a rule that does not exist.
#[derive(Debug, Serialize)]
struct Unknown {
    id: String,
    file: String,
    line: usize,
    message: String,
}

#[derive(Debug, Serialize)]
struct Since {
    revision: String,
    changes: Vec<Changed>,
}

/// A rule that differs since a revision.
#[derive(Debug, Serialize)]
struct Changed {
    id: String,
    /// `added`, `changed` or `removed`.
    status: &'static str,
    /// Which parts of it changed.
    what: Option<String>,
    /// 1-based, in the diagram as it is now. None for a rule that is gone.
    line: Option<usize>,
    places: Vec<Place>,
}

/// What a trace found: where each rule is cited, and which citations name no rule.
#[derive(Debug, Serialize)]
pub struct Trace {
    version: u32,
    file: String,
    marker: String,
    roots: Vec<String>,
    /// How many files were read.
    files: usize,
    /// How many files and folders could not be read, or were too large to be.
    skipped: usize,
    /// How many errors `ernuance check` finds in the diagram. A rule that cannot be read is not
    /// among `rules`, and code that cites it is among `unknown`.
    check_errors: usize,
    rules: Vec<Traced>,
    unknown: Vec<Unknown>,
    since: Option<Since>,
    #[serde(skip)]
    strict: bool,
    #[serde(skip)]
    places: bool,
}

/// Whether a rule needs no citation: a definition enforces nothing, and `#untraced` and `#draft`
/// say so themselves.
fn exempt(rule: &Rule) -> bool {
    rule.kind == Kind::Definition || rule.tags.iter().any(|t| t == "untraced" || t == "draft")
}

/// The citations in `text`: the 1-based line and the word after each `marker`. A marker inside a
/// word (`overrule:x`) and a marker without a word after it (`rule:${id}`) cite nothing. The word
/// is as long as it can be: `rule:refund_cap_frozen` cites `refund_cap_frozen`, not `refund_cap`.
fn citations<'a>(text: &'a str, marker: &str) -> Vec<(usize, &'a str)> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let (mut out, mut line, mut counted_to) = (Vec::new(), 1, 0);
    for (at, _) in text.match_indices(marker) {
        let rest = &text[at + marker.len()..];
        let id = &rest[..rest.find(|c| !word(c)).unwrap_or(rest.len())];
        let inside_a_word = marker.starts_with(word) && text[..at].ends_with(word);
        if id.is_empty() || inside_a_word {
            continue;
        }
        line += text[counted_to..at].matches('\n').count();
        counted_to = at;
        out.push((line, id));
    }
    out
}

/// What reading the folders gave.
#[derive(Debug, Default)]
struct Found {
    /// (the id cited, where), in the order of file and line.
    citations: Vec<(String, Place)>,
    files: usize,
    skipped: usize,
}

/// Reads one file for citations. Prose is not read, nor the diagram itself, nor what is not
/// UTF-8 text; a file that is too large or cannot be read counts as skipped.
fn read_file(path: &Path, model: Option<&Path>, marker: &str, found: &mut Found) {
    let extension = path.extension().and_then(|e| e.to_str());
    let prose = extension.is_some_and(|e| PROSE.iter().any(|p| e.eq_ignore_ascii_case(p)));
    let same_name = model.is_some_and(|m| m.file_name() == path.file_name());
    if prose || (same_name && path.canonicalize().ok().as_deref() == model) {
        return;
    }
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_BYTES);
    let Some(bytes) = small.then(|| std::fs::read(path).ok()).flatten() else {
        found.skipped += 1;
        return;
    };
    let Ok(text) = String::from_utf8(bytes) else { return };
    found.files += 1;
    let file = shown(path);
    let cited = citations(&text, marker).into_iter();
    found.citations.extend(cited.map(|(line, id)| (id.to_owned(), Place { file: file.clone(), line })));
}

/// Reads every file under `roots`. Left out: hidden folders, folders of built or fetched things
/// (`node_modules`, `target`, `dist`, `build`), symbolic links, and what [`read_file`] leaves out.
/// A root is read whatever its name; a root given twice or inside another one is read once.
fn read_roots(roots: &[PathBuf], model: &Path, marker: &str) -> Result<Found, String> {
    let canonical = |p: &PathBuf| p.canonicalize().map_err(|e| format!("cannot read {}: {e}", p.display()));
    let resolved: Vec<PathBuf> = roots.iter().map(canonical).collect::<Result<_, _>>()?;
    let model = model.canonicalize().ok();
    let mut found = Found::default();
    for (i, root) in roots.iter().enumerate() {
        let covers = |j: usize| j != i && resolved[i].starts_with(&resolved[j]) && (resolved[i] != resolved[j] || j < i);
        if (0..roots.len()).any(covers) {
            continue;
        }
        // Not recursive: a tree can be deeper than the stack.
        let mut todo = vec![root.clone()];
        while let Some(path) = todo.pop() {
            if !path.is_dir() {
                read_file(&path, model.as_deref(), marker, &mut found);
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&path) else {
                found.skipped += 1;
                continue;
            };
            for entry in entries {
                let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|kind| (e, kind))) else {
                    found.skipped += 1;
                    continue;
                };
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let left_out = kind.is_dir() && (name.starts_with('.') || BUILT.contains(&name.as_ref()));
                if !(kind.is_symlink() || left_out) {
                    todo.push(entry.path());
                }
            }
        }
    }
    found.citations.sort_by(|(_, a), (_, b)| (&a.file, a.line).cmp(&(&b.file, b.line)));
    Ok(found)
}

/// Traces the rules of `d`, the diagram in the file `model`, to the files the request names.
pub fn trace(model: &Path, d: &Diagram, request: &Request) -> Result<Trace, String> {
    if request.marker.is_empty() {
        return Err("--marker needs a text, such as `rule:`".into());
    }
    let here = [PathBuf::from(".")];
    let roots = if request.roots.is_empty() { &here[..] } else { request.roots };
    let found = read_roots(roots, model, request.marker)?;
    let mut places: BTreeMap<&str, Vec<Place>> = BTreeMap::new();
    for (id, place) in &found.citations {
        places.entry(id).or_default().push(place.clone());
    }
    let cited = |id: &str| places.get(id).cloned().unwrap_or_default();
    let rules = d.rules.rules.iter().map(|r| Traced { id: r.id.clone(), kind: r.kind.name(), line: r.line + 1, tags: r.tags.clone(), exempt: exempt(r), places: cited(&r.id) });
    let check_errors = rules::check(d).iter().filter(|f| f.code.severity() == Severity::Error).count();
    let ids: HashSet<&str> = d.rules.rules.iter().map(|r| r.id.as_str()).collect();
    let unknown = found.citations.iter().filter(|(id, _)| !ids.contains(id.as_str())).map(|(id, place)| Unknown {
        id: id.clone(),
        file: place.file.clone(),
        line: place.line,
        message: format!("`{}{id}` names no rule{}", request.marker, rules::hint(id, d.rules.rules.iter().map(|r| r.id.as_str()))),
    });
    let since = match request.since {
        None => None,
        Some(revision) => {
            let no_repository = || format!("{} is not in a git repository, so there is no `{revision}` to compare with", shown(model));
            let git = vcs::locate(model).ok_or_else(no_repository)?;
            vcs::verify(&git, revision)?;
            // Where the file did not exist yet, every rule is new.
            let then = vcs::read(&git, &Rev::Commit(revision.to_owned()))?;
            let then = then.map(|text| crate::mermaid::parse_any(&text)).unwrap_or_default();
            let (all, marks) = diff::rule_changes(&then.rules, &d.rules);
            let differing = all.iter().zip(&marks).filter(|(_, mark)| mark.status.differs());
            let changes = differing.map(|(rule, mark)| Changed {
                id: rule.id.clone(),
                status: match mark.status {
                    Status::Added => "added",
                    Status::Removed => "removed",
                    _ => "changed",
                },
                what: mark.note.clone(),
                line: (mark.status != Status::Removed).then_some(rule.line + 1),
                places: cited(&rule.id),
            });
            Some(Since { revision: revision.to_owned(), changes: changes.collect() })
        }
    };
    Ok(Trace {
        version: VERSION,
        file: shown(model),
        marker: request.marker.to_owned(),
        roots: roots.iter().map(|r| shown(r)).collect(),
        files: found.files,
        skipped: found.skipped,
        check_errors,
        rules: rules.collect(),
        unknown: unknown.collect(),
        since,
        strict: request.strict,
        places: request.places,
    })
}

/// `a.ts:3, b.sql:10`.
fn listed(places: &[Place]) -> String {
    places.iter().map(|p| format!("{}:{}", p.file, p.line)).collect::<Vec<_>>().join(", ")
}

impl Trace {
    /// The rules that should be cited and are not.
    fn untraced(&self) -> impl Iterator<Item = &Traced> {
        self.rules.iter().filter(|r| !r.exempt && r.places.is_empty())
    }

    /// Whether this run asks about a rule: every rule, or with a revision to compare with only
    /// a rule that was added or changed since.
    fn asked(&self, rule: &Traced) -> bool {
        let differs = |since: &Since| since.changes.iter().any(|c| c.id == rule.id && c.status != "removed");
        self.since.as_ref().is_none_or(differs)
    }

    /// Whether the trace fails: a citation names no rule, or, when strict, nothing cites a rule
    /// this run asks about.
    pub fn failed(&self) -> bool {
        !self.unknown.is_empty() || (self.strict && self.untraced().any(|r| self.asked(r)))
    }

    /// `FILE:LINE: severity[code]: message` per problem, a note per rule that differs since the
    /// revision, then a line that sums up.
    pub fn text(&self) -> String {
        let mut out = String::new();
        if self.check_errors > 0 {
            let _ = writeln!(
                out,
                "{}: warning[check]: `ernuance check` finds {} in the diagram: a rule that cannot be read is missing here, and code that cites it counts as an unknown marker",
                self.file,
                counted(self.check_errors, "error")
            );
        }
        for u in &self.unknown {
            let _ = writeln!(out, "{}:{}: error[unknown-marker]: {}", u.file, u.line, u.message);
        }
        let under = self.roots.join(", ");
        // With a revision to compare with, the rules from before it are not what this run asks
        // about: they get one line at the end, and no advice.
        let (asked, older): (Vec<&Traced>, Vec<&Traced>) = self.untraced().partition(|r| self.asked(r));
        let level = if self.strict { "error" } else { "warning" };
        for r in &asked {
            let _ = writeln!(
                out,
                "{}:{}: {level}[untraced]: rule `{}` is not cited as `{}{}` under {under}: cite it where it is implemented, or tag it `#draft` or `#untraced`",
                self.file, r.line, r.id, self.marker, r.id
            );
        }
        // A draft that is cited is probably built: the tag would hide it if the citation went.
        for r in self.rules.iter().filter(|r| !r.places.is_empty() && r.tags.iter().any(|t| t == "draft")) {
            let _ = writeln!(out, "{}:{}: note[draft]: rule `{}` is tagged `#draft` and cited in {}: take the tag away once it is built", self.file, r.line, r.id, listed(&r.places));
        }
        if self.places {
            for r in self.rules.iter().filter(|r| !r.places.is_empty()) {
                let _ = writeln!(out, "{}:{}: note[cited]: rule `{}` is cited in {}", self.file, r.line, r.id, listed(&r.places));
            }
        }
        // Why a rule needs no citation, if it needs none.
        let exemption = |id: &str| {
            let rule = self.rules.iter().find(|r| r.id == id && r.exempt)?;
            let tag = |t: &str| rule.tags.iter().any(|x| x == t);
            Some(if tag("draft") { "it is a `#draft`" } else if tag("untraced") { "it is `#untraced`" } else { "it is a definition" })
        };
        for (c, revision) in self.since.iter().flat_map(|s| s.changes.iter().map(move |c| (c, &s.revision))) {
            let at = c.line.map(|l| format!(":{l}")).unwrap_or_default();
            let what = match (c.status, &c.what) {
                ("added", _) => format!("is new since {revision}"),
                ("removed", _) => format!("is gone since {revision}"),
                (_, Some(what)) => format!("changed since {revision} ({what})"),
                (_, None) => format!("changed since {revision}"),
            };
            let cited = match (c.status, c.places.is_empty(), exemption(&c.id)) {
                ("removed", false, _) => format!("still cited in {}", listed(&c.places)),
                ("added", false, _) => format!("cited in {}", listed(&c.places)),
                (_, false, _) => format!("look again at {}", listed(&c.places)),
                (_, true, Some(why)) => format!("nothing cites it, and nothing has to: {why}"),
                (_, true, None) => "nothing cites it".to_owned(),
            };
            let _ = writeln!(out, "{}{at}: note[{}]: rule `{}` {what}: {cited}", self.file, c.status, c.id);
        }
        if let (Some(since), false) = (&self.since, older.is_empty()) {
            let ids: Vec<String> = older.iter().map(|r| format!("`{}`", r.id)).collect();
            let _ = writeln!(out, "{}: note[untraced]: not cited, and the same as at {}: {}", self.file, since.revision, ids.join(", "));
        }
        if self.strict && self.since.is_none() && !asked.is_empty() {
            let _ = writeln!(out, "{}: note[since]: to ask only for the rules added or changed since a git revision, add `--since REV`", self.file);
        }
        // Every rule is cited, or is not and should be, or needs no citation.
        let cited = self.rules.iter().filter(|r| !r.places.is_empty()).count();
        let needless = self.rules.iter().filter(|r| r.exempt && r.places.is_empty()).count();
        let _ = write!(out, "{}: {cited} of {} cited", self.file, counted(self.rules.len(), "rule"));
        if asked.len() + older.len() > 0 {
            let _ = write!(out, ", {} not cited", asked.len() + older.len());
        }
        if needless > 0 {
            let _ = write!(out, ", {needless} need{} no citation", if needless == 1 { "s" } else { "" });
        }
        let _ = write!(out, "; {} read under {under}", counted(self.files, "file"));
        if !self.unknown.is_empty() {
            let _ = write!(out, "; {}", counted(self.unknown.len(), "unknown marker"));
        }
        if self.skipped > 0 {
            let _ = write!(out, "; {} not read", counted(self.skipped, "file"));
        }
        out.push('\n');
        out
    }

    pub fn json(&self) -> String {
        to_json(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::parse_any;
    use crate::vcs::tests::Fixture;

    const MODEL: &str = "erDiagram
    PAYMENT {
        decimal amount
    }
    %% rule refund_cap invariant on PAYMENT.amount: The refunds of a payment never exceed it.
    %% rule refund_cap_frozen transition on PAYMENT: A captured payment keeps its amount.
    %% rule money_terms definition: An amount is in the currency of its payment.
    %% rule later_rule invariant on PAYMENT: #draft Something to be decided.
    %% rule by_hand reaction on PAYMENT: #untraced Finance reviews large refunds.
";

    #[test]
    fn a_citation_is_the_marker_and_the_longest_word_after_it() {
        let text = "-- rule:refund_cap\n// rule:refund_cap_frozen, and overrule:refund_cap\r\n# rule:${id} rule: x rule:refund_cap.\n(rule:one)(rule:Two)";
        assert_eq!(citations(text, "rule:"), [(1, "refund_cap"), (2, "refund_cap_frozen"), (3, "refund_cap"), (4, "one"), (4, "Two")]);
        // Another marker; one that does not start with a letter can follow anything.
        assert_eq!(citations("@implements refund_cap\nx@implements y", "@implements "), [(1, "refund_cap"), (2, "y")]);
        assert_eq!(citations("nothing here", "rule:"), []);
    }

    /// A project: the diagram, code that cites its rules, and what is not read.
    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, bytes: &[u8]| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        write("docs/model.mmd", MODEL.as_bytes());
        write("src/db/001.sql", b"-- rule:refund_cap\ncreate table payment ();\n-- rule:refund_cap_frozen\n");
        write("src/refund.ts", b"// rule:refund_cap\n\n// rule:refund_cup\n");
        write("tests/refund.test.ts", b"it(\"caps refunds\", () => {}); // rule:refund_cap\n");
        // Prose, fetched code, a hidden folder, a file that is not UTF-8, a file too large to read.
        write("src/README.md", b"rule:in_prose\n");
        write("src/node_modules/x/index.js", b"// rule:not_ours\n");
        write("src/.cache/y.js", b"// rule:hidden\n");
        write("src/latin1.txt", b"rule:in_latin1 \xe4\n");
        write("src/big.sql", &vec![b' '; MAX_BYTES as usize + 1]);
        dir
    }

    fn run(dir: &Path, roots: &[&str], strict: bool) -> Trace {
        let roots: Vec<PathBuf> = roots.iter().map(|r| dir.join(r)).collect();
        let request = Request { roots: &roots, marker: "rule:", since: None, strict, places: false };
        trace(&dir.join("docs/model.mmd"), &parse_any(MODEL), &request).unwrap()
    }

    /// The report with the folder of the project taken out of every path.
    fn text(dir: &Path, t: &Trace) -> String {
        t.text().replace(&format!("{}/", shown(dir)), "")
    }

    #[test]
    fn a_trace_says_where_rules_are_cited_and_which_citations_name_no_rule() {
        let dir = project();
        let t = run(dir.path(), &["src"], false);
        assert_eq!(
            text(dir.path(), &t),
            "src/refund.ts:3: error[unknown-marker]: `rule:refund_cup` names no rule; did you mean `refund_cap`?\n\
             docs/model.mmd: 2 of 5 rules cited, 3 need no citation; 2 files read under src; 1 unknown marker; 1 file not read\n"
        );
        assert!(t.failed());
        let v: serde_json::Value = serde_json::from_str(&t.json()).unwrap();
        assert_eq!((v["version"].as_u64(), v["marker"].as_str(), v["files"].as_u64(), v["skipped"].as_u64()), (Some(1), Some("rule:"), Some(2), Some(1)));
        let places = |rule: usize| -> Vec<String> {
            let places = v["rules"][rule]["places"].as_array().unwrap().iter();
            places.map(|p| format!("{}:{}", p["file"].as_str().unwrap().rsplit_once("/src/").unwrap().1, p["line"])).collect()
        };
        assert_eq!((v["rules"][0]["id"].as_str(), places(0)), (Some("refund_cap"), vec!["db/001.sql:1".to_owned(), "refund.ts:1".to_owned()]));
        assert_eq!(places(1), ["db/001.sql:3"], "the longer id is another rule");
        assert_eq!((v["rules"][2]["exempt"].as_bool(), v["rules"][0]["exempt"].as_bool()), (Some(true), Some(false)));
        assert_eq!((v["unknown"][0]["id"].as_str(), v["unknown"][0]["line"].as_u64()), (Some("refund_cup"), Some(3)));
        assert!(v["since"].is_null() && v.get("strict").is_none());
    }

    #[test]
    fn a_rule_that_nothing_cites_is_a_warning_and_an_error_when_strict() {
        let dir = project();
        let lenient = run(dir.path(), &["tests"], false);
        assert_eq!(
            text(dir.path(), &lenient),
            "docs/model.mmd:6: warning[untraced]: rule `refund_cap_frozen` is not cited as `rule:refund_cap_frozen` under tests: cite it where it is implemented, or tag it `#draft` or `#untraced`\n\
             docs/model.mmd: 1 of 5 rules cited, 1 not cited, 3 need no citation; 1 file read under tests\n"
        );
        assert!(!lenient.failed());
        let strict = run(dir.path(), &["tests"], true);
        assert!(text(dir.path(), &strict).starts_with("docs/model.mmd:6: error[untraced]: "));
        assert!(strict.failed());
        // It fails on a rule that may be older than the work at hand: the way out is named.
        assert!(text(dir.path(), &strict).contains("\ndocs/model.mmd: note[since]: to ask only for the rules added or changed since a git revision, add `--since REV`\n"));
        assert!(!text(dir.path(), &lenient).contains("note[since]"));
        // A definition, a draft and a rule that says it is not traced are never missed.
        assert!(!text(dir.path(), &strict).contains("money_terms") && !text(dir.path(), &strict).contains("later_rule"));
    }

    #[test]
    fn roots_are_read_once_and_a_root_may_be_a_file() {
        let dir = project();
        let once = text(dir.path(), &run(dir.path(), &["src"], false));
        let again = run(dir.path(), &["src", "src/db", "src"], false);
        assert_eq!(text(dir.path(), &again).lines().next(), once.lines().next());
        assert_eq!(again.rules[0].places.len(), 2, "each place once");
        let file = run(dir.path(), &["src/db/001.sql", "tests"], false);
        assert_eq!(text(dir.path(), &file), "docs/model.mmd: 2 of 5 rules cited, 3 need no citation; 2 files read under src/db/001.sql, tests\n");
        // A root is read whatever its name; a root that is not there is a mistake of the caller.
        let hidden = run(dir.path(), &["src/.cache"], false);
        assert_eq!(hidden.unknown[0].id, "hidden");
        let roots = [dir.path().join("nowhere")];
        let request = Request { roots: &roots, marker: "rule:", since: None, strict: false, places: false };
        let missing = trace(&dir.path().join("docs/model.mmd"), &parse_any(MODEL), &request).unwrap_err();
        assert!(missing.starts_with("cannot read "), "{missing}");
        let request = Request { roots: &roots, marker: "", since: None, strict: false, places: false };
        assert!(trace(&dir.path().join("docs/model.mmd"), &parse_any(MODEL), &request).unwrap_err().contains("--marker"));
    }

    #[test]
    fn the_diagram_cites_nothing_whatever_its_name() {
        // A rule may refer to another as `rule:<id>` in its text: that is not an implementation.
        let dir = tempfile::tempdir().unwrap();
        let model = format!("{MODEL}    %% rule refund_cap why: See rule:money_terms.\n");
        std::fs::write(dir.path().join("schema.txt"), &model).unwrap();
        std::fs::write(dir.path().join("a.sql"), "-- rule:refund_cap\n").unwrap();
        let roots = [dir.path().to_owned()];
        let request = Request { roots: &roots, marker: "rule:", since: None, strict: false, places: false };
        let t = trace(&dir.path().join("schema.txt"), &parse_any(&model), &request).unwrap();
        assert_eq!((t.files, t.rules[2].id.as_str(), t.rules[2].places.len()), (1, "money_terms", 0));
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_not_followed() {
        let dir = project();
        std::os::unix::fs::symlink(dir.path().join("src"), dir.path().join("tests/link")).unwrap();
        let t = run(dir.path(), &["tests"], false);
        assert_eq!((t.files, t.unknown.len()), (1, 0));
    }

    #[test]
    fn since_lists_the_rules_that_differ_with_the_places_that_cite_them() {
        let f = Fixture::new();
        f.commit("notes.txt", "nothing yet", "zero");
        f.git(&["tag", "v0"]);
        f.commit("model.mmd", MODEL, "one");
        f.git(&["tag", "v1"]);
        let frozen = "    %% rule refund_cap_frozen transition on PAYMENT: A captured payment keeps its amount.\n";
        let now = MODEL.replace("never exceed it.", "never exceed it, fees included.").replace(frozen, "")
            + "    %% rule gift_cap invariant on PAYMENT: A gift card pays at most its balance.\n";
        f.write("model.mmd", &now);
        f.write("src/a.sql", "-- rule:refund_cap\n-- rule:refund_cap_frozen\n");
        let (model, roots) = (f.dir.path().join("model.mmd"), [f.dir.path().join("src")]);
        let since = |revision: &'static str| {
            let request = Request { roots: &roots, marker: "rule:", since: Some(revision), strict: false, places: false };
            trace(&model, &parse_any(&now), &request)
        };
        assert_eq!(
            text(f.dir.path(), &since("v1").unwrap()),
            "src/a.sql:2: error[unknown-marker]: `rule:refund_cap_frozen` names no rule\n\
             model.mmd:9: warning[untraced]: rule `gift_cap` is not cited as `rule:gift_cap` under src: cite it where it is implemented, or tag it `#draft` or `#untraced`\n\
             model.mmd:5: note[changed]: rule `refund_cap` changed since v1 (statement): look again at src/a.sql:1\n\
             model.mmd:9: note[added]: rule `gift_cap` is new since v1: nothing cites it\n\
             model.mmd: note[removed]: rule `refund_cap_frozen` is gone since v1: still cited in src/a.sql:2\n\
             model.mmd: 1 of 5 rules cited, 1 not cited, 3 need no citation; 1 file read under src; 1 unknown marker\n"
        );
        let v: serde_json::Value = serde_json::from_str(&since("v1").unwrap().json()).unwrap();
        assert_eq!(v["since"]["revision"], "v1");
        let changed = &v["since"]["changes"][0];
        assert_eq!((changed["id"].as_str(), changed["status"].as_str(), changed["what"].as_str()), (Some("refund_cap"), Some("changed"), Some("statement")));
        assert!(v["since"]["changes"][2]["line"].is_null(), "a rule that is gone has no line");
        // Before the diagram existed every rule is new; a revision that is not there is an error.
        let all = since("v0").unwrap();
        let statuses: Vec<&str> = all.since.as_ref().unwrap().changes.iter().map(|c| c.status).collect();
        assert_eq!(statuses, ["added"; 5]);
        // A rule that needs no citation says so, instead of looking like something left undone.
        let all = text(f.dir.path(), &all);
        assert!(all.contains("note[added]: rule `money_terms` is new since v0: nothing cites it, and nothing has to: it is a definition\n"), "{all}");
        assert!(all.contains("rule `later_rule` is new since v0: nothing cites it, and nothing has to: it is a `#draft`\n"), "{all}");
        assert!(all.contains("rule `by_hand` is new since v0: nothing cites it, and nothing has to: it is `#untraced`\n"), "{all}");
        assert!(since("nope").unwrap_err().contains("unknown revision"));
        // Outside a repository there is nothing to compare with.
        let dir = project();
        let roots = [dir.path().join("src")];
        let request = Request { roots: &roots, marker: "rule:", since: Some("HEAD"), strict: false, places: false };
        let outside = trace(&dir.path().join("docs/model.mmd"), &parse_any(MODEL), &request).unwrap_err();
        assert!(outside.contains("is not in a git repository"), "{outside}");
    }

    #[test]
    fn strict_with_a_revision_asks_only_for_what_changed_since() {
        // A project starts with a rule that nothing cites; the gate is for what is added from now on.
        let f = Fixture::new();
        f.commit("model.mmd", MODEL, "one");
        f.git(&["tag", "base"]);
        let now = format!("{MODEL}    %% rule gift_cap invariant on PAYMENT: A gift card pays at most its balance.\n");
        f.write("model.mmd", &now);
        f.write("src/a.sql", "-- rule:refund_cap\n");
        let (model, roots) = (f.dir.path().join("model.mmd"), [f.dir.path().join("src")]);
        let run = |since: Option<&'static str>| {
            let request = Request { roots: &roots, marker: "rule:", since, strict: true, places: false };
            trace(&model, &parse_any(&now), &request).unwrap()
        };
        let levels = |t: &Trace| -> Vec<String> {
            let lines = text(f.dir.path(), t);
            lines.lines().filter(|l| l.contains("[untraced]")).map(|l| l.split(": rule ").next().unwrap().to_owned()).collect()
        };
        // The new rule is an error. The older one is not what this run asks about: it is named
        // in one line at the end, without advice that would have someone tag it.
        let older = "model.mmd: note[untraced]: not cited, and the same as at base: `refund_cap_frozen`";
        let since_base = run(Some("base"));
        assert_eq!(levels(&since_base), ["model.mmd:10: error[untraced]", older]);
        assert!(since_base.failed());
        // Without a revision every rule is asked for.
        assert_eq!(levels(&run(None)), ["model.mmd:6: error[untraced]", "model.mmd:10: error[untraced]"]);
        // The new rule is cited: the gate is open, the older rule is still named.
        f.write("src/a.sql", "-- rule:refund_cap\n-- rule:gift_cap\n");
        let cited = run(Some("base"));
        assert_eq!(levels(&cited), [older]);
        assert!(text(f.dir.path(), &cited).starts_with("model.mmd:10: note[added]: rule `gift_cap` is new since base: cited in src/a.sql:2\n"));
        assert!(text(f.dir.path(), &cited).ends_with("model.mmd: 2 of 6 rules cited, 1 not cited, 3 need no citation; 1 file read under src\n"));
        assert!(!cited.failed() && run(None).failed());
    }

    #[test]
    fn places_and_notices() {
        let dir = project();
        std::fs::write(dir.path().join("tests/later.test.ts"), "// rule:later_rule\n").unwrap();
        let roots = [dir.path().join("src/db"), dir.path().join("tests")];
        let request = Request { roots: &roots, marker: "rule:", since: None, strict: true, places: true };
        let t = trace(&dir.path().join("docs/model.mmd"), &parse_any(MODEL), &request).unwrap();
        assert_eq!(
            text(dir.path(), &t),
            "docs/model.mmd:8: note[draft]: rule `later_rule` is tagged `#draft` and cited in tests/later.test.ts:1: take the tag away once it is built\n\
             docs/model.mmd:5: note[cited]: rule `refund_cap` is cited in src/db/001.sql:1, tests/refund.test.ts:1\n\
             docs/model.mmd:6: note[cited]: rule `refund_cap_frozen` is cited in src/db/001.sql:3\n\
             docs/model.mmd:8: note[cited]: rule `later_rule` is cited in tests/later.test.ts:1\n\
             docs/model.mmd: 3 of 5 rules cited, 2 need no citation; 3 files read under src/db, tests\n"
        );
        assert!(!t.failed(), "notes are no failure");
        let v: serde_json::Value = serde_json::from_str(&t.json()).unwrap();
        assert_eq!((v["rules"][3]["tags"][0].as_str(), v["check_errors"].as_u64()), (Some("draft"), Some(0)));
        // A diagram that `check` rejects: the rule that cannot be read is missing from the trace.
        let broken = MODEL.replace("rule refund_cap invariant", "rule refund_cap invariant_");
        let request = Request { roots: &roots, marker: "rule:", since: None, strict: false, places: false };
        let t = trace(&dir.path().join("docs/model.mmd"), &parse_any(&broken), &request).unwrap();
        let first = text(dir.path(), &t).lines().next().unwrap().to_owned();
        assert!(first.starts_with("docs/model.mmd: warning[check]: `ernuance check` finds 1 error in the diagram"), "{first}");
    }

    #[test]
    fn the_readme_shows_what_trace_prints_for_its_project() {
        // "Business rules by example" shows three files of a project and what `trace` says about
        // them, before and after a rule changes.
        use crate::source::{EXAMPLE, readme};
        let f = Fixture::new();
        f.commit("schema.mmd", EXAMPLE, "the model");
        let files = ["supabase/migrations/0007_refunds.sql", "src/refunds.ts", "src/refunds.test.ts"];
        for file in files {
            f.write(file, &readme::file(file));
        }
        let (model, roots) = (f.dir.path().join("schema.mmd"), [f.dir.path().join("src"), f.dir.path().join("supabase")]);
        let request = Request { roots: &roots, marker: "rule:", since: None, strict: false, places: true };
        let t = trace(&model, &parse_any(EXAMPLE), &request).unwrap();
        readme::assert_shown(&text(f.dir.path(), &t), &readme::printed("ernuance trace schema.mmd --in src --in supabase --places"));
        assert!(t.failed(), "a citation of no rule");
        // The typo fixed, a statement changed, a rule added.
        f.write(files[2], &readme::file(files[2]).replace("refund_only_capturd", "refund_only_captured"));
        let now = readme::changed();
        f.write("schema.mmd", &now);
        let request = Request { roots: &roots, marker: "rule:", since: Some("HEAD"), strict: true, places: false };
        let t = trace(&model, &parse_any(&now), &request).unwrap();
        let printed = text(f.dir.path(), &t);
        readme::assert_shown(&printed, &readme::printed("ernuance trace schema.mmd --in src --in supabase --strict --since HEAD"));
        assert_eq!(printed.lines().count(), 5, "the README leaves no line out:\n{printed}");
        assert!(t.failed(), "the new rule is not cited yet");
    }

}
