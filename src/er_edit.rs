//! Edits to an ER diagram, as exact line changes ([`Change`]): every function re-scans the current
//! text (see [`crate::mermaid::scan`]), checks the lines it is about to replace, and touches no
//! other line.

use std::collections::BTreeSet;
use std::ops::Range;

use crate::mermaid::{Item, Scanned, er_blocks, find_label_colon, scan, split_tags};
use crate::model::{Attribute, Cardinality, Diagram};
use crate::roadmap_edit::{Change, apply, indent};
use crate::rules::{Directive, Kind, Rule, Target, Verdict};

/// The text as lines, its scanned items and its ER blocks.
struct Doc<'a> {
    lines: Vec<&'a str>,
    items: Vec<Scanned>,
    blocks: Vec<Range<usize>>,
}

impl<'a> Doc<'a> {
    fn new(text: &'a str) -> Self {
        Doc { lines: text.lines().collect(), items: scan(text), blocks: er_blocks(text) }
    }

    /// The block holding `line` (the last block when none does).
    fn block_of(&self, line: usize) -> &Range<usize> {
        let last = self.blocks.last().expect("at least one block");
        self.blocks.iter().find(|b| b.contains(&line)).unwrap_or(last)
    }

    /// Where a line goes at the end of `block`: before its trailing blank lines.
    fn block_end(&self, block: &Range<usize>) -> usize {
        let mut end = block.end.min(self.lines.len());
        while end > block.start && self.lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        end
    }

    /// The indentation for a new line inserted at `at` without a better anchor: that of the
    /// previous non-blank line, one level deeper after the `erDiagram` line.
    fn indent_at(&self, at: usize) -> String {
        match (0..at).rev().find(|&i| !self.lines[i].trim().is_empty()) {
            Some(i) if self.lines[i].trim_start().starts_with("erDiagram") => {
                format!("{}    ", indent(self.lines[i]))
            }
            Some(i) => indent(self.lines[i]).to_owned(),
            None => "    ".to_owned(),
        }
    }

    /// The line of the first item that names entity `id` (declares it or uses it).
    fn first_mention(&self, id: &str) -> Option<usize> {
        self.items.iter().find(|s| names(&s.item).contains(&id)).map(|s| s.line)
    }

    /// The `index`-th relationship: (line, a token, b token), checked to still join `a` and `b`.
    fn relationship(&self, index: usize, a: &str, b: &str) -> Result<(usize, String, String), String> {
        let found = self.items.iter().filter_map(|s| match &s.item {
            Item::Rel { a, b, a_tok, b_tok, .. } => Some((s.line, a, b, a_tok, b_tok)),
            _ => None,
        });
        match found.clone().nth(index) {
            Some((line, ra, rb, at, bt)) if ra == a && rb == b => Ok((line, at.clone(), bt.clone())),
            Some((line, ..)) => Err(changed(line)),
            None => Err("the relationship is no longer in the file".to_owned()),
        }
    }
}

/// Whether a line ends an entity block.
fn is_close(item: &Item) -> bool {
    matches!(item, Item::Close | Item::Field { closes: true, .. } | Item::BadClose(_))
}

fn changed(line: usize) -> String {
    format!("the file changed on line {}", line + 1)
}

/// The entities a line declares or uses (field, describe and group lines name none: they do not
/// make an entity exist).
fn names(item: &Item) -> Vec<&str> {
    match item {
        Item::Header { id, .. } | Item::Bare { id, .. } => vec![id],
        Item::Rel { a, b, .. } => vec![a, b],
        _ => Vec::new(),
    }
}

fn named(text: &str) -> BTreeSet<String> {
    scan(text).iter().flat_map(|s| names(&s.item).into_iter().map(str::to_owned).collect::<Vec<_>>()).collect()
}

/// Whether `id` can be written as is (otherwise it is quoted).
fn is_bare_id(id: &str) -> bool {
    let mut cs = id.chars();
    cs.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && cs.all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// An entity reference for a new line: the id, quoted when it needs it.
fn id_token(id: &str) -> String {
    if is_bare_id(id) { id.to_owned() } else { format!("\"{id}\"") }
}

/// A bare declaration of `id` at the end of the last block.
fn append_bare(text: &str, id: &str) -> Change {
    let doc = Doc::new(text);
    let at = doc.block_end(doc.blocks.last().expect("a block"));
    Change::insert(at, format!("{}{}", doc.indent_at(at), id_token(id)))
}

/// After `before` became `after`: for each of `ids` that `before` named and `after` no longer
/// does, a bare declaration, so the entity (and its description and group) stays.
fn keep_named(before: &str, after: &str, ids: &[&str]) -> Result<Change, String> {
    let had = named(before);
    let mut text = after.to_owned();
    let mut all = Change::default();
    for id in ids {
        if had.contains(*id) && !named(&text).contains(*id) {
            let c = append_bare(&text, id);
            text = apply(&text, &c)?;
            all = all.then(c);
        }
    }
    Ok(all)
}

/// The cardinality symbol on the left (`left`) or right end of a relationship.
pub fn card_symbols(card: Cardinality, left: bool) -> &'static str {
    use Cardinality::*;
    match (card, left) {
        (ExactlyOne, _) => "||",
        (ZeroOrOne, true) => "|o",
        (ZeroOrOne, false) => "o|",
        (ZeroOrMany, true) => "}o",
        (ZeroOrMany, false) => "o{",
        (OneOrMany, true) => "}|",
        (OneOrMany, false) => "|{",
    }
}

/// What a relationship says, apart from its ends.
#[derive(Clone, Debug, PartialEq)]
pub struct RelSpec {
    pub card_a: Cardinality,
    pub card_b: Cardinality,
    pub identifying: bool,
    pub label: String,
}

fn check_label(label: &str) -> Result<&str, String> {
    let label = label.trim();
    if label.contains(['"', '\n']) {
        return Err("a label cannot contain `\"`".to_owned());
    }
    Ok(label)
}

fn rel_text(ind: &str, a_tok: &str, b_tok: &str, spec: &RelSpec) -> Result<String, String> {
    let sep = if spec.identifying { "--" } else { ".." };
    Ok(format!(
        "{ind}{a_tok} {}{sep}{} {b_tok} : \"{}\"",
        card_symbols(spec.card_a, true),
        card_symbols(spec.card_b, false),
        check_label(&spec.label)?
    ))
}

/// A new relationship line, next to the relationships of `a` (else `b`), else in the block where
/// `a` is first named, else at the end of the diagram.
pub fn add_relationship(text: &str, a: &str, b: &str, spec: &RelSpec) -> Result<Change, String> {
    let doc = Doc::new(text);
    let last_rel_of = |id: &str| {
        doc.items.iter().rev().find_map(|s| match &s.item {
            Item::Rel { a, b, .. } if a == id || b == id => Some(s.line),
            _ => None,
        })
    };
    let in_block = || {
        let block = doc.block_of(doc.first_mention(a)?);
        doc.items.iter().rev().find_map(|s| {
            (matches!(s.item, Item::Rel { .. }) && block.contains(&s.line)).then_some(s.line)
        })
    };
    let (at, ind) = match last_rel_of(a).or_else(|| last_rel_of(b)).or_else(in_block) {
        Some(l) => (l + 1, indent(doc.lines[l]).to_owned()),
        None => {
            let block = doc.first_mention(a).map_or_else(|| doc.blocks.last().expect("a block").clone(), |l| doc.block_of(l).clone());
            let at = doc.block_end(&block);
            (at, doc.indent_at(at))
        }
    };
    Ok(Change::insert(at, rel_text(&ind, &id_token(a), &id_token(b), spec)?))
}

/// Rewrites the `index`-th relationship (which must join `a` and `b` and still say `old`),
/// keeping its entity references as written.
pub fn set_relationship(text: &str, index: usize, a: &str, b: &str, old: &RelSpec, spec: &RelSpec) -> Result<Change, String> {
    let doc = Doc::new(text);
    let (line, a_tok, b_tok) = doc.relationship(index, a, b)?;
    let says = doc.items.iter().find(|s| s.line == line).and_then(|s| match &s.item {
        Item::Rel { card_a, card_b, identifying, label, .. } => {
            Some(RelSpec { card_a: *card_a, card_b: *card_b, identifying: *identifying, label: label.clone() })
        }
        _ => None,
    });
    if says.as_ref() != Some(old) {
        return Err(changed(line));
    }
    let old = doc.lines[line];
    Ok(Change::replace(line, old, rel_text(indent(old), &a_tok, &b_tok, spec)?))
}

/// Deletes the `index`-th relationship (which must join `a` and `b`); an end named nowhere else
/// stays, as a bare declaration.
pub fn remove_relationship(text: &str, index: usize, a: &str, b: &str) -> Result<Change, String> {
    let doc = Doc::new(text);
    let (line, ..) = doc.relationship(index, a, b)?;
    let c = Change::delete(line, doc.lines[line]);
    let after = apply(text, &c)?;
    Ok(c.then(keep_named(text, &after, &[a, b])?))
}

// ---- entities and descriptions ----------------------------------------------------------------

/// An id the app writes: a letter or `_`, then letters, digits, `_` or `-`.
pub fn check_id(id: &str) -> Result<(), String> {
    if is_bare_id(id) {
        Ok(())
    } else {
        Err(format!("`{id}` is not a valid name: use letters, digits, `_` and `-`, starting with a letter"))
    }
}

/// A new entity, declared on a line of its own at the end of the diagram.
pub fn add_entity(text: &str, id: &str) -> Result<Change, String> {
    check_id(id)?;
    if named(text).contains(id) {
        return Err(format!("`{id}` already exists"));
    }
    Ok(append_bare(text, id))
}

/// An entity reference token with its id replaced, keeping an alias or class: `A["x"]` → `Z["x"]`.
fn retoken(tok: &str, new: &str) -> String {
    if tok.starts_with('"') {
        return id_token(new);
    }
    let end = [tok.find('['), tok.find(":::")].into_iter().flatten().min().unwrap_or(tok.len());
    format!("{}{}", id_token(new), &tok[end..])
}

/// The byte ranges of the whitespace-separated tokens of `s` (quotes keep spaces inside), as
/// [`crate::mermaid::tokenize`] splits them.
fn token_spans(s: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        if c.is_whitespace() && !quoted {
            if let Some(st) = start.take() {
                spans.push(st..i);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        spans.push(st..s.len());
    }
    spans
}

/// A relationship line with the ends that are `old` renamed to `new`.
fn rename_in_rel(line: &str, old: &str, new: &str) -> String {
    let lhs_end = find_label_colon(line).unwrap_or(line.len());
    let spans = token_spans(&line[..lhs_end]);
    let (Some(first), Some(last)) = (spans.first().cloned(), spans.last().cloned()) else {
        return line.to_owned();
    };
    let mut out = line.to_owned();
    for span in [last, first] {
        let tok = &line[span.clone()];
        if crate::mermaid::parse_entity_ref(tok).is_some_and(|(id, _)| id == old) {
            out.replace_range(span, &retoken(tok, new));
        }
    }
    out
}

/// A group line with its members rewritten.
fn group_line(line: &str, members: &[String]) -> String {
    let head = &line[..line.find(':').unwrap_or(line.len())];
    let list: Vec<String> = members.iter().map(|m| id_token(m)).collect();
    format!("{head}: {}", list.join(", "))
}

fn describe_line(ind: &str, id: &str, text: &str) -> String {
    if text.is_empty() {
        format!("{ind}%% describe {}:", id_token(id))
    } else {
        format!("{ind}%% describe {}: {text}", id_token(id))
    }
}

/// A rename that the rule lines have to follow.
enum Renamed<'a> {
    Entity { old: &'a str, new: &'a str },
    Field { entity: &'a str, old: &'a str, new: &'a str },
}

/// A reference in a rule line (a target, or what a mention says between its backticks) with the
/// renamed element rewritten. `None` when it does not name that element.
fn renamed_ref(tok: &str, d: &Diagram, r: &Renamed) -> Option<String> {
    let (path, value) = match tok.split_once('=') {
        Some((path, value)) => (path, format!("={value}")),
        None => (tok, String::new()),
    };
    match (crate::rules::entity_or_field(path, d), r) {
        (Target::Entity(e), Renamed::Entity { old, new }) if e == *old => Some(format!("{}{value}", id_token(new))),
        (Target::Field(e, f), Renamed::Entity { old, new }) if e == *old => Some(format!("{}.{f}{value}", id_token(new))),
        (Target::Field(e, f), Renamed::Field { entity, old, new }) if e == *entity && f == *old => {
            // Everything before the field stays as written: the entity may be quoted.
            Some(format!("{}{new}{value}", &path[..path.len() - old.len()]))
        }
        _ => None,
    }
}

/// The rule lines with every target and mention of the renamed element rewritten. Statements are
/// otherwise left alone: only what stands in an `on` list or between backticks is a reference.
fn rename_in_rules(doc: &Doc, text: &str, r: &Renamed) -> Change {
    if !doc.items.iter().any(|s| matches!(s.item, Item::Rule(_))) {
        return Change::default();
    }
    let d = crate::mermaid::parse(text);
    let mut c = Change::default();
    for s in &doc.items {
        let (Item::Rule(dir), Some(&line)) = (&s.item, doc.lines.get(s.line)) else { continue };
        if !dir.is_rule_line() {
            continue;
        }
        // The names of a decision table, in its cases and in its evaluated examples.
        let table = match dir {
            Directive::Case { id, .. } | Directive::Example { id, verdict: Verdict::Example, .. } => {
                d.rules.get(id).filter(|rule| rule.kind == Kind::Decision)
            }
            _ => None,
        };
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        let mut edit = |span: Range<usize>, new: Option<String>| edits.extend(new.map(|n| (span, n)));
        match table {
            Some(rule) => {
                for span in crate::decision::name_spans(line) {
                    edit(span.clone(), renamed_name(&line[span], &d, rule, r));
                }
            }
            None => {
                for span in crate::rules::mention_spans(line).into_iter().chain(crate::rules::target_spans(line)) {
                    edit(span.clone(), renamed_ref(&line[span], &d, r));
                }
            }
        }
        edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
        let mut out = line.to_owned();
        for (span, new) in edits {
            out.replace_range(span, &new);
        }
        c = c.then(Change::replace(s.line, line, out));
    }
    c
}

/// A name in a case of decision `rule` with the renamed element rewritten: `ENTITY.field`, or a
/// bare name that stands for the renamed field. A bare name that would become ambiguous is
/// written with its entity.
fn renamed_name(tok: &str, d: &Diagram, rule: &Rule, r: &Renamed) -> Option<String> {
    if tok.contains('.') || tok.starts_with('"') {
        return renamed_ref(tok, d, r);
    }
    let Renamed::Field { entity, old, new } = r else { return None };
    let e = d.entity_index(entity)?;
    let a = d.entities[e].attributes.iter().position(|a| a.name == *old)?;
    if tok != *old || crate::decision::bound(d, rule, tok) != crate::decision::Bound::Field(e, a) {
        return None;
    }
    let has = |id: &str| d.entity_index(id).is_some_and(|o| d.entities[o].attributes.iter().any(|a| a.name == *new));
    let clash = rule.targets.iter().any(|t| match t {
        Target::Field(other, field) => other != entity && field == new,
        Target::Entity(other) => other != entity && has(other),
        _ => false,
    });
    Some(if clash { format!("{}.{new}", id_token(entity)) } else { (*new).to_owned() })
}

/// Renames entity `old` to `new` on every line that names it: block headers, declarations,
/// relationship ends (aliases kept), describe and group lines, and the targets and mentions of
/// rule lines.
pub fn rename_entity(text: &str, old: &str, new: &str) -> Result<Change, String> {
    check_id(new)?;
    let all = named(text);
    if !all.contains(old) {
        return Err(format!("`{old}` is no longer in the file"));
    }
    if all.contains(new) {
        return Err(format!("`{new}` already exists"));
    }
    let doc = Doc::new(text);
    let mut c = Change::default();
    for s in &doc.items {
        // An unterminated block is reported on a line past the end.
        let Some(&line) = doc.lines.get(s.line) else { continue };
        let ind = indent(line);
        let body = line.trim_start();
        let rewritten = match &s.item {
            Item::Header { id, .. } if id == old => {
                let head_end = crate::mermaid::find_outside_quotes(body, '{').unwrap_or(body.len());
                let head = body[..head_end].trim_end();
                format!("{ind}{}{}", retoken(head, new), &body[head.len()..])
            }
            Item::Bare { id, .. } if id == old => format!("{ind}{}", retoken(body.trim_end(), new)),
            Item::Rel { a, b, .. } if a == old || b == old => rename_in_rel(line, old, new),
            Item::Describe { id, text } if id == old => describe_line(ind, new, text),
            Item::Group { members, .. } if members.iter().any(|m| m == old) => {
                let m: Vec<String> = members.iter().map(|m| if m == old { new.to_owned() } else { m.clone() }).collect();
                group_line(line, &m)
            }
            _ => continue,
        };
        c = c.then(Change::replace(s.line, line, rewritten));
    }
    Ok(c.then(rename_in_rules(&doc, text, &Renamed::Entity { old, new })))
}

/// Deletes entity `id`: its blocks, declarations, relationships, describe lines and group
/// memberships (a group left empty loses its line). Other entities named only by the removed
/// relationships stay, as bare declarations.
pub fn remove_entity(text: &str, id: &str) -> Result<Change, String> {
    if !named(text).contains(id) {
        return Err(format!("`{id}` is no longer in the file"));
    }
    let doc = Doc::new(text);
    // (line, new text or None to delete), in file order.
    let mut edits: Vec<(usize, Option<String>)> = Vec::new();
    let mut others: Vec<String> = Vec::new();
    // The block of `id` being deleted: the ER block it must end in.
    let mut in_block: Option<&Range<usize>> = None;
    for s in &doc.items {
        let Some(line) = doc.lines.get(s.line) else { continue };
        if let Some(block) = in_block {
            if !block.contains(&s.line) {
                in_block = None;
            } else if matches!(s.item, Item::Skip | Item::Bad(_) | Item::Field { .. } | Item::Close | Item::BadClose(_)) {
                edits.push((s.line, None));
                if is_close(&s.item) {
                    in_block = None;
                }
                continue;
            }
            // Directives inside the block are about whatever they name: handled below.
        }
        match &s.item {
            Item::Header { id: h, closes, .. } if h == id => {
                edits.push((s.line, None));
                if !closes {
                    in_block = Some(doc.block_of(s.line));
                }
            }
            Item::Bare { id: b, .. } if b == id => edits.push((s.line, None)),
            Item::Describe { id: d, .. } if d == id => edits.push((s.line, None)),
            Item::Rel { a, b, .. } if a == id || b == id => {
                edits.push((s.line, None));
                others.extend([a, b].into_iter().filter(|e| *e != id).cloned());
            }
            Item::Group { members, .. } if members.iter().any(|m| m == id) => {
                let rest: Vec<String> = members.iter().filter(|m| *m != id).cloned().collect();
                edits.push((s.line, (!rest.is_empty()).then(|| group_line(line, &rest))));
            }
            _ => {}
        }
    }
    let mut c = Change::default();
    for (l, new) in edits.into_iter().rev() {
        c = c.then(match new {
            Some(n) => Change::replace(l, doc.lines[l], n),
            None => Change::delete(l, doc.lines[l]),
        });
    }
    let after = apply(text, &c)?;
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    Ok(c.then(keep_named(text, &after, &others)?))
}

/// Replaces the describe lines of `id`: one line per non-empty line of `description`, the tags
/// on the first. Empty tags and description remove the lines.
pub fn set_description(text: &str, id: &str, tags: &[String], description: &str) -> Result<Change, String> {
    for t in tags {
        if split_tags(&format!("#{t}")) != (vec![t.clone()], String::new()) {
            return Err(format!("`{t}` is not a tag: use letters, digits, `_` and `-`"));
        }
    }
    let mut paras: Vec<String> = description.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect();
    if !tags.is_empty() {
        let tags: Vec<String> = tags.iter().map(|t| format!("#{t}")).collect();
        let first = paras.first().map(|p| format!(" {p}")).unwrap_or_default();
        let line = format!("{}{first}", tags.join(" "));
        match paras.first_mut() {
            Some(p) => *p = line,
            None => paras.push(line),
        }
    }
    let doc = Doc::new(text);
    let olds: Vec<usize> = doc
        .items
        .iter()
        .filter(|s| matches!(&s.item, Item::Describe { id: d, .. } if d == id))
        .map(|s| s.line)
        .collect();
    let mut c = Change::default();
    let (at, ind) = match olds.first() {
        Some(&first) => {
            for &l in olds[1..].iter().rev() {
                c = c.then(Change::delete(l, doc.lines[l]));
            }
            c = c.then(Change::delete(first, doc.lines[first]));
            (first, indent(doc.lines[first]).to_owned())
        }
        None if paras.is_empty() => return Ok(c),
        None => {
            let Some(mention) = doc.first_mention(id) else {
                return Err(format!("`{id}` is no longer in the file"));
            };
            let block = doc.block_of(mention).clone();
            let in_block = |pred: fn(&Item) -> bool| {
                doc.items.iter().rev().find(|s| block.contains(&s.line) && pred(&s.item)).map(|s| s.line)
            };
            let anchor = in_block(|i| matches!(i, Item::Describe { .. }))
                .or_else(|| in_block(|i| matches!(i, Item::Group { .. })));
            match anchor {
                Some(l) => (l + 1, indent(doc.lines[l]).to_owned()),
                None => {
                    let erd = in_block(|i| matches!(i, Item::Erd)).map_or(block.start, |l| l + 1);
                    (erd, doc.indent_at(erd))
                }
            }
        }
    };
    for (k, p) in paras.iter().enumerate() {
        c = c.then(Change::insert(at + k, describe_line(&ind, id, p)));
    }
    Ok(c)
}

// ---- fields ------------------------------------------------------------------------------------

/// A field of an entity as written: its line, whether that line also opens or closes the block
/// (then the app does not rewrite it), and the header line of its block.
struct FieldAt {
    line: usize,
    name: String,
    shared: bool,
    block: usize,
}

fn fields_of(doc: &Doc, entity: &str) -> Vec<FieldAt> {
    let mut out = Vec::new();
    let mut header: Option<usize> = None;
    for s in &doc.items {
        match &s.item {
            Item::Header { id, inline, closes, .. } if id == entity => {
                if let Some(a) = inline {
                    out.push(FieldAt { line: s.line, name: a.name.clone(), shared: true, block: s.line });
                }
                header = (!closes).then_some(s.line);
            }
            Item::Header { .. } => header = None,
            Item::Field { id, attr, closes } if id == entity => out.push(FieldAt {
                line: s.line,
                name: attr.name.clone(),
                shared: *closes,
                block: header.unwrap_or(s.line),
            }),
            _ => {}
        }
    }
    out
}

/// `type name PK, FK "comment"`.
pub fn field_text(a: &Attribute) -> String {
    let mut t = format!("{} {}", a.ty.trim(), a.name.trim());
    if !a.keys.is_empty() {
        t.push(' ');
        t.push_str(&a.keys.join(", "));
    }
    if let Some(c) = a.comment.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        t.push_str(&format!(" \"{c}\""));
    }
    t
}

pub fn check_field(a: &Attribute) -> Result<(), String> {
    let word = |w: &str| !w.trim().is_empty() && !w.trim().contains(|c: char| c.is_whitespace() || "{}\"".contains(c));
    if !word(&a.ty) {
        return Err("the type must be one word, without `{`, `}` or `\"`".to_owned());
    }
    if !word(&a.name) {
        return Err("the name must be one word, without `{`, `}` or `\"`".to_owned());
    }
    if let Some(k) = a.keys.iter().find(|k| !matches!(k.as_str(), "PK" | "FK" | "UK")) {
        return Err(format!("`{k}` is not a key: use PK, FK or UK"));
    }
    if a.comment.as_deref().is_some_and(|c| c.contains(['"', '\n'])) {
        return Err("a comment cannot contain `\"`".to_owned());
    }
    Ok(())
}

fn shared_error(line: usize) -> String {
    format!("this field is written on one line with its block (line {}); edit it in the file", line + 1)
}

/// Every field written on one line with its block's `{` or `}`: (entity id, field index).
pub fn shared_fields(text: &str) -> std::collections::HashSet<(String, usize)> {
    let doc = Doc::new(text);
    let ids: BTreeSet<&str> = doc.items.iter().filter_map(|s| match &s.item {
        Item::Header { id, .. } => Some(id.as_str()),
        _ => None,
    }).collect();
    let mut out = std::collections::HashSet::new();
    for id in ids {
        for (i, f) in fields_of(&doc, id).iter().enumerate() {
            if f.shared {
                out.insert((id.to_owned(), i));
            }
        }
    }
    out
}

/// Rewrites (`Some`) or deletes (`None`) the `index`-th field of `entity`, which must still be
/// called `expected`.
pub fn set_field(text: &str, entity: &str, index: usize, expected: &str, attr: Option<&Attribute>) -> Result<Change, String> {
    let doc = Doc::new(text);
    let fields = fields_of(&doc, entity);
    let f = fields.get(index).ok_or_else(|| "the field is no longer in the file".to_owned())?;
    if f.name != expected {
        return Err(changed(f.line));
    }
    if f.shared {
        return Err(shared_error(f.line));
    }
    let old = doc.lines[f.line];
    Ok(match attr {
        Some(a) => {
            check_field(a)?;
            let field = Change::replace(f.line, old, format!("{}{}", indent(old), field_text(a)));
            // A new name: the rule lines that name the field follow. Deleting a field leaves
            // them as they are, for the checker to report.
            let renamed = Renamed::Field { entity, old: expected, new: a.name.trim() };
            if a.name.trim() == expected { field } else { field.then(rename_in_rules(&doc, text, &renamed)) }
        }
        None => Change::delete(f.line, old),
    })
}

/// Adds a field at the end of the entity's last block, creating the block if there is none.
pub fn add_field(text: &str, entity: &str, attr: &Attribute) -> Result<Change, String> {
    check_field(attr)?;
    let doc = Doc::new(text);
    let fields = fields_of(&doc, entity);
    let header = doc.items.iter().rev().find(|s| matches!(&s.item, Item::Header { id, .. } if id == entity));
    let three = |at: usize, ind: &str, head: &str| {
        Change::insert(at, format!("{ind}{head} {{"))
            .then(Change::insert(at + 1, format!("{ind}    {}", field_text(attr))))
            .then(Change::insert(at + 2, format!("{ind}}}")))
    };
    if let Some(h) = header {
        let Item::Header { inline, closes, .. } = &h.item else { unreachable!() };
        let line = doc.lines[h.line];
        let ind = indent(line);
        if *closes {
            let body = line.trim_start();
            let brace = crate::mermaid::find_outside_quotes(body, '{').unwrap_or(body.len());
            let inner = body[brace..].trim_start_matches('{').trim_end().trim_end_matches('}').trim();
            if inline.is_some() || !inner.is_empty() {
                return Err(shared_error(h.line));
            }
            let head = body[..brace].trim_end();
            return Ok(Change::delete(h.line, line).then(three(h.line, ind, head)));
        }
        let block = doc.block_of(h.line);
        let close = doc.items.iter().find(|s| s.line > h.line && block.contains(&s.line) && is_close(&s.item));
        return match close {
            Some(c) if matches!(c.item, Item::Close) => {
                let field_ind = match fields.iter().rev().find(|f| f.block == h.line && !f.shared) {
                    Some(f) => indent(doc.lines[f.line]).to_owned(),
                    None => format!("{ind}    "),
                };
                Ok(Change::insert(c.line, format!("{field_ind}{}", field_text(attr))))
            }
            Some(c) => Err(shared_error(c.line)),
            None => Err(format!("the block of `{entity}` is not closed")),
        };
    }
    if let Some(b) = doc.items.iter().find(|s| matches!(&s.item, Item::Bare { id, .. } if id == entity)) {
        let line = doc.lines[b.line];
        return Ok(Change::delete(b.line, line).then(three(b.line, indent(line), line.trim())));
    }
    let mention = doc.first_mention(entity).ok_or_else(|| format!("`{entity}` is no longer in the file"))?;
    let at = doc.block_end(&doc.block_of(mention).clone());
    Ok(three(at, &doc.indent_at(at), &id_token(entity)))
}

/// Swaps the `index`-th field of `entity` with the one above (`up`) or below, in the same block.
pub fn move_field(text: &str, entity: &str, index: usize, up: bool) -> Result<Change, String> {
    let doc = Doc::new(text);
    let fields = fields_of(&doc, entity);
    let other = if up { index.checked_sub(1) } else { Some(index + 1) };
    let (Some(f), Some(g)) = (fields.get(index), other.and_then(|o| fields.get(o))) else {
        return Err("the field cannot move further".to_owned());
    };
    if f.block != g.block {
        return Err("a field can only move within its block".to_owned());
    }
    if f.shared || g.shared {
        return Err(shared_error(if f.shared { f.line } else { g.line }));
    }
    let (fl, gl) = (doc.lines[f.line], doc.lines[g.line]);
    Ok(Change::replace(f.line, fl, gl.to_owned()).then(Change::replace(g.line, gl, fl.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::parse;
    use Cardinality::*;

    fn run(text: &str, c: Result<Change, String>) -> String {
        apply(text, &c.expect("edit")).expect("apply")
    }

    fn spec(card_a: Cardinality, card_b: Cardinality, identifying: bool, label: &str) -> RelSpec {
        RelSpec { card_a, card_b, identifying, label: label.to_owned() }
    }

    #[test]
    fn adds_relationship_next_to_its_entity() {
        let t = "erDiagram\n    A ||--o{ B : \"x\"\n    C ||--|| D : \"y\"\n";
        let out = run(t, add_relationship(t, "A", "C", &spec(ZeroOrOne, OneOrMany, false, "z")));
        assert_eq!(out.lines().nth(2), Some("    A |o..|{ C : \"z\""));
        assert_eq!(out.lines().count(), 4);
    }

    #[test]
    fn adds_relationship_between_unconnected_entities_at_the_end() {
        let t = "erDiagram\n    A {\n        int id\n    }\n    B\n\n";
        let out = run(t, add_relationship(t, "A", "B", &spec(ExactlyOne, ZeroOrMany, true, "")));
        assert_eq!(out, "erDiagram\n    A {\n        int id\n    }\n    B\n    A ||--o{ B : \"\"\n\n");
    }

    #[test]
    fn rewrites_relationship_keeping_alias() {
        let t = "erDiagram\n  p[\"P\"] ||--o{ q : has\n  A one or more to zero or many B : x\n";
        let out = run(t, set_relationship(t, 0, "p", "q", &spec(ExactlyOne, ZeroOrMany, true, "has"), &spec(ExactlyOne, ExactlyOne, true, "owns")));
        assert_eq!(out.lines().nth(1), Some("  p[\"P\"] ||--|| q : \"owns\""));
        let out = run(&out, set_relationship(&out, 1, "A", "B", &spec(OneOrMany, ZeroOrMany, true, "x"), &spec(OneOrMany, ZeroOrMany, true, "x")));
        assert_eq!(out.lines().nth(2), Some("  A }|--o{ B : \"x\""));
        let d = parse(&out);
        assert_eq!(d.relationships[1].card_a, OneOrMany);
        assert_eq!(d.relationships[1].card_b, ZeroOrMany);
    }

    #[test]
    fn refuses_stale_relationship() {
        let t = "erDiagram\n  A ||--o{ B : x\n";
        let e = set_relationship(t, 0, "A", "X", &spec(ExactlyOne, ZeroOrMany, true, "x"), &spec(ExactlyOne, ExactlyOne, true, "")).unwrap_err();
        assert!(e.contains("line 2"), "{e}");
        assert!(remove_relationship(t, 3, "A", "B").is_err());
    }

    #[test]
    fn removing_last_mention_keeps_entity() {
        let t = "erDiagram\n  A ||--o{ B : x\n  %% describe B: hi\n";
        let out = run(t, remove_relationship(t, 0, "A", "B"));
        let d = parse(&out);
        assert!(d.relationships.is_empty());
        let b = d.entity_index("B").expect("B kept");
        assert!(d.entity_index("A").is_some(), "A kept");
        assert_eq!(d.entities[b].description.as_deref(), Some("hi"));
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }

    #[test]
    fn relationship_in_second_markdown_block() {
        let t = "# Doc\n```mermaid\nerDiagram\n  A ||--o{ B : x\n```\nprose\n```mermaid\nerDiagram\n  C ||--o{ D : y\n  C ||--o{ A : z\n```\nend\n";
        let out = run(t, remove_relationship(t, 2, "C", "A"));
        assert_eq!(out, t.replace("  C ||--o{ A : z\n", ""));
    }

    #[test]
    fn rejects_quote_in_label() {
        let t = "erDiagram\n  A ||--o{ B : x\n";
        assert!(add_relationship(t, "A", "B", &spec(ExactlyOne, ExactlyOne, true, "a \"b\"")).is_err());
    }

    #[test]
    fn adds_entity_at_end_of_last_block() {
        let t = "```mermaid\nerDiagram\n  A ||--o{ B : x\n```\nprose\n";
        let out = run(t, add_entity(t, "NEW_ONE"));
        assert_eq!(out, "```mermaid\nerDiagram\n  A ||--o{ B : x\n  NEW_ONE\n```\nprose\n");
        assert!(add_entity(t, "A").is_err(), "exists");
        assert!(add_entity(t, "1x").is_err(), "not an id");
        assert!(add_entity(t, "a b").is_err(), "not an id");
    }

    #[test]
    fn renames_everywhere_keeping_alias() {
        let t = "erDiagram\n  %% group G: A, B\n  %% describe A: #t hi\n  A[\"Alpha\"] {\n    int id\n  }\n  A ||--o{ B : x\n  B }o--|| A : \"A\"\n  AB\n";
        let out = run(t, rename_entity(t, "A", "Z"));
        assert_eq!(out, "erDiagram\n  %% group G: Z, B\n  %% describe Z: #t hi\n  Z[\"Alpha\"] {\n    int id\n  }\n  Z ||--o{ B : x\n  B }o--|| Z : \"A\"\n  AB\n");
        let d = parse(&out);
        let z = d.entity_index("Z").unwrap();
        assert_eq!(d.entities[z].label.as_deref(), Some("Alpha"));
        assert_eq!(d.entities[z].tags, ["t"]);
        assert_eq!(d.groups[0].members, ["Z", "B"]);
        assert!(rename_entity(t, "A", "B").is_err(), "taken");
        assert!(rename_entity(t, "Q", "R").is_err(), "unknown");
    }

    const RULED: &str = "erDiagram\n  A ||--o{ B : x\n  A {\n    int id\n    text name\n  }\n  %% rule aaa invariant on A.name, B: Every `A` has an `A.name`; see `B` and `AB`.\n  %% rule aaa why: `A.name=x` is shown; A is not rewritten in prose.\n  %% rule bbb access on #A: About the tag A.\n";

    fn codes(text: &str) -> Vec<&'static str> {
        crate::rules::check(&parse(text)).iter().map(|f| f.code.name()).collect()
    }

    #[test]
    fn renaming_an_entity_rewrites_rule_targets_and_mentions_and_nothing_else() {
        let c = rename_entity(RULED, "A", "Z").unwrap();
        let out = apply(RULED, &c).unwrap();
        assert_eq!(out, "erDiagram\n  Z ||--o{ B : x\n  Z {\n    int id\n    text name\n  }\n  %% rule aaa invariant on Z.name, B: Every `Z` has an `Z.name`; see `B` and `AB`.\n  %% rule aaa why: `Z.name=x` is shown; A is not rewritten in prose.\n  %% rule bbb access on #A: About the tag A.\n");
        assert_eq!(codes(&out), codes(RULED), "only the unknown tag, before and after");
        assert_eq!(apply(&out, &crate::roadmap_edit::invert(&c)).unwrap(), RULED, "one change, undone as one");
        let b = run(RULED, rename_entity(RULED, "B", "C"));
        assert!(b.contains("on A.name, C: Every `A` has an `A.name`; see `C` and `AB`."), "{b}");
    }

    #[test]
    fn renaming_a_field_rewrites_its_targets_and_mentions() {
        let out = run(RULED, set_field(RULED, "A", 1, "name", Some(&field("text", "title", &[], None))));
        assert!(out.contains("    text title\n"), "{out}");
        assert!(out.contains("on A.title, B: Every `A` has an `A.title`; see `B` and `AB`."), "{out}");
        assert!(out.contains("why: `A.title=x` is shown; A is not rewritten"), "{out}");
        assert_eq!(codes(&out), codes(RULED));
        // Another type for the same field touches the field line only.
        let retyped = run(RULED, set_field(RULED, "A", 1, "name", Some(&field("string", "name", &[], None))));
        assert_eq!(retyped, RULED.replace("text name", "string name"));
    }

    #[test]
    fn quoted_and_dotted_entities_are_renamed_as_a_whole() {
        let t = "erDiagram\n  \"Gift Card\" {\n    int balance\n  }\n  public.users {\n    int id\n  }\n  %% rule aaa invariant on \"Gift Card\".balance, public.users.id: See `\"Gift Card\".balance` and `Gift Card`.\n";
        assert_eq!(codes(t), [] as [&str; 0]);
        let out = run(t, rename_entity(t, "Gift Card", "GIFT_CARD"));
        assert!(out.contains("on GIFT_CARD.balance, public.users.id: See `GIFT_CARD.balance` and `GIFT_CARD`."), "{out}");
        let out = run(t, rename_entity(t, "public.users", "USERS"));
        assert!(out.contains("on \"Gift Card\".balance, USERS.id: See"), "{out}");
        let out = run(t, set_field(t, "Gift Card", 0, "balance", Some(&field("int", "cents", &[], None))));
        assert!(out.contains("on \"Gift Card\".cents, public.users.id: See `\"Gift Card\".cents` and `Gift Card`."), "{out}");
    }

    #[test]
    fn removing_an_entity_or_a_field_keeps_the_rules_that_name_it() {
        let out = run(RULED, remove_entity(RULED, "A"));
        assert!(out.contains("  %% rule aaa invariant on A.name, B:") && out.contains("  %% rule aaa why:"), "{out}");
        assert_eq!(codes(&out), ["unknown-entity", "unknown-tag"]);
        let out = run(RULED, set_field(RULED, "A", 1, "name", None));
        assert!(out.contains("on A.name, B:"), "{out}");
        assert_eq!(codes(&out), ["unknown-field", "unknown-tag"], "the field is reported once, as a target");
    }

    #[test]
    fn renames_rewrite_lifecycle_targets() {
        let t = "erDiagram\n  A {\n    string status\n  }\n  %% lifecycle A.status: [*] --> open\n  %% lifecycle A.status: open --> done : when A.status is settled\n";
        let out = run(t, rename_entity(t, "A", "Z"));
        assert!(out.ends_with("  %% lifecycle Z.status: [*] --> open\n  %% lifecycle Z.status: open --> done : when A.status is settled\n"), "{out}");
        let out = run(t, set_field(t, "A", 0, "status", Some(&field("string", "state", &[], None))));
        assert!(out.ends_with("  %% lifecycle A.state: [*] --> open\n  %% lifecycle A.state: open --> done : when A.status is settled\n"), "{out}");
        assert_eq!(parse(&out).rules.lifecycles[0].field, "state");
        assert_eq!(codes(&out), [] as [&str; 0]);
    }

    const TABLE: &str = "erDiagram\n  A {\n    int points\n    string tier\n  }\n  B {\n    int level\n  }\n  %% rule tab decision on A.tier, A.points, B: The tier follows from the points.\n  %% rule tab case: points<10 B.level=1 => tier=low\n  %% rule tab case: otherwise => tier=high\n  %% rule tab example: points=5 level=1 => tier=low\n  %% rule oth decision on B.level: Another table, with a name of its own.\n  %% rule oth case: points=1 => level=2\n  %% rule oth case: otherwise => level=3\n";

    #[test]
    fn renaming_a_field_rewrites_the_names_of_a_decision_table() {
        assert_eq!(codes(TABLE), ["unknown-name"], "`points` means nothing in the second table");
        let out = run(TABLE, set_field(TABLE, "A", 0, "points", Some(&field("int", "score", &[], None))));
        assert!(out.contains("on A.tier, A.score, B:"), "{out}");
        assert!(out.contains("tab case: score<10 B.level=1 => tier=low\n"), "{out}");
        assert!(out.contains("tab example: score=5 level=1 => tier=low\n"), "{out}");
        assert!(out.contains("oth case: points=1 => level=2\n"), "another rule's name stays: {out}");
        assert_eq!(codes(&out), codes(TABLE));
        // A bare name and a dotted name of the same field, and an outcome.
        let out = run(TABLE, set_field(TABLE, "B", 0, "level", Some(&field("int", "rank", &[], None))));
        assert!(out.contains("tab case: points<10 B.rank=1 => tier=low\n"), "{out}");
        assert!(out.contains("tab example: points=5 rank=1 => tier=low\n"), "{out}");
        assert!(out.contains("rule oth decision on B.rank:") && out.contains("oth case: points=1 => rank=2\n"), "{out}");
        assert_eq!(codes(&out), codes(TABLE));
    }

    #[test]
    fn a_rename_that_would_make_a_table_name_ambiguous_writes_the_entity() {
        let out = run(TABLE, set_field(TABLE, "A", 0, "points", Some(&field("int", "level", &[], None))));
        assert!(out.contains("tab case: A.level<10 B.level=1 => tier=low\n"), "{out}");
        assert!(out.contains("tab example: A.level=5 level=1 => tier=low\n"), "{out}");
        let out = run(TABLE, rename_entity(TABLE, "B", "C"));
        assert!(out.contains("on A.tier, A.points, C:") && out.contains("tab case: points<10 C.level=1 => tier=low\n"), "{out}");
        assert!(out.contains("rule oth decision on C.level:"), "{out}");
    }

    #[test]
    fn a_rule_line_inside_a_removed_block_is_kept() {
        let t = "erDiagram\n  A {\n    %% rule aaa invariant on B: About B.\n    int x\n  }\n  B\n";
        let out = run(t, remove_entity(t, "A"));
        assert_eq!(out, "erDiagram\n    %% rule aaa invariant on B: About B.\n  B\n");
    }

    #[test]
    fn what_the_app_inserts_never_comes_between_a_rule_and_its_details() {
        // Rules stand wherever the app puts a new line: after the first line, after the last
        // describe line, after the last relationship, inside a block, at the end.
        let t = "erDiagram\n  %% rule top_rule invariant on A: Stands first.\n  %% rule top_rule why: Because.\n  %% describe A: The first.\n  %% rule mid_rule invariant on A: After the descriptions.\n  %% rule mid_rule why: Because.\n  A ||--o{ B : x\n  %% rule rel_rule invariant on B: After the relationships.\n  %% rule rel_rule why: Because.\n  A {\n    int id\n  }\n  %% rule end_rule invariant on A.id: Stands last.\n  %% rule end_rule accepts: 1\n";
        assert_eq!(codes(t), [] as [&str; 0]);
        let details = |text: &str| -> usize { parse(text).rules.rules.iter().map(|r| r.why.len() + r.examples.len()).sum() };
        assert_eq!(details(t), 4);
        let edits = [
            ("a relationship next to the others", add_relationship(t, "B", "A", &spec(ExactlyOne, ZeroOrMany, true, "y"))),
            ("a relationship of an entity that has none", add_relationship(t, "C", "A", &spec(ExactlyOne, ZeroOrMany, true, "z"))),
            ("an entity", add_entity(t, "C")),
            ("a first description", set_description(t, "B", &["second".to_owned()], "The second.\nIn two lines.")),
            ("a longer description", set_description(t, "A", &[], "The first.\nIn two lines.")),
            ("a field", add_field(t, "A", &field("text", "name", &[], None))),
            ("a relationship taken away", remove_relationship(t, 0, "A", "B")),
        ];
        for (what, change) in edits {
            let out = run(t, change);
            assert_ne!(out, t, "{what}");
            assert_eq!(codes(&out), [] as [&str; 0], "{what}: {out}");
            assert_eq!(details(&out), 4, "{what}: every detail is still with its rule: {out}");
        }
    }

    #[test]
    fn renaming_survives_an_unterminated_block() {
        let t = "erDiagram\n  A ||--o{ B : x\n  A {\n    int id\n";
        let out = run(t, rename_entity(t, "A", "Z"));
        assert_eq!(out, "erDiagram\n  Z ||--o{ B : x\n  Z {\n    int id\n");
    }

    #[test]
    fn an_edit_keeps_a_byte_order_mark() {
        let t = "\u{feff}erDiagram\n  A ||--o{ B : x\n";
        let out = run(t, rename_entity(t, "A", "Z"));
        assert_eq!(out, "\u{feff}erDiagram\n  Z ||--o{ B : x\n");
        assert_eq!(parse(&out).entities.len(), 2);
    }

    #[test]
    fn removes_entity_and_keeps_others() {
        let t = "erDiagram\n  %% group G: A\n  %% group H: A, C\n  %% describe A: hi\n  A {\n    int id\n  }\n  A ||--o{ B : x\n  C ||--o{ A : y\n  C ||--|| D : z\n";
        let out = run(t, remove_entity(t, "A"));
        assert_eq!(out, "erDiagram\n  %% group H: C\n  C ||--|| D : z\n  B\n");
        assert!(parse(&out).warnings.is_empty());
    }

    #[test]
    fn sets_description_replacing_lines() {
        let t = "erDiagram\n  %% describe A: #old first\n  A ||--o{ B : x\n  %% describe A: second\n";
        let out = run(t, set_description(t, "A", &["n1".into(), "n2".into()], "one\n\n two \n"));
        assert_eq!(out, "erDiagram\n  %% describe A: #n1 #n2 one\n  %% describe A: two\n  A ||--o{ B : x\n");
        let out = run(&out, set_description(&out, "A", &[], ""));
        assert_eq!(out, "erDiagram\n  A ||--o{ B : x\n");
        assert!(set_description(t, "A", &["a b".into()], "").is_err(), "bad tag");
    }

    #[test]
    fn adds_description_in_entitys_block() {
        let t = "```mermaid\nerDiagram\n  %% describe B: b\n  B\n```\n\n```mermaid\nerDiagram\n  %% group G: C\n  C ||--o{ A : x\n```\n";
        let out = run(t, set_description(t, "C", &[], "about C"));
        assert_eq!(out, t.replace("%% group G: C\n", "%% group G: C\n  %% describe C: about C\n"));
        let t2 = "erDiagram\n    A\n";
        assert_eq!(run(t2, set_description(t2, "A", &["x".into()], "")), "erDiagram\n    %% describe A: #x\n    A\n");
    }

    fn field(ty: &str, name: &str, keys: &[&str], comment: Option<&str>) -> Attribute {
        Attribute {
            ty: ty.into(),
            name: name.into(),
            keys: keys.iter().map(|k| k.to_string()).collect(),
            comment: comment.map(str::to_owned),
        }
    }

    #[test]
    fn edits_field_line_keeping_indent() {
        let t = "erDiagram\n  A {\n    string email UK \"old\"\n  }\n";
        let out = run(t, set_field(t, "A", 0, "email", Some(&field("int", "mail", &["PK", "FK"], Some("c")))));
        assert_eq!(out, "erDiagram\n  A {\n    int mail PK, FK \"c\"\n  }\n");
        assert!(set_field(t, "A", 0, "other", None).unwrap_err().contains("line 3"));
        assert!(set_field(t, "A", 1, "email", None).is_err());
    }

    #[test]
    fn deletes_field() {
        let t = "erDiagram\n  A {\n    int a\n    int b\n  }\n";
        assert_eq!(run(t, set_field(t, "A", 1, "b", None)), "erDiagram\n  A {\n    int a\n  }\n");
    }

    #[test]
    fn refuses_one_line_field() {
        let t = "erDiagram\n  A { int x }\n  B {\n    int y }\n";
        let all = shared_fields(t);
        assert!(all.contains(&("A".to_owned(), 0)) && all.contains(&("B".to_owned(), 0)) && all.len() == 2);
        assert!(set_field(t, "A", 0, "x", None).unwrap_err().contains("one line"));
        assert!(set_field(t, "B", 0, "y", None).unwrap_err().contains("one line"));
        assert!(add_field(t, "A", &field("int", "z", &[], None)).is_err());
    }

    #[test]
    fn adds_field_before_close() {
        let t = "erDiagram\n  A {\n    int a\n  }\n  A {\n      int b\n  }\n";
        let out = run(t, add_field(t, "A", &field("text", "c", &["UK"], None)));
        assert_eq!(out, "erDiagram\n  A {\n    int a\n  }\n  A {\n      int b\n      text c UK\n  }\n");
        let t2 = "erDiagram\n  A {\n  }\n";
        assert_eq!(run(t2, add_field(t2, "A", &field("int", "x", &[], None))), "erDiagram\n  A {\n      int x\n  }\n");
    }

    #[test]
    fn adds_field_expanding_empty_one_liner() {
        let t = "erDiagram\n  A[\"Alpha\"] { }\n  B {}\n";
        let out = run(t, add_field(t, "A", &field("int", "x", &[], None)));
        assert_eq!(out, "erDiagram\n  A[\"Alpha\"] {\n      int x\n  }\n  B {}\n");
    }

    #[test]
    fn adds_field_creating_block_for_bare_entity() {
        let t = "erDiagram\n  A ||--o{ B : x\n  B\n";
        let out = run(t, add_field(t, "B", &field("int", "x", &[], None)));
        assert_eq!(out, "erDiagram\n  A ||--o{ B : x\n  B {\n      int x\n  }\n");
        let out = run(t, add_field(t, "A", &field("int", "y", &[], None)));
        assert_eq!(out, "erDiagram\n  A ||--o{ B : x\n  B\n  A {\n      int y\n  }\n");
        assert_eq!(parse(&out).entities[0].attributes.len(), 1);
    }

    #[test]
    fn moves_field_within_block() {
        let t = "erDiagram\n  A {\n    int a\n    int b\n  }\n  A {\n    int c\n  }\n";
        let out = run(t, move_field(t, "A", 1, true));
        assert_eq!(out, "erDiagram\n  A {\n    int b\n    int a\n  }\n  A {\n    int c\n  }\n");
        assert!(move_field(t, "A", 0, true).is_err(), "first");
        assert!(move_field(t, "A", 1, false).is_err(), "across blocks");
        assert!(move_field(t, "A", 2, false).is_err(), "last");
    }

    #[test]
    fn rejects_bad_field() {
        let t = "erDiagram\n  A {\n  }\n";
        for bad in [field("int", "a b", &[], None), field("", "a", &[], None), field("int", "a", &[], Some("x\"y")), field("int", "a", &["XX"], None), field("in{t", "a", &[], None)] {
            assert!(add_field(t, "A", &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn remove_entity_stops_at_an_unreadable_closing_line() {
        let t = "erDiagram\n  A {\n    int x\n    bad }\n  B ||--o{ C : r\n  D {\n    int y\n  }\n  E\n";
        let out = run(t, remove_entity(t, "A"));
        assert_eq!(out, "erDiagram\n  B ||--o{ C : r\n  D {\n    int y\n  }\n  E\n");
        let md = "```mermaid\nerDiagram\n  A {\n    int x\n```\n```mermaid\nerDiagram\n  B\n```\n";
        let out = run(md, remove_entity(md, "A"));
        assert_eq!(out, "```mermaid\nerDiagram\n```\n```mermaid\nerDiagram\n  B\n```\n");
    }

    #[test]
    fn remove_entity_keeps_other_directives_inside_its_block() {
        let t = "erDiagram\n  A {\n    %% describe B: about B\n    int x\n  }\n  B\n";
        let out = run(t, remove_entity(t, "A"));
        assert_eq!(out, "erDiagram\n    %% describe B: about B\n  B\n");
    }

    #[test]
    fn add_field_never_lands_in_another_block() {
        let t = "erDiagram\n  A {\n    int x\n    bad }\n  B {\n    int y\n  }\n";
        assert!(add_field(t, "A", &field("int", "z", &[], None)).is_err());
        let t = "erDiagram\n  A { x }\n";
        assert!(add_field(t, "A", &field("int", "z", &[], None)).is_err(), "unreadable content kept");
    }

    #[test]
    fn set_relationship_checks_what_it_overwrites() {
        let t = "erDiagram\n  A ||--o{ B : first\n  A ||--o{ B : second\n";
        let old = spec(ExactlyOne, ZeroOrMany, true, "second");
        let new = spec(ExactlyOne, ExactlyOne, true, "renamed");
        assert!(set_relationship(t, 0, "A", "B", &old, &new).unwrap_err().contains("line 2"));
        let out = run(t, set_relationship(t, 1, "A", "B", &old, &new));
        assert!(out.ends_with("  A ||--|| B : \"renamed\"\n"));
    }
}
