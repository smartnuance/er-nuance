//! Command line: `ernuance [FILE]` views a diagram, `ernuance diff …` compares two versions of one.
//! `ernuance check`, `guide`, `export`, `context` and `trace` print and exit: no window opens.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};

use crate::export;
use crate::model::Diagram;
use crate::source::Side;
use crate::vcs::{self, Rev};

#[derive(Parser, Debug)]
#[command(
    name = "ernuance",
    version,
    about = "Navigate large Mermaid ER diagrams",
    after_help = "`ernuance [FILE]` and `ernuance diff` open a window. The commands `check`, `context`, `export`, `trace` and `guide` print and exit; `ernuance guide` is the reference for business rules.",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    /// Diagram to open (.mmd, or Markdown with ```mermaid blocks).
    file: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Show what changed between two versions of a diagram.
    ///
    ///   ernuance diff OLD NEW         two files (also what `git difftool` calls)
    ///   ernuance diff FILE            HEAD → working tree
    ///   ernuance diff FILE REV        REV → working tree
    ///   ernuance diff FILE A..B       A → B
    ///   ernuance diff FILE --staged   HEAD → index
    ///
    /// As a git difftool:  git config difftool.ernuance.cmd 'ernuance diff "$LOCAL" "$REMOTE"'
    #[command(verbatim_doc_comment)]
    Diff {
        /// The diagram (in a git work tree unless SECOND is a file).
        file: PathBuf,
        /// A second file, a revision (`main`, `HEAD~2`), or a range `A..B`.
        second: Option<String>,
        /// Compare the index (staged changes) instead of the working tree.
        #[arg(long, alias = "cached")]
        staged: bool,
    },
    /// Check the business rules of a diagram against its model.
    ///
    /// Prints `FILE:LINE: severity[code]: message` for each finding, then a line that sums up.
    /// Exit status: 0 without errors, 1 with errors (with --deny-warnings: or warnings),
    /// 2 when the file cannot be read. `ernuance guide` explains the rule lines and the codes.
    #[command(verbatim_doc_comment)]
    Check {
        /// The diagram (.mmd, or Markdown with ```mermaid blocks).
        file: PathBuf,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Fail on warnings too.
        #[arg(long)]
        deny_warnings: bool,
        /// Write to FILE as UTF-8 instead of printing (Windows PowerShell re-encodes `>`).
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Print the reference for business rules: the lines, the checks, and how coding agents use them.
    Guide {
        /// Write to FILE instead of printing.
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Print the whole model with its business rules: JSON for scripts, or a Markdown rulebook.
    Export {
        /// The diagram (.mmd, or Markdown with ```mermaid blocks).
        file: PathBuf,
        #[arg(long, value_enum, default_value_t = Page::Json)]
        format: Page,
        /// Write to FILE as UTF-8 instead of printing (Windows PowerShell re-encodes `>`).
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Print what to read before touching part of the model: entities, and the rules that reach them.
    ///
    ///   ernuance context FILE                    the map: every entity and rule in a line
    ///   ernuance context FILE ORDER PAYMENT      these entities: fields, relationships, lifecycles,
    ///                                            every rule that reaches them, their neighbours
    ///   ernuance context FILE --tag pii          every entity carrying #pii
    ///   ernuance context FILE --group Payments   every member of the group
    ///   ernuance context FILE --rule refund_cap  the rule and the entities it names
    ///
    /// The selections add up. `ENTITY.field` asks for its entity.
    #[command(verbatim_doc_comment)]
    Context {
        /// The diagram (.mmd, or Markdown with ```mermaid blocks).
        file: PathBuf,
        /// Entities, by id.
        #[arg(value_name = "ENTITY")]
        names: Vec<String>,
        /// Every entity carrying this tag (without `#`, which starts a comment in a shell).
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// Every member of this group.
        #[arg(long = "group", value_name = "NAME")]
        groups: Vec<String>,
        /// This rule, and the entities it names.
        #[arg(long = "rule", value_name = "ID")]
        rules: Vec<String>,
        /// Write to FILE as UTF-8 instead of printing (Windows PowerShell re-encodes `>`).
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Find where code cites the business rules, and what does not match.
    ///
    /// Code cites a rule as `rule:<id>` in a comment: in the migration, in the code that
    /// enforces it, in its test. This reads the files under the given paths and reports
    ///
    ///   error[unknown-marker]   a citation that names no rule
    ///   warning[untraced]       a rule that nothing cites (an error with --strict)
    ///
    /// Rules of kind `definition` need no citation, nor do rules tagged #draft (not built
    /// yet) or #untraced (enforced outside the files that are read).
    /// Not read: hidden folders, node_modules, target, dist, build, symbolic links, Markdown
    /// and Mermaid files, files over 1 MiB and files that are not UTF-8.
    /// Exit status: 0, 1 when it reports an error, 2 when something cannot be read.
    #[command(verbatim_doc_comment)]
    Trace {
        /// The diagram (.mmd, or Markdown with ```mermaid blocks).
        file: PathBuf,
        /// A folder or file to read; may be given several times [default: the current folder].
        #[arg(long = "in", value_name = "PATH")]
        roots: Vec<PathBuf>,
        /// Also list the rules added, changed or removed since this git revision, with the
        /// places that cite them: the code to look at again.
        #[arg(long, value_name = "REV")]
        since: Option<String>,
        /// What stands in front of the id of a rule in code.
        #[arg(long, value_name = "TEXT", default_value = "rule:")]
        marker: String,
        /// A rule that nothing cites is an error. With --since: only a rule that was added or
        /// changed since REV, so a project can start with rules that nothing cites yet.
        #[arg(long)]
        strict: bool,
        /// Also print where each rule is cited.
        #[arg(long)]
        places: bool,
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Write to FILE as UTF-8 instead of printing (Windows PowerShell re-encodes `>`).
        #[arg(short, long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    /// One line per finding, for people and terminals.
    Text,
    /// One versioned JSON document, for scripts.
    Json,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    /// The model and its rules as one versioned JSON document.
    Json,
    /// The rules as a Markdown page, each under what it is filed on.
    Md,
}

#[derive(Debug, PartialEq)]
pub enum Launch {
    View(Option<PathBuf>),
    Diff { old: Side, new: Side },
    /// A command that prints and exits: no window opens.
    Print(Printed),
}

/// What a command without a window has to say.
#[derive(Debug, PartialEq)]
pub struct Printed {
    pub text: String,
    /// The file it goes to instead of standard output (`-o FILE`).
    pub to: Option<PathBuf>,
    /// The exit status: 1 when the command found what it is there to find.
    pub status: u8,
}

impl Printed {
    /// Writes the text where it goes and returns the exit status of the process.
    pub fn emit(&self) -> i32 {
        use std::io::Write as _;
        match &self.to {
            Some(path) => {
                if let Err(e) = std::fs::write(path, &self.text) {
                    eprintln!("ernuance: cannot write {}: {e}", path.display());
                    return 2;
                }
            }
            // A reader that stops early (`| head`) closes the pipe: that is not our error.
            None => drop(std::io::stdout().lock().write_all(self.text.as_bytes())),
        }
        i32::from(self.status)
    }
}

/// Parses `args` (including the program name). Help, version and usage errors come back as
/// `clap::Error`, which prints and exits appropriately.
pub fn parse<I, T>(args: I) -> Result<Result<Launch, String>, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = Cli::try_parse_from(args)?;
    Ok(match cli.command {
        None => Ok(Launch::View(cli.file)),
        Some(Command::Diff {
            file,
            second,
            staged,
        }) => resolve_diff(&file, second.as_deref(), staged),
        Some(Command::Check {
            file,
            format,
            deny_warnings,
            output,
        }) => load(&file).map(|(name, d)| {
            let report = export::Report::new(&name, &d);
            let failed = report.errors() > 0 || (deny_warnings && report.warnings() > 0);
            let text = match format {
                Format::Text => report.text(),
                Format::Json => report.json(),
            };
            printed(text, output, failed)
        }),
        Some(Command::Guide { output }) => Ok(printed(export::GUIDE.to_owned(), output, false)),
        Some(Command::Export {
            file,
            format,
            output,
        }) => load_er(&file).map(|(name, d)| {
            let text = match format {
                Page::Json => export::model_json(&name, &d),
                Page::Md => export::rulebook(&name, &d),
            };
            printed(text, output, false)
        }),
        Some(Command::Context {
            file,
            names,
            tags,
            groups,
            rules,
            output,
        }) => load_er(&file).and_then(|(name, d)| {
            let selection = export::Selection {
                names,
                tags,
                groups,
                rules,
            };
            let text = export::context(&name, &d, &selection)?;
            Ok(printed(text, output, false))
        }),
        Some(Command::Trace {
            file,
            roots,
            since,
            marker,
            strict,
            places,
            format,
            output,
        }) => load_er(&file).and_then(|(_, d)| {
            let request = crate::trace::Request {
                roots: &roots,
                marker: &marker,
                since: since.as_deref(),
                strict,
                places,
            };
            let trace = crate::trace::trace(&file, &d, &request)?;
            let text = match format {
                Format::Text => trace.text(),
                Format::Json => trace.json(),
            };
            Ok(printed(text, output, trace.failed()))
        }),
    })
}

/// [`load`], for commands that are about an ER model.
fn load_er(file: &Path) -> Result<(String, Diagram), String> {
    let (name, d) = load(file)?;
    if d.is_roadmap() {
        return Err(format!(
            "{name} is a roadmap: business rules belong in ER diagrams"
        ));
    }
    Ok((name, d))
}

fn printed(text: String, to: Option<PathBuf>, failed: bool) -> Launch {
    Launch::Print(Printed {
        text,
        to,
        status: u8::from(failed),
    })
}

/// Reads and parses the diagram a command is about: its path as printed, and the diagram.
/// Like the viewer, it reads what is not UTF-8 as well as it can.
fn load(file: &Path) -> Result<(String, Diagram), String> {
    let text = Side::File(file.to_owned()).read()?.unwrap_or_default();
    Ok((export::shown(file), crate::mermaid::parse_any(&text)))
}

fn resolve_diff(file: &Path, second: Option<&str>, staged: bool) -> Result<Launch, String> {
    if let Some(s) = second
        && !s.contains("..")
        && Path::new(s).is_file()
    {
        if staged {
            return Err("--staged compares git versions; it cannot be used with two files".into());
        }
        return Ok(Launch::Diff {
            old: Side::File(file.to_owned()),
            new: Side::File(s.into()),
        });
    }

    let git = vcs::locate(file).ok_or_else(|| match second {
        None => format!(
            "{} is not in a git repository (give two files to compare them)",
            file.display()
        ),
        Some(s) => format!(
            "{s} is neither a file nor a revision: {} is not in a git repository",
            file.display()
        ),
    })?;
    let current = if staged { Rev::Index } else { Rev::WorkTree };
    let (old, new) = match second {
        None => (Rev::Commit("HEAD".into()), current),
        Some(s) if s.contains("...") => {
            return Err(format!(
                "`{s}`: symmetric ranges are not supported; use `git difftool -t ernuance {s} -- <file>`"
            ));
        }
        Some(s) => match s.split_once("..") {
            Some(_) if staged => return Err("--staged cannot be combined with a range".into()),
            Some((a, b)) => {
                let rev = |r: &str| {
                    Rev::Commit(if r.is_empty() {
                        "HEAD".into()
                    } else {
                        r.into()
                    })
                };
                (rev(a), rev(b))
            }
            None => (Rev::Commit(s.into()), current),
        },
    };
    for rev in [&old, &new] {
        if let Rev::Commit(c) = rev {
            vcs::verify(&git, c)?;
        }
    }
    Ok(Launch::Diff {
        old: Side::git(&git, old),
        new: Side::git(&git, new),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::tests::Fixture;

    fn run(args: &[&str]) -> Result<Launch, String> {
        parse(std::iter::once("ernuance").chain(args.iter().copied())).expect("valid usage")
    }

    fn revs(l: Launch) -> (Rev, Rev) {
        match l {
            Launch::Diff {
                old: Side::Git { rev: a, .. },
                new: Side::Git { rev: b, .. },
            } => (a, b),
            other => panic!("not a git diff: {other:?}"),
        }
    }

    fn commit(s: &str) -> Rev {
        Rev::Commit(s.into())
    }

    #[test]
    fn plain_viewer() {
        assert_eq!(run(&[]).unwrap(), Launch::View(None));
        assert_eq!(run(&["x.mmd"]).unwrap(), Launch::View(Some("x.mmd".into())));
    }

    #[test]
    fn two_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.mmd"), dir.path().join("b.mmd"));
        std::fs::write(&a, "").unwrap();
        std::fs::write(&b, "").unwrap();
        let l = run(&["diff", a.to_str().unwrap(), b.to_str().unwrap()]).unwrap();
        assert_eq!(
            l,
            Launch::Diff {
                old: Side::File(a.clone()),
                new: Side::File(b.clone())
            }
        );
        assert!(run(&["diff", a.to_str().unwrap(), b.to_str().unwrap(), "--staged"]).is_err());
        assert!(
            run(&["diff", a.to_str().unwrap()])
                .unwrap_err()
                .contains("not in a git repository")
        );
    }

    #[test]
    fn git_forms() {
        let f = Fixture::new();
        f.commit("s.mmd", "1", "one");
        f.git(&["branch", "base"]);
        f.commit("s.mmd", "2", "two");
        let p = f.dir.path().join("s.mmd");
        let p = p.to_str().unwrap();
        assert_eq!(
            revs(run(&["diff", p]).unwrap()),
            (commit("HEAD"), Rev::WorkTree)
        );
        assert_eq!(
            revs(run(&["diff", p, "--staged"]).unwrap()),
            (commit("HEAD"), Rev::Index)
        );
        assert_eq!(
            revs(run(&["diff", p, "base"]).unwrap()),
            (commit("base"), Rev::WorkTree)
        );
        assert_eq!(
            revs(run(&["diff", p, "--cached", "base"]).unwrap()),
            (commit("base"), Rev::Index)
        );
        assert_eq!(
            revs(run(&["diff", p, "base..main"]).unwrap()),
            (commit("base"), commit("main"))
        );
        assert_eq!(
            revs(run(&["diff", p, "HEAD~1.."]).unwrap()),
            (commit("HEAD~1"), commit("HEAD"))
        );
        assert!(
            run(&["diff", p, "nope"])
                .unwrap_err()
                .contains("unknown revision")
        );
        assert!(run(&["diff", p, "a...b"]).unwrap_err().contains("difftool"));
    }

    #[test]
    fn usage_errors_go_to_clap() {
        assert!(parse(["ernuance", "diff"]).is_err());
        assert!(parse(["ernuance", "--help"]).is_err());
        assert!(parse(["ernuance", "check"]).is_err());
        assert!(parse(["ernuance", "check", "x.mmd", "--format", "xml"]).is_err());
    }

    fn printed(l: Launch) -> Printed {
        match l {
            Launch::Print(p) => p,
            other => panic!("opens a window: {other:?}"),
        }
    }

    const RULED: &str = "erDiagram\n    A {\n        int id PK\n        text name\n    }\n    %% rule name_set invariant on A.name: Every `A` has a name.\n";

    #[test]
    fn check_prints_findings_and_its_status_says_whether_it_passed() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).unwrap();
            p.to_str().unwrap().to_owned()
        };
        let good = file("good.mmd", RULED);
        let p = printed(run(&["check", &good]).unwrap());
        assert_eq!((p.status, &p.to), (0, &None));
        assert!(
            p.text
                .ends_with("good.mmd: no findings in 1 rule and 0 lifecycles\n"),
            "{}",
            p.text
        );
        // An error fails the check; a warning only when asked.
        let bad = file("bad.mmd", &RULED.replace("on A.name", "on A.nam"));
        let p = printed(run(&["check", &bad]).unwrap());
        assert_eq!(p.status, 1);
        assert!(
            p.text.contains("bad.mmd:6: error[unknown-field]: "),
            "{}",
            p.text
        );
        assert!(!p.text.contains('\\'), "paths have `/`: {}", p.text);
        let warned = file("warned.mmd", &RULED.replace("has a name.", "has a name"));
        assert_eq!(printed(run(&["check", &warned]).unwrap()).status, 0);
        let strict = printed(run(&["check", &warned, "--deny-warnings"]).unwrap());
        assert_eq!(strict.status, 1);
        // A file that is not there is the caller's mistake: the error path, exit status 2.
        let missing = file("gone.mmd", "");
        std::fs::remove_file(&missing).unwrap();
        assert!(run(&["check", &missing]).unwrap_err().contains("cannot read"));
        // A roadmap has no rules to check.
        let roadmap = file("plan.mmd", "flowchart LR\n  a --> b\n");
        let p = printed(run(&["check", &roadmap]).unwrap());
        assert_eq!(p.status, 0);
        assert!(p.text.contains("a roadmap has no business rules"), "{}", p.text);
    }

    #[test]
    fn check_reads_what_editors_on_windows_write() {
        let dir = tempfile::tempdir().unwrap();
        let broken = RULED.replace("on A.name", "on A.nam");
        // What is printed after the file name: the same for every encoding of the same text.
        let found = |bytes: Vec<u8>| -> Vec<String> {
            let p = dir.path().join("m.mmd");
            std::fs::write(&p, bytes).unwrap();
            let text = printed(run(&["check", p.to_str().unwrap()]).unwrap()).text;
            text.lines()
                .map(|l| l.rsplit("m.mmd").next().unwrap().to_owned())
                .collect()
        };
        let plain = found(broken.clone().into_bytes());
        assert!(plain[0].starts_with(":6: error[unknown-field]"), "{plain:?}");
        assert_eq!(found(broken.replace('\n', "\r\n").into_bytes()), plain);
        assert_eq!(found(format!("\u{feff}{broken}").into_bytes()), plain);
        // Latin-1: not UTF-8. The statement is damaged, the rule is still checked.
        let mut latin1 = broken.replace("Every", "Gr@sse:").into_bytes();
        let at = latin1.iter().position(|b| *b == b'@').unwrap();
        latin1[at] = 0xf6;
        assert_eq!(found(latin1), plain);
    }

    #[test]
    fn output_goes_to_a_file_when_asked_and_json_is_one_document() {
        let dir = tempfile::tempdir().unwrap();
        let (model, out) = (dir.path().join("m.mmd"), dir.path().join("out/r.json"));
        std::fs::write(&model, RULED.replace("on A.name", "on A.nam")).unwrap();
        let args = ["check", model.to_str().unwrap(), "--format", "json", "-o", out.to_str().unwrap()];
        let p = printed(run(&args).unwrap());
        assert_eq!((p.status, p.to.as_deref()), (1, Some(out.as_path())));
        assert_eq!(p.emit(), 2, "the folder does not exist");
        std::fs::create_dir(out.parent().unwrap()).unwrap();
        assert_eq!(p.emit(), 1, "written, and the check failed");
        let json = std::fs::read_to_string(&out).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!((v["version"].as_u64(), v["errors"].as_u64()), (Some(1), Some(1)));
        assert_eq!(v["findings"][0]["code"].as_str(), Some("unknown-field"));
    }

    #[test]
    fn export_and_context_print_the_model_and_refuse_a_roadmap() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("m.mmd");
        std::fs::write(&model, RULED).unwrap();
        let m = model.to_str().unwrap();
        let p = printed(run(&["export", m]).unwrap());
        let v: serde_json::Value = serde_json::from_str(&p.text).unwrap();
        assert_eq!((p.status, v["rules"][0]["id"].as_str()), (0, Some("name_set")));
        let p = printed(run(&["export", m, "--format", "md"]).unwrap());
        assert!(p.text.starts_with("# Business rules of "), "{}", p.text);
        // No selection: the map. With one: the entity and the rules that reach it.
        let p = printed(run(&["context", m]).unwrap());
        assert!(p.text.starts_with("# Model of "), "{}", p.text);
        let p = printed(run(&["context", m, "A.name", "--rule", "name_set", "-o", "c.md"]).unwrap());
        assert!(p.text.contains("## A\n") && p.text.contains("### name_set (invariant)"), "{}", p.text);
        assert_eq!((p.status, p.to.as_deref()), (0, Some(Path::new("c.md"))));
        let slip = run(&["context", m, "B", "--tag", "x", "--group", "y"]).unwrap_err();
        assert_eq!(slip, "no entity `B`; did you mean `A`?");
        // A roadmap has tickets, not a model with rules.
        let plan = dir.path().join("plan.mmd");
        std::fs::write(&plan, "flowchart LR\n  a --> b\n").unwrap();
        for command in ["export", "context"] {
            let refused = run(&[command, plan.to_str().unwrap()]).unwrap_err();
            assert!(refused.ends_with("plan.mmd is a roadmap: business rules belong in ER diagrams"), "{refused}");
        }
    }

    #[test]
    fn trace_fails_on_a_citation_of_no_rule_and_when_strict_on_a_rule_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let (model, code) = (dir.path().join("m.mmd"), dir.path().join("src"));
        std::fs::write(&model, RULED).unwrap();
        std::fs::create_dir(&code).unwrap();
        let (m, src) = (model.to_str().unwrap(), code.to_str().unwrap());
        // Nothing cites the rule yet.
        let p = printed(run(&["trace", m, "--in", src]).unwrap());
        assert_eq!(p.status, 0);
        assert!(p.text.contains("m.mmd:6: warning[untraced]: rule `name_set`"), "{}", p.text);
        assert_eq!(printed(run(&["trace", m, "--in", src, "--strict"]).unwrap()).status, 1);
        std::fs::write(code.join("a.sql"), "-- rule:name_set\n-- req name_sat\n").unwrap();
        let p = printed(run(&["trace", m, "--in", src, "--strict"]).unwrap());
        assert_eq!(p.status, 0);
        assert!(p.text.contains("m.mmd: 1 of 1 rule cited; 1 file read under "), "{}", p.text);
        let p = printed(run(&["trace", m, "--in", src, "--places"]).unwrap());
        assert!(p.text.contains("m.mmd:6: note[cited]: rule `name_set` is cited in "), "{}", p.text);
        // Another marker, as one JSON document.
        let p = printed(run(&["trace", m, "--in", src, "--marker", "req ", "--format", "json"]).unwrap());
        let v: serde_json::Value = serde_json::from_str(&p.text).unwrap();
        assert_eq!((p.status, v["unknown"][0]["id"].as_str()), (1, Some("name_sat")));
        assert!(v["unknown"][0]["message"].as_str().unwrap().ends_with("did you mean `name_set`?"));
        // What cannot be read is the exit status 2 of the error path.
        assert!(run(&["trace", m, "--in", "nowhere"]).unwrap_err().starts_with("cannot read nowhere"));
        assert!(run(&["trace", m, "--in", src, "--since", "HEAD"]).unwrap_err().contains("not in a git repository"));
    }

    #[test]
    fn guide_prints_the_reference() {
        let p = printed(run(&["guide"]).unwrap());
        assert_eq!((p.status, &p.to), (0, &None));
        assert!(p.text.starts_with("# Business rules in ER Nuance"));
        let p = printed(run(&["guide", "-o", "rules.md"]).unwrap());
        assert_eq!(p.to.as_deref(), Some(Path::new("rules.md")));
    }
}
