//! What is shown: one diagram (a side) or the difference of two, and how to read them.
//!
//! A side is in memory (picked or dropped in the browser, pasted, the built-in example), a file
//! on disk, or a file at a git revision. The browser only ever has in-memory sides.

use std::path::PathBuf;

use crate::diff::{self, DiffMarks};
use crate::mermaid;
use crate::model::Diagram;
use crate::vcs::{self, GitFile, Rev};

pub const EXAMPLE: &str = include_str!("../examples/commerce.mmd");

/// The example as the README changes it in "Business rules by example", for the tests that keep
/// that section true and for its screenshots.
#[cfg(test)]
pub mod readme {
    use super::EXAMPLE;

    const README: &str = include_str!("../README.md");

    /// What the README shows as printed by `command`: the lines after `$ command`, to the end
    /// of that block.
    pub fn printed(command: &str) -> Vec<&'static str> {
        let prompt = format!("$ {command}");
        let at = README.lines().position(|l| l == prompt).unwrap_or_else(|| panic!("the README does not run: {command}"));
        README.lines().skip(at + 1).take_while(|l| !l.starts_with("```")).collect()
    }

    /// The model that the README shows under "Business rules": its first block that is a diagram
    /// with rule lines. It is set as text there, because a `mermaid` block is drawn where the
    /// README is rendered, and the lines it is about are comments that a drawing does not show.
    pub fn model() -> String {
        let mut blocks = README.split("\n```").skip(1).step_by(2);
        let block = blocks.find(|b| b.lines().nth(1).map(str::trim) == Some("erDiagram") && b.contains("%% rule "));
        let block = block.expect("the README shows a model with rules");
        block.lines().skip(1).map(|l| format!("{l}\n")).collect()
    }

    /// The block of the README that follows the line `line`.
    pub fn block_after(line: &str) -> String {
        let at = README.lines().position(|l| l == line).unwrap_or_else(|| panic!("the README has no line: {line}"));
        let mut lines = README.lines().skip(at + 1).skip_while(|l| !l.starts_with("```"));
        lines.next();
        lines.take_while(|l| !l.starts_with("```")).map(|l| format!("{l}\n")).collect()
    }

    /// What the README shows as the file at `path`: the block after the line that names it.
    pub fn file(path: &str) -> String {
        block_after(&format!("`{path}`:"))
    }

    /// Fails unless `shown` is what `printed` says, in that order. `...` stands for what the
    /// README leaves out: lines, or the rest of a line.
    pub fn assert_shown(printed: &str, shown: &[&str]) {
        let mut rest = printed.lines();
        for want in shown.iter().filter(|l| **l != "...") {
            let found = match want.strip_suffix("...") {
                Some(start) => rest.any(|l| l.starts_with(start)),
                None => rest.any(|l| l == *want),
            };
            assert!(found, "not printed, or not in this order: {want}\n--- printed:\n{printed}");
        }
    }

    fn edited(pairs: &[(&str, &str)]) -> String {
        let mut text = EXAMPLE.to_owned();
        for (from, to) in pairs {
            assert!(text.contains(from), "the example has no: {from}");
            text = text.replacen(from, to, 1);
        }
        text
    }

    /// With the five slips of "What the check finds".
    pub fn with_slips() -> String {
        edited(&[
            ("An order has at least one `ORDER_LINE`.", "An order has at least one `ORDER_LINES`. #draft"),
            ("%% rule own_orders rejects:", "%% rule own_order rejects:"),
            ("%% rule refund_cap invariant on PAYMENT.amount:", "%% rule refund_cap invariant on PAYMENT.amout:"),
            ("only for a payment in `PAYMENT.status=captured`.", "only for a payment in `PAYMENT.status=capturd`."),
            ("points>=5000 => tier=gold", "points>=6000 => tier=gold"),
        ])
    }

    /// With the change of "When a rule changes": a statement changed, a rule added.
    pub fn changed() -> String {
        edited(&[
            ("never exceeds `PAYMENT.amount`.", "never exceeds `PAYMENT.amount` less the fees of the provider."),
            (
                "    %% rule refund_only_captured transition",
                "    %% rule refund_window transition on REFUND: A refund is created at most 90 days after its payment was captured.\n    %% rule refund_only_captured transition",
            ),
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
    Text { name: String, text: String },
    File(PathBuf),
    Git { file: GitFile, rev: Rev },
}

impl Side {
    pub fn git(file: &GitFile, rev: Rev) -> Self {
        Self::Git {
            file: file.clone(),
            rev,
        }
    }

    pub fn roadmap_example() -> Self {
        Self::Text {
            name: "roadmap.mmd".into(),
            text: include_str!("../examples/roadmap.mmd").into(),
        }
    }

    pub fn example() -> Self {
        Self::Text {
            name: "commerce.mmd".into(),
            text: EXAMPLE.into(),
        }
    }

    /// Short description for the status bar and window title.
    pub fn label(&self) -> String {
        match self {
            Self::Text { name, .. } => name.clone(),
            Self::File(p) => p
                .file_name()
                .unwrap_or(p.as_os_str())
                .to_string_lossy()
                .into_owned(),
            Self::Git { rev, .. } => rev.label(),
        }
    }

    /// The text. `Ok(None)` when the file does not exist there (e.g. not yet committed).
    pub fn read(&self) -> Result<Option<String>, String> {
        match self {
            Self::Text { text, .. } => Ok(Some(text.clone())),
            Self::File(p) => std::fs::read(p)
                .map(|b| Some(String::from_utf8_lossy(&b).into_owned()))
                .map_err(|e| format!("cannot read {}: {e}", p.display())),
            Self::Git { file, rev } => vcs::read(file, rev),
        }
    }

    /// The file on disk that can change while we look at it (polled for live reload).
    pub fn live_path(&self) -> Option<PathBuf> {
        match self {
            Self::File(p) => Some(p.clone()),
            Self::Git {
                file,
                rev: Rev::WorkTree,
            } => Some(file.disk_path()),
            _ => None,
        }
    }

    /// The file on disk this side is about (for layouts, "exit diff", git lookup).
    pub fn path(&self) -> Option<PathBuf> {
        match self {
            Self::Text { .. } => None,
            Self::File(p) => Some(p.clone()),
            Self::Git { file, .. } => Some(file.disk_path()),
        }
    }

    /// Where this side's layout is remembered.
    pub fn layout_key(&self) -> crate::persist::LayoutKey {
        use crate::persist::LayoutKey;
        match self {
            Self::Text { name, .. } => LayoutKey::Name(name.clone()),
            Self::File(p) => LayoutKey::Path(p.clone()),
            Self::Git { file, .. } => LayoutKey::Path(file.disk_path()),
        }
    }

    pub fn git_file(&self) -> Option<&GitFile> {
        match self {
            Self::Git { file, .. } => Some(file),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    View(Side),
    Diff { old: Side, new: Side },
}

impl Source {
    /// The side this view is about (the new one, in diff mode).
    pub fn current(&self) -> &Side {
        match self {
            Self::View(s) | Self::Diff { new: s, .. } => s,
        }
    }

    pub fn is_diff(&self) -> bool {
        matches!(self, Self::Diff { .. })
    }

    pub fn live_paths(&self) -> Vec<PathBuf> {
        match self {
            Self::View(s) => s.live_path().into_iter().collect(),
            Self::Diff { old, new } => old.live_path().into_iter().chain(new.live_path()).collect(),
        }
    }

    /// Reads and parses: the diagram (merged, in diff mode), the diff marks, a title.
    pub fn read(&self) -> Result<(Diagram, Option<DiffMarks>, String), String> {
        let parse = mermaid::parse_any;
        match self {
            Self::View(s) => {
                let text = s
                    .read()?
                    .ok_or_else(|| format!("{} does not exist", s.label()))?;
                let title = s
                    .path()
                    .map_or_else(|| s.label(), |p| p.display().to_string());
                Ok((parse(&text), None, title))
            }
            Self::Diff { old, new } => {
                // A side without the file (not yet committed, deleted) is an empty diagram.
                let side = |s: &Side| {
                    s.read()
                        .map(|t| t.as_deref().map(parse).unwrap_or_default())
                };
                let (old_d, new_d) = (side(old)?, side(new)?);
                if old_d.is_roadmap() || new_d.is_roadmap() {
                    return Err("diff mode does not support roadmaps yet".into());
                }
                let r = diff::diff(&old_d, &new_d);
                let place = new
                    .path()
                    .map_or_else(|| new.label(), |p| p.display().to_string());
                let title = format!("diff: {} → {} — {place}", old.label(), new.label());
                Ok((r.merged, Some(r.marks), title))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn diff_refuses_roadmaps() {
        let a = Side::Text { name: "a.mmd".into(), text: "flowchart LR\na --> b\n".into() };
        let err = Source::Diff { old: a.clone(), new: a }.read().unwrap_err();
        assert!(err.contains("does not support roadmaps"), "{err}");
    }

    use super::*;

    #[test]
    fn text_side_reads_its_text_and_is_labelled_by_name() {
        let s = Side::Text {
            name: "a.mmd".into(),
            text: "erDiagram\nA ||--o{ B : x\n".into(),
        };
        assert_eq!(
            s.read().unwrap().as_deref(),
            Some("erDiagram\nA ||--o{ B : x\n")
        );
        assert_eq!(s.label(), "a.mmd");
        assert_eq!(s.live_path(), None);
        assert_eq!(s.path(), None);
    }

    #[test]
    fn view_of_text_parses_and_diff_of_texts_marks_changes() {
        let a = Side::Text {
            name: "a.mmd".into(),
            text: "erDiagram\nA ||--o{ B : x\n".into(),
        };
        let b = Side::Text {
            name: "b.mmd".into(),
            text: "erDiagram\nA ||--o{ B : x\nB ||--o{ C : y\n".into(),
        };
        let (d, marks, title) = Source::View(a.clone()).read().unwrap();
        assert_eq!(d.entities.len(), 2);
        assert!(marks.is_none());
        assert_eq!(title, "a.mmd");
        let (d, marks, title) = Source::Diff { old: a, new: b }.read().unwrap();
        assert_eq!(d.entities.len(), 3);
        assert_eq!(marks.unwrap().entity_counts().added, 1);
        assert!(title.starts_with("diff: a.mmd → b.mmd"), "{title}");
    }

    #[test]
    fn example_is_an_in_memory_side() {
        let s = Side::example();
        assert_eq!(s.label(), "commerce.mmd");
        assert!(Source::View(s).read().unwrap().0.entities.len() > 40);
    }

    #[test]
    fn labels() {
        let file = crate::vcs::GitFile {
            root: "/r".into(),
            path: "s.mmd".into(),
        };
        assert_eq!(Side::git(&file, Rev::WorkTree).label(), "working tree");
        assert_eq!(
            Side::git(&file, Rev::Commit("a".repeat(40))).label(),
            "aaaaaaaa"
        );
        assert_eq!(Side::git(&file, Rev::Commit("main".into())).label(), "main");
        assert_eq!(Side::File("/tmp/x/old.mmd".into()).label(), "old.mmd");
    }
}
