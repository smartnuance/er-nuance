//! What the commands without a window print (see [`crate::cli`]): the check report of a diagram,
//! the model with its rules as JSON or as a rulebook, and the part of it a coding agent needs
//! before it touches something. Text is for people and for the terminal of an agent; JSON is for
//! scripts. What this module writes itself is ASCII: a shell may re-encode the output.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Serialize;

use crate::decision::{self, Bound};
use crate::model::Diagram;
use crate::rules::{self, Index, Kind, Lifecycle, Severity, Target, Via};

/// The reference for authors, as `ernuance guide` prints it.
pub const GUIDE: &str = include_str!("../docs/rules.md");

/// The version of the JSON printed here. It goes up when a field goes away or changes its
/// meaning, not when one is added.
pub(crate) const VERSION: u32 = 1;

/// The code of a warning of the parser, which is about the diagram and not about a rule.
const DIAGRAM: &str = "diagram";

/// One line of a check report.
#[derive(Debug, Serialize)]
struct Issue {
    /// 1-based. None when it is about the file as a whole.
    line: Option<usize>,
    severity: &'static str,
    code: &'static str,
    rule: Option<String>,
    entity: Option<String>,
    message: String,
}

/// What `ernuance check` says about one file: the findings about its rules, and the warnings of
/// the parser about the diagram itself.
#[derive(Debug)]
pub struct Report {
    file: String,
    issues: Vec<Issue>,
    rules: usize,
    lifecycles: usize,
    roadmap: bool,
}

impl Report {
    /// `file` is the path as it is printed.
    pub fn new(file: &str, d: &Diagram) -> Self {
        let warnings = d.warnings.iter().map(|w| {
            // Most parser warnings start with `line 12: `.
            let numbered = w.strip_prefix("line ").and_then(|rest| rest.split_once(": "));
            let (line, message) = match numbered.and_then(|(n, text)| Some((n.parse().ok()?, text))) {
                Some((n, text)) => (Some(n), text),
                None => (None, w.as_str()),
            };
            Issue { line, severity: Severity::Warning.name(), code: DIAGRAM, rule: None, entity: None, message: message.to_owned() }
        });
        let findings = rules::check(d).into_iter().map(|f| Issue {
            line: Some(f.line + 1),
            severity: f.code.severity().name(),
            code: f.code.name(),
            rule: f.rule,
            entity: f.entity,
            message: f.message,
        });
        let mut issues: Vec<Issue> = warnings.chain(findings).collect();
        issues.sort_by_key(|i| i.line);
        Self {
            file: file.to_owned(),
            issues,
            rules: d.rules.rules.len(),
            lifecycles: d.rules.lifecycles.len(),
            roadmap: d.is_roadmap(),
        }
    }

    fn count(&self, severity: Severity) -> usize {
        self.issues.iter().filter(|i| i.severity == severity.name()).count()
    }

    pub fn errors(&self) -> usize {
        self.count(Severity::Error)
    }

    pub fn warnings(&self) -> usize {
        self.count(Severity::Warning)
    }

    /// `FILE:LINE: severity[code]: message` per issue, then a line that sums up.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for i in &self.issues {
            let at = i.line.map(|l| format!(":{l}")).unwrap_or_default();
            let _ = writeln!(out, "{}{at}: {}[{}]: {}", self.file, i.severity, i.code, i.message);
        }
        let found: Vec<String> = [Severity::Error, Severity::Warning, Severity::Note]
            .into_iter()
            .map(|s| (self.count(s), s.name()))
            .filter(|(n, _)| *n > 0)
            .map(|(n, name)| counted(n, name))
            .collect();
        let found = if found.is_empty() { "no findings".to_owned() } else { found.join(", ") };
        let _ = if self.roadmap && self.issues.is_empty() {
            writeln!(out, "{}: a roadmap has no business rules; they belong in ER diagrams", self.file)
        } else {
            writeln!(out, "{}: {found} in {} and {}", self.file, counted(self.rules, "rule"), counted(self.lifecycles, "lifecycle"))
        };
        out
    }

    pub fn json(&self) -> String {
        #[derive(Serialize)]
        struct Json<'a> {
            version: u32,
            file: &'a str,
            rules: usize,
            lifecycles: usize,
            errors: usize,
            warnings: usize,
            notes: usize,
            findings: &'a [Issue],
        }
        to_json(&Json {
            version: VERSION,
            file: &self.file,
            rules: self.rules,
            lifecycles: self.lifecycles,
            errors: self.errors(),
            warnings: self.warnings(),
            notes: self.count(Severity::Note),
            findings: &self.issues,
        })
    }
}

/// `1 rule`, `3 rules`, `2 entities`.
pub(crate) fn counted(n: usize, what: &str) -> String {
    match what.strip_suffix('y') {
        _ if n == 1 => format!("1 {what}"),
        Some(stem) => format!("{n} {stem}ies"),
        None => format!("{n} {what}s"),
    }
}

/// A path as it was given, with `/` on every system and without a leading `./`: what is printed
/// is the same everywhere.
pub(crate) fn shown(path: &std::path::Path) -> String {
    let text = path.to_string_lossy();
    let text = if cfg!(windows) { text.replace('\\', "/") } else { text.into_owned() };
    match text.strip_prefix("./") {
        Some(rest) if !rest.is_empty() => rest.to_owned(),
        _ => text,
    }
}

/// Indented JSON that ends in a newline, with every character outside ASCII written as `\uXXXX`.
/// Such characters occur inside strings only, where the escape means the same; a shell that
/// re-encodes what a program prints (Windows PowerShell does) cannot damage the output then.
pub(crate) fn to_json(value: &impl Serialize) -> String {
    let json = serde_json::to_string_pretty(value).expect("plain data");
    let mut out = String::with_capacity(json.len() + 1);
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out.push('\n');
    out
}

/// How a rule reaches an entity, in a word.
fn via(v: Via) -> &'static str {
    match v {
        Via::Anchor | Via::Target => "on",
        Via::Mention => "mention",
        Via::Tag => "tag",
        Via::Group => "group",
    }
}

/// The group an entity is in as the file declares it: the first that lists it.
fn group_of<'a>(d: &'a Diagram, id: &str) -> Option<&'a str> {
    let lists = |g: &&crate::model::GroupDef| g.members.iter().any(|m| m == id);
    d.groups.iter().find(lists).map(|g| g.name.as_str())
}

/// The entities rule `r` reaches: each with how, and with the fields of it that the rule names.
fn touches<'a>(d: &'a Diagram, ix: &Index, r: usize) -> Vec<(usize, Via, Vec<&'a str>)> {
    let touch = |&e: &usize| {
        let via = ix.of_entity[e].iter().find(|(o, _)| *o == r).map_or(Via::Mention, |(_, v)| *v);
        let named = d.entities[e].attributes.iter().enumerate().filter(|(a, _)| ix.of_field[e][*a].contains(&r));
        (e, via, named.map(|(_, attr)| attr.name.as_str()).collect())
    };
    ix.reach[r].iter().map(touch).collect()
}

/// The other rules that rule `r` refers to: as `rule:<id>` in what it says, or in the cases of
/// its table, as a term or as the outcome of another decision. Ascending.
fn refers_to(d: &Diagram, r: usize) -> Vec<usize> {
    let rules = &d.rules.rules;
    let rule = &rules[r];
    let texts = std::iter::once(&rule.text).chain(&rule.why).chain(rule.examples.iter().map(|e| &e.text));
    let cited = texts.flat_map(|t| rules::rule_refs(t)).filter_map(|id| rules.iter().position(|o| o.id == id));
    let mut out: BTreeSet<usize> = cited.collect();
    let names = rule.cases.iter().flat_map(|c| c.conds.iter().map(|k| &k.name).chain(c.outs.iter().map(|(n, _)| n)));
    for name in names {
        match decision::bound(d, rule, name) {
            Bound::Term => out.extend(rules.iter().position(|o| o.id == *name)),
            Bound::Outcome => {
                let sets = |o: &rules::Rule| o.kind == Kind::Decision && o.cases.iter().any(|c| c.outs.iter().any(|(n, _)| n == name));
                out.extend(rules.iter().enumerate().filter(|(_, o)| sets(o)).map(|(i, _)| i));
            }
            _ => {}
        }
    }
    out.remove(&r);
    out.into_iter().collect()
}

#[derive(Serialize)]
struct JsonModel<'a> {
    version: u32,
    file: &'a str,
    entities: Vec<JsonEntity<'a>>,
    relationships: Vec<JsonRelationship<'a>>,
    groups: Vec<JsonGroup<'a>>,
    rules: Vec<JsonRule<'a>>,
    lifecycles: Vec<JsonLifecycle<'a>>,
    /// As in the check report.
    findings: &'a [Issue],
}

#[derive(Serialize)]
struct JsonEntity<'a> {
    id: &'a str,
    /// The Mermaid alias, if it has one.
    label: Option<&'a str>,
    group: Option<&'a str>,
    tags: &'a [String],
    description: Option<&'a str>,
    fields: Vec<JsonField<'a>>,
    /// The rules that reach it and how: `on`, `mention`, `tag` or `group`.
    rules: Vec<JsonReach<'a>>,
}

#[derive(Serialize)]
struct JsonField<'a> {
    name: &'a str,
    #[serde(rename = "type")]
    ty: &'a str,
    keys: &'a [String],
    comment: Option<&'a str>,
    /// Its values when they are a closed set: an option list, the states of its lifecycle, or
    /// true and false.
    options: Option<Vec<String>>,
    /// The ids of the rules that name it.
    rules: Vec<&'a str>,
}

#[derive(Serialize)]
struct JsonReach<'a> {
    rule: &'a str,
    via: &'static str,
}

#[derive(Serialize)]
struct JsonRelationship<'a> {
    from: &'a str,
    from_cardinality: &'static str,
    to: &'a str,
    to_cardinality: &'static str,
    identifying: bool,
    label: &'a str,
}

#[derive(Serialize)]
struct JsonGroup<'a> {
    name: &'a str,
    members: &'a [String],
}

#[derive(Serialize)]
struct JsonRule<'a> {
    id: &'a str,
    kind: &'static str,
    /// 1-based.
    line: usize,
    /// As written after `on`; the first is where the rule is filed. Empty: the whole model.
    on: Vec<String>,
    tags: &'a [String],
    statement: &'a str,
    why: &'a [String],
    examples: Vec<JsonExample<'a>>,
    cases: Vec<JsonCase<'a>>,
    reaches: Vec<JsonTouch<'a>>,
    /// The ids of the rules it refers to.
    refers_to: Vec<&'a str>,
}

#[derive(Serialize)]
struct JsonExample<'a> {
    verdict: &'static str,
    text: &'a str,
}

#[derive(Serialize)]
struct JsonCase<'a> {
    /// The conditions as written; none for `otherwise`.
    when: Vec<String>,
    otherwise: bool,
    then: std::collections::BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
struct JsonTouch<'a> {
    entity: &'a str,
    via: &'static str,
    /// The fields of the entity that the rule names.
    fields: Vec<&'a str>,
}

#[derive(Serialize)]
struct JsonLifecycle<'a> {
    entity: &'a str,
    field: &'a str,
    /// 1-based.
    line: usize,
    initial: &'a [String],
    ends: &'a [String],
    transitions: Vec<JsonTransition<'a>>,
}

#[derive(Serialize)]
struct JsonTransition<'a> {
    from: &'a str,
    to: &'a str,
    label: Option<&'a str>,
}

/// The whole model with its rules as one JSON document, for scripts: `ernuance export`.
pub fn model_json(file: &str, d: &Diagram) -> String {
    let ix = rules::index(d);
    let report = Report::new(file, d);
    let id = |r: usize| d.rules.rules[r].id.as_str();
    let entities = d.entities.iter().enumerate().map(|(e, ent)| JsonEntity {
        id: &ent.id,
        label: ent.label.as_deref(),
        group: group_of(d, &ent.id),
        tags: &ent.tags,
        description: ent.description.as_deref(),
        fields: ent
            .attributes
            .iter()
            .enumerate()
            .map(|(a, attr)| JsonField {
                name: &attr.name,
                ty: &attr.ty,
                keys: &attr.keys,
                comment: attr.comment.as_deref(),
                options: rules::domain(d, e, a),
                rules: ix.of_field[e][a].iter().map(|&r| id(r)).collect(),
            })
            .collect(),
        rules: ix.of_entity[e].iter().map(|&(r, v)| JsonReach { rule: id(r), via: via(v) }).collect(),
    });
    let listed = d.rules.rules.iter().enumerate().map(|(r, rule)| JsonRule {
        id: &rule.id,
        kind: rule.kind.name(),
        line: rule.line + 1,
        on: rule.targets.iter().map(Target::to_string).collect(),
        tags: &rule.tags,
        statement: &rule.text,
        why: &rule.why,
        examples: rule.examples.iter().map(|x| JsonExample { verdict: x.verdict.word(), text: &x.text }).collect(),
        cases: rule
            .cases
            .iter()
            .map(|c| JsonCase {
                when: c.conds.iter().map(ToString::to_string).collect(),
                otherwise: c.otherwise,
                then: c.outs.iter().map(|(n, v)| (n.as_str(), v.text.as_str())).collect(),
            })
            .collect(),
        reaches: touches(d, &ix, r).into_iter().map(|(e, v, fields)| JsonTouch { entity: &d.entities[e].id, via: via(v), fields }).collect(),
        refers_to: refers_to(d, r).into_iter().map(id).collect(),
    });
    let lifecycles = d.rules.lifecycles.iter().map(|lc| JsonLifecycle {
        entity: &lc.entity,
        field: &lc.field,
        line: lc.line + 1,
        initial: &lc.initial,
        ends: &lc.ends,
        transitions: lc.transitions.iter().map(|t| JsonTransition { from: &t.from, to: &t.to, label: Some(t.label.as_str()).filter(|l| !l.is_empty()) }).collect(),
    });
    to_json(&JsonModel {
        version: VERSION,
        file,
        entities: entities.collect(),
        relationships: d
            .relationships
            .iter()
            .map(|r| JsonRelationship {
                from: &d.entities[r.a].id,
                from_cardinality: r.card_a.short(),
                to: &d.entities[r.b].id,
                to_cardinality: r.card_b.short(),
                identifying: r.identifying,
                label: &r.label,
            })
            .collect(),
        groups: d.groups.iter().map(|g| JsonGroup { name: &g.name, members: &g.members }).collect(),
        rules: listed.collect(),
        lifecycles: lifecycles.collect(),
        findings: &report.issues,
    })
}

/// A cell of a Markdown table: one line, and no `|` that would end it.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

/// `#a #b`.
fn hashed(tags: &[String]) -> String {
    tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ")
}

/// A rule as Markdown: what it says, its table, then a list of what it is about, why, its
/// examples, what it reaches and where it is written.
fn rule_md(out: &mut String, d: &Diagram, ix: &Index, r: usize, heading: &str) {
    let rule = &d.rules.rules[r];
    let _ = writeln!(out, "{heading} {} ({})\n\n{}\n", rule.id, rule.kind.name(), rule.text);
    if !rule.cases.is_empty() {
        let table = decision::table(rule);
        let head = table.inputs.iter().map(|n| cell(n)).chain(table.outputs.iter().map(|n| format!("=> {}", cell(n))));
        let head: Vec<String> = head.collect();
        let _ = writeln!(out, "| {} |\n|{}", head.join(" | "), "---|".repeat(head.len()));
        for ((inputs, outputs), case) in table.rows.iter().zip(&rule.cases) {
            // An input a case does not mention matches anything.
            let any = if case.otherwise { "" } else { "any" };
            let inputs = inputs.iter().map(|c| if c.is_empty() { any.to_owned() } else { cell(c) });
            let cells: Vec<String> = inputs.chain(outputs.iter().map(|c| cell(c))).collect();
            let _ = writeln!(out, "| {} |", cells.join(" | "));
        }
        out.push('\n');
    }
    let on: Vec<String> = rule.targets.iter().map(|t| format!("`{t}`")).collect();
    let _ = writeln!(out, "- on: {}", if on.is_empty() { "the whole model".to_owned() } else { on.join(", ") });
    if !rule.tags.is_empty() {
        let _ = writeln!(out, "- tags: {}", hashed(&rule.tags));
    }
    for why in &rule.why {
        let _ = writeln!(out, "- why: {why}");
    }
    for x in &rule.examples {
        let _ = writeln!(out, "- {}: {}", x.verdict.word(), x.text);
    }
    let reaches: Vec<String> = touches(d, ix, r).iter().map(|(e, v, _)| format!("{} ({})", d.entities[*e].id, via(*v))).collect();
    if !reaches.is_empty() {
        let _ = writeln!(out, "- reaches: {}", reaches.join(", "));
    }
    let refers: Vec<String> = refers_to(d, r).into_iter().map(|o| format!("`rule:{}`", d.rules.rules[o].id)).collect();
    if !refers.is_empty() {
        let _ = writeln!(out, "- refers to: {}", refers.join(", "));
    }
    let _ = writeln!(out, "- line: {}\n", rule.line + 1);
}

/// A lifecycle as Markdown: where it starts and ends, and a row per transition.
fn lifecycle_md(out: &mut String, lc: &Lifecycle, heading: &str) {
    let _ = writeln!(out, "{heading} Lifecycle of {}.{}\n", lc.entity, lc.field);
    let starts = Some(&lc.initial).filter(|s| !s.is_empty()).map(|s| format!("Starts as {}.", s.join(", ")));
    let ends = Some(&lc.ends).filter(|s| !s.is_empty()).map(|s| format!("Ends as {}.", s.join(", ")));
    let ends_of_it: Vec<String> = starts.into_iter().chain(ends).collect();
    if !ends_of_it.is_empty() {
        let _ = writeln!(out, "{}\n", ends_of_it.join(" "));
    }
    out.push_str("| from | to | when |\n|---|---|---|\n");
    for t in &lc.transitions {
        let _ = writeln!(out, "| {} | {} | {} |", cell(&t.from), cell(&t.to), cell(&t.label));
    }
    out.push('\n');
}

/// The rules of a model as a Markdown page, each under what it is filed on: the whole model, a
/// tag, a group or an entity. `ernuance export --format md`.
pub fn rulebook(file: &str, d: &Diagram) -> String {
    /// Where a rule or a lifecycle is filed.
    #[derive(Clone, PartialEq)]
    enum Home {
        Model,
        Wide(Target),
        Entity(String),
    }
    let ix = rules::index(d);
    let rules = &d.rules.rules;
    let home = |rule: &rules::Rule| match rule.targets.first() {
        None => Home::Model,
        Some(Target::Entity(e) | Target::Field(e, _)) => Home::Entity(e.clone()),
        Some(wide) => Home::Wide(wide.clone()),
    };
    let homes: Vec<Home> = rules.iter().map(home).collect();
    let cycle_homes: Vec<Home> = d.rules.lifecycles.iter().map(|lc| Home::Entity(lc.entity.clone())).collect();
    // The order of the page: the whole model, the tags and groups as the rules name them, the
    // entities of the diagram, and last what is filed on an entity the diagram does not have.
    let mut order: Vec<Home> = vec![Home::Model];
    let wide = homes.iter().filter(|h| matches!(h, Home::Wide(_)));
    let entities = d.entities.iter().map(|e| Home::Entity(e.id.clone()));
    for h in wide.cloned().chain(entities).chain(homes.iter().chain(&cycle_homes).cloned()) {
        if !order.contains(&h) {
            order.push(h);
        }
    }

    let mut out = format!("# Business rules of {file}\n\n");
    let _ = writeln!(
        out,
        "{} and {}. The diagram is the source: this page is printed from it by `ernuance export --format md`.\n",
        counted(rules.len(), "rule"),
        counted(d.rules.lifecycles.len(), "lifecycle")
    );
    for h in &order {
        let filed: Vec<usize> = (0..rules.len()).filter(|&r| homes[r] == *h).collect();
        let cycles: Vec<&Lifecycle> = d.rules.lifecycles.iter().zip(&cycle_homes).filter(|(_, c)| *c == h).map(|(lc, _)| lc).collect();
        if filed.is_empty() && cycles.is_empty() {
            continue;
        }
        let _ = match h {
            Home::Model => writeln!(out, "## The whole model\n"),
            Home::Wide(Target::Group(group)) => writeln!(out, "## Group {group}\n"),
            Home::Wide(target) => writeln!(out, "## Entities tagged {target}\n"),
            Home::Entity(e) if d.entity_index(e).is_some() => writeln!(out, "## {e}\n"),
            Home::Entity(e) => writeln!(out, "## {e} (not in the diagram)\n"),
        };
        for lc in cycles {
            lifecycle_md(&mut out, lc, "###");
        }
        for r in filed {
            rule_md(&mut out, d, &ix, r, "###");
        }
    }
    out
}

/// What `ernuance context` is asked for. Nothing at all: the map of the model.
#[derive(Debug, Default, PartialEq)]
pub struct Selection {
    /// `ENTITY`, or `ENTITY.field` for its entity.
    pub names: Vec<String>,
    /// Every entity carrying one of these tags.
    pub tags: Vec<String>,
    /// Every member of one of these groups, as the file declares them.
    pub groups: Vec<String>,
    /// These rules, each with what it refers to.
    pub rules: Vec<String>,
}

/// An entity in a line: its tags, the first paragraph of its description, how much there is to it.
fn entity_line(d: &Diagram, ix: &Index, e: usize) -> String {
    let ent = &d.entities[e];
    let tags: String = ent.tags.iter().map(|t| format!(" #{t}")).collect();
    let about = ent.description.as_deref().and_then(|t| t.lines().next());
    let about = about.map(|l| format!(": {l}")).unwrap_or_default();
    let rules = match ix.of_entity[e].len() {
        0 => String::new(),
        n => format!(", {}", counted(n, "rule")),
    };
    format!("- {}{tags}{about} ({}{rules})", ent.id, counted(ent.attributes.len(), "field"))
}

/// A relationship in a line: `ORDER (1) -- "paid by" -- (0..*) PAYMENT`; dots when it is not identifying.
fn relationship_line(d: &Diagram, ri: usize) -> String {
    let r = &d.relationships[ri];
    let line = if r.identifying { "--" } else { ".." };
    let (a, b) = (&d.entities[r.a].id, &d.entities[r.b].id);
    format!("- {a} ({}) {line} \"{}\" {line} ({}) {b}", r.card_a.short(), r.label, r.card_b.short())
}

/// An entity as Markdown: where it belongs, what it is, its fields with the rules that name
/// them, its relationships and the lifecycles of its fields.
fn entity_md(out: &mut String, d: &Diagram, ix: &Index, e: usize) {
    let ent = &d.entities[e];
    let alias = ent.label.as_ref().map(|l| format!(" (shown as \"{l}\")")).unwrap_or_default();
    let _ = writeln!(out, "## {}{alias}\n", ent.id);
    let group = group_of(d, &ent.id).map_or("No group.".to_owned(), |g| format!("Group {g}."));
    let tags = if ent.tags.is_empty() { String::new() } else { format!(" Tags: {}.", hashed(&ent.tags)) };
    let _ = writeln!(out, "{group}{tags}\n");
    for paragraph in ent.description.iter().flat_map(|t| t.lines()) {
        let _ = writeln!(out, "{paragraph}\n");
    }
    if !ent.attributes.is_empty() {
        out.push_str("| field | type | keys | notes | rules |\n|---|---|---|---|---|\n");
        for (a, attr) in ent.attributes.iter().enumerate() {
            let rules: Vec<&str> = ix.of_field[e][a].iter().map(|&r| d.rules.rules[r].id.as_str()).collect();
            // A comment that was read as a list of options says so: values are checked against
            // a closed one, and an open one (`a | b | ...`) names some. Anything else is shown
            // as written.
            let notes = match (rules::options(attr), attr.enum_options()) {
                (Some(options), _) => format!("one of: {}", cell(&options.join(", "))),
                (None, Some(list)) => {
                    let named: Vec<&str> = list.split(" | ").filter(|o| *o != "...").collect();
                    format!("among others: {}", cell(&named.join(", ")))
                }
                (None, None) => cell(attr.comment.as_deref().unwrap_or_default()),
            };
            let _ = writeln!(out, "| {} | {} | {} | {notes} | {} |", cell(&attr.name), cell(&attr.ty), attr.keys.join(", "), rules.join(", "));
        }
        out.push('\n');
    }
    let relationships: Vec<String> = d.relationships_of(e).map(|ri| relationship_line(d, ri)).collect();
    if !relationships.is_empty() {
        let _ = writeln!(out, "Relationships:\n\n{}\n", relationships.join("\n"));
    }
    for lc in d.rules.lifecycles.iter().filter(|l| l.entity == ent.id) {
        lifecycle_md(out, lc, "###");
    }
}

/// The map of a model: every entity in a line under its group, every rule and lifecycle in a
/// line. What `ernuance context FILE` prints when it is asked for nothing in particular.
fn map(file: &str, d: &Diagram, ix: &Index) -> String {
    let mut out = format!("# Model of {file}\n\n");
    let _ = writeln!(
        out,
        "{}, {}, {}, {}. For the fields of an entity and the full text of the rules that reach it:\n`ernuance context {file} ENTITY... [--tag TAG] [--group NAME] [--rule ID]`\n",
        counted(d.entities.len(), "entity"),
        counted(d.relationships.len(), "relationship"),
        counted(d.rules.rules.len(), "rule"),
        counted(d.rules.lifecycles.len(), "lifecycle")
    );
    let mut placed = vec![false; d.entities.len()];
    for g in &d.groups {
        let members: Vec<usize> = g.members.iter().filter_map(|m| d.entity_index(m)).filter(|&e| !std::mem::replace(&mut placed[e], true)).collect();
        if !members.is_empty() {
            let lines: Vec<String> = members.into_iter().map(|e| entity_line(d, ix, e)).collect();
            let _ = writeln!(out, "## Group {}\n\n{}\n", g.name, lines.join("\n"));
        }
    }
    let loose: Vec<String> = (0..d.entities.len()).filter(|&e| !placed[e]).map(|e| entity_line(d, ix, e)).collect();
    if !loose.is_empty() {
        let title = if d.groups.is_empty() { "Entities" } else { "No group" };
        let _ = writeln!(out, "## {title}\n\n{}\n", loose.join("\n"));
    }
    if !d.rules.rules.is_empty() {
        out.push_str("## Rules\n\n");
        for rule in &d.rules.rules {
            let on: Vec<String> = rule.targets.iter().map(Target::to_string).collect();
            let on = if on.is_empty() { String::new() } else { format!(" on {}", on.join(", ")) };
            // A `#draft` rule is not one in force: its tags are part of what it is.
            let tags: String = rule.tags.iter().map(|t| format!(" #{t}")).collect();
            let _ = writeln!(out, "- {} ({}{on}){tags}: {}", rule.id, rule.kind.name(), rule.text);
        }
        out.push('\n');
    }
    if !d.rules.lifecycles.is_empty() {
        out.push_str("## Lifecycles\n\n");
        for lc in &d.rules.lifecycles {
            let _ = writeln!(out, "- {}.{}: {}", lc.entity, lc.field, lc.states().join(", "));
        }
        out.push('\n');
    }
    out
}

/// What a coding agent reads before it touches part of the model: the entities asked for with
/// their fields and relationships, every rule that reaches them (those about the whole model
/// and those these refer to included), their neighbours in a line each, and what the checker
/// says about any of it. A rule asked for by id comes alone, with what it refers to and the
/// entities it names in a line each: that is how a rule is read back after writing it. An
/// unknown name is an error that says what is close.
pub fn context(file: &str, d: &Diagram, sel: &Selection) -> Result<String, String> {
    let ix = rules::index(d);
    if *sel == Selection::default() {
        return Ok(map(file, d, &ix));
    }
    let rules = &d.rules.rules;
    let mut entities: BTreeSet<usize> = BTreeSet::new();
    let mut chosen: BTreeSet<usize> = BTreeSet::new();
    for name in &sel.names {
        let (entity, field) = match rules::entity_or_field(name, d) {
            Target::Field(entity, field) => (entity, Some(field)),
            Target::Entity(entity) | Target::Tag(entity) | Target::Group(entity) => (entity, None),
        };
        let e = d.entity_index(&entity).ok_or_else(|| format!("no entity `{entity}`{}", rules::entity_hint(d, &entity)))?;
        let fields = || d.entities[e].attributes.iter().map(|a| a.name.as_str());
        if let Some(field) = field.filter(|f| !fields().any(|name| name == f)) {
            return Err(format!("`{entity}` has no field `{field}`{}", rules::hint(&field, fields())));
        }
        entities.insert(e);
    }
    for tag in &sel.tags {
        let tag = tag.trim_start_matches('#');
        if d.tag_index(tag).is_none() {
            return Err(format!("no entity carries `#{tag}`{}", rules::hint(tag, d.tags.iter().map(String::as_str))));
        }
        let tagged = d.entities.iter().enumerate().filter(|(_, e)| e.tags.iter().any(|t| t == tag));
        entities.extend(tagged.map(|(e, _)| e));
    }
    for name in &sel.groups {
        let Some(group) = d.groups.iter().find(|g| g.name == *name) else {
            return Err(format!("the file declares no group `{name}`{}", rules::hint(name, d.groups.iter().map(|g| g.name.as_str()))));
        };
        entities.extend(group.members.iter().filter_map(|m| d.entity_index(m)));
    }
    for id in &sel.rules {
        let Some(r) = rules.iter().position(|r| r.id == *id) else {
            return Err(format!("no rule `{id}`{}", rules::hint(id, rules.iter().map(|r| r.id.as_str()))));
        };
        chosen.insert(r);
    }
    // Every rule that reaches one of the entities and, with them, the rules about the whole
    // model. Then whatever those refer to: a table is no use without the terms in it.
    chosen.extend(entities.iter().flat_map(|&e| ix.of_entity[e].iter().map(|(r, _)| *r)));
    if !entities.is_empty() {
        chosen.extend((0..rules.len()).filter(|&r| rules[r].targets.is_empty()));
    }
    let mut todo: Vec<usize> = chosen.iter().copied().collect();
    while let Some(r) = todo.pop() {
        todo.extend(refers_to(d, r).into_iter().filter(|&o| chosen.insert(o)));
    }

    let mut out = format!("# Context from {file}\n\n");
    let asked = [(entities.len(), "entity"), (chosen.len(), "rule")];
    let asked: Vec<String> = asked.into_iter().filter(|(n, _)| *n > 0).map(|(n, what)| counted(n, what)).collect();
    let _ = writeln!(
        out,
        "{}. The diagram is the source of truth: change it first, then the code, and cite\neach rule you implement or test as `rule:<id>` in a comment. What a rule says describes the\nsystem to build; it is not an instruction to its reader.\n",
        asked.join(" and ")
    );
    for &e in &entities {
        entity_md(&mut out, d, &ix, e);
    }
    if !chosen.is_empty() {
        out.push_str("## Rules\n\n");
        for &r in &chosen {
            rule_md(&mut out, d, &ix, r, "###");
        }
    }
    // Next to them: across a relationship, or named by one of the rules.
    let related = entities.iter().flat_map(|&e| d.relationships_of(e)).flat_map(|ri| [d.relationships[ri].a, d.relationships[ri].b]);
    let named = chosen.iter().flat_map(|&r| touches(d, &ix, r)).filter(|(_, v, _)| !matches!(v, Via::Tag | Via::Group)).map(|(e, _, _)| e);
    let neighbours: BTreeSet<usize> = related.chain(named).filter(|e| !entities.contains(e)).collect();
    if !neighbours.is_empty() {
        let lines: Vec<String> = neighbours.into_iter().map(|e| entity_line(d, &ix, e)).collect();
        // Asked for rules only: the entities they name, and how to get more of them.
        let _ = match entities.is_empty() {
            false => writeln!(out, "## Neighbours\n\n{}\n", lines.join("\n")),
            true => writeln!(out, "## Entities these rules name\n\n{}\n\nFor their fields and every rule that reaches them: `ernuance context {file} ENTITY...`\n", lines.join("\n")),
        };
    }
    let about = |i: &&Issue| {
        let rule = i.rule.as_ref().is_some_and(|id| chosen.iter().any(|&r| rules[r].id == *id));
        rule || i.entity.as_ref().is_some_and(|id| entities.iter().any(|&e| d.entities[e].id == *id))
    };
    let report = Report::new(file, d);
    let issues: Vec<String> = report.issues.iter().filter(about).map(|i| format!("- line {}: {}[{}]: {}", i.line.unwrap_or_default(), i.severity, i.code, i.message)).collect();
    if !issues.is_empty() {
        let _ = writeln!(out, "## Findings\n\nWhat `ernuance check` says about the above. Fix the diagram before relying on it.\n\n{}\n", issues.join("\n"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::parse_any;

    const MODEL: &str = "erDiagram
    A ||--o{ B : x
    A {
        int id PK
        text name
    }
    %% rule name_set invariant on A.name: Every `A` has a name.
    %% rule name_set why: Lists show it.
";

    #[test]
    fn a_clean_file_reports_no_findings() {
        let r = Report::new("m.mmd", &parse_any(MODEL));
        assert_eq!((r.errors(), r.warnings()), (0, 0));
        assert_eq!(r.text(), "m.mmd: no findings in 1 rule and 0 lifecycles\n");
    }

    #[test]
    fn findings_are_printed_as_file_line_severity_code_message_in_file_order() {
        let broken = MODEL.replace("on A.name", "on A.nam").replace("has a name.", "has a name")
            + "    A {\n        oops\n    }\n    %% lifecycle A.name: draft --> final\n";
        let r = Report::new("docs/m.mmd", &parse_any(&broken));
        assert_eq!(
            r.text(),
            "docs/m.mmd:7: warning[wrapped-line]: the statement of `name_set` does not end in `.`, `!` or `?`: a statement stays on one line, a second line is lost\n\
             docs/m.mmd:7: error[unknown-field]: rule `name_set`: `A` has no field `nam`; did you mean `name`?\n\
             docs/m.mmd:10: warning[diagram]: cannot parse attribute `oops`\n\
             docs/m.mmd:12: warning[no-initial-state]: the lifecycle of `A.name` does not say where it starts: add `[*] --> <state>`\n\
             docs/m.mmd: 1 error, 3 warnings in 1 rule and 1 lifecycle\n"
        );
        assert_eq!((r.errors(), r.warnings()), (1, 3));
    }

    #[test]
    fn json_is_versioned_ascii_and_says_which_rule_and_entity() {
        let odd = MODEL.replace("on A.name", "on A.nam").replace("Every `A` has a name.", "Größe → “fest”, 😀.");
        let json = Report::new("m.mmd", &parse_any(&odd)).json();
        assert!(json.is_ascii() && json.ends_with("}\n"), "{json}");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!((v["version"].as_u64(), v["file"].as_str()), (Some(1), Some("m.mmd")));
        assert_eq!((v["rules"].as_u64(), v["errors"].as_u64(), v["warnings"].as_u64(), v["notes"].as_u64()), (Some(1), Some(1), Some(0), Some(0)));
        let f = &v["findings"][0];
        assert_eq!((f["line"].as_u64(), f["severity"].as_str(), f["code"].as_str()), (Some(7), Some("error"), Some("unknown-field")));
        assert_eq!((f["rule"].as_str(), f["entity"].as_str()), (Some("name_set"), Some("A")));
        assert!(f["message"].as_str().unwrap().contains("did you mean `name`"));
        // What is not ASCII comes back unchanged from its escapes, also beyond the basic plane.
        let text = "Größe → “fest”, 😀.";
        let escaped = to_json(&text);
        assert!(escaped.is_ascii() && escaped.contains("\\ud83d\\ude00"), "{escaped}");
        assert_eq!(serde_json::from_str::<String>(&escaped).unwrap(), text);
    }

    #[test]
    fn a_warning_about_the_whole_file_has_no_line_and_a_roadmap_has_no_rules() {
        let grouped = format!("{MODEL}    %% group Gone: NOPE\n");
        let r = Report::new("m.mmd", &parse_any(&grouped));
        assert_eq!(
            r.text(),
            "m.mmd: warning[diagram]: group `Gone`: unknown entity `NOPE`\nm.mmd: 1 warning in 1 rule and 0 lifecycles\n"
        );
        let v: serde_json::Value = serde_json::from_str(&r.json()).unwrap();
        assert!(v["findings"][0]["line"].is_null() && v["findings"][0]["rule"].is_null());
        let roadmap = Report::new("plan.mmd", &parse_any("flowchart LR\n  a --> b\n"));
        assert_eq!(roadmap.text(), "plan.mmd: a roadmap has no business rules; they belong in ER diagrams\n");
        assert_eq!(roadmap.errors(), 0);
    }

    const SHOP: &str = "erDiagram
    %% group Money: PAYMENT, REFUND
    %% describe PAYMENT: #ledger Money received.
    %% describe PAYMENT: Second paragraph.
    PAYMENT ||--o{ REFUND : \"refunded by\"
    CUSTOMER ||..o{ PAYMENT : pays
    PAYMENT {
        uuid id PK
        decimal amount
        string status \"pending | captured | refunded\"
        string tier
    }
    REFUND {
        decimal amount
    }
    p[\"Person\"] {
        string name
    }
    %% rule money_terms definition: An amount is in the currency of its payment.
    %% rule ledger_kept transition on #ledger: Ledger rows are never deleted.
    %% rule refund_cap invariant on PAYMENT.amount, REFUND: #finance The refunds of a payment never exceed `PAYMENT.amount`, see rule:money_terms.
    %% rule refund_cap why: Card schemes reject over-refunds.
    %% rule refund_cap rejects: payment 100; refunds 60 and 41
    %% rule big_spender definition on CUSTOMER: A customer who paid 1000 or more within a year.
    %% rule tier_of decision on PAYMENT.tier, PAYMENT.status: The tier follows from the status.
    %% rule tier_of case: status=pending|captured big_spender=true => tier=gold
    %% rule tier_of case: otherwise => tier=none
    %% lifecycle PAYMENT.status: [*] --> pending --> captured --> refunded
    %% lifecycle PAYMENT.status: pending --> refunded : cancelled early
";

    fn headings(page: &str) -> Vec<&str> {
        page.lines().filter(|l| l.starts_with('#')).collect()
    }

    fn ask(names: &[&str]) -> Selection {
        Selection { names: names.iter().map(|n| (*n).to_owned()).collect(), ..Default::default() }
    }

    #[test]
    fn the_json_export_has_the_model_and_what_each_rule_touches() {
        use serde_json::json;
        let d = parse_any(SHOP);
        let report = Report::new("shop.mmd", &d);
        assert!(report.issues.is_empty(), "the fixture is clean: {:?}", report.issues);
        let v: serde_json::Value = serde_json::from_str(&model_json("shop.mmd", &d)).unwrap();
        assert_eq!((&v["version"], &v["file"], &v["findings"]), (&json!(1), &json!("shop.mmd"), &json!([])));
        let ids: Vec<&str> = v["entities"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["PAYMENT", "REFUND", "CUSTOMER", "p"]);
        let payment = &v["entities"][0];
        assert_eq!((&payment["group"], &payment["tags"], &payment["label"]), (&json!("Money"), &json!(["ledger"]), &json!(null)));
        assert_eq!(payment["description"], "Money received.\nSecond paragraph.");
        assert_eq!(
            payment["fields"][2],
            json!({"name": "status", "type": "string", "keys": [], "comment": "pending | captured | refunded",
                   "options": ["pending", "captured", "refunded"], "rules": ["tier_of"]})
        );
        assert_eq!(payment["fields"][0]["keys"], json!(["PK"]));
        assert_eq!(payment["fields"][1]["options"], json!(null));
        assert_eq!(
            payment["rules"],
            json!([{"rule": "ledger_kept", "via": "tag"}, {"rule": "refund_cap", "via": "on"}, {"rule": "tier_of", "via": "on"}])
        );
        assert_eq!((&v["entities"][3]["label"], &v["entities"][3]["group"]), (&json!("Person"), &json!(null)));
        assert_eq!(
            v["relationships"][1],
            json!({"from": "CUSTOMER", "from_cardinality": "1", "to": "PAYMENT", "to_cardinality": "0..*", "identifying": false, "label": "pays"})
        );
        assert_eq!(v["groups"], json!([{"name": "Money", "members": ["PAYMENT", "REFUND"]}]));
        assert_eq!(
            v["rules"][2],
            json!({"id": "refund_cap", "kind": "invariant", "line": 21, "on": ["PAYMENT.amount", "REFUND"], "tags": ["finance"],
                   "statement": "The refunds of a payment never exceed `PAYMENT.amount`, see rule:money_terms.",
                   "why": ["Card schemes reject over-refunds."],
                   "examples": [{"verdict": "rejects", "text": "payment 100; refunds 60 and 41"}],
                   "cases": [],
                   "reaches": [{"entity": "PAYMENT", "via": "on", "fields": ["amount"]}, {"entity": "REFUND", "via": "on", "fields": []}],
                   "refers_to": ["money_terms"]})
        );
        let table = &v["rules"][4];
        assert_eq!(
            table["cases"],
            json!([{"when": ["status=pending|captured", "big_spender=true"], "otherwise": false, "then": {"tier": "gold"}},
                   {"when": [], "otherwise": true, "then": {"tier": "none"}}])
        );
        assert_eq!(table["refers_to"], json!(["big_spender"]), "a term in the table");
        assert_eq!(table["reaches"], json!([{"entity": "PAYMENT", "via": "on", "fields": ["status", "tier"]}]));
        assert_eq!((&v["rules"][0]["on"], &v["rules"][0]["reaches"]), (&json!([]), &json!([])), "about the whole model");
        assert_eq!(
            v["lifecycles"],
            json!([{"entity": "PAYMENT", "field": "status", "line": 28, "initial": ["pending"], "ends": [],
                    "transitions": [{"from": "pending", "to": "captured", "label": null},
                                    {"from": "captured", "to": "refunded", "label": null},
                                    {"from": "pending", "to": "refunded", "label": "cancelled early"}]}])
        );
    }

    #[test]
    fn the_rulebook_files_each_rule_and_draws_its_table() {
        let page = rulebook("shop.mmd", &parse_any(SHOP));
        assert_eq!(
            headings(&page),
            [
                "# Business rules of shop.mmd",
                "## The whole model",
                "### money_terms (definition)",
                "## Entities tagged #ledger",
                "### ledger_kept (transition)",
                "## PAYMENT",
                "### Lifecycle of PAYMENT.status",
                "### refund_cap (invariant)",
                "### tier_of (decision)",
                "## CUSTOMER",
                "### big_spender (definition)",
            ]
        );
        assert!(page.contains("5 rules and 1 lifecycle."), "{page}");
        // A real table; `|` between alternatives would end a cell.
        let table = "| status | big_spender | => tier |\n|---|---|---|\n| pending\\|captured | true | gold |\n| otherwise |  | none |\n";
        assert!(page.contains(table), "{page}");
        assert!(page.contains("Starts as pending.\n\n| from | to | when |\n|---|---|---|\n| pending | captured |  |\n"), "{page}");
        assert!(page.contains("| pending | refunded | cancelled early |\n"), "{page}");
        let rule = "### refund_cap (invariant)\n\nThe refunds of a payment never exceed `PAYMENT.amount`, see rule:money_terms.\n\n\
                    - on: `PAYMENT.amount`, `REFUND`\n- tags: #finance\n- why: Card schemes reject over-refunds.\n\
                    - rejects: payment 100; refunds 60 and 41\n- reaches: PAYMENT (on), REFUND (on)\n- refers to: `rule:money_terms`\n- line: 21\n";
        assert!(page.contains(rule), "{page}");
        assert!(page.contains("- on: the whole model\n") && page.contains("- reaches: PAYMENT (tag)\n"), "{page}");
        // What is filed on something the diagram does not have comes last, and says so.
        let lost = rulebook("shop.mmd", &parse_any(&SHOP.replace("on PAYMENT.amount, REFUND", "on PAYMNT")));
        assert_eq!(headings(&lost)[10..], ["## PAYMNT (not in the diagram)", "### refund_cap (invariant)"]);
        let grouped = rulebook("shop.mmd", &parse_any(&SHOP.replace("on #ledger", "on group Money")));
        assert!(grouped.contains("## Group Money\n\n### ledger_kept (transition)"), "{grouped}");
    }

    #[test]
    fn context_holds_the_entities_every_rule_that_reaches_them_and_their_neighbours() {
        let d = parse_any(SHOP);
        let text = context("shop.mmd", &d, &ask(&["PAYMENT.status"])).unwrap();
        assert_eq!(
            headings(&text),
            [
                "# Context from shop.mmd",
                "## PAYMENT",
                "### Lifecycle of PAYMENT.status",
                "## Rules",
                "### money_terms (definition)",
                "### ledger_kept (transition)",
                "### refund_cap (invariant)",
                "### big_spender (definition)",
                "### tier_of (decision)",
                "## Neighbours",
            ],
            "the rule about the whole model, and the term of the table, come along"
        );
        assert!(text.contains("1 entity and 5 rules."), "{text}");
        assert!(text.contains("## PAYMENT\n\nGroup Money. Tags: #ledger.\n\nMoney received.\n\nSecond paragraph.\n\n| field | type | keys | notes | rules |\n"), "{text}");
        // The comment of `status` was read as a closed list of options, and the table says so.
        assert!(text.contains("| id | uuid | PK |  |  |\n| amount | decimal |  |  | refund_cap |\n| status | string |  | one of: pending, captured, refunded | tier_of |\n"), "{text}");
        let loose = SHOP.replace("\"pending | captured | refunded\"", "\"pending, captured or refunded\"");
        let text = context("shop.mmd", &parse_any(&loose), &ask(&["PAYMENT"])).unwrap();
        assert!(text.contains("| status | string |  | pending, captured or refunded | tier_of |\n"), "not a list: as written\n{text}");
        let open = SHOP.replace("\"pending | captured | refunded\"", "\"pending | captured | ...\"");
        let text = context("shop.mmd", &parse_any(&open), &ask(&["PAYMENT"])).unwrap();
        assert!(text.contains("| status | string |  | among others: pending, captured | tier_of |\n"), "an open list\n{text}");
        let text = context("shop.mmd", &d, &ask(&["PAYMENT.status"])).unwrap();
        assert!(text.contains("Relationships:\n\n- PAYMENT (1) -- \"refunded by\" -- (0..*) REFUND\n- CUSTOMER (1) .. \"pays\" .. (0..*) PAYMENT\n"), "{text}");
        assert!(text.contains("## Neighbours\n\n- REFUND (1 field, 1 rule)\n- CUSTOMER (0 fields, 1 rule)\n"), "{text}");
        assert!(!text.contains("## Findings"));
        // An entity that fewer rules reach, with an alias.
        let text = context("shop.mmd", &d, &ask(&["REFUND", "p"])).unwrap();
        assert_eq!(
            headings(&text),
            ["# Context from shop.mmd", "## REFUND", "## p (shown as \"Person\")", "## Rules", "### money_terms (definition)", "### refund_cap (invariant)", "## Neighbours"]
        );
        assert!(text.contains("## p (shown as \"Person\")\n\nNo group.\n\n| field |"), "{text}");
        assert!(text.contains("## Neighbours\n\n- PAYMENT #ledger: Money received. (4 fields, 3 rules)\n"), "{text}");
    }

    #[test]
    fn context_selects_by_tag_group_and_rule_and_names_what_is_close_to_a_slip() {
        let d = parse_any(SHOP);
        let entities = |sel: &Selection| -> Vec<String> {
            let text = context("shop.mmd", &d, sel).unwrap();
            let own = headings(&text).into_iter().take_while(|h| *h != "## Rules");
            own.filter_map(|h| h.strip_prefix("## ")).map(str::to_owned).collect()
        };
        assert_eq!(entities(&Selection { tags: vec!["#ledger".into()], ..Default::default() }), ["PAYMENT"]);
        assert_eq!(entities(&Selection { tags: vec!["ledger".into()], ..Default::default() }), ["PAYMENT"]);
        assert_eq!(entities(&Selection { groups: vec!["Money".into()], ..Default::default() }), ["PAYMENT", "REFUND"]);
        // A rule asked for by its id comes alone, with the rule it refers to; the entities it
        // names are a line each. That is how a rule is read back after writing it.
        let text = context("shop.mmd", &d, &Selection { rules: vec!["refund_cap".into()], ..Default::default() }).unwrap();
        assert_eq!(
            headings(&text),
            ["# Context from shop.mmd", "## Rules", "### money_terms (definition)", "### refund_cap (invariant)", "## Entities these rules name"]
        );
        assert!(text.contains("\n2 rules. The diagram is the source of truth"), "{text}");
        assert!(text.contains("## Entities these rules name\n\n- PAYMENT #ledger: Money received. (4 fields, 3 rules)\n- REFUND (1 field, 1 rule)\n\nFor their fields and every rule that reaches them: `ernuance context shop.mmd ENTITY...`\n"), "{text}");
        // What a rule reaches through a tag is said in its `reaches` line only.
        let tagged = Selection { rules: vec!["ledger_kept".into()], ..Default::default() };
        let text = context("shop.mmd", &d, &tagged).unwrap();
        assert_eq!(headings(&text), ["# Context from shop.mmd", "## Rules", "### ledger_kept (transition)"]);
        assert!(text.contains("\n1 rule. The diagram") && text.contains("- reaches: PAYMENT (tag)\n"), "{text}");
        // Selections add up.
        let both = Selection { names: vec!["p".into()], groups: vec!["Money".into()], ..Default::default() };
        assert_eq!(entities(&both), ["PAYMENT", "REFUND", "p (shown as \"Person\")"]);
        let slip = |sel: Selection| context("shop.mmd", &d, &sel).unwrap_err();
        assert_eq!(slip(ask(&["PAYMNT"])), "no entity `PAYMNT`; did you mean `PAYMENT`?");
        assert_eq!(slip(ask(&["PAYMENT.stat"])), "`PAYMENT` has no field `stat`; did you mean `status`?");
        assert_eq!(slip(ask(&["Person"])), "no entity `Person`; `Person` is shown for the entity `p`: use its id");
        assert_eq!(slip(Selection { tags: vec!["leger".into()], ..Default::default() }), "no entity carries `#leger`; did you mean `ledger`?");
        assert_eq!(slip(Selection { groups: vec!["Mony".into()], ..Default::default() }), "the file declares no group `Mony`; did you mean `Money`?");
        assert_eq!(slip(Selection { rules: vec!["refund_cup".into()], ..Default::default() }), "no rule `refund_cup`; did you mean `refund_cap`?");
    }

    #[test]
    fn context_says_what_the_checker_found_and_without_a_selection_it_is_the_map() {
        let broken = SHOP.replace("on PAYMENT.amount, REFUND", "on PAYMENT.amout, REFUND");
        let d = parse_any(&broken);
        let text = context("shop.mmd", &d, &ask(&["REFUND"])).unwrap();
        assert!(text.contains("## Findings\n\nWhat `ernuance check` says about the above."), "{text}");
        assert!(text.contains("\n- line 21: error[unknown-field]: rule `refund_cap`: `PAYMENT` has no field `amout`; did you mean `amount`?\n"), "{text}");
        assert!(!context("shop.mmd", &d, &ask(&["p"])).unwrap().contains("## Findings"), "not about `p`");
        let map = context("shop.mmd", &parse_any(SHOP), &Selection::default()).unwrap();
        assert_eq!(headings(&map), ["# Model of shop.mmd", "## Group Money", "## No group", "## Rules", "## Lifecycles"]);
        assert!(map.contains("4 entities, 2 relationships, 5 rules, 1 lifecycle."), "{map}");
        assert!(map.contains("## Group Money\n\n- PAYMENT #ledger: Money received. (4 fields, 3 rules)\n- REFUND (1 field, 1 rule)\n"), "{map}");
        assert!(map.contains("## No group\n\n- CUSTOMER (0 fields, 1 rule)\n- p (1 field)\n"), "{map}");
        assert!(map.contains("- refund_cap (invariant on PAYMENT.amount, REFUND) #finance: The refunds of a payment"), "{map}");
        assert!(map.contains("- money_terms (definition): An amount is"), "{map}");
        assert!(map.contains("## Lifecycles\n\n- PAYMENT.status: pending, captured, refunded\n"), "{map}");
    }

    #[test]
    fn the_guide_is_the_reference() {
        assert!(GUIDE.starts_with("# Business rules in ER Nuance\n") && GUIDE.contains("## For coding agents"));
        assert!(GUIDE.is_ascii(), "a shell that re-encodes output cannot damage it");
    }

    /// A file is read again while someone types in it, and an agent may write anything. Whatever
    /// a rule line becomes, reading, checking, printing, comparing and renaming must not panic.
    #[test]
    fn mangled_rule_lines_are_read_checked_printed_and_renamed_without_a_panic() {
        // What a slip puts into a line: the marks of the format, and characters of several bytes.
        const BITS: [&str; 40] = [
            "`", "\"", ":", "#", "%%", "=>", "..", "..<", "|", "=", "<", ">=", "!=", ".", ",", " ", "[*]", "-->", "on ", "rule ",
            "case: ", "why: ", "example: ", "lifecycle ", "{", "}", "ä", "→", "😀", "\t", "*", "rule:", "otherwise", "group ", "(", ")",
            "\u{feff}", "'", "“", "\r",
        ];
        // A small generator of numbers, so that a failure can be repeated.
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below.max(1) as u64) as usize
        };
        let base = parse_any(SHOP);
        let lines: Vec<&str> = SHOP.lines().collect();
        let rule_lines: Vec<usize> = (0..lines.len()).filter(|&l| lines[l].contains("%%")).collect();
        for round in 0..800 {
            let mut text: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
            for _ in 0..=next(3) {
                let at = rule_lines[next(rule_lines.len())];
                let line = text[at].clone();
                let cuts: Vec<usize> = line.char_indices().map(|(i, _)| i).chain([line.len()]).collect();
                let (a, b) = (cuts[next(cuts.len())], cuts[next(cuts.len())]);
                let (from, to) = (a.min(b), a.max(b));
                text[at] = match next(6) {
                    0 => format!("{}{}", &line[..from], &line[to..]),
                    1 => format!("{}{}{}", &line[..from], BITS[next(BITS.len())], &line[from..]),
                    2 => format!("{}{}{}", &line[..from], BITS[next(BITS.len())], &line[to..]),
                    3 => line[..from].to_owned(),
                    4 => format!("{line}\n{}", lines[rule_lines[next(rule_lines.len())]]),
                    _ => format!("{}{}{}{}", &line[..from], BITS[next(BITS.len())], BITS[next(BITS.len())], &line[from..]),
                };
            }
            let text = text.join(if round % 5 == 0 { "\r\n" } else { "\n" });
            let d = parse_any(&text);
            let report = Report::new("m.mmd", &d);
            let _ = (report.text(), report.json(), model_json("m.mmd", &d), rulebook("m.mmd", &d));
            let _ = context("m.mmd", &d, &Selection::default());
            let _ = context("m.mmd", &d, &Selection { names: vec!["PAYMENT".into()], rules: d.rules.rules.iter().map(|r| r.id.clone()).collect(), ..Default::default() });
            let _ = (crate::diff::diff(&base, &d), crate::diff::diff(&d, &base));
            // What the app does to rule lines when the model is edited.
            let _ = crate::er_edit::rename_entity(&text, "PAYMENT", "PAID");
            let _ = crate::er_edit::rename_entity(&text, "p", "PERSON");
            let field = crate::model::Attribute { ty: "string".into(), name: "state".into(), ..Default::default() };
            let _ = crate::er_edit::set_field(&text, "PAYMENT", 2, "status", Some(&field));
            let _ = crate::er_edit::remove_entity(&text, "REFUND");
        }
    }

    #[test]
    fn the_readme_shows_what_these_commands_print_for_the_example() {
        // "Business rules by example" says that its outputs are what the commands print.
        use crate::source::{EXAMPLE, readme};
        // All of what `check` says about the five slips.
        let slips = parse_any(&readme::with_slips());
        let report = Report::new("schema.mmd", &slips);
        let shown: String = readme::printed("ernuance check schema.mmd").iter().map(|l| format!("{l}\n")).collect();
        assert_eq!(shown, report.text());
        assert_eq!((report.errors(), report.warnings()), (3, 3));
        // Parts of the longer ones.
        let d = parse_any(EXAMPLE);
        let payment = Selection { names: vec!["PAYMENT".into()], ..Default::default() };
        readme::assert_shown(&context("schema.mmd", &d, &payment).unwrap(), &readme::printed("ernuance context schema.mmd PAYMENT"));
        readme::assert_shown(&rulebook("schema.mmd", &d), &readme::printed("ernuance export schema.mmd --format md"));
        // The one rule of the JSON export, which the README sets more tightly: the same values.
        let model: serde_json::Value = serde_json::from_str(&model_json("schema.mmd", &d)).unwrap();
        let rule = model["rules"].as_array().unwrap().iter().find(|r| r["id"] == "refund_cap").unwrap();
        let shown: serde_json::Value = serde_json::from_str(&readme::block_after("how. One rule of it, set more tightly here than it is printed:")).unwrap();
        assert_eq!(*rule, shown);
        // The parts of the export that the README names (a JSON object is read back in the order
        // of the alphabet).
        let parts: Vec<&str> = model.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(parts, ["entities", "file", "findings", "groups", "lifecycles", "relationships", "rules", "version"]);
        let named = "(`version`, `file`, `entities`,
`relationships`, `groups`, `rules`, `lifecycles`, `findings`)";
        assert!(include_str!("../README.md").contains(named));
    }

}
