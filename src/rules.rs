//! Business rules written in the diagram file, in comment lines that Mermaid ignores:
//!
//! ```text
//! %% rule refund_cap invariant on PAYMENT.amount: The refunds of a payment never exceed it.
//! %% rule refund_cap why: Card schemes reject over-refunds.
//! %% rule refund_cap accepts: payment 100.00; refunds 60.00 and 40.00
//! ```
//!
//! This module knows the grammar ([`directive`], [`target`]), holds what was read ([`Rules`]) and
//! checks it against the diagram ([`check`]). `docs/rules.md` is the reference for authors.

use std::ops::Range;

use crate::mermaid::{find_outside_quotes, split_tags, tokenize, unquote};
use crate::model::{Attribute, Diagram};

/// What a rule says. In the order of the questions in the reference: the first that fits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Definition,
    Access,
    Decision,
    Derivation,
    Reaction,
    Transition,
    #[default]
    Invariant,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Definition,
        Self::Access,
        Self::Decision,
        Self::Derivation,
        Self::Reaction,
        Self::Transition,
        Self::Invariant,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Definition => "definition",
            Self::Access => "access",
            Self::Derivation => "derivation",
            Self::Decision => "decision",
            Self::Reaction => "reaction",
            Self::Transition => "transition",
            Self::Invariant => "invariant",
        }
    }

    fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == word)
    }
}

/// The words that start a detail line: `%% rule <id> why: …`.
const DETAILS: [&str; 5] = ["why", "accepts", "rejects", "example", "case"];

/// Words with a meaning in a rule line; none of them can be a rule id.
const RESERVED: [&str; 3] = ["on", "group", "otherwise"];

fn kind_names() -> String {
    Kind::ALL.map(Kind::name).join(", ")
}

/// What a rule is about, as resolved against the diagram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Entity(String),
    /// Entity id, field name.
    Field(String, String),
    /// Every entity carrying this tag.
    Tag(String),
    /// Every member of this group, as declared in the file.
    Group(String),
}

impl std::fmt::Display for Target {
    /// As written in an `on` list.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = |id: &str| if id.contains(char::is_whitespace) { format!("\"{id}\"") } else { id.to_owned() };
        match self {
            Self::Entity(e) => write!(f, "{}", name(e)),
            Self::Field(e, field) => write!(f, "{}.{field}", name(e)),
            Self::Tag(tag) => write!(f, "#{tag}"),
            Self::Group(group) => write!(f, "group {}", name(group)),
        }
    }
}

/// Which way an example points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A case the rule allows.
    Accepts,
    /// A case the rule forbids.
    Rejects,
    /// An illustration without a verdict.
    Example,
}

impl Verdict {
    const ALL: [Self; 3] = [Self::Accepts, Self::Rejects, Self::Example];

    /// The keyword in the file.
    pub fn word(self) -> &'static str {
        match self {
            Self::Accepts => "accepts",
            Self::Rejects => "rejects",
            Self::Example => "example",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Example {
    pub verdict: Verdict,
    pub text: String,
    /// 0-based file line.
    pub line: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rule {
    pub id: String,
    pub kind: Kind,
    /// What the rule is about; the first is where it is filed. Empty: the whole model.
    pub targets: Vec<Target>,
    /// The statement, without its leading `#tags`. Markup as in descriptions.
    pub text: String,
    /// Tags of the rule itself. They are not entity tags and get no colour.
    pub tags: Vec<String>,
    pub why: Vec<String>,
    pub examples: Vec<Example>,
    /// The table of a decision: one case per `case` line.
    pub cases: Vec<crate::decision::Case>,
    /// How many `case` lines could not be read. The table is then not complete, and what follows
    /// from it (gaps, examples) is not reported.
    pub unread_cases: usize,
    /// The 0-based file line of the `%% rule` line.
    pub line: usize,
}

/// One allowed change of a status field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transition {
    pub from: String,
    pub to: String,
    /// What makes it happen, if the line says: `a --> b : label`.
    pub label: String,
    /// 0-based file line.
    pub line: usize,
}

/// The allowed transitions of a status field, from all its `%% lifecycle` lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lifecycle {
    pub entity: String,
    pub field: String,
    /// The states the field can start in: `[*] --> state`.
    pub initial: Vec<String>,
    /// The states marked as an end: `state --> [*]`.
    pub ends: Vec<String>,
    pub transitions: Vec<Transition>,
    /// The 0-based file line of its first line.
    pub line: usize,
}

impl Lifecycle {
    /// Every state, in the order first written.
    pub fn states(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        let between = self.transitions.iter().flat_map(|t| [&t.from, &t.to]);
        for s in self.initial.iter().chain(between).chain(&self.ends) {
            if !out.contains(&s.as_str()) {
                out.push(s);
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    /// Worth knowing, nothing to fix.
    Note,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
        }
    }
}

/// What a finding is about. [`Code::name`] is stable: scripts and agents match on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Malformed,
    UnknownKind,
    DuplicateRule,
    UnknownRule,
    UnknownEntity,
    UnknownField,
    UnknownTag,
    UnknownGroup,
    UnknownOption,
    ValueConflict,
    NotADecision,
    UnknownName,
    AmbiguousName,
    OutputsDiffer,
    NotNumeric,
    ConflictingCases,
    ExampleMismatch,
    OverlappingCases,
    Gap,
    DeadCase,
    DecisionWithoutCases,
    NotAnalysed,
    StaleMention,
    NoInitialState,
    UnusedOption,
    UnreachableState,
    WrappedLine,
    DetachedLine,
    SuspectTag,
    UnknownDirective,
    OutsideDiagram,
    InsideBlock,
}

impl Code {
    /// Every code, in the order of the reference.
    #[cfg(test)]
    const ALL: [Self; 32] = [
        Self::Malformed,
        Self::UnknownKind,
        Self::DuplicateRule,
        Self::UnknownRule,
        Self::UnknownEntity,
        Self::UnknownField,
        Self::UnknownTag,
        Self::UnknownGroup,
        Self::UnknownOption,
        Self::ValueConflict,
        Self::NotADecision,
        Self::UnknownName,
        Self::AmbiguousName,
        Self::OutputsDiffer,
        Self::NotNumeric,
        Self::ConflictingCases,
        Self::ExampleMismatch,
        Self::OverlappingCases,
        Self::Gap,
        Self::DeadCase,
        Self::DecisionWithoutCases,
        Self::NotAnalysed,
        Self::StaleMention,
        Self::NoInitialState,
        Self::UnusedOption,
        Self::UnreachableState,
        Self::WrappedLine,
        Self::DetachedLine,
        Self::SuspectTag,
        Self::UnknownDirective,
        Self::OutsideDiagram,
        Self::InsideBlock,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::UnknownKind => "unknown-kind",
            Self::DuplicateRule => "duplicate-rule",
            Self::UnknownRule => "unknown-rule",
            Self::UnknownEntity => "unknown-entity",
            Self::UnknownField => "unknown-field",
            Self::UnknownTag => "unknown-tag",
            Self::UnknownGroup => "unknown-group",
            Self::UnknownOption => "unknown-option",
            Self::ValueConflict => "value-conflict",
            Self::NotADecision => "not-a-decision",
            Self::UnknownName => "unknown-name",
            Self::AmbiguousName => "ambiguous-name",
            Self::OutputsDiffer => "outputs-differ",
            Self::NotNumeric => "not-numeric",
            Self::ConflictingCases => "conflicting-cases",
            Self::ExampleMismatch => "example-mismatch",
            Self::OverlappingCases => "overlapping-cases",
            Self::Gap => "gap",
            Self::DeadCase => "dead-case",
            Self::DecisionWithoutCases => "decision-without-cases",
            Self::NotAnalysed => "not-analysed",
            Self::StaleMention => "stale-mention",
            Self::NoInitialState => "no-initial-state",
            Self::UnusedOption => "unused-option",
            Self::UnreachableState => "unreachable-state",
            Self::WrappedLine => "wrapped-line",
            Self::DetachedLine => "detached-line",
            Self::SuspectTag => "suspect-tag",
            Self::UnknownDirective => "unknown-directive",
            Self::OutsideDiagram => "outside-diagram",
            Self::InsideBlock => "inside-block",
        }
    }

    pub fn severity(self) -> Severity {
        match self {
            Self::NotAnalysed => Severity::Note,
            Self::OverlappingCases
            | Self::Gap
            | Self::DeadCase
            | Self::DecisionWithoutCases
            | Self::StaleMention
            | Self::NoInitialState
            | Self::UnusedOption
            | Self::UnreachableState
            | Self::WrappedLine
            | Self::DetachedLine
            | Self::SuspectTag
            | Self::UnknownDirective
            | Self::OutsideDiagram
            | Self::InsideBlock => Severity::Warning,
            _ => Severity::Error,
        }
    }
}

/// Something wrong with the rules, on a line of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub code: Code,
    /// 0-based file line.
    pub line: usize,
    /// The id of the rule it is about, if it is about one.
    pub rule: Option<String>,
    /// The id of the entity to look at, if there is one: where its rule is filed (else the first
    /// entity the rule reaches), or the entity of its lifecycle. [`check`] fills it in.
    pub entity: Option<String>,
    /// What is wrong and how to fix it.
    pub message: String,
}

impl Finding {
    pub(crate) fn new(code: Code, line: usize, message: impl Into<String>) -> Self {
        Finding { code, line, rule: None, entity: None, message: message.into() }
    }

    pub(crate) fn about(mut self, rule: &Rule) -> Self {
        self.rule = Some(rule.id.clone());
        self
    }

    /// `line 12: error[unknown-entity]: …`, as the status bar and `ernuance check` print it.
    pub fn text(&self) -> String {
        format!("line {}: {}[{}]: {}", self.line + 1, self.code.severity().name(), self.code.name(), self.message)
    }
}

/// The rules of a diagram, and what could not be read.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// In file order; ids are unique (a second rule with an id is a finding, not a rule).
    pub rules: Vec<Rule>,
    /// One per field that has `%% lifecycle` lines.
    pub lifecycles: Vec<Lifecycle>,
    /// Findings that need only the rule lines themselves; [`check`] adds the rest.
    pub problems: Vec<Finding>,
}

impl Rules {
    pub fn get(&self, id: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == id)
    }

    /// Adds findings for rule lines in a place where they do not belong: inside an entity block,
    /// or in Markdown outside the diagram.
    pub(crate) fn misplaced(&mut self, in_block: Vec<usize>, outside: Vec<usize>) {
        let inside = "a rule line inside an entity block: older Mermaid versions cannot render that; move it out of the braces";
        let stray = "a rule line outside the diagram: nothing reads it; move it into the ```mermaid block";
        self.problems.extend(in_block.into_iter().map(|l| Finding::new(Code::InsideBlock, l, inside)));
        self.problems.extend(outside.into_iter().map(|l| Finding::new(Code::OutsideDiagram, l, stray)));
        self.problems.sort_by_key(|f| f.line);
    }
}

/// One rule line, as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Directive {
    /// `rule <id> <kind> [on <target>, …]: <statement>`. The kind is the word as written and the
    /// targets are unresolved: both are settled once every entity is known (see [`fold`]).
    Rule { id: String, kind: String, targets: Vec<String>, text: String },
    /// `rule <id> why: <text>`.
    Why { id: String, text: String },
    /// `rule <id> accepts|rejects|example: <text>`.
    Example { id: String, verdict: Verdict, text: String },
    /// `rule <id> case: <conditions> => <outcomes>`, or why it cannot be read.
    Case { id: String, case: Result<crate::decision::Case, String> },
    /// `rule <id> <word>: …` with a word that is almost a detail keyword.
    Unknown { id: String, word: String },
    /// `<word> <id>: …` without `rule`, as in `%% why refund_cap: …`. A slip if `id` is a rule,
    /// otherwise an ordinary comment.
    Loose { word: String, id: String },
    /// `lifecycle <ENTITY.field>: a --> b --> c` or `… a --> b : label`. The target is as written;
    /// `[*]` stands before an initial state and after a final one.
    Lifecycle { target: String, states: Vec<String>, label: String },
    /// A rule line that cannot be read: why.
    Bad(String),
    /// A comment that looks like a rule line but is not one: what a rule line looks like.
    Near(String),
}

impl Directive {
    /// Whether the line is meant as a rule line, and not a comment that only looks like one.
    pub(crate) fn is_rule_line(&self) -> bool {
        !matches!(self, Self::Near(_) | Self::Loose { .. })
    }
}

/// The first whitespace-separated word of `s` and what follows it.
fn split_word(s: &str) -> (&str, &str) {
    match s.find(char::is_whitespace) {
        Some(i) => (&s[..i], s[i..].trim_start()),
        None => (s, ""),
    }
}

/// Reads the text after `%%` as a rule line. `None`: an ordinary comment.
pub(crate) fn directive(rest: &str) -> Option<Directive> {
    let (word, tail) = split_word(rest);
    if word == "rule" {
        return (!tail.is_empty()).then(|| rule_line(tail));
    }
    if word.eq_ignore_ascii_case("lifecycle") || word.eq_ignore_ascii_case("lifecycles") {
        return lifecycle_line(word, tail);
    }
    let colon = find_outside_quotes(tail, ':')?;
    let head = tokenize(&tail[..colon]);
    let id = head.first().filter(|id| check_id(id).is_ok())?;
    // `%% why refund_cap: …`: a detail line without `rule`, if `refund_cap` is a rule.
    if head.len() == 1 && LOOSE.contains(&word) {
        return Some(Directive::Loose { word: word.to_owned(), id: id.clone() });
    }
    // `%% Rule x invariant …`, `%% rules x …`: a slip of the keyword, if a rule head follows.
    let slip = word.eq_ignore_ascii_case("rule") || word.eq_ignore_ascii_case("rules");
    let headed = head.get(1).is_some_and(|w| Kind::parse(w).is_some() || DETAILS.contains(&w.as_str()));
    (slip && headed).then(|| Directive::Near(format!("`{word}` is not a keyword: rule lines start with `%% rule`")))
}

/// First words of lines that are probably meant as detail lines: the detail keywords without
/// `rule`, and words from other notations.
const LOOSE: [&str; 9] = ["why", "accepts", "rejects", "example", "examples", "case", "expr", "role", "rationale"];

/// What `id` lacks to be a rule id.
fn check_id(id: &str) -> Result<(), String> {
    let mut cs = id.chars();
    let shape = cs.next().is_some_and(|c| c.is_ascii_lowercase())
        && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !id.contains("__")
        && !id.ends_with('_')
        && (3..=48).contains(&id.len());
    if !shape {
        return Err(format!(
            "`{id}` is not a rule id: use lowercase letters, digits and single underscores, 3 to 48 characters, starting with a letter"
        ));
    }
    if Kind::parse(id).is_some() || DETAILS.contains(&id) || RESERVED.contains(&id) {
        return Err(format!("`{id}` is a keyword and cannot be a rule id"));
    }
    Ok(())
}

const SHAPE: &str = "a rule line is `%% rule <id> <kind> [on <target>, ...]: <statement>`";

/// A line that starts with `%% rule `: the text after the keyword.
fn rule_line(tail: &str) -> Directive {
    use Directive::{Bad, Near};
    let (head, text) = match find_outside_quotes(tail, ':') {
        Some(colon) => (tokenize(&tail[..colon]), Some(tail[colon + 1..].trim())),
        None => (tokenize(tail), None),
    };
    let word = |i: usize| head.get(i).map(String::as_str);
    let known = |w: &str| Kind::parse(w).is_some() || DETAILS.contains(&w) || w == "on";
    let Some(id) = word(0) else {
        return Near(format!("a comment that starts with `rule`; {SHAPE}"));
    };
    if let Err(why) = check_id(id) {
        // `%% rule of thumb: …` is a comment; `%% rule invariant refund_cap on …` is a slip.
        return match word(1) {
            Some(second) if Kind::parse(id).is_some() => {
                Bad(format!("the id comes before the kind: `%% rule {second} {id} ...`"))
            }
            Some(second) if known(second) => Bad(why),
            _ => Near(format!("a comment that starts with `rule`; {SHAPE}")),
        };
    }
    let Some(second) = word(1) else {
        return Bad(format!("rule `{id}` needs a kind after its id: {}", kind_names()));
    };
    if tail.contains(['{', '}']) {
        return Bad("`{` and `}` in a comment can break Mermaid: reword the line".to_owned());
    }
    let Some(text) = text else {
        return if known(second) { Bad(format!("a rule line needs `:` before its text; {SHAPE}")) } else { Near(format!("a comment that starts with `rule`; {SHAPE}")) };
    };
    if DETAILS.contains(&second) {
        if head.len() > 2 {
            return Bad(format!("nothing goes between `{second}` and `:` (found `{}`)", head[2..].join(" ")));
        }
        if text.is_empty() {
            return Bad(format!("`{second}` needs text after the `:`"));
        }
        let (id, text) = (id.to_owned(), text.to_owned());
        return match (second, Verdict::ALL.into_iter().find(|v| v.word() == second)) {
            ("case", _) => Directive::Case { id, case: crate::decision::parse_case(&text) },
            (_, Some(verdict)) => Directive::Example { id, verdict, text },
            _ => Directive::Why { id, text },
        };
    }
    if second == "on" {
        return Bad(format!("rule `{id}` needs a kind before `on`: {}", kind_names()));
    }
    let on = head.iter().position(|w| w == "on");
    if Kind::parse(second).is_none() {
        // A word that is no kind: a slip of a detail keyword, a slip or an invention of a kind
        // (then targets follow), or a comment.
        let words = Kind::ALL.map(Kind::name).into_iter().chain(DETAILS);
        match closest(second, words) {
            Some(w) if DETAILS.contains(&w) && on.is_none() => {
                return Directive::Unknown { id: id.to_owned(), word: second.to_owned() };
            }
            None if on.is_none() => return Near(format!("a comment that starts with `rule`; {SHAPE}")),
            _ => {}
        }
    }
    let targets = match on {
        None if head.len() > 2 => {
            return Bad(format!("targets need `on`: `%% rule {id} {second} on {}: ...`", head[2..].join(" ")));
        }
        None => Vec::new(),
        Some(i) if i != 2 => {
            return Bad(format!("only the kind goes between the id and `on` (found `{}`)", head[2..i].join(" ")));
        }
        Some(i) => {
            let list = head[i + 1..].join(" ");
            let targets: Vec<String> = split_commas(&list).into_iter().map(|t| t.trim().to_owned()).collect();
            if targets.iter().any(String::is_empty) {
                return Bad("`on` needs a target: an entity, `ENTITY.field`, `#tag` or `group <Name>`".to_owned());
            }
            targets
        }
    };
    Directive::Rule { id: id.to_owned(), kind: second.to_owned(), targets, text: text.to_owned() }
}

const LIFECYCLE: &str = "a lifecycle line is `%% lifecycle <ENTITY.field>: [*] --> a --> b`";

/// A line that starts with `%% lifecycle` in some spelling: the first word and what follows it.
/// `None`: an ordinary comment, such as `%% lifecycle of an order`.
fn lifecycle_line(word: &str, tail: &str) -> Option<Directive> {
    use Directive::{Bad, Near};
    let colon = find_outside_quotes(tail, ':')?;
    let (target, body) = (tail[..colon].trim(), tail[colon + 1..].trim());
    // A lifecycle is about a field; `%% lifecycle notes: …` is a comment.
    let field = target.contains('.') && (!target.contains(char::is_whitespace) || target.starts_with('"'));
    match (word == "lifecycle", field) {
        (true, true) => {}
        (true, false) => return Some(Near(format!("a comment that starts with `lifecycle`; {LIFECYCLE}"))),
        (false, true) if body.contains("-->") => {
            return Some(Near(format!("`{word}` is not a keyword: lifecycle lines start with `%% lifecycle`")));
        }
        (false, _) => return None,
    }
    if tail.contains(['{', '}']) {
        return Some(Bad("`{` and `}` in a comment can break Mermaid: reword the line".to_owned()));
    }
    let (chain, label) = match find_outside_quotes(body, ':') {
        Some(i) => (&body[..i], body[i + 1..].trim()),
        None => (body, ""),
    };
    if !chain.contains("-->") {
        let arrow = ["->", "→", "—>", "=>"].into_iter().find(|a| chain.contains(a));
        return Some(Bad(match arrow {
            Some(a) => format!("write a transition with `-->`, not `{a}`: `a --> b`"),
            None => format!("a lifecycle line needs a transition; {LIFECYCLE}"),
        }));
    }
    let states: Vec<String> = chain.split("-->").map(|s| s.trim().to_owned()).collect();
    if let Some(bad) = states.iter().find(|s| s.is_empty() || s.contains(char::is_whitespace)) {
        return Some(Bad(match bad.is_empty() {
            true => "a transition needs a state on both sides of `-->`".to_owned(),
            false => format!("`{bad}` is not a state: a state is one word"),
        }));
    }
    if label.contains("-->") {
        return Some(Bad("a label cannot contain `-->`: write one labelled transition per line".to_owned()));
    }
    if !label.is_empty() && states.len() > 2 {
        return Some(Bad("a label goes on a line with one transition: `a --> b : label`".to_owned()));
    }
    Some(Directive::Lifecycle { target: target.to_owned(), states, label: label.to_owned() })
}

/// Splits at commas that are not inside quotes.
fn split_commas(s: &str) -> Vec<&str> {
    let (mut parts, mut quoted, mut start) = (Vec::new(), false, 0);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

fn has_field(d: &Diagram, entity: &str, field: &str) -> bool {
    d.entity_index(entity).is_some_and(|e| d.entities[e].attributes.iter().any(|a| a.name == field))
}

/// `ENTITY` or `ENTITY.field`, with the entity quoted or not. An id may contain dots: a token
/// that names an entity as a whole is that entity; otherwise every split is tried and the one
/// that gives an existing entity and field wins.
pub(crate) fn entity_or_field(tok: &str, d: &Diagram) -> Target {
    let field = |e: &str, f: &str| Target::Field(e.to_owned(), f.to_owned());
    if let Some(rest) = tok.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return match rest[end + 1..].strip_prefix('.') {
            Some(f) if !f.is_empty() => field(&rest[..end], f),
            _ => Target::Entity(rest[..end].to_owned()),
        };
    }
    if d.entity_index(tok).is_some() {
        return Target::Entity(tok.to_owned());
    }
    let dots: Vec<usize> = tok.match_indices('.').map(|(i, _)| i).collect();
    let split = |i: usize| (&tok[..i], &tok[i + 1..]);
    let fits = dots.iter().map(|&i| split(i)).find(|(e, f)| has_field(d, e, f));
    // Nothing fits: blame the field of the longest entity that exists, else the last part.
    let entity = || dots.iter().rev().map(|&i| split(i)).find(|(e, _)| d.entity_index(e).is_some());
    match fits.or_else(entity).or_else(|| dots.last().map(|&i| split(i))) {
        Some((e, f)) if !f.is_empty() => field(e, f),
        _ => Target::Entity(tok.to_owned()),
    }
}

/// A target as written in an `on` list.
pub(crate) fn target(tok: &str, d: &Diagram) -> Result<Target, String> {
    // `on ORDER.total #draft:` — a tag of the rule that stands before the colon.
    let tags_of_the_rule = "tags of the rule go after the `:`, before the statement: `...: #draft The ...`";
    if tok.starts_with('#') {
        return match split_tags(tok) {
            (mut tags, rest) if tags.len() == 1 && rest.is_empty() => Ok(Target::Tag(tags.remove(0))),
            (tags, rest) if tags.len() > 1 && rest.is_empty() => Err(format!("`{tok}`: a rule is about one `#tag`; {tags_of_the_rule}")),
            _ => Err(format!("`{tok}` is not a tag: use letters, digits, `_` and `-` after the `#`")),
        };
    }
    if tok.split_whitespace().skip(1).any(|w| w.starts_with('#')) {
        return Err(format!("`{tok}`: {tags_of_the_rule}"));
    }
    if let ("group", name) = split_word(tok)
        && !name.is_empty()
    {
        return Ok(Target::Group(unquote(name).to_owned()));
    }
    if tok.contains(['“', '”']) {
        return Err(format!("`{tok}` has curly quotes: use straight quotes `\"` around a name with spaces"));
    }
    if tok.contains(char::is_whitespace) && !tok.starts_with('"') {
        return Err(format!("`{tok}` is not a target: separate targets with commas, quote a name with spaces"));
    }
    Ok(entity_or_field(tok, d))
}

/// A backticked reference to a model element in a rule's text: `` `ENTITY` ``,
/// `` `ENTITY.field` `` or `` `ENTITY.field=value` ``. Only text whose entity exists is one.
pub(crate) struct Mention {
    pub entity: String,
    pub field: Option<String>,
    pub value: Option<String>,
}

/// The byte ranges of the backticked parts of `text`, without the backticks.
fn code_spans(text: &str) -> Vec<Range<usize>> {
    let ticks: Vec<usize> = text.match_indices('`').map(|(i, _)| i).collect();
    ticks.chunks_exact(2).map(|p| p[0] + 1..p[1]).collect()
}

pub(crate) fn mentions(text: &str, d: &Diagram) -> Vec<Mention> {
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c));
    code_spans(text)
        .into_iter()
        .filter_map(|span| {
            let code = &text[span];
            let (path, value) = match code.split_once('=') {
                Some((p, v)) => (p, Some(v)),
                None => (code, None),
            };
            match entity_or_field(path, d) {
                Target::Entity(entity) if value.is_none() && d.entity_index(&entity).is_some() => {
                    Some(Mention { entity, field: None, value: None })
                }
                Target::Field(entity, field)
                    if d.entity_index(&entity).is_some() && word(&field) && value.is_none_or(word) =>
                {
                    Some(Mention { entity, field: Some(field), value: value.map(str::to_owned) })
                }
                _ => None,
            }
        })
        .collect()
}

/// Backticked text in a statement that is no mention but looks like a slip of one: what stands
/// where the entity would be is the alias of an entity, or close to an entity id. Each as (the
/// text as written, the part that should name an entity). Text with a dot is read as
/// `ENTITY.field`. A single word counts only when it is one slip away from an id and written
/// like it: next to an entity `REFUND`, `REFUNDS` is a slip, and the status values `refunded`
/// and `REFUNDED` are code.
fn near_mentions<'a>(text: &'a str, d: &Diagram) -> Vec<(&'a str, String)> {
    let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c));
    let shouts = |s: &str| !s.chars().any(char::is_lowercase);
    let ids = || d.entities.iter().map(|e| e.id.as_str());
    code_spans(text)
        .into_iter()
        .filter_map(|span| {
            let code = &text[span];
            let path = code.split_once('=').map_or(code, |(p, _)| p);
            let (entity, dotted) = match entity_or_field(path, d) {
                Target::Entity(e) => (e, false),
                Target::Field(e, _) => (e, true),
                _ => return None,
            };
            if !word(path) || d.entity_index(&entity).is_some() {
                return None;
            }
            let alias = d.entities.iter().any(|e| e.label.as_deref() == Some(entity.as_str()));
            // An id of a few letters is close to every short word, so it has to be longer.
            let long = |id: &str| id.chars().count() > 3;
            let one_slip = |id: &str| distance(&id.to_lowercase(), &entity.to_lowercase()) <= 1;
            let close = match dotted {
                true => closest(&entity, ids()).is_some_and(long),
                false => ids().any(|id| long(id) && shouts(id) == shouts(&entity) && one_slip(id)),
            };
            (alias || close).then_some((code, entity))
        })
        .collect()
}

/// The byte ranges of the head (between `rule` and the `:`) and of the text (after the `:`) of a
/// file line that is a rule line.
fn parts(line: &str) -> Option<(Range<usize>, Range<usize>)> {
    let tail = line.trim_start().strip_prefix("%%")?.trim_start().strip_prefix("rule")?;
    let base = line.len() - tail.len();
    let colon = find_outside_quotes(tail, ':').filter(|_| tail.starts_with(char::is_whitespace))?;
    Some((base..base + colon, base + colon + 1..line.len()))
}

/// The byte ranges of the targets of a rule line (`… on a, b: …`), each as written. For editing:
/// what is outside the ranges stays as it is.
pub(crate) fn target_spans(line: &str) -> Vec<Range<usize>> {
    // A lifecycle line has one target: what stands between the keyword and the `:`.
    let lifecycle = line.trim_start().strip_prefix("%%").and_then(|t| t.trim_start().strip_prefix("lifecycle"));
    if let Some(tail) = lifecycle
        && let Some(colon) = find_outside_quotes(tail, ':')
    {
        let (base, target) = (line.len() - tail.len(), &tail[..colon]);
        let from = base + target.len() - target.trim_start().len();
        return std::iter::once(from..from + target.trim().len()).collect();
    }
    let Some((head, _)) = parts(line) else { return Vec::new() };
    let text = &line[head.clone()];
    // The list starts after the word `on`.
    let (mut quoted, mut word, mut list) = (false, 0, None);
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if &text[word..i] == "on" {
                    list = Some(i);
                    break;
                }
                word = i + c.len_utf8();
            }
            _ => {}
        }
    }
    let Some(list) = list.filter(|&l| l <= text.len()) else { return Vec::new() };
    let (mut spans, mut start, mut quoted) = (Vec::new(), list, false);
    for (i, c) in text[list..].char_indices().map(|(i, c)| (i + list, c)).chain([(text.len(), ',')]) {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                let part = &text[start..i];
                let from = head.start + start + (part.len() - part.trim_start().len());
                if !part.trim().is_empty() {
                    spans.push(from..from + part.trim().len());
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    spans
}

/// The byte ranges of the backticked parts of the text of a rule line, without the backticks.
pub(crate) fn mention_spans(line: &str) -> Vec<Range<usize>> {
    let Some((_, text)) = parts(line) else { return Vec::new() };
    code_spans(&line[text.clone()]).into_iter().map(|s| text.start + s.start..text.start + s.end).collect()
}

/// The ids of the rules `text` refers to as `rule:<id>`.
pub(crate) fn rule_refs(text: &str) -> Vec<&str> {
    let id_char = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices("rule:")
        .filter(|(i, _)| !text[..*i].chars().next_back().is_some_and(id_char))
        .map(|(i, m)| {
            let rest = &text[i + m.len()..];
            &rest[..rest.find(|c| !id_char(c)).unwrap_or(rest.len())]
        })
        .filter(|id| !id.is_empty())
        .collect()
}

/// The options of a field when its comment is a closed option list (`"a | b | c"`, no `...`).
pub(crate) fn options(a: &Attribute) -> Option<Vec<String>> {
    let list = a.enum_options()?;
    let options: Vec<String> = list.split(" | ").map(str::to_owned).collect();
    (!options.iter().any(|o| o == "...")).then_some(options)
}

/// Edit distance: inserting, deleting or replacing a character, or swapping two neighbours.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    // m[i][j]: the distance of the first i characters of a to the first j of b.
    let mut m = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in m.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in m[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let replace = m[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            m[i][j] = replace.min(m[i - 1][j] + 1).min(m[i][j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                m[i][j] = m[i][j].min(m[i - 2][j - 2] + 1);
            }
        }
    }
    m[a.len()][b.len()]
}

/// The candidate `word` is probably a slip of: the same up to case, or a few edits away.
fn closest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let lower = word.to_lowercase();
    candidates
        .into_iter()
        .map(|c| (distance(&lower, &c.to_lowercase()), c))
        .filter(|(dist, c)| *dist <= (c.chars().count() / 3).max(1))
        .min_by_key(|(dist, _)| *dist)
        .map(|(_, c)| c)
}

/// `; did you mean `X`?`, or nothing.
pub(crate) fn hint<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    closest(word, candidates).map(|c| format!("; did you mean `{c}`?")).unwrap_or_default()
}

/// Whether a statement ends like a sentence. One that does not was probably wrapped.
fn ends_like_a_sentence(text: &str) -> bool {
    let end = text.trim_end().trim_end_matches([')', ']', '"', '\'', '`', '”', '’', '»', '*']);
    end.ends_with(['.', '!', '?', '。', '…'])
}

/// The tags that change what is done with a rule; any other tag only classifies it.
/// `#first-match` is reserved for tables whose cases are tried in order.
const RULE_TAGS: [&str; 3] = ["draft", "untraced", "first-match"];

/// The `#tags` that stand after the end of a statement, where they are only text, and the
/// statement without them.
fn trailing_tags(text: &str) -> (Vec<String>, &str) {
    let (mut tags, mut rest) = (Vec::new(), text.trim_end());
    loop {
        let start = rest.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
        match split_tags(&rest[start..]) {
            (mut t, left) if start > 0 && t.len() == 1 && left.is_empty() => {
                tags.append(&mut t);
                rest = rest[..start].trim_end();
            }
            _ => return (tags, rest),
        }
    }
}

/// The leading `#tags` of a statement, and the statement.
fn leading_tags(text: &str) -> (Vec<String>, &str) {
    let (mut tags, mut rest) = (Vec::new(), text);
    loop {
        let (word, after) = split_word(rest);
        match split_tags(word) {
            (mut t, left) if t.len() == 1 && left.is_empty() => {
                if !tags.contains(&t[0]) {
                    tags.append(&mut t);
                }
                rest = after;
            }
            _ => return (tags, rest),
        }
    }
}

/// Puts the rule lines of a diagram together: `lines` are (0-based file line, directive) in file
/// order, `d` is the diagram with every entity known. Detail lines may come before their rule.
pub(crate) fn fold(lines: Vec<(usize, Directive)>, d: &Diagram) -> Rules {
    use Code::*;
    let mut out = Rules::default();
    // (code, line, the rule it is about, message)
    let mut found = |code, line, rule: Option<&str>, message: String| {
        out.problems.push(Finding { code, line, rule: rule.map(str::to_owned), entity: None, message });
    };
    let mut rules: Vec<Rule> = Vec::new();
    for (line, dir) in &lines {
        let Directive::Rule { id, kind, targets, text } = dir else { continue };
        let (line, about) = (*line, Some(id.as_str()));
        if let Some(first) = rules.iter().find(|r| r.id == *id) {
            found(DuplicateRule, line, about, format!("rule `{id}` is already declared on line {}: give this one another id", first.line + 1));
            continue;
        }
        let kind = Kind::parse(kind).unwrap_or_else(|| {
            let names = Kind::ALL.map(Kind::name);
            found(UnknownKind, line, about, format!("`{kind}` is not a kind: use one of {}{}", kind_names(), hint(kind, names)));
            closest(kind, names).and_then(Kind::parse).unwrap_or_default()
        });
        let mut resolved: Vec<Target> = Vec::new();
        for tok in targets {
            match target(tok, d) {
                Ok(t) if !resolved.contains(&t) => resolved.push(t),
                Ok(_) => {}
                Err(why) => found(Malformed, line, about, why),
            }
        }
        if resolved.len() > 1 && resolved.iter().any(|t| matches!(t, Target::Tag(_) | Target::Group(_))) {
            found(Malformed, line, about, format!("a `#tag` or `group` target stands alone: split rule `{id}` or name the entities"));
        }
        let (tags, statement) = leading_tags(text);
        let (after, sentence) = trailing_tags(statement);
        if statement.is_empty() {
            found(Malformed, line, about, format!("rule `{id}` has no statement after the `:`"));
        } else if !ends_like_a_sentence(sentence) && !ends_like_a_sentence(statement) {
            found(WrappedLine, line, about, format!("the statement of `{id}` does not end in `.`, `!` or `?`: a statement stays on one line, a second line is lost"));
        }
        // Tags that do not do what they seem to: in the wrong place, or almost one of the tags
        // that mean something.
        let before = "tags of a rule go before the statement";
        for tag in &after {
            found(SuspectTag, line, about, format!("`#{tag}` stands after the statement, where it is only text: {before}, `...: #{tag} The ...`"));
        }
        // Unless entities carry a tag of that name: then the statement may well speak of it.
        for tag in split_tags(sentence).0.iter().filter(|t| RULE_TAGS.contains(&t.as_str()) && !d.tags.contains(t)) {
            found(SuspectTag, line, about, format!("`#{tag}` inside the statement is only text: {before}, `...: #{tag} The ...`"));
        }
        for tag in &tags {
            match closest(tag, RULE_TAGS) {
                _ if tag == "first-match" => {
                    found(SuspectTag, line, about, "`#first-match` is reserved and changes nothing yet: cases are exclusive, whatever their order".to_owned());
                }
                Some(meant) if meant != tag => {
                    found(SuspectTag, line, about, format!("`#{tag}` only classifies the rule; did you mean `#{meant}`?"));
                }
                _ => {}
            }
        }
        rules.push(Rule { id: id.clone(), kind, targets: resolved, text: statement.to_owned(), tags, line, ..Default::default() });
    }
    let mut lifecycles: Vec<Lifecycle> = Vec::new();
    // Per rule: the line its next detail line must be on to follow directly.
    let mut next: Vec<usize> = rules.iter().map(|r| r.line + 1).collect();
    let ids: Vec<String> = rules.iter().map(|r| r.id.clone()).collect();
    for (line, dir) in lines {
        let (id, word) = match &dir {
            Directive::Why { id, .. } => (id, "why"),
            Directive::Example { id, verdict, .. } => (id, verdict.word()),
            Directive::Case { id, .. } => (id, "case"),
            Directive::Unknown { id, word } => (id, word.as_str()),
            Directive::Loose { word, id } => {
                if rules.iter().any(|r| r.id == *id) {
                    let fix = match DETAILS.contains(&word.as_str()) {
                        true => format!("write `%% rule {id} {word}: ...`"),
                        false => format!("detail lines are `%% rule {id} <{}>: ...`", DETAILS.join("|")),
                    };
                    found(UnknownDirective, line, Some(id.as_str()), format!("`%% {word} {id}: ...` is not read as part of rule `{id}`: {fix}"));
                }
                continue;
            }
            Directive::Lifecycle { target: tok, states, label } => {
                match target(tok, d) {
                    Ok(Target::Field(entity, field)) => {
                        let known = lifecycles.iter().position(|l| l.entity == entity && l.field == field);
                        let at = known.unwrap_or_else(|| {
                            lifecycles.push(Lifecycle { entity, field, line, ..Default::default() });
                            lifecycles.len() - 1
                        });
                        let (lc, add) = (&mut lifecycles[at], |list: &mut Vec<String>, s: &String| {
                            if !list.contains(s) {
                                list.push(s.clone());
                            }
                        });
                        for step in states.windows(2) {
                            match (step[0].as_str(), step[1].as_str()) {
                                ("[*]", "[*]") => {}
                                ("[*]", _) => add(&mut lc.initial, &step[1]),
                                (_, "[*]") => add(&mut lc.ends, &step[0]),
                                (from, to) if lc.transitions.iter().any(|t| t.from == from && t.to == to) => {}
                                (from, to) => lc.transitions.push(Transition { from: from.to_owned(), to: to.to_owned(), label: label.clone(), line }),
                            }
                        }
                    }
                    Ok(_) => found(Malformed, line, None, format!("`{tok}` is not a field: {LIFECYCLE}")),
                    Err(why) => found(Malformed, line, None, why),
                }
                continue;
            }
            Directive::Bad(why) => {
                found(Malformed, line, None, why.clone());
                continue;
            }
            Directive::Near(why) => {
                found(UnknownDirective, line, None, why.clone());
                continue;
            }
            Directive::Rule { .. } => continue,
        };
        let Some(r) = rules.iter().position(|r| r.id == *id) else {
            found(UnknownRule, line, None, format!("`{word}` names rule `{id}`, which is not declared{}", hint(id, ids.iter().map(String::as_str))));
            // It stands where a line of a rule would: the lines after it still follow that rule.
            for n in next.iter_mut().filter(|n| **n == line) {
                *n += 1;
            }
            continue;
        };
        let about = Some(id.as_str());
        if line == next[r] {
            next[r] += 1;
        } else {
            found(DetachedLine, line, about, format!("this line belongs to rule `{id}` on line {}: move it directly below", rules[r].line + 1));
        }
        if let Directive::Unknown { word, .. } = &dir {
            found(UnknownKind, line, about, format!("`{word}` is not a detail keyword: use one of {}{}", DETAILS.join(", "), hint(word, DETAILS)));
        }
        if let Directive::Case { case: Err(why), .. } = &dir {
            found(Malformed, line, about, why.clone());
            rules[r].unread_cases += 1;
        }
        match dir {
            Directive::Why { text, .. } => rules[r].why.push(text),
            Directive::Example { verdict, text, .. } => rules[r].examples.push(Example { verdict, text, line }),
            Directive::Case { case: Ok(case), .. } => rules[r].cases.push(crate::decision::Case { line, ..case }),
            _ => {}
        }
    }
    out.rules = rules;
    out.lifecycles = lifecycles;
    out.problems.sort_by_key(|f| f.line);
    out
}

/// The values field `a` of entity `e` can take, when the model says so: its closed option list,
/// or else the states of its lifecycle, or `true` and `false` for a boolean.
pub(crate) fn domain(d: &Diagram, e: usize, a: usize) -> Option<Vec<String>> {
    let (entity, attr) = (&d.entities[e], &d.entities[e].attributes[a]);
    let lifecycle = || {
        let lc = d.rules.lifecycles.iter().find(|l| l.entity == entity.id && l.field == attr.name)?;
        Some(lc.states().into_iter().map(str::to_owned).collect())
    };
    let boolean = || matches!(attr.ty.to_lowercase().as_str(), "bool" | "boolean").then(|| vec!["true".to_owned(), "false".to_owned()]);
    options(attr).or_else(lifecycle).or_else(boolean)
}

/// What `name` may be meant to be when it is no entity: the alias of one, or a slip of an id.
/// `; did you mean `X`?`, or nothing.
pub(crate) fn entity_hint(d: &Diagram, name: &str) -> String {
    match d.entities.iter().find(|e| e.label.as_deref() == Some(name)) {
        Some(e) => format!("; `{name}` is shown for the entity `{}`: use its id", e.id),
        None => hint(name, d.entities.iter().map(|e| e.id.as_str())),
    }
}

/// Every finding about the rules of `d`: what could not be read, and what does not fit the model.
pub fn check(d: &Diagram) -> Vec<Finding> {
    use Code::*;
    let rules = &d.rules.rules;
    let mut out = d.rules.problems.clone();
    let ids = || rules.iter().map(|r| r.id.as_str());
    let entity_hint = |name: &str| entity_hint(d, name);
    let field_hint = |e: usize, field: &str| hint(field, d.entities[e].attributes.iter().map(|a| a.name.as_str()));
    let mut found = |code, r: &Rule, message: String| out.push(Finding::new(code, r.line, message).about(r));
    for r in rules {
        for t in &r.targets {
            match t {
                Target::Entity(name) | Target::Field(name, _) if d.entity_index(name).is_none() => {
                    found(UnknownEntity, r, format!("rule `{}`: no entity `{name}`{}", r.id, entity_hint(name)));
                }
                Target::Field(name, field) if !has_field(d, name, field) => {
                    let e = d.entity_index(name).expect("checked above");
                    found(UnknownField, r, format!("rule `{}`: `{name}` has no field `{field}`{}", r.id, field_hint(e, field)));
                }
                Target::Tag(tag) if d.tag_index(tag).is_none() => {
                    found(UnknownTag, r, format!("rule `{}`: no entity carries `#{tag}`{}", r.id, hint(tag, d.tags.iter().map(String::as_str))));
                }
                Target::Group(name) if !d.groups.iter().any(|g| g.name == *name) => {
                    found(UnknownGroup, r, format!("rule `{}`: the file declares no group `{name}`{}", r.id, hint(name, d.groups.iter().map(|g| g.name.as_str()))));
                }
                _ => {}
            }
        }
        for m in mentions(&r.text, d) {
            let (Some(field), Some(e)) = (&m.field, d.entity_index(&m.entity)) else { continue };
            let Some(a) = d.entities[e].attributes.iter().position(|a| a.name == *field) else {
                // As a target the same field is reported already.
                if !r.targets.contains(&Target::Field(m.entity.clone(), field.clone())) {
                    found(StaleMention, r, format!("rule `{}` mentions `{}.{field}`, but `{}` has no such field{}", r.id, m.entity, m.entity, field_hint(e, field)));
                }
                continue;
            };
            if let (Some(value), Some(options)) = (&m.value, domain(d, e, a))
                && !options.contains(value)
            {
                found(UnknownOption, r, format!("rule `{}`: `{value}` is not an option of `{}.{field}` ({}){}", r.id, m.entity, options.join(" | "), hint(value, options.iter().map(String::as_str))));
            }
        }
        // A slip in a mention is silent otherwise: the rule would no longer reach the entity.
        for (code, entity) in near_mentions(&r.text, d) {
            found(StaleMention, r, format!("rule `{}` has `{code}` in backticks: `{entity}` is no entity, so this is taken as code and not as a mention{}", r.id, entity_hint(&entity)));
        }
        let texts = std::iter::once(&r.text).chain(&r.why).chain(r.examples.iter().map(|e| &e.text));
        for id in texts.flat_map(|t| rule_refs(t)) {
            if d.rules.get(id).is_none() {
                found(UnknownRule, r, format!("rule `{}` refers to `rule:{id}`, which is not declared{}", r.id, hint(id, ids())));
            }
        }
    }
    // A field has one source of truth: the derivation filed on it, or the decision whose table
    // sets it (a decision without a table: the one filed on it).
    let determines = |r: &Rule| -> Vec<(usize, usize)> {
        let field = |e: &str, f: &str| Some((d.entity_index(e)?, d.entities[d.entity_index(e)?].attributes.iter().position(|a| a.name == f)?));
        let filed = || match r.targets.first() {
            Some(Target::Field(e, f)) => field(e, f).into_iter().collect(),
            _ => Vec::new(),
        };
        match (r.kind, r.cases.first()) {
            (Kind::Derivation, _) | (Kind::Decision, None) => filed(),
            (Kind::Decision, Some(case)) => {
                let bound = case.outs.iter().map(|(name, _)| crate::decision::bound(d, r, name));
                bound.filter_map(|b| if let crate::decision::Bound::Field(e, a) = b { Some((e, a)) } else { None }).collect()
            }
            _ => Vec::new(),
        }
    };
    let determined: Vec<Vec<(usize, usize)>> = rules.iter().map(determines).collect();
    for (i, r) in rules.iter().enumerate() {
        for &(e, a) in &determined[i] {
            if let Some(first) = (0..i).find(|&o| determined[o].contains(&(e, a))) {
                let (name, first) = (format!("{}.{}", d.entities[e].id, d.entities[e].attributes[a].name), &rules[first]);
                found(ValueConflict, r, format!("`{name}` is already determined by rule `{}` on line {}: a value has one derivation or decision", first.id, first.line + 1));
            }
        }
    }
    for r in rules {
        crate::decision::check(d, r, &mut out);
    }
    for lc in &d.rules.lifecycles {
        let name = format!("{}.{}", lc.entity, lc.field);
        let Some(e) = d.entity_index(&lc.entity) else {
            out.push(Finding::new(UnknownEntity, lc.line, format!("lifecycle of `{name}`: no entity `{}`{}", lc.entity, entity_hint(&lc.entity))));
            continue;
        };
        let Some(a) = d.entities[e].attributes.iter().find(|a| a.name == lc.field) else {
            out.push(Finding::new(UnknownField, lc.line, format!("lifecycle of `{name}`: `{}` has no field `{}`{}", lc.entity, lc.field, field_hint(e, &lc.field))));
            continue;
        };
        let states = lc.states();
        if let Some(options) = options(a) {
            for s in states.iter().filter(|s| !options.iter().any(|o| o == *s)) {
                let line = lc.transitions.iter().find(|t| t.from == *s || t.to == *s).map_or(lc.line, |t| t.line);
                out.push(Finding::new(UnknownOption, line, format!("`{s}` is not an option of `{name}` ({}){}", options.join(" | "), hint(s, options.iter().map(String::as_str)))));
            }
            let unused: Vec<&str> = options.iter().map(String::as_str).filter(|o| !states.contains(o)).collect();
            if !unused.is_empty() {
                out.push(Finding::new(UnusedOption, lc.line, format!("the lifecycle of `{name}` never uses {}: add transitions, or drop the option{}", unused.join(", "), if unused.len() == 1 { "" } else { "s" })));
            }
        }
        if lc.initial.is_empty() {
            out.push(Finding::new(NoInitialState, lc.line, format!("the lifecycle of `{name}` does not say where it starts: add `[*] --> <state>`")));
            continue;
        }
        let mut reached: Vec<&str> = lc.initial.iter().map(String::as_str).collect();
        let mut next = 0;
        while let Some(&state) = reached.get(next) {
            let onward = lc.transitions.iter().filter(|t| t.from == state).map(|t| t.to.as_str());
            for to in onward.collect::<Vec<_>>() {
                if !reached.contains(&to) {
                    reached.push(to);
                }
            }
            next += 1;
        }
        let lost: Vec<&str> = states.iter().copied().filter(|s| !reached.contains(s)).collect();
        if !lost.is_empty() {
            out.push(Finding::new(UnreachableState, lc.line, format!("in the lifecycle of `{name}`, {} cannot be reached from {}", lost.join(", "), lc.initial.join(", "))));
        }
    }
    out.sort_by_key(|f| f.line);
    let ix = index(d);
    for f in &mut out {
        f.entity = entity_of(d, &ix, f).map(|e| d.entities[e].id.clone());
    }
    out
}

/// How a rule reaches an entity, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Via {
    /// The rule is filed on the entity or one of its fields: its first target.
    Anchor,
    /// Another target of the rule.
    Target,
    /// The statement mentions the entity or one of its fields.
    Mention,
    /// The rule is about a tag the entity carries.
    Tag,
    /// The rule is about a group the entity is a member of in the file.
    Group,
}

/// Which rules reach which entity and field. Indices are those of the diagram.
#[derive(Clone, Debug, Default)]
pub struct Index {
    /// Per entity: the rules reaching it, in file order, each with its strongest way.
    pub of_entity: Vec<Vec<(usize, Via)>>,
    /// Per entity, per attribute: the rules that name the field.
    pub of_field: Vec<Vec<Vec<usize>>>,
    /// Per rule: the entities it reaches, ascending.
    pub reach: Vec<Vec<usize>>,
    /// Per rule: id, kind, statement and `#tags` in lower case, to search in.
    text: Vec<String>,
}

impl Index {
    /// How many rules name entity `e` or one of its fields, as a target or in their statement.
    pub fn naming(&self, e: usize) -> usize {
        self.of_entity[e].iter().filter(|(_, via)| matches!(via, Via::Anchor | Via::Target | Via::Mention)).count()
    }

    /// Whether rule `r` matches a search for `query` (lower case): in its id, kind, statement
    /// or `#tags`.
    pub fn matches(&self, r: usize, query: &str) -> bool {
        self.text[r].contains(query)
    }
}

/// The entity to look at for a finding: the one its rule is filed on (else the first it reaches),
/// or the one its lifecycle is about.
fn entity_of(d: &Diagram, ix: &Index, f: &Finding) -> Option<usize> {
    let Some(id) = &f.rule else {
        let on_line = |l: &&Lifecycle| l.line == f.line || l.transitions.iter().any(|t| t.line == f.line);
        return d.entity_index(&d.rules.lifecycles.iter().find(on_line)?.entity);
    };
    let r = d.rules.rules.iter().position(|r| r.id == *id)?;
    let filed = d.rules.rules[r].targets.iter().find_map(|t| match t {
        Target::Entity(e) | Target::Field(e, _) => d.entity_index(e),
        _ => None,
    });
    filed.or_else(|| ix.reach[r].first().copied())
}

pub fn index(d: &Diagram) -> Index {
    let mut ix = Index {
        of_entity: vec![Vec::new(); d.entities.len()],
        of_field: d.entities.iter().map(|e| vec![Vec::new(); e.attributes.len()]).collect(),
        reach: Vec::new(),
        text: Vec::new(),
    };
    for (r, rule) in d.rules.rules.iter().enumerate() {
        let tags: String = rule.tags.iter().map(|t| format!(" #{t}")).collect();
        ix.text.push(format!("{} {} {}{tags}", rule.id, rule.kind.name(), rule.text).to_lowercase());
        let mut ways: Vec<(usize, Via)> = Vec::new();
        let mut fields: Vec<(usize, &str)> = Vec::new();
        for (i, t) in rule.targets.iter().enumerate() {
            let via = if i == 0 { Via::Anchor } else { Via::Target };
            match t {
                Target::Entity(name) => ways.extend(d.entity_index(name).map(|e| (e, via))),
                Target::Field(name, field) => {
                    ways.extend(d.entity_index(name).map(|e| (e, via)));
                    fields.extend(d.entity_index(name).map(|e| (e, field.as_str())));
                }
                Target::Tag(tag) => {
                    let tagged = d.entities.iter().enumerate().filter(|(_, e)| e.tags.contains(tag));
                    ways.extend(tagged.map(|(e, _)| (e, Via::Tag)));
                }
                Target::Group(name) => {
                    let members = d.groups.iter().filter(|g| g.name == *name).flat_map(|g| &g.members);
                    ways.extend(members.filter_map(|m| d.entity_index(m)).map(|e| (e, Via::Group)));
                }
            }
        }
        let mentioned = mentions(&rule.text, d);
        for m in &mentioned {
            let Some(e) = d.entity_index(&m.entity) else { continue };
            ways.push((e, Via::Mention));
            fields.extend(m.field.as_deref().map(|f| (e, f)));
        }
        // The fields the cases of a decision read and set.
        let names = rule.cases.iter().flat_map(|c| c.conds.iter().map(|k| &k.name).chain(c.outs.iter().map(|(n, _)| n)));
        for name in names {
            if let crate::decision::Bound::Field(e, a) = crate::decision::bound(d, rule, name) {
                ways.push((e, Via::Mention));
                fields.push((e, d.entities[e].attributes[a].name.as_str()));
            }
        }
        ways.sort_unstable();
        ways.dedup_by_key(|(e, _)| *e);
        for &(e, via) in &ways {
            ix.of_entity[e].push((r, via));
        }
        for (e, field) in fields {
            for (a, attr) in d.entities[e].attributes.iter().enumerate() {
                if attr.name == field && !ix.of_field[e][a].contains(&r) {
                    ix.of_field[e][a].push(r);
                }
            }
        }
        ix.reach.push(ways.into_iter().map(|(e, _)| e).collect());
    }
    ix
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::parse;

    #[test]
    fn the_index_says_how_each_rule_reaches_an_entity() {
        let d = with(&[
            "rule aaa invariant on REFUND.amount, PAYMENT: Never more than `PAYMENT.amount`, see `p`.",
            "rule bbb access on #ledger: B.",
            "rule ccc access on group Money: C.",
            "rule ddd definition: D.",
        ]);
        assert!(check(&d).is_empty(), "{:?}", check(&d));
        let ix = index(&d);
        let e = |id: &str| d.entity_index(id).unwrap();
        assert_eq!(ix.of_entity[e("REFUND")], [(0, Via::Anchor), (2, Via::Group)]);
        assert_eq!(ix.of_entity[e("PAYMENT")], [(0, Via::Target), (1, Via::Tag), (2, Via::Group)]);
        assert_eq!(ix.of_entity[e("p")], [(0, Via::Mention)]);
        assert_eq!(ix.reach, [vec![e("PAYMENT"), e("REFUND"), e("p")], vec![e("PAYMENT")], vec![e("PAYMENT"), e("REFUND")], vec![]]);
        assert_eq!(ix.of_field[e("REFUND")], [vec![0]], "the field the rule is filed on");
        assert_eq!(ix.of_field[e("PAYMENT")], [vec![0], vec![]], "a mentioned field");
        assert_eq!(d.rules.rules[0].targets[0].to_string(), "REFUND.amount");
        assert_eq!(Target::Group("Two words".into()).to_string(), "group \"Two words\"");
    }

    const MODEL: &str = "erDiagram\n    %% group Money: PAYMENT, REFUND\n    %% describe PAYMENT: #ledger Money received.\n    PAYMENT ||--o{ REFUND : \"refunded by\"\n    PAYMENT {\n        decimal amount\n        string status \"pending | captured | refunded\"\n    }\n    REFUND {\n        decimal amount\n    }\n    p[\"Person\"] {\n        string name\n    }\n";

    /// The model with `lines` (each a `%%` line without the marker) appended.
    fn with(lines: &[&str]) -> Diagram {
        let rules: String = lines.iter().map(|l| format!("    %% {l}\n")).collect();
        parse(&format!("{MODEL}{rules}"))
    }

    fn codes(d: &Diagram) -> Vec<&'static str> {
        check(d).iter().map(|f| f.code.name()).collect()
    }

    #[test]
    fn the_reference_names_every_keyword_and_every_code() {
        let guide = include_str!("../docs/rules.md");
        let words = Kind::ALL.map(Kind::name).into_iter().chain(DETAILS).chain(RESERVED).chain(["rule", "lifecycle"]);
        for word in words {
            assert!(guide.contains(&format!("`{word}`")), "{word}");
        }
        // `Code::ALL` is complete if its last entry is the last variant.
        assert_eq!(Code::ALL.len(), Code::InsideBlock as usize + 1);
        for (i, code) in Code::ALL.into_iter().enumerate() {
            assert_eq!(code as usize, i);
            let row = format!("| `{}` | {} |", code.name(), code.severity().name());
            assert!(guide.contains(&row), "the table of codes lacks: {row}");
        }
    }

    #[test]
    fn the_example_in_the_readme_is_a_model_without_findings() {
        // Someone will paste it: it has to be what it shows.
        let d = crate::mermaid::parse_any(&crate::source::readme::model());
        assert_eq!((d.entities.len(), d.rules.rules.len(), d.rules.lifecycles.len()), (3, 2, 1));
        assert!(check(&d).is_empty(), "{:#?}", check(&d));
    }

    #[test]
    fn the_rule_lines_that_the_readme_quotes_are_lines_of_the_example() {
        // "Business rules by example" says that they are, and shows what is printed for them.
        let model = crate::source::readme::model();
        let known: Vec<&str> = crate::source::EXAMPLE.lines().chain(model.lines()).map(str::trim).collect();
        let quoted: Vec<&str> = include_str!("../README.md")
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("%% rule ") || l.starts_with("%% lifecycle "))
            .collect();
        assert!(quoted.len() > 25, "{}", quoted.len());
        for line in quoted {
            assert!(known.contains(&line), "neither in the example nor in the model of the README: {line}");
        }
    }

    const FIRST: usize = 14;

    #[test]
    fn a_rule_line_gives_id_kind_targets_tags_and_statement() {
        let d = with(&["rule refund_cap invariant on PAYMENT.amount, REFUND: #finance #audit The refunds of a payment never exceed it."]);
        assert_eq!(codes(&d), [] as [&str; 0], "{:?}", check(&d));
        let r = &d.rules.rules[0];
        assert_eq!((r.id.as_str(), r.kind, r.line), ("refund_cap", Kind::Invariant, FIRST));
        assert_eq!(r.targets, [Target::Field("PAYMENT".into(), "amount".into()), Target::Entity("REFUND".into())]);
        assert_eq!(r.tags, ["finance", "audit"]);
        assert_eq!(r.text, "The refunds of a payment never exceed it.");
        assert_eq!(d.tags, ["ledger"], "rule tags are not entity tags");
    }

    #[test]
    fn a_rule_without_on_is_about_the_whole_model() {
        let d = with(&["rule minor_units definition: An amount is a number of minor units of its currency."]);
        assert!(check(&d).is_empty(), "{:?}", check(&d));
        assert!(d.rules.rules[0].targets.is_empty());
        assert_eq!(d.rules.rules[0].kind, Kind::Definition);
    }

    #[test]
    fn detail_lines_attach_to_their_rule() {
        let d = with(&[
            "rule refund_cap invariant on REFUND: A refund never exceeds its payment.",
            "rule refund_cap why: Card schemes reject over-refunds: see the contract.",
            "rule refund_cap accepts: payment 100.00; refund 100.00",
            "rule refund_cap rejects: payment 100.00; refund 100.01",
            "rule refund_cap example: a partial refund of 40.00",
        ]);
        assert!(check(&d).is_empty(), "{:?}", check(&d));
        let r = &d.rules.rules[0];
        assert_eq!(r.why, ["Card schemes reject over-refunds: see the contract."]);
        let verdicts: Vec<Verdict> = r.examples.iter().map(|e| e.verdict).collect();
        assert_eq!(verdicts, [Verdict::Accepts, Verdict::Rejects, Verdict::Example]);
        assert_eq!(r.examples[1].text, "payment 100.00; refund 100.01");
    }

    #[test]
    fn a_detail_line_that_does_not_follow_its_rule_is_found() {
        let d = with(&[
            "rule one_rule invariant on REFUND: One.",
            "rule two_rule invariant on REFUND: Two.",
            "rule one_rule why: Because.",
            "rule nope_rule why: Because.",
        ]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line)).collect::<Vec<_>>(), [("detached-line", FIRST + 2), ("unknown-rule", FIRST + 3)]);
        assert_eq!(d.rules.rules[0].why, ["Because."], "still attached");
        assert!(found[1].message.contains("did you mean `one_rule`"), "{}", found[1].message);
    }

    #[test]
    fn quoted_dotted_tag_and_group_targets_are_read() {
        let d = parse("erDiagram\n%% group \"Two words\": \"Gift Card\"\n%% describe public.users: #pii People.\n\"Gift Card\" {\n int balance\n}\npublic.users {\n string a.b\n}\n%% rule aaa invariant on \"Gift Card\".balance, \"Gift Card\": A.\n%% rule bbb invariant on public.users, public.users.a.b: B.\n%% rule ccc access on #pii: C.\n%% rule ddd access on group \"Two words\": D.\n");
        assert!(check(&d).is_empty(), "{:?}", check(&d));
        let targets: Vec<&Vec<Target>> = d.rules.rules.iter().map(|r| &r.targets).collect();
        assert_eq!(targets[0], &[Target::Field("Gift Card".into(), "balance".into()), Target::Entity("Gift Card".into())]);
        assert_eq!(targets[1], &[Target::Entity("public.users".into()), Target::Field("public.users".into(), "a.b".into())]);
        assert_eq!(targets[2], &[Target::Tag("pii".into())]);
        assert_eq!(targets[3], &[Target::Group("Two words".into())]);
    }

    #[test]
    fn unknown_targets_are_found_with_a_suggestion() {
        let d = with(&[
            "rule aaa invariant on PAYMNT: A.",
            "rule bbb invariant on PAYMENT.amout: B.",
            "rule ccc invariant on #leger: C.",
            "rule ddd invariant on group Mony: D.",
            "rule eee invariant on Person.name: E.",
            "rule fff invariant on payment.status: F.",
        ]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| f.code.name()).collect::<Vec<_>>(), ["unknown-entity", "unknown-field", "unknown-tag", "unknown-group", "unknown-entity", "unknown-entity"]);
        for (f, word) in found.iter().zip(["`PAYMENT`", "`amount`", "`ledger`", "`Money`", "entity `p`", "`PAYMENT`"]) {
            assert!(f.message.contains(word), "{}", f.message);
        }
        assert_eq!(found[0].line, FIRST);
        assert_eq!(found[0].text(), format!("line {}: error[unknown-entity]: {}", FIRST + 1, found[0].message));
    }

    #[test]
    fn slips_in_the_head_say_what_to_write() {
        let cases = [
            ("rule refund_cap: A.", "malformed", "needs a kind"),
            ("rule refund_cap on REFUND: A.", "malformed", "needs a kind before `on`"),
            ("rule invariant refund_cap on REFUND: A.", "malformed", "`%% rule refund_cap invariant"),
            ("rule Refund-Cap invariant on REFUND: A.", "malformed", "lowercase"),
            ("rule refund_cap invariant REFUND: A.", "malformed", "targets need `on`"),
            ("rule refund_cap invariant on: A.", "malformed", "needs a target"),
            ("rule refund_cap invariant on REFUND:", "malformed", "no statement"),
            ("rule refund_cap invariant on REFUND, #ledger: A.", "malformed", "stands alone"),
            ("rule refund_cap invariant on REFUND: Amounts are {positive}.", "malformed", "Mermaid"),
            ("rule refund_cap invariant on REFUND A.", "malformed", "needs `:`"),
            ("rule refund_cap invarient on REFUND: A.", "unknown-kind", "did you mean `invariant`"),
            ("rule refund_cap constraint on REFUND: A.", "unknown-kind", "use one of definition"),
            ("rule refund_cap invariant on REFUND: A", "wrapped-line", "one line"),
        ];
        for (line, code, part) in cases {
            let found = check(&with(&[line]));
            assert_eq!(found.len(), 1, "{line}: {found:?}");
            assert_eq!(found[0].code.name(), code, "{line}");
            assert!(found[0].message.contains(part), "{line}: {}", found[0].message);
        }
    }

    #[test]
    fn a_rule_with_an_unknown_kind_is_still_a_rule() {
        let d = with(&["rule refund_cap derivaton on REFUND.amount: A.", "rule refund_cap why: B."]);
        assert_eq!(codes(&d), ["unknown-kind"]);
        assert_eq!(d.rules.rules[0].kind, Kind::Derivation, "the kind it probably means");
        assert_eq!(d.rules.rules[0].why, ["B."]);
    }

    #[test]
    fn a_second_rule_with_the_same_id_is_an_error() {
        let d = with(&["rule aaa invariant on REFUND: One.", "rule aaa access on PAYMENT: Two."]);
        let found = check(&d);
        assert_eq!(codes(&d), ["duplicate-rule"]);
        assert!(found[0].message.contains(&format!("line {}", FIRST + 1)), "{}", found[0].message);
        assert_eq!(d.rules.rules.len(), 1);
        assert_eq!(d.rules.rules[0].text, "One.");
    }

    #[test]
    fn slips_of_a_detail_keyword_are_found() {
        let d = with(&["rule aaa invariant on REFUND: One.", "rule aaa whi: Because.", "rule aaa accept: x"]);
        let found = check(&d);
        assert_eq!(codes(&d), ["unknown-kind", "unknown-kind"]);
        assert!(found[0].message.contains("did you mean `why`"), "{}", found[0].message);
        assert!(found[1].message.contains("did you mean `accepts`"), "{}", found[1].message);
    }

    #[test]
    fn comments_stay_comments_and_near_misses_are_warnings() {
        let d = with(&[
            "rule",
            "rules for the billing group",
            "rule of thumb: keep ids short",
            "rule engines are overkill: see Fowler",
            "Rule refund_cap invariant on REFUND: A.",
            "expr refund_cap: self.amount > 0",
            "why do we need this table?",
            "example: see the docs",
        ]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(), [("unknown-directive", 2), ("unknown-directive", 3), ("unknown-directive", 4)], "{found:?}");
        assert!(found.iter().all(|f| f.code.severity() == Severity::Warning));
        assert!(d.rules.rules.is_empty());
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }

    #[test]
    fn mentions_are_checked_and_other_code_is_not() {
        let d = with(&[
            "rule aaa transition on REFUND: A refund needs `PAYMENT.status=captured`, see `PAYMENT` and `REFUND.amount`, not `support` or `auth.uid()`.",
            "rule bbb transition on REFUND: Not `PAYMENT.state` and not `PAYMENT.status=captrued`, but `PAYMENT.amount > 0` is code.",
        ]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(), [("stale-mention", 1), ("unknown-option", 1)], "{found:?}");
        assert!(found[0].message.contains("did you mean `status`"), "{}", found[0].message);
        assert!(found[1].message.contains("did you mean `captured`"), "{}", found[1].message);
        assert_eq!(found[0].code.severity(), Severity::Warning);
    }

    #[test]
    fn a_slip_in_a_mention_is_reported_and_code_is_left_alone() {
        // Without the warning the rule would silently stop reaching the entity.
        let slips = [
            ("`PAYMNT`", "`PAYMNT` is no entity, so this is taken as code and not as a mention; did you mean `PAYMENT`?"),
            ("`PAYMNT.amount`", "`PAYMNT` is no entity, so this is taken as code and not as a mention; did you mean `PAYMENT`?"),
            ("`payments.amount`", "`payments` is no entity, so this is taken as code and not as a mention; did you mean `PAYMENT`?"),
            ("`REFUNDS.amount=5`", "`REFUNDS` is no entity, so this is taken as code and not as a mention; did you mean `REFUND`?"),
            ("`REFUNDS`", "`REFUNDS` is no entity, so this is taken as code and not as a mention; did you mean `REFUND`?"),
            ("`PAYMNET`", "did you mean `PAYMENT`?"),
            ("`Person`", "not as a mention; `Person` is shown for the entity `p`: use its id"),
        ];
        for (code, part) in slips {
            let d = with(&[&format!("rule aaa invariant on REFUND: About {code} too.")]);
            let found = check(&d);
            assert_eq!(found.iter().map(|f| f.code.name()).collect::<Vec<_>>(), ["stale-mention"], "{code}: {found:?}");
            assert!(found[0].message.ends_with(part) && found[0].message.starts_with(&format!("rule `aaa` has {code} in backticks: ")), "{}", found[0].message);
            assert_eq!(index(&d).reach[0].len(), 1, "it reaches only what it is filed on");
        }
        // Code: status values next to the entity REFUND, a word next to the short id `p`, a
        // field of nothing in the model, an expression, an entity that is simply not there.
        let d = with(&["rule aaa invariant on REFUND: Not `refunded`, `REFUNDED`, `refund`, `q`, `auth.uid`, `a + b`, `psp_reference` or `INVOICE`."]);
        assert_eq!(codes(&d), [] as [&str; 0], "{:?}", check(&d));
        // The field of a target that is not there is reported once, as the target.
        let d = with(&["rule aaa invariant on PAYMENT.amout: `PAYMENT.amout` is positive."]);
        assert_eq!(codes(&d), ["unknown-field"]);
    }

    #[test]
    fn tags_in_the_wrong_place_or_almost_right_are_reported() {
        let cases = [
            ("on REFUND: A refund has an amount. #draft", "`#draft` stands after the statement"),
            ("on REFUND: A refund has an amount #draft.", "`#draft` stands after the statement"),
            ("on REFUND: A refund has an amount. #finance #draft", "stands after the statement"),
            ("on REFUND: This stays #draft until legal confirms it.", "`#draft` inside the statement is only text"),
            ("on REFUND: #untracked A refund has an amount.", "`#untracked` only classifies the rule; did you mean `#untraced`?"),
            ("on REFUND: #Draft A refund has an amount.", "did you mean `#draft`?"),
            ("on REFUND: #first-match A refund has an amount.", "`#first-match` is reserved and changes nothing yet"),
        ];
        for (rest, part) in cases {
            let d = with(&[&format!("rule aaa invariant {rest}")]);
            let found = check(&d);
            assert!(found.iter().all(|f| f.code.name() == "suspect-tag") && !found.is_empty(), "{rest}: {found:?}");
            assert!(found[0].message.contains(part), "{rest}: {}", found[0].message);
            assert_eq!(found[0].code.severity(), Severity::Warning);
        }
        // Where they belong, and a tag of the model inside a sentence.
        let d = with(&["rule aaa invariant on REFUND: #draft #finance #untraced Rows tagged #ledger are kept."]);
        assert_eq!(codes(&d), [] as [&str; 0], "{:?}", check(&d));
        assert_eq!(d.rules.rules[0].tags, ["draft", "finance", "untraced"]);
        // A model whose entities carry `#draft`: a statement may speak of that tag.
        let d = parse(&format!("{MODEL}    %% describe REFUND: #draft Not final.\n    %% rule aaa invariant on #draft: Rows tagged #draft are hidden.\n"));
        assert_eq!(codes(&d), [] as [&str; 0], "{:?}", check(&d));
        // Before the colon a tag is neither a target nor a tag of the rule.
        for head in ["on PAYMENT.amount #draft", "on #ledger #draft"] {
            let found = check(&with(&[&format!("rule aaa invariant {head}: A.")]));
            assert_eq!(found[0].code.name(), "malformed", "{head}");
            assert!(found[0].message.contains("tags of the rule go after the `:`"), "{head}: {}", found[0].message);
        }
    }

    #[test]
    fn a_line_of_a_rule_that_is_not_there_does_not_part_the_lines_around_it() {
        let d = with(&["rule aaa invariant on REFUND: One.", "rule aab why: Because.", "rule aaa accepts: x", "rule aaa rejects: y"]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(), [("unknown-rule", 1)], "{found:?}");
        assert!(found[0].message.contains("did you mean `aaa`"), "{}", found[0].message);
        assert_eq!(d.rules.rules[0].examples.len(), 2);
    }

    #[test]
    fn references_to_other_rules_must_resolve() {
        let d = with(&[
            "rule delivered definition: A shipment is delivered when the carrier says so.",
            "rule aaa transition on REFUND: Only after delivery (rule:delivered), never before (rule:deliverd).",
            "rule aaa why: See rule:delivered and the unruly rule:.",
        ]);
        let found = check(&d);
        assert_eq!(codes(&d), ["unknown-rule"]);
        assert!(found[0].message.contains("`rule:deliverd`") && found[0].message.contains("did you mean `delivered`"), "{}", found[0].message);
    }

    #[test]
    fn two_derivations_of_one_field_conflict() {
        let d = with(&[
            "rule aaa derivation on PAYMENT.amount: One.",
            "rule bbb decision on PAYMENT.amount: Two.",
            "rule ccc derivation on REFUND.amount: Three.",
            "rule ddd invariant on PAYMENT.amount: Four.",
        ]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(), [("value-conflict", 1), ("decision-without-cases", 1)]);
        assert!(found[0].message.contains("rule `aaa`") && found[0].message.contains("`PAYMENT.amount`"), "{}", found[0].message);
    }

    #[test]
    fn lifecycle_lines_add_up_to_states_and_transitions() {
        let d = with(&[
            "lifecycle PAYMENT.status: [*] --> pending --> captured --> refunded",
            "lifecycle PAYMENT.status: pending --> refunded : voided before capture",
            "lifecycle PAYMENT.status: refunded --> [*]",
            "lifecycle PAYMENT.status: pending --> captured",
        ]);
        assert!(check(&d).is_empty(), "{:?}", check(&d));
        assert_eq!(d.rules.lifecycles.len(), 1);
        let lc = &d.rules.lifecycles[0];
        assert_eq!((lc.entity.as_str(), lc.field.as_str(), lc.line), ("PAYMENT", "status", FIRST));
        assert_eq!((&lc.initial, &lc.ends), (&vec!["pending".to_owned()], &vec!["refunded".to_owned()]));
        assert_eq!(lc.states(), ["pending", "captured", "refunded"]);
        let steps: Vec<(&str, &str, &str, usize)> = lc.transitions.iter().map(|t| (t.from.as_str(), t.to.as_str(), t.label.as_str(), t.line - FIRST)).collect();
        assert_eq!(steps, [("pending", "captured", "", 0), ("captured", "refunded", "", 0), ("pending", "refunded", "voided before capture", 1)], "a repeated transition is one");
    }

    #[test]
    fn a_lifecycle_is_checked_against_the_option_list() {
        let d = with(&["lifecycle PAYMENT.status: pending --> captrued", "lifecycle PAYMENT.status: failed --> pending"]);
        let found = check(&d);
        assert_eq!(
            found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(),
            [("unknown-option", 0), ("unused-option", 0), ("no-initial-state", 0), ("unknown-option", 1)]
        );
        assert!(found[0].message.contains("did you mean `captured`"), "{}", found[0].message);
        assert!(found[1].message.contains("never uses captured, refunded"), "{}", found[1].message);
        let d = with(&["lifecycle PAYMENT.status: [*] --> pending --> captured", "lifecycle PAYMENT.status: refunded --> captured"]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(), [("unreachable-state", 0)]);
        assert!(found[0].message.contains("refunded cannot be reached from pending"), "{}", found[0].message);
        assert!(found.iter().all(|f| f.code.severity() == Severity::Warning));
    }

    #[test]
    fn without_a_closed_option_list_the_lifecycle_says_what_the_states_are() {
        let d = with(&[
            "lifecycle REFUND.amount: [*] --> open --> done",
            "rule aaa transition on REFUND: Only while `REFUND.amount=open`, never when `REFUND.amount=closed`.",
        ]);
        let found = check(&d);
        assert_eq!(found.iter().map(|f| (f.code.name(), f.line - FIRST)).collect::<Vec<_>>(), [("unknown-option", 1)]);
        assert!(found[0].message.contains("open | done"), "{}", found[0].message);
        let open = parse("erDiagram\n  A {\n    string status \"new | old | ...\"\n  }\n  %% lifecycle A.status: [*] --> new --> archived\n");
        assert!(check(&open).is_empty(), "an option list that ends in ... is open: {:?}", check(&open));
    }

    #[test]
    fn unreadable_lifecycle_lines_say_what_to_write() {
        let cases = [
            ("lifecycle PAYMENT.status: pending -> captured", "malformed", "`-->`, not `->`"),
            ("lifecycle PAYMENT.status: pending", "malformed", "needs a transition"),
            ("lifecycle PAYMENT.status: pending -->", "malformed", "both sides"),
            ("lifecycle PAYMENT.status: pending --> two words", "malformed", "one word"),
            ("lifecycle PAYMENT.status: [*] --> pending --> captured --> refunded : all at once", "malformed", "one transition"),
            ("lifecycle PAYMENT.status: pending --> captured : then captured --> refunded", "malformed", "cannot contain"),
            ("lifecycle PAYMENT.nope: [*] --> pending", "unknown-field", "no field `nope`"),
            ("lifecycle NOPE.status: [*] --> pending", "unknown-entity", "no entity `NOPE`"),
            ("lifecycle PAYMENT: pending --> captured", "unknown-directive", "starts with `lifecycle`"),
            ("lifecycle notes: ask finance first", "unknown-directive", "starts with `lifecycle`"),
            ("Lifecycle PAYMENT.status: [*] --> pending", "unknown-directive", "not a keyword"),
        ];
        for (line, code, part) in cases {
            let found = check(&with(&[line]));
            assert_eq!(found.len(), 1, "{line}: {found:?}");
            assert_eq!(found[0].code.name(), code, "{line}");
            assert!(found[0].message.contains(part), "{line}: {}", found[0].message);
        }
        for comment in ["lifecycle of an order", "Lifecycle notes: ask finance first", "lifecycles v1.2: a draft"] {
            assert!(check(&with(&[comment])).is_empty(), "{comment}");
        }
    }

    #[test]
    fn the_example_has_rules_and_no_findings() {
        let d = parse(crate::source::EXAMPLE);
        assert!(check(&d).is_empty(), "{:#?}", check(&d));
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        assert_eq!((d.rules.rules.len(), d.rules.lifecycles.len()), (24, 1));
        let rule = |id: &str| d.rules.rules.iter().position(|r| r.id == id).unwrap_or_else(|| panic!("no {id}"));
        let ix = index(&d);
        assert_eq!(ix.reach[rule("append_only")].len(), 4, "every #append-only entity");
        assert_eq!(d.rules.rules[rule("loyalty_tier")].cases.len(), 3);
        let payment = d.entity_index("PAYMENT").unwrap();
        let ids: Vec<&str> = ix.of_entity[payment].iter().map(|(r, _)| d.rules.rules[*r].id.as_str()).collect();
        // PAYMENT is the entity with many rules: what the panels are tried on.
        let filed = ["refund_cap", "payment_covers_order", "payment_currency", "payment_method_owner", "own_payments", "capture_window", "payment_failed_notice"];
        assert_eq!(ids, [&filed[..], &["refund_only_captured"]].concat());
        assert!(!crate::source::EXAMPLE.lines().any(|l| l.contains("%% rule") && l.contains("CART_ITEM")), "the diff test fixture drops such lines");
        // It is the demonstration: every kind of rule, and every way to say what a rule is about.
        for kind in Kind::ALL {
            assert!(d.rules.rules.iter().any(|r| r.kind == kind), "no {} rule", kind.name());
        }
        assert!(d.rules.rules[rule("personal_data")].targets.is_empty(), "a rule about the whole model");
        assert_eq!(d.rules.rules[rule("catalog_public")].targets, [Target::Group("Catalog".into())]);
        assert_eq!(ix.reach[rule("catalog_public")].len(), 9, "every member of the group");
        assert_eq!(d.rules.rules[rule("order_addresses")].targets.len(), 2, "several fields");
        // Tags of a rule, one that only classifies and one that means something, and a rule
        // that refers to another.
        assert_eq!(d.rules.rules[rule("pii_erasure")].tags, ["gdpr"]);
        assert_eq!(d.rules.rules[rule("review_after_purchase")].tags, ["draft"]);
        assert!(d.rules.rules[rule("pii_erasure")].why.iter().any(|w| rule_refs(w) == ["personal_data"]));
    }

    #[test]
    fn rule_lines_keep_file_lines_across_markdown_blocks() {
        let md = "# Model\n```mermaid\nerDiagram\n  %% rule aaa invariant on B.x: Uses a field of the second block.\n  A ||--o{ B : has\n```\nprose\n```mermaid\nerDiagram\n  B {\n    int x\n  }\n  %% rule bbb invariant on NOPE: Unknown.\n```\n";
        let d = parse(md);
        assert_eq!(d.rules.rules.iter().map(|r| r.line).collect::<Vec<_>>(), [3, 12]);
        assert_eq!(check(&d).iter().map(|f| (f.code.name(), f.line)).collect::<Vec<_>>(), [("unknown-entity", 12)]);
    }

    #[test]
    fn rule_lines_outside_a_diagram_or_inside_a_block_are_warnings() {
        let md = "# Model\n%% rule aaa invariant on A: Nothing reads this.\n```text\n%% rule bbb invariant on A: An example in the docs.\n```\n```mermaid\nerDiagram\n  A {\n    %% rule ccc invariant on A: Inside the block.\n    int x\n  }\n```\n";
        let d = parse(md);
        assert_eq!(check(&d).iter().map(|f| (f.code.name(), f.line)).collect::<Vec<_>>(), [("outside-diagram", 1), ("inside-block", 8)]);
        assert_eq!(d.rules.rules.len(), 1, "the rule in the block is still read");
        let mmd = "erDiagram\n  A\n  %% rule aaa invariant on A: A file without fences has no outside.\n";
        assert!(check(&parse(mmd)).is_empty());
    }

    #[test]
    fn line_endings_and_a_byte_order_mark_make_no_difference() {
        let lf = format!("{MODEL}    %% rule aaa invariant on PAYMNT: A.\n    %% rule bbb invariant on REFUND: B.\n");
        let plain = check(&parse(&lf));
        assert_eq!(plain.len(), 1);
        for text in [lf.replace('\n', "\r\n"), format!("\u{feff}{lf}")] {
            let d = parse(&text);
            assert_eq!(check(&d), plain);
            assert_eq!(d.rules.rules.len(), 2);
        }
    }

    #[test]
    fn every_prefix_of_a_rule_line_can_be_read() {
        let lines = [
            "rule refund_cap invariant on \"Gift Card\".balance, PAYMENT.amount: #tag The sum of `REFUND.amount` never exceeds `PAYMENT.amount`.",
            "rule refund_cap accepts: payment 100.00; refunds 60.00 and 40.00",
            "rule größe invariant on #ledger: Jede Zeile weist die Mehrwertsteuer aus.",
        ];
        for line in lines {
            for (end, _) in line.char_indices().chain([(line.len(), ' ')]) {
                let d = with(&[&line[..end]]);
                let _ = check(&d);
            }
        }
        // The same for the example, as it is while someone types one of its rule lines.
        let example = include_str!("../examples/commerce.mmd");
        let all: Vec<&str> = example.lines().collect();
        for (n, line) in all.iter().enumerate().filter(|(_, l)| l.contains("%% rule ") || l.contains("%% lifecycle ")) {
            for (end, _) in line.char_indices().filter(|(i, _)| *i > line.find("%%").unwrap_or(0)) {
                let typed = [&all[..n], &[&line[..end]], &all[n + 1..]].concat().join("\n");
                let _ = check(&parse(&typed));
            }
        }
    }

    #[test]
    fn two_thousand_rules_on_four_hundred_entities_are_read_and_checked_quickly() {
        let mut src = String::from("erDiagram\n");
        for e in 0..400 {
            src += &format!("    %% describe E{e}: #t{} An entity.\n", e % 10);
            src += &format!("    E{e} {{\n        int id PK\n        string status \"open | done\"\n        int points\n    }}\n");
            if e > 0 {
                src += &format!("    E{} ||--o{{ E{e} : has\n", e / 2);
            }
        }
        for r in 0..2000 {
            let e = r % 400;
            src += &match r % 5 {
                0 => format!("    %% rule on_tag_{r} transition on #t{}: Rows of kind {r} are never deleted.\n", r % 10),
                1 => format!("    %% rule inv_{r} invariant on E{e}.points: The points of `E{e}` are never negative, see `E{}.status=open`.\n    %% rule inv_{r} why: Reason {r}.\n", (e + 1) % 400),
                // One table per entity: a field has one decision.
                2 => format!("    %% rule dec_{r} decision on E{}.status, E{}.points: The status follows from the points.\n    %% rule dec_{r} case: points<10 => status=open\n    %% rule dec_{r} case: points>=10 => status=done\n", r / 5, r / 5),
                3 => format!("    %% rule def_{r} definition: Term {r} means something.\n"),
                _ => format!("    %% rule acc_{r} access on E{e}: Only owners read `E{e}`.\n"),
            };
        }
        let t = std::time::Instant::now();
        let d = parse(&src);
        let ix = index(&d);
        let found = check(&d);
        let elapsed = t.elapsed();
        assert!(found.is_empty(), "{:?}", &found[..found.len().min(3)]);
        assert_eq!((d.rules.rules.len(), ix.reach.len()), (2000, 2000));
        // A tag carried by 40 entities: each of its 40 rules reaches them all.
        assert_eq!(ix.reach[0].len(), 40);
        eprintln!("2000 rules on 400 entities: read, indexed and checked in {elapsed:?}");
        assert!(elapsed.as_secs_f32() < 5.0, "{elapsed:?}");
    }

    #[test]
    fn distance_counts_edits() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("glod", "gold"), 1, "a swap is one slip");
        assert_eq!(closest("PAYMNT", ["REFUND", "PAYMENT"]), Some("PAYMENT"));
        assert_eq!(closest("order", ["ORDER"]), Some("ORDER"));
        assert_eq!(closest("zebra", ["ORDER", "PAYMENT"]), None);
    }
}
