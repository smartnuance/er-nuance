//! Semantic difference between two versions of a diagram.
//!
//! The result is one *merged* [`Diagram`] holding everything from both versions, plus
//! [`DiffMarks`] saying for each entity, attribute and relationship whether it was added,
//! removed or changed. Indices in the marks match the merged diagram, so the scene can lay it
//! out and paint it like any other diagram.

use std::collections::{HashMap, VecDeque};

use crate::model::{Attribute, Diagram, GroupDef, Relationship};
use crate::rules::{self, Finding, Lifecycle, Rule, Rules, Target, Verdict, Via};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Same,
    Added,
    Removed,
    Changed,
}

impl Status {
    pub fn differs(self) -> bool {
        self != Self::Same
    }

    /// `+`, `−`, `~`, or nothing.
    pub fn sign(self) -> &'static str {
        match self {
            Self::Same => "",
            Self::Added => "+",
            Self::Removed => "−",
            Self::Changed => "~",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AttrDiff {
    pub status: Status,
    /// The old attribute, when `Changed`.
    pub old: Option<Attribute>,
}

#[derive(Clone, Debug, Default)]
pub struct EntityDiff {
    pub status: Status,
    /// One per attribute of the merged entity.
    pub attrs: Vec<AttrDiff>,
    /// What changed, one line each, for tooltips and the details panel.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct RelDiff {
    pub status: Status,
    /// What changed, when `Changed`.
    pub note: Option<String>,
}

/// How a business rule or a lifecycle differs.
#[derive(Clone, Debug, Default)]
pub struct RuleDiff {
    pub status: Status,
    /// What changed, when `Changed`: `statement, why` for a rule; for a lifecycle the transitions
    /// that came and went.
    pub note: Option<String>,
    /// The old statement of a rule, when it changed.
    pub was: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
}

impl Counts {
    fn of(statuses: impl Iterator<Item = Status>) -> Self {
        let mut c = Self::default();
        for s in statuses {
            match s {
                Status::Added => c.added += 1,
                Status::Removed => c.removed += 1,
                Status::Changed => c.changed += 1,
                Status::Same => {}
            }
        }
        c
    }

    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    /// `+2 −1 ~3`, leaving out zeros.
    pub fn badge(self) -> String {
        [("+", self.added), ("−", self.removed), ("~", self.changed)]
            .iter()
            .filter(|(_, n)| *n > 0)
            .map(|(s, n)| format!("{s}{n}"))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Clone, Debug, Default)]
pub struct DiffMarks {
    /// One per entity of the merged diagram.
    pub entities: Vec<EntityDiff>,
    /// One per relationship of the merged diagram.
    pub relationships: Vec<RelDiff>,
    /// One per business rule of the merged diagram.
    pub rules: Vec<RuleDiff>,
    /// One per lifecycle of the merged diagram.
    pub lifecycles: Vec<RuleDiff>,
    /// What is wrong with the rules of the new version. The merged diagram holds what either
    /// version has, so checking it would say nothing about a file.
    pub findings: Vec<Finding>,
}

impl DiffMarks {
    pub fn entity_counts(&self) -> Counts {
        Counts::of(self.entities.iter().map(|e| e.status))
    }

    pub fn relationship_counts(&self) -> Counts {
        Counts::of(self.relationships.iter().map(|r| r.status))
    }

    pub fn rule_counts(&self) -> Counts {
        Counts::of(self.rules.iter().map(|r| r.status))
    }

    pub fn lifecycle_counts(&self) -> Counts {
        Counts::of(self.lifecycles.iter().map(|l| l.status))
    }

    pub fn counts_of(&self, entities: &[usize]) -> Counts {
        Counts::of(entities.iter().map(|&e| self.entities[e].status))
    }

    pub fn is_identical(&self) -> bool {
        self.entity_counts().is_empty()
            && self.relationship_counts().is_empty()
            && self.rule_counts().is_empty()
            && self.lifecycle_counts().is_empty()
    }
}

pub struct DiffResult {
    pub merged: Diagram,
    pub marks: DiffMarks,
}

/// Text of an attribute's type column: `old → new` when the type changed.
pub fn type_text(a: &Attribute, d: Option<&AttrDiff>) -> String {
    match d.and_then(|d| d.old.as_ref()) {
        Some(old) if old.ty != a.ty => format!("{} → {}", old.ty, a.ty),
        _ => a.ty.clone(),
    }
}

/// Text of an attribute's keys column: `old → new` when the keys changed.
pub fn keys_text(a: &Attribute, d: Option<&AttrDiff>) -> String {
    let keys = |a: &Attribute| {
        if a.keys.is_empty() {
            "none".to_owned()
        } else {
            a.keys.join(",")
        }
    };
    match d.and_then(|d| d.old.as_ref()) {
        Some(old) if old.keys != a.keys => format!("{} → {}", keys(old), keys(a)),
        _ => a.keys.join(","),
    }
}

pub fn diff(old: &Diagram, new: &Diagram) -> DiffResult {
    let mut merged = Diagram::default();
    let mut entities = Vec::new();
    let old_groups = group_names(old);
    let new_groups = group_names(new);

    for ne in &new.entities {
        let i = merged.ensure_entity(&ne.id);
        let ed = match old.entity_index(&ne.id).map(|o| &old.entities[o]) {
            None => {
                merged.entities[i] = ne.clone();
                EntityDiff {
                    status: Status::Added,
                    attrs: vec![
                        AttrDiff {
                            status: Status::Added,
                            old: None
                        };
                        ne.attributes.len()
                    ],
                    notes: Vec::new(),
                }
            }
            Some(oe) => {
                let (attributes, attrs) = merge_attributes(&oe.attributes, &ne.attributes);
                merged.entities[i] = crate::model::Entity {
                    attributes,
                    ..ne.clone()
                };
                let mut notes = Vec::new();
                if oe.label != ne.label {
                    notes.push(format!(
                        "name: {} → {}",
                        oe.display_name(),
                        ne.display_name()
                    ));
                }
                if oe.description != ne.description {
                    notes.push(match (&oe.description, &ne.description) {
                        (None, Some(_)) => "description added".to_owned(),
                        (Some(_), None) => "description removed".to_owned(),
                        _ => "description changed".to_owned(),
                    });
                }
                let added: Vec<String> = ne
                    .tags
                    .iter()
                    .filter(|t| !oe.tags.contains(t))
                    .map(|t| format!("+#{t}"))
                    .collect();
                let removed: Vec<String> = oe
                    .tags
                    .iter()
                    .filter(|t| !ne.tags.contains(t))
                    .map(|t| format!("−#{t}"))
                    .collect();
                if !added.is_empty() || !removed.is_empty() {
                    notes.push(format!("tags: {}", [added, removed].concat().join(" ")));
                }
                // A tag brings the rules about it along, and takes them away again.
                for t in ne.tags.iter().filter(|t| !oe.tags.contains(t)) {
                    notes.extend(reach_notes(new, &Target::Tag(t.clone()), true));
                }
                for t in oe.tags.iter().filter(|t| !ne.tags.contains(t)) {
                    notes.extend(reach_notes(old, &Target::Tag(t.clone()), false));
                }
                let (og, ng) = (
                    old_groups.get(ne.id.as_str()),
                    new_groups.get(ne.id.as_str()),
                );
                if og != ng {
                    let name = |g: Option<&&str>| g.map_or("none", |g| g).to_owned();
                    notes.push(format!("group: {} → {}", name(og), name(ng)));
                    // So does a group.
                    if let Some(g) = ng {
                        notes.extend(reach_notes(new, &Target::Group((*g).to_owned()), true));
                    }
                    if let Some(g) = og {
                        notes.extend(reach_notes(old, &Target::Group((*g).to_owned()), false));
                    }
                }
                for (a, d) in merged.entities[i].attributes.iter().zip(&attrs) {
                    match d.status {
                        Status::Added => notes.push(format!("field added: {}", a.name)),
                        Status::Removed => notes.push(format!("field removed: {}", a.name)),
                        Status::Changed => notes.push(format!(
                            "field changed: {}{}",
                            a.name,
                            attr_change(d.old.as_ref().unwrap(), a)
                        )),
                        Status::Same => {}
                    }
                }
                let status = if notes.is_empty() {
                    Status::Same
                } else {
                    Status::Changed
                };
                EntityDiff {
                    status,
                    attrs,
                    notes,
                }
            }
        };
        entities.push(ed);
    }
    for oe in old
        .entities
        .iter()
        .filter(|oe| new.entity_index(&oe.id).is_none())
    {
        let i = merged.ensure_entity(&oe.id);
        merged.entities[i] = oe.clone();
        entities.push(EntityDiff {
            status: Status::Removed,
            attrs: vec![
                AttrDiff {
                    status: Status::Removed,
                    old: None
                };
                oe.attributes.len()
            ],
            notes: Vec::new(),
        });
    }

    // Relationships match on unordered endpoint ids and label; duplicates pair up in order.
    let key = |d: &Diagram, r: &Relationship| {
        let (a, b) = (d.entities[r.a].id.clone(), d.entities[r.b].id.clone());
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        (a, b, r.label.clone())
    };
    let mut unmatched: HashMap<(String, String, String), VecDeque<usize>> = HashMap::new();
    for (i, r) in old.relationships.iter().enumerate() {
        unmatched.entry(key(old, r)).or_default().push_back(i);
    }
    let mut relationships = Vec::new();
    for nr in &new.relationships {
        let remapped = remap(new, &merged, nr);
        let rd = match unmatched
            .get_mut(&key(new, nr))
            .and_then(VecDeque::pop_front)
        {
            None => RelDiff {
                status: Status::Added,
                note: None,
            },
            Some(o) => {
                let or = &old.relationships[o];
                // Orient the old one like the new one before comparing ends.
                let same_way = old.entities[or.a].id == new.entities[nr.a].id;
                let (oca, ocb) = if same_way {
                    (or.card_a, or.card_b)
                } else {
                    (or.card_b, or.card_a)
                };
                let mut changes = Vec::new();
                if (oca, ocb) != (nr.card_a, nr.card_b) {
                    changes.push(format!(
                        "{} : {} → {} : {}",
                        oca.short(),
                        ocb.short(),
                        nr.card_a.short(),
                        nr.card_b.short()
                    ));
                }
                if or.identifying != nr.identifying {
                    let kind = |i: bool| if i { "identifying" } else { "non-identifying" };
                    changes.push(format!(
                        "{} → {}",
                        kind(or.identifying),
                        kind(nr.identifying)
                    ));
                }
                if changes.is_empty() {
                    RelDiff::default()
                } else {
                    RelDiff {
                        status: Status::Changed,
                        note: Some(changes.join(", ")),
                    }
                }
            }
        };
        merged.relationships.push(remapped);
        relationships.push(rd);
    }
    let mut removed: Vec<usize> = unmatched.into_values().flatten().collect();
    removed.sort_unstable();
    for o in removed {
        merged
            .relationships
            .push(remap(old, &merged, &old.relationships[o]));
        relationships.push(RelDiff {
            status: Status::Removed,
            note: None,
        });
    }

    // Groups: the new version's, plus removed entities in their old groups.
    merged.groups = new.groups.clone();
    for oe in old
        .entities
        .iter()
        .filter(|oe| new.entity_index(&oe.id).is_none())
    {
        let Some(&g) = old_groups.get(oe.id.as_str()) else {
            continue;
        };
        match merged.groups.iter_mut().find(|d| d.name == g) {
            Some(d) => d.members.push(oe.id.clone()),
            None => merged.groups.push(GroupDef {
                name: g.to_owned(),
                members: vec![oe.id.clone()],
            }),
        }
    }

    merged.tags = new.tags.clone();
    merged
        .tags
        .extend(old.tags.iter().filter(|t| !new.tags.contains(t)).cloned());

    merged.warnings = old
        .warnings
        .iter()
        .map(|w| format!("old: {w}"))
        .chain(new.warnings.iter().map(|w| format!("new: {w}")))
        .collect();

    // Rules and lifecycles. A difference is noted on each entity it names, which makes the
    // entity a changed one; rules about a tag, a group or the whole model are listed only.
    let (rules, rule_marks) = rule_changes(&old.rules, &new.rules);
    let (lifecycles, lifecycle_marks) = lifecycle_changes(&old.rules, &new.rules);
    let mut note = |entity: &str, text: String| {
        let Some(e) = merged.entity_index(entity) else {
            return;
        };
        entities[e].notes.push(text);
        if entities[e].status == Status::Same {
            entities[e].status = Status::Changed;
        }
    };
    let (old_named, new_named) = (named(old), named(new));
    for (rule, mark) in rules.iter().zip(&rule_marks) {
        let text = match mark.status {
            Status::Same => continue,
            Status::Added => format!("rule added: {}", rule.id),
            Status::Removed => format!("rule removed: {}", rule.id),
            Status::Changed => {
                let what = mark.note.as_deref().unwrap_or_default();
                format!("rule changed: {} ({what})", rule.id)
            }
        };
        let mut ids: Vec<&str> = [&old_named, &new_named]
            .into_iter()
            .filter_map(|named| named.get(rule.id.as_str()))
            .flatten()
            .copied()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            note(id, text.clone());
        }
    }
    for (lc, mark) in lifecycles.iter().zip(&lifecycle_marks) {
        match mark.status {
            Status::Same => {}
            Status::Added => note(&lc.entity, format!("lifecycle added: {}", lc.field)),
            Status::Removed => note(&lc.entity, format!("lifecycle removed: {}", lc.field)),
            Status::Changed => {
                let what = mark.note.as_deref().unwrap_or_default();
                note(&lc.entity, format!("lifecycle changed: {} ({what})", lc.field));
            }
        }
    }
    merged.rules = Rules {
        rules,
        lifecycles,
        problems: Vec::new(),
    };

    DiffResult {
        merged,
        marks: DiffMarks {
            entities,
            relationships,
            rules: rule_marks,
            lifecycles: lifecycle_marks,
            findings: rules::check(new),
        },
    }
}

/// The rules of both versions — the new ones in their order, then the removed ones — and how
/// each differs. Rules match by id; where their lines are in the file makes no difference.
pub fn rule_changes(old: &Rules, new: &Rules) -> (Vec<Rule>, Vec<RuleDiff>) {
    let mut marks: Vec<RuleDiff> = new
        .rules
        .iter()
        .map(|nr| {
            let Some(or) = old.get(&nr.id) else {
                return RuleDiff {
                    status: Status::Added,
                    ..Default::default()
                };
            };
            let what = rule_change(or, nr);
            if what.is_empty() {
                return RuleDiff::default();
            }
            RuleDiff {
                status: Status::Changed,
                note: Some(what.join(", ")),
                was: (or.text != nr.text).then(|| or.text.clone()),
            }
        })
        .collect();
    let mut rules = new.rules.clone();
    for or in old.rules.iter().filter(|or| new.get(&or.id).is_none()) {
        rules.push(or.clone());
        marks.push(RuleDiff {
            status: Status::Removed,
            ..Default::default()
        });
    }
    (rules, marks)
}

/// The parts of a rule that differ between two versions of it. The order of its tags and of
/// the cases of its table means nothing, so it makes no difference either.
fn rule_change(old: &Rule, new: &Rule) -> Vec<&'static str> {
    fn tags(r: &Rule) -> Vec<&str> {
        let mut v: Vec<&str> = r.tags.iter().map(String::as_str).collect();
        v.sort_unstable();
        v
    }
    fn examples(r: &Rule) -> Vec<(Verdict, &str)> {
        r.examples
            .iter()
            .map(|e| (e.verdict, e.text.as_str()))
            .collect()
    }
    fn cases(r: &Rule) -> Vec<String> {
        let mut v: Vec<String> = r.cases.iter().map(ToString::to_string).collect();
        v.sort_unstable();
        v
    }
    [
        ("kind", old.kind != new.kind),
        ("targets", old.targets != new.targets),
        ("statement", old.text != new.text),
        ("tags", tags(old) != tags(new)),
        ("why", old.why != new.why),
        ("examples", examples(old) != examples(new)),
        ("cases", cases(old) != cases(new)),
    ]
    .into_iter()
    .filter_map(|(what, differs)| differs.then_some(what))
    .collect()
}

/// The lifecycles of both versions, matched by field: the new ones, then the removed ones.
fn lifecycle_changes(old: &Rules, new: &Rules) -> (Vec<Lifecycle>, Vec<RuleDiff>) {
    let same_field =
        |a: &Lifecycle, b: &Lifecycle| (&a.entity, &a.field) == (&b.entity, &b.field);
    let mut marks: Vec<RuleDiff> = new
        .lifecycles
        .iter()
        .map(|nl| {
            let Some(ol) = old.lifecycles.iter().find(|ol| same_field(ol, nl)) else {
                return RuleDiff {
                    status: Status::Added,
                    ..Default::default()
                };
            };
            let (was, now) = (arrows(ol), arrows(nl));
            let came = now.iter().filter(|a| !was.contains(a));
            let went = was.iter().filter(|a| !now.contains(a));
            let what: Vec<String> = came
                .map(|a| format!("+{a}"))
                .chain(went.map(|a| format!("−{a}")))
                .collect();
            if what.is_empty() {
                return RuleDiff::default();
            }
            RuleDiff {
                status: Status::Changed,
                note: Some(what.join(", ")),
                was: None,
            }
        })
        .collect();
    let mut lifecycles = new.lifecycles.clone();
    let gone = |ol: &&Lifecycle| !new.lifecycles.iter().any(|nl| same_field(ol, nl));
    for ol in old.lifecycles.iter().filter(gone) {
        lifecycles.push(ol.clone());
        marks.push(RuleDiff {
            status: Status::Removed,
            ..Default::default()
        });
    }
    (lifecycles, marks)
}

/// Every arrow of a lifecycle as text: `[*] → pending`, `pending → paid (when captured)`.
fn arrows(l: &Lifecycle) -> Vec<String> {
    let starts = l.initial.iter().map(|s| format!("[*] → {s}"));
    let ends = l.ends.iter().map(|s| format!("{s} → [*]"));
    let between = l.transitions.iter().map(|t| {
        if t.label.is_empty() {
            format!("{} → {}", t.from, t.to)
        } else {
            format!("{} → {} ({})", t.from, t.to, t.label)
        }
    });
    starts.chain(between).chain(ends).collect()
}

/// Per rule id: the entities the rule names, as a target or in its statement.
fn named(d: &Diagram) -> HashMap<&str, Vec<&str>> {
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    for (e, reaching) in rules::index(d).of_entity.iter().enumerate() {
        for &(r, via) in reaching {
            if matches!(via, Via::Anchor | Via::Target | Via::Mention) {
                out.entry(d.rules.rules[r].id.as_str())
                    .or_default()
                    .push(d.entities[e].id.as_str());
            }
        }
    }
    out
}

/// Notes for an entity that came under `target` (a tag or a group) or left it: the rules of
/// `d` that are about it.
fn reach_notes(d: &Diagram, target: &Target, came: bool) -> Vec<String> {
    let verb = if came {
        "now applies"
    } else {
        "no longer applies"
    };
    d.rules
        .rules
        .iter()
        .filter(|r| r.targets.contains(target))
        .map(|r| format!("rule {verb}: {} ({target})", r.id))
        .collect()
}

/// The explicit group of each entity id (the first group listing it, as in grouping).
fn group_names(d: &Diagram) -> HashMap<&str, &str> {
    let mut m = HashMap::new();
    for g in &d.groups {
        for id in &g.members {
            m.entry(id.as_str()).or_insert(g.name.as_str());
        }
    }
    m
}

fn remap(from: &Diagram, to: &Diagram, r: &Relationship) -> Relationship {
    let idx = |e: usize| {
        to.entity_index(&from.entities[e].id)
            .expect("merged has every entity")
    };
    Relationship {
        a: idx(r.a),
        b: idx(r.b),
        ..r.clone()
    }
}

/// New attributes in order, each removed one inserted after its old predecessor.
fn merge_attributes(old: &[Attribute], new: &[Attribute]) -> (Vec<Attribute>, Vec<AttrDiff>) {
    let mut out: Vec<(Attribute, AttrDiff)> = new
        .iter()
        .map(|na| {
            let d = match old.iter().find(|oa| oa.name == na.name) {
                None => AttrDiff {
                    status: Status::Added,
                    old: None,
                },
                Some(oa) if oa == na => AttrDiff::default(),
                Some(oa) => AttrDiff {
                    status: Status::Changed,
                    old: Some(oa.clone()),
                },
            };
            (na.clone(), d)
        })
        .collect();
    let mut anchor = 0;
    for oa in old {
        let kept = new.iter().any(|na| na.name == oa.name);
        if kept {
            anchor = out
                .iter()
                .position(|(a, d)| a.name == oa.name && d.status != Status::Removed)
                .unwrap()
                + 1;
        } else {
            out.insert(
                anchor,
                (
                    oa.clone(),
                    AttrDiff {
                        status: Status::Removed,
                        old: None,
                    },
                ),
            );
            anchor += 1;
        }
    }
    out.into_iter().unzip()
}

fn attr_change(old: &Attribute, new: &Attribute) -> String {
    let mut parts = Vec::new();
    if old.ty != new.ty {
        parts.push(format!("type {} → {}", old.ty, new.ty));
    }
    if old.keys != new.keys {
        parts.push(format!(
            "keys {} → {}",
            keys_or_none(old),
            keys_or_none(new)
        ));
    }
    if old.comment != new.comment {
        parts.push("comment".to_owned());
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

fn keys_or_none(a: &Attribute) -> String {
    if a.keys.is_empty() {
        "none".to_owned()
    } else {
        a.keys.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::parse;

    fn run(old: &str, new: &str) -> DiffResult {
        diff(&parse(old), &parse(new))
    }

    fn status_of(r: &DiffResult, id: &str) -> Status {
        r.marks.entities[r.merged.entity_index(id).unwrap()].status
    }

    const BASE: &str = "erDiagram
%% group Sales: CUSTOMER, ORDER
CUSTOMER ||--o{ ORDER : places
ORDER }o--|| PRODUCT : refers
CUSTOMER {
  string id PK
  string name
  string email
}
";

    #[test]
    fn identical_versions_have_no_difference() {
        let r = run(BASE, BASE);
        assert!(r.marks.is_identical());
        assert_eq!(r.merged.entities.len(), 3);
    }

    #[test]
    fn reordering_and_whitespace_are_not_differences() {
        let reordered = "erDiagram
    CUSTOMER {
        string id   PK
        string name
        string email
    }

    ORDER }o--|| PRODUCT : refers
    CUSTOMER ||--o{ ORDER : places
    %% group Sales: CUSTOMER, ORDER
";
        assert!(run(BASE, reordered).marks.is_identical());
    }

    #[test]
    fn reversed_relationship_is_the_same_relationship() {
        let reversed = BASE.replace(
            "CUSTOMER ||--o{ ORDER : places",
            "ORDER }o--|| CUSTOMER : places",
        );
        assert!(run(BASE, &reversed).marks.is_identical());
    }

    #[test]
    fn added_and_removed_entities() {
        let new = BASE.replace(
            "ORDER }o--|| PRODUCT : refers",
            "ORDER }o--|| ITEM : refers",
        );
        let r = run(BASE, &new);
        assert_eq!(status_of(&r, "ITEM"), Status::Added);
        assert_eq!(status_of(&r, "PRODUCT"), Status::Removed);
        assert_eq!(status_of(&r, "CUSTOMER"), Status::Same);
        let statuses: Vec<Status> = r.marks.relationships.iter().map(|d| d.status).collect();
        assert_eq!(statuses, [Status::Same, Status::Added, Status::Removed]);
        // The removed relationship still points at the (removed) entity in the merged diagram.
        let removed = &r.merged.relationships[2];
        assert_eq!(r.merged.entities[removed.b].id, "PRODUCT");
        assert_eq!(
            r.marks.entity_counts(),
            Counts {
                added: 1,
                removed: 1,
                changed: 0
            }
        );
    }

    #[test]
    fn attribute_changes_keep_old_values_and_order() {
        let new = BASE
            .replace("string id PK", "int id PK")
            .replace("  string name\n", "")
            .replace("string email", "string email UK");
        let new = new.replace("string email UK\n", "string email UK\n  date born\n");
        let r = run(BASE, &new);
        let c = r.merged.entity_index("CUSTOMER").unwrap();
        let names: Vec<&str> = r.merged.entities[c]
            .attributes
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["id", "name", "email", "born"],
            "removed field stays where it was"
        );
        let d = &r.marks.entities[c];
        let st: Vec<Status> = d.attrs.iter().map(|a| a.status).collect();
        assert_eq!(
            st,
            [
                Status::Changed,
                Status::Removed,
                Status::Changed,
                Status::Added
            ]
        );
        assert_eq!(d.status, Status::Changed);
        let id = &r.merged.entities[c].attributes[0];
        assert_eq!(type_text(id, Some(&d.attrs[0])), "string → int");
        assert_eq!(keys_text(id, Some(&d.attrs[0])), "PK");
        let email = &r.merged.entities[c].attributes[2];
        assert_eq!(keys_text(email, Some(&d.attrs[2])), "none → UK");
        assert!(
            d.notes
                .iter()
                .any(|n| n == "field changed: id (type string → int)"),
            "{:?}",
            d.notes
        );
    }

    #[test]
    fn relationship_cardinality_change() {
        let new = BASE.replace("CUSTOMER ||--o{ ORDER", "CUSTOMER ||..|{ ORDER");
        let r = run(BASE, &new);
        let d = &r.marks.relationships[0];
        assert_eq!(d.status, Status::Changed);
        assert_eq!(
            d.note.as_deref(),
            Some("1 : 0..* → 1 : 1..*, identifying → non-identifying")
        );
    }

    #[test]
    fn group_move_label_and_description_mark_entity_changed() {
        let new = BASE
            .replace(
                "%% group Sales: CUSTOMER, ORDER",
                "%% group Sales: ORDER\n%% group People: CUSTOMER\n%% describe ORDER: New.",
            )
            .replace("ORDER }o--|| PRODUCT", "ORDER }o--|| p[\"Product\"]")
            .replace("PRODUCT : refers", "p : refers");
        let r = run(BASE, &new);
        let notes = |id: &str| {
            r.marks.entities[r.merged.entity_index(id).unwrap()]
                .notes
                .clone()
        };
        assert_eq!(notes("CUSTOMER"), ["group: Sales → People"]);
        assert_eq!(notes("ORDER"), ["description added"]);
        assert_eq!(
            status_of(&r, "PRODUCT"),
            Status::Removed,
            "renamed id is removed + added"
        );
        assert_eq!(status_of(&r, "p"), Status::Added);
    }

    #[test]
    fn tag_changes_are_noted_and_all_tags_kept() {
        let old = "erDiagram\n%% describe A: #x #y Text.\nA { int id }\n";
        let new = "erDiagram\n%% describe A: #y #z Text.\nA { int id }\n";
        let r = run(old, new);
        assert_eq!(r.marks.entities[0].notes, ["tags: +#z −#x"]);
        assert_eq!(r.merged.tags, ["y", "z", "x"]);
        assert!(
            run(old, &old.replace("#x #y", "#y #x"))
                .marks
                .is_identical(),
            "order is not a change"
        );
    }

    #[test]
    fn removed_entities_stay_in_their_old_group() {
        let old =
            "erDiagram\n%% group Gone: A, B\n%% group Kept: C\nA ||--o{ B : x\nB ||--o{ C : y\n";
        let new = "erDiagram\n%% group Kept: C\nC { int id }\n";
        let r = run(old, new);
        let groups: Vec<(&str, Vec<&str>)> = r
            .merged
            .groups
            .iter()
            .map(|g| {
                (
                    g.name.as_str(),
                    g.members.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(groups, [("Kept", vec!["C"]), ("Gone", vec!["A", "B"])]);
        assert_eq!(
            r.marks.relationship_counts(),
            Counts {
                added: 0,
                removed: 2,
                changed: 0
            }
        );
    }

    #[test]
    fn empty_old_side_means_everything_added() {
        let r = diff(&Diagram::default(), &parse(BASE));
        assert_eq!(
            r.marks.entity_counts(),
            Counts {
                added: 3,
                removed: 0,
                changed: 0
            }
        );
        assert_eq!(r.marks.entity_counts().badge(), "+3");
    }

    const RULED: &str = "erDiagram
%% describe A: #core The main thing.
%% group Main: A
A ||--o{ B : x
A {
  int id PK
  text name
  text status
}
%% rule name_set invariant on A.name: #draft Every `A` has a name.
%% rule name_set why: Lists show it.
%% rule core_kept transition on #core: A core entity is never deleted.
%% rule all_ids definition: An id is a whole number.
%% lifecycle A.status: [*] --> draft --> final
";

    fn notes(r: &DiffResult, id: &str) -> Vec<String> {
        r.marks.entities[r.merged.entity_index(id).unwrap()]
            .notes
            .clone()
    }

    fn rule_statuses(r: &DiffResult) -> Vec<(&str, Status)> {
        let rules = r.merged.rules.rules.iter().zip(&r.marks.rules);
        rules.map(|(x, m)| (x.id.as_str(), m.status)).collect()
    }

    #[test]
    fn rules_match_by_id_and_moving_their_lines_is_no_difference() {
        let moved = "erDiagram
%% rule all_ids definition: An id is a whole number.
%% lifecycle A.status: draft --> final
%% lifecycle A.status: [*] --> draft
%% rule core_kept transition on #core: A core entity is never deleted.
%% rule name_set invariant on A.name: #draft Every `A` has a name.
%% rule name_set why: Lists show it.
%% describe A: #core The main thing.
%% group Main: A
A ||--o{ B : x
A {
  int id PK
  text name
  text status
}
";
        let r = run(RULED, moved);
        assert!(r.marks.is_identical(), "{:?}", r.marks);
        assert!(r.marks.findings.is_empty(), "{:?}", r.marks.findings);
        assert_eq!(r.merged.rules.rules.len(), 3);
        assert_eq!(r.merged.rules.lifecycles.len(), 1);
    }

    #[test]
    fn a_changed_rule_is_a_difference_and_marks_the_entities_it_names() {
        let new = RULED
            .replace("Every `A` has a name.", "Every `A` has a name, like `B`.")
            .replace("Lists show it.", "Lists and exports show it.");
        let r = run(RULED, &new);
        assert_eq!(
            rule_statuses(&r),
            [
                ("name_set", Status::Changed),
                ("core_kept", Status::Same),
                ("all_ids", Status::Same)
            ]
        );
        let mark = &r.marks.rules[0];
        assert_eq!(mark.note.as_deref(), Some("statement, why"));
        assert_eq!(mark.was.as_deref(), Some("Every `A` has a name."));
        // The entity it is filed on, and the one its statement now mentions.
        assert_eq!(notes(&r, "A"), ["rule changed: name_set (statement, why)"]);
        assert_eq!(notes(&r, "B"), ["rule changed: name_set (statement, why)"]);
        assert_eq!(status_of(&r, "B"), Status::Changed);
        assert_eq!(r.marks.rule_counts().badge(), "~1");
        assert!(!r.marks.is_identical());
        assert!(r.marks.entities.iter().all(|e| e.attrs.iter().all(|a| !a.status.differs())));
    }

    #[test]
    fn added_and_removed_rules_and_rules_about_a_tag_or_the_whole_model() {
        let gone = "%% rule name_set invariant on A.name: #draft Every `A` has a name.\n%% rule name_set why: Lists show it.\n";
        let new = RULED
            .replace(gone, "")
            .replace("is never deleted.", "is never deleted, only archived.")
            .replace("a whole number.", "a positive whole number.")
            + "%% rule bee_named invariant on B: Every `B` has a name.\n";
        let r = run(RULED, &new);
        assert_eq!(
            rule_statuses(&r),
            [
                ("core_kept", Status::Changed),
                ("all_ids", Status::Changed),
                ("bee_named", Status::Added),
                ("name_set", Status::Removed)
            ]
        );
        // `A` carries #core, but a rule about a tag is not noted on every entity carrying it.
        assert_eq!(notes(&r, "A"), ["rule removed: name_set"]);
        assert_eq!(notes(&r, "B"), ["rule added: bee_named"]);
        assert_eq!(r.marks.rule_counts().badge(), "+1 −1 ~2");
        // Only rules about the model or a tag differ: no entity does, the versions still do.
        let r = run(RULED, &RULED.replace("a whole number.", "a positive whole number."));
        assert!(r.marks.entity_counts().is_empty() && !r.marks.is_identical());
    }

    #[test]
    fn the_order_of_tags_and_of_cases_is_no_difference() {
        let table = "erDiagram
A {
  int points
  text tier
}
%% rule tier_of decision on A.tier, A.points: #draft #untraced The tier follows from the points.
%% rule tier_of case: points<10 => tier=low
%% rule tier_of case: points>=10 => tier=high
";
        let swapped = table
            .replace("#draft #untraced", "#untraced #draft")
            .replace("%% rule tier_of case: points<10 => tier=low\n", "")
            + "%% rule tier_of case: points<10 => tier=low\n";
        assert!(run(table, &swapped).marks.is_identical());
        let r = run(table, &table.replace("tier=high", "tier=top"));
        assert_eq!(r.marks.rules[0].note.as_deref(), Some("cases"));
        assert_eq!(r.marks.rules[0].was, None, "the statement is the same");
        assert_eq!(notes(&r, "A"), ["rule changed: tier_of (cases)"]);
        let r = run(table, &table.replace("decision on A.tier, A.points", "decision on A.points, A.tier"));
        assert_eq!(r.marks.rules[0].note.as_deref(), Some("targets"), "the first target is where a rule is filed");
    }

    #[test]
    fn lifecycles_match_by_field_and_say_which_transitions_came_and_went() {
        let longer = RULED.replace("draft --> final", "draft --> review --> final");
        let r = run(RULED, &longer);
        let what = "+draft → review, +review → final, −draft → final";
        assert_eq!(r.marks.lifecycles[0].status, Status::Changed);
        assert_eq!(r.marks.lifecycles[0].note.as_deref(), Some(what));
        assert_eq!(notes(&r, "A"), [format!("lifecycle changed: status ({what})")]);
        assert_eq!(r.marks.lifecycle_counts().badge(), "~1");
        // The lifecycle of another field is another lifecycle.
        let r = run(RULED, &RULED.replace("lifecycle A.status", "lifecycle A.name"));
        let fields: Vec<(&str, Status)> = r
            .merged
            .rules
            .lifecycles
            .iter()
            .zip(&r.marks.lifecycles)
            .map(|(l, m)| (l.field.as_str(), m.status))
            .collect();
        assert_eq!(fields, [("name", Status::Added), ("status", Status::Removed)]);
        assert_eq!(notes(&r, "A"), ["lifecycle added: name", "lifecycle removed: status"]);
    }

    #[test]
    fn findings_are_those_of_the_new_version() {
        let found = |r: &DiffResult| -> Vec<(&'static str, usize, Option<String>)> {
            let all = r.marks.findings.iter();
            all.map(|f| (f.code.name(), f.line, f.entity.clone())).collect()
        };
        let broken = RULED.replace("on A.name", "on A.nam");
        let r = run(&broken, RULED);
        assert!(r.marks.findings.is_empty(), "what was wrong before is history");
        assert_eq!(rule_statuses(&r)[0], ("name_set", Status::Changed));
        let r = run(RULED, &broken);
        assert_eq!(found(&r), [("unknown-field", 9, Some("A".to_owned()))]);
        // A field that a rule names goes away: no rule changed, but the new version has an
        // issue. The merged diagram still has the field, so checking it would find nothing.
        let r = run(RULED, &RULED.replace("  text name\n", ""));
        assert!(r.marks.rule_counts().is_empty());
        assert_eq!(found(&r), [("unknown-field", 8, Some("A".to_owned()))]);
        assert!(rules::check(&r.merged).is_empty());
    }

    #[test]
    fn a_tag_or_group_that_comes_or_goes_says_which_rules_follow() {
        let owned = "%% rule main_owned access on group Main: Only owners change it.\n";
        let old = format!("{RULED}{owned}");
        let new = old
            .replace(
                "%% describe A: #core The main thing.",
                "%% describe A: The main thing.\n%% describe B: #core Also important.",
            )
            .replace("%% group Main: A", "%% group Main: B");
        let r = run(&old, &new);
        assert_eq!(
            notes(&r, "A"),
            [
                "tags: −#core",
                "rule no longer applies: core_kept (#core)",
                "group: Main → none",
                "rule no longer applies: main_owned (group Main)"
            ]
        );
        assert_eq!(
            notes(&r, "B"),
            [
                "description added",
                "tags: +#core",
                "rule now applies: core_kept (#core)",
                "group: none → Main",
                "rule now applies: main_owned (group Main)"
            ]
        );
        assert!(r.marks.rule_counts().is_empty(), "the rules themselves are the same");
    }

    #[test]
    fn a_side_without_rules_and_a_duplicate_id_are_no_problem() {
        let r = diff(&Diagram::default(), &parse(RULED));
        assert_eq!(r.marks.rule_counts().badge(), "+3");
        assert_eq!(r.marks.lifecycle_counts().badge(), "+1");
        let r = diff(&parse(RULED), &Diagram::default());
        assert_eq!(r.marks.rule_counts().badge(), "−3");
        assert_eq!(r.marks.lifecycle_counts().badge(), "−1");
        assert!(r.marks.findings.is_empty());
        assert_eq!(r.merged.rules.rules.len(), 3, "removed rules stay to be looked at");
        // A second rule with an id is a finding, not a rule: it takes no part in the comparison.
        let twice = format!("{RULED}%% rule all_ids definition: Said again.\n");
        let r = run(RULED, &twice);
        assert!(r.marks.is_identical());
        let codes: Vec<&str> = r.marks.findings.iter().map(|f| f.code.name()).collect();
        assert_eq!(codes, ["duplicate-rule"]);
    }
}
