//! Parser for roadmaps written as Mermaid `flowchart` sources.
//!
//! Mermaid draws the file as a plain flowchart; the roadmap details live in `%%` comment lines,
//! which Mermaid ignores:
//!
//! ```text
//! %% milestone v1.12.0
//! %% ticket tables: story #editor plan=v1.12.0 value=high complexity=low debt=lower
//! %% risk tables: The syntax may change
//! %% describe tables: Text, with #tags.
//! ```
//!
//! Epics are top-level `subgraph`s (nested ones fold into them), tickets are nodes, `-->` (also
//! `==>`, `-.->`) is a dependency from prerequisite to dependent, `-.-` (also `---`, `===`) a
//! conflict. `|label|` after an arrow labels it.

use std::collections::HashMap;

use crate::mermaid::{directive, split_tags, unquote};
use crate::model::{Diagram, GroupDef, RelKind, Relationship};
use crate::roadmap::{EdgeLine, Plan, Rating, Roadmap, Ticket, TicketType};

pub fn parse(src: &str) -> Diagram {
    let mut d = Diagram::default();
    let mut milestones: Vec<String> = Vec::new();
    // Open subgraphs: (id, title); the first is the epic.
    let mut stack: Vec<(String, String)> = Vec::new();
    let mut subgraph_titles: HashMap<String, String> = HashMap::new();
    let mut ticket_lines: Vec<(usize, String, String)> = Vec::new();
    let mut risk_lines: Vec<(usize, String, String)> = Vec::new();
    let mut describe_lines: Vec<(usize, String, String)> = Vec::new();
    let mut seen_header = false;
    let mut edge_lines: Vec<EdgeLine> = Vec::new();

    for (no, raw) in src.lines().enumerate() {
        let lineno = no + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("%%") {
            let rest = rest.trim();
            let split = |body: &str| -> Option<(String, String)> {
                let (id, text) = body.split_once(':')?;
                Some((unquote(id.trim()).to_owned(), text.trim().to_owned()))
            };
            if let Some(name) = directive(rest, "milestone") {
                milestones.push(name.trim().to_owned());
            } else if let Some(body) = directive(rest, "ticket") {
                match split(body) {
                    Some((id, text)) => ticket_lines.push((lineno, id, text)),
                    None => d.warnings.push(format!("line {lineno}: ticket directive without `:`")),
                }
            } else if let Some(body) = directive(rest, "risk") {
                match split(body) {
                    Some((id, text)) => risk_lines.push((lineno, id, text)),
                    None => d.warnings.push(format!("line {lineno}: risk directive without `:`")),
                }
            } else if let Some(body) = directive(rest, "describe") {
                match split(body) {
                    Some((id, text)) => describe_lines.push((lineno, id, text)),
                    None => d.warnings.push(format!("line {lineno}: describe directive without `:`")),
                }
            } else if directive(rest, "group").is_some() {
                d.warnings.push(format!("line {lineno}: `%% group` does not apply to roadmaps; epics are subgraphs"));
            } else if crate::rules::directive(rest).is_some_and(|dir| dir.is_rule_line()) {
                d.warnings.push(format!("line {lineno}: `%% rule` lines belong in ER diagrams; a roadmap has no rules"));
            }
            continue;
        }
        // `;` ends a statement, as in Mermaid: `graph TD; A-->B; B-->C`.
        let statements = split_top(line, ';').into_iter().filter(|s| !s.trim().is_empty()).count();
        for stmt in split_top(line, ';') {
            let stmt = stmt.trim();
            if stmt.is_empty() {
                continue;
            }
            let first = stmt.split_whitespace().next().unwrap_or("");
            if !seen_header && (first == "flowchart" || first == "graph") {
                seen_header = true;
                continue;
            }
            if matches!(first, "classDef" | "class" | "style" | "linkStyle" | "click" | "direction") {
                continue;
            }
            if first == "subgraph" {
                let (id, title) = subgraph_head(stmt["subgraph".len()..].trim());
                subgraph_titles.insert(id.clone(), title.clone());
                if stack.is_empty() && !d.groups.iter().any(|g| g.name == title) {
                    d.groups.push(GroupDef { name: title.clone(), members: Vec::new() });
                }
                stack.push((id, title));
                continue;
            }
            if stmt == "end" {
                if stack.pop().is_none() {
                    d.warnings.push(format!("line {lineno}: `end` without `subgraph`"));
                }
                continue;
            }
            let epic = stack.first().map(|(_, t)| t.clone());
            let before = d.relationships.len();
            match statement(&mut d, stmt, epic.as_deref()) {
                Some(joined) => {
                    let n = d.relationships.len() - before;
                    let shared = joined || n > 1 || statements > 1;
                    edge_lines.extend(std::iter::repeat_n(EdgeLine { line: no, shared }, n));
                }
                None => d.warnings.push(format!("line {lineno}: cannot read `{stmt}`")),
            }
        }
    }
    if !stack.is_empty() {
        d.warnings.push("unterminated subgraph at end of file".to_owned());
    }

    let mut rm = Roadmap { milestones, tickets: vec![Ticket::default(); d.entities.len()], edge_lines, ..Default::default() };
    for (lineno, id, text) in describe_lines {
        let Some(e) = d.entity_index(&id) else {
            d.warnings.push(format!("line {lineno}: describe: unknown ticket `{id}`"));
            continue;
        };
        let (tags, text) = split_tags(&text);
        add_tags(&mut d, e, tags);
        if !text.is_empty() {
            let desc = d.entities[e].description.get_or_insert_with(String::new);
            if !desc.is_empty() {
                desc.push('\n');
            }
            desc.push_str(&text);
        }
    }
    for (lineno, id, text) in ticket_lines {
        let Some(e) = d.entity_index(&id) else {
            d.warnings.push(format!("line {lineno}: ticket: unknown ticket `{id}`"));
            continue;
        };
        let (tags, rest) = split_tags(&text);
        add_tags(&mut d, e, tags);
        let t = &mut rm.tickets[e];
        for word in rest.split_whitespace() {
            if let Some(ty) = TicketType::ALL.into_iter().find(|ty| ty.name() == word) {
                t.ty = ty;
                continue;
            }
            let Some((key, value)) = word.split_once('=') else {
                d.warnings.push(format!("line {lineno}: unknown word `{word}`"));
                continue;
            };
            let rating = |low: &str, high: &str| match value {
                v if v == low => Some(Rating::Low),
                v if v == high => Some(Rating::High),
                _ => None,
            };
            let ok = match key {
                "plan" if value == "no" => {
                    t.plan = Plan::WontDo;
                    true
                }
                "plan" => match rm.milestones.iter().position(|m| m == value) {
                    Some(i) => {
                        t.plan = Plan::In(i);
                        true
                    }
                    None => {
                        d.warnings.push(format!("line {lineno}: unknown milestone `{value}`"));
                        continue;
                    }
                },
                "value" => rating("low", "high").map(|r| t.value = r).is_some(),
                "complexity" => rating("low", "high").map(|r| t.complexity = r).is_some(),
                "debt" => rating("lower", "higher").map(|r| t.debt = r).is_some(),
                _ => false,
            };
            if !ok {
                d.warnings.push(format!("line {lineno}: unknown `{word}`"));
            }
        }
    }
    for (lineno, id, text) in risk_lines {
        if let Some(title) = subgraph_titles.get(&id) {
            rm.epic_risks.entry(title.clone()).or_default().push(text);
        } else if let Some(e) = d.entity_index(&id) {
            rm.tickets[e].risks.push(text);
        } else {
            d.warnings.push(format!("line {lineno}: risk: unknown ticket or epic `{id}`"));
        }
    }
    d.roadmap = Some(rm);
    d
}

fn add_tags(d: &mut Diagram, e: usize, tags: Vec<String>) {
    for t in tags {
        if !d.tags.contains(&t) {
            d.tags.push(t.clone());
        }
        if !d.entities[e].tags.contains(&t) {
            d.entities[e].tags.push(t);
        }
    }
}

/// `id["Title"]`, `id[Title]` or just `Title` (then the id is the title).
fn subgraph_head(head: &str) -> (String, String) {
    match head.find(['[', '(']) {
        Some(i) => {
            let id = head[..i].trim().to_owned();
            let title = unquote(head[i + 1..].trim_end_matches([']', ')']).trim()).to_owned();
            (id, title)
        }
        None => {
            let t = unquote(head).to_owned();
            (t.clone(), t)
        }
    }
}

/// A node declaration or a chain of links: `a --> b & c -.- d`. Returns `None` if unreadable,
/// otherwise whether the statement also declares a node title or uses `&`.
fn statement(d: &mut Diagram, line: &str, epic: Option<&str>) -> Option<bool> {
    let (segments, links) = split_links(line)?;
    let mut joined = false;
    let mut ids: Vec<Vec<usize>> = Vec::new();
    for seg in &segments {
        let mut here = Vec::new();
        let parts = split_top(seg, '&');
        joined |= parts.len() > 1;
        for part in parts {
            let (id, title) = node_ref(part.trim())?;
            joined |= title.is_some();
            let e = d.ensure_entity(&id);
            if let Some(t) = title
                && d.entities[e].label.is_none()
            {
                d.entities[e].label = Some(t);
            }
            if let Some(epic) = epic
                && !d.groups.iter().any(|g| g.members.contains(&id))
                && let Some(g) = d.groups.iter_mut().find(|g| g.name == epic)
            {
                g.members.push(id);
            }
            here.push(e);
        }
        ids.push(here);
    }
    for (k, (kind, label)) in links.into_iter().enumerate() {
        for &a in &ids[k] {
            for &b in &ids[k + 1] {
                d.relationships.push(Relationship {
                    a,
                    b,
                    card_a: crate::model::Cardinality::ExactlyOne,
                    card_b: crate::model::Cardinality::ExactlyOne,
                    identifying: true,
                    label: label.clone(),
                    kind,
                });
            }
        }
    }
    Some(joined)
}

/// Splits at `sep`, but not inside quotes or brackets.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let (mut parts, mut depth, mut quoted, mut start) = (Vec::new(), 0i32, false, 0);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '[' | '(' | '{' if !quoted => depth += 1,
            ']' | ')' | '}' if !quoted => depth -= 1,
            c if c == sep && !quoted && depth == 0 => {
                parts.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Node segments of a statement and the links between them (kind and label).
type Links = (Vec<String>, Vec<(RelKind, String)>);

/// Splits a statement into node segments and the links between them.
fn split_links(line: &str) -> Option<Links> {
    let chars: Vec<char> = line.chars().collect();
    let (mut segments, mut links) = (Vec::new(), Vec::new());
    let (mut depth, mut quoted, mut start, mut i) = (0i32, false, 0usize, 0usize);
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => quoted = !quoted,
            '[' | '(' | '{' if !quoted => depth += 1,
            ']' | ')' | '}' if !quoted => depth -= 1,
            '-' | '=' if !quoted && depth == 0 => {
                let run: String = chars[i..].iter().take_while(|c| matches!(c, '-' | '=' | '.' | '>')).collect();
                // `a -- text --> b`, `a -. text .-> b`, `a == text ==> b`: the label sits inside.
                if matches!(run.as_str(), "--" | "-." | "==")
                    && let Some((end, close)) = closing_link(&chars, i + 2)
                {
                    segments.push(chars[start..i].iter().collect::<String>());
                    let kind = if close.ends_with('>') { RelKind::Dependency } else { RelKind::Conflict };
                    let label = chars[i + 2..end].iter().collect::<String>().trim().to_owned();
                    links.push((kind, label));
                    i = end + close.chars().count();
                    start = i;
                    continue;
                }
                if run.len() >= 3 {
                    let kind = if run.ends_with('>') { RelKind::Dependency } else { RelKind::Conflict };
                    segments.push(chars[start..i].iter().collect::<String>());
                    i += run.chars().count();
                    let mut label = String::new();
                    let mut j = i;
                    while chars.get(j).is_some_and(|c| c.is_whitespace()) {
                        j += 1;
                    }
                    if chars.get(j) == Some(&'|') {
                        let end = j + 1 + chars[j + 1..].iter().position(|&c| c == '|')?;
                        label = chars[j + 1..end].iter().collect::<String>().trim().to_owned();
                        i = end + 1;
                    }
                    links.push((kind, label));
                    start = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    segments.push(chars[start..].iter().collect::<String>());
    if segments.iter().any(|s| s.trim().is_empty()) {
        return None;
    }
    Some((segments, links))
}

/// After `--` / `-.` / `==` and some text: where the closing arrow starts, and the arrow itself
/// (`-->`, `.->`, `==>`, or `---`, `-.-`, `===` for conflicts).
fn closing_link(chars: &[char], from: usize) -> Option<(usize, String)> {
    let mut j = from;
    while j < chars.len() {
        if matches!(chars[j], '-' | '=' | '.') {
            let run: String = chars[j..].iter().take_while(|c| matches!(c, '-' | '=' | '.' | '>')).collect();
            if run.chars().count() >= 2 && (run.ends_with('>') || run.chars().count() >= 3) && j > from {
                return Some((j, run));
            }
            j += run.chars().count().max(1);
            continue;
        }
        j += 1;
    }
    None
}

/// `id`, `id["Title"]`, `id(Title)`, `id{Title}`, `id((Title))`, `id([Title])` → id and title.
fn node_ref(s: &str) -> Option<(String, Option<String>)> {
    let i = s.find(['[', '(', '{', '>']).unwrap_or(s.len());
    let id = s[..i].trim();
    let id = id.split(":::").next().unwrap_or(id);
    if id.is_empty() || id.contains(char::is_whitespace) {
        return None;
    }
    let title = (i < s.len()).then(|| {
        let inner = s[i..].trim_matches(|c| matches!(c, '[' | ']' | '(' | ')' | '{' | '}' | '>' | '/' | '\\'));
        unquote(inner.trim()).to_owned()
    });
    Some((id.to_owned(), title.filter(|t| !t.is_empty())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_lines_in_a_roadmap_are_warned_about() {
        let d = parse("flowchart LR\na --> b\n%% rule aaa invariant on a: Not here.\n%% rule of thumb: a comment\n");
        assert_eq!(d.warnings.len(), 1, "{:?}", d.warnings);
        assert!(d.warnings[0].starts_with("line 3"), "{}", d.warnings[0]);
        assert!(d.rules.rules.is_empty());
    }
    use crate::model::RelKind;
    use crate::roadmap::{Plan, Rating, TicketType};

    const SRC: &str = r#"flowchart LR
  %% milestone v1.11.0
  %% milestone v1.12.0
  subgraph editor["Editor"]
    slash["Slash commands"]
    tables["Markdown tables"]
    subgraph inner["Inner"]
      wysiwyg["WYSIWYG mode"]
    end
  end
  free(Free ticket)
  slash -->|same syntax| tables
  wysiwyg -.- slash
  tables --> ghost
  %% ticket slash: spike #editor plan=v1.11.0 value=high complexity=low debt=lower
  %% ticket wysiwyg: story plan=no
  %% ticket tables: plan=v9.9
  %% risk editor: Conflicts with slash commands
  %% risk tables: The syntax may change
  %% describe tables: The syntax is already defined. #design
"#;

    #[test]
    fn parses_epics_tickets_edges_and_directives() {
        let d = parse(SRC);
        let rm = d.roadmap.as_ref().unwrap();
        assert_eq!(rm.milestones, ["v1.11.0", "v1.12.0"]);
        let i = |id: &str| d.entity_index(id).unwrap();
        assert_eq!(d.entities[i("slash")].display_name(), "Slash commands");
        assert_eq!(d.entities[i("free")].display_name(), "Free ticket");
        // nested subgraph folds into the top-level epic; `free` is ungrouped
        assert_eq!(d.groups.len(), 1);
        assert_eq!(d.groups[0].name, "Editor");
        assert_eq!(d.groups[0].members, ["slash", "tables", "wysiwyg"]);
        let t = &rm.tickets[i("slash")];
        assert_eq!((t.ty, t.plan, t.value, t.complexity, t.debt), (TicketType::Spike, Plan::In(0), Rating::High, Rating::Low, Rating::Low));
        assert_eq!(d.entities[i("slash")].tags, ["editor"]);
        assert_eq!(rm.tickets[i("wysiwyg")].plan, Plan::WontDo);
        assert_eq!(rm.tickets[i("free")].ty, TicketType::Story);
        assert_eq!(rm.tickets[i("tables")].risks, ["The syntax may change"]);
        assert_eq!(rm.epic_risks["Editor"], ["Conflicts with slash commands"]);
        assert_eq!(d.entities[i("tables")].tags, ["design"]);
        let kinds: Vec<(RelKind, &str)> = d.relationships.iter().map(|r| (r.kind, r.label.as_str())).collect();
        assert_eq!(kinds, [(RelKind::Dependency, "same syntax"), (RelKind::Conflict, ""), (RelKind::Dependency, "")]);
        let dep = &d.relationships[0];
        assert_eq!((dep.a, dep.b), (i("slash"), i("tables")), "a = prerequisite");
    }

    #[test]
    fn undeclared_nodes_and_unknown_milestones_warn_but_work() {
        let d = parse(SRC);
        let ghost = d.entity_index("ghost").expect("an edge creates its nodes, as in Mermaid");
        assert_eq!(d.entities[ghost].display_name(), "ghost");
        let tables = d.entity_index("tables").unwrap();
        assert_eq!(d.roadmap.as_ref().unwrap().tickets[tables].plan, Plan::Undecided);
        assert!(d.warnings.iter().any(|w| w.contains("v9.9")), "{:?}", d.warnings);
    }

    #[test]
    fn link_styles_chains_and_groups() {
        let d = parse("graph TD\na ==> b\nb --- c\nc -.-> d\na --> b & c\n%% group G: a\n");
        let kinds: Vec<RelKind> = d.relationships.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [RelKind::Dependency, RelKind::Conflict, RelKind::Dependency, RelKind::Dependency, RelKind::Dependency]);
        assert!(d.warnings.iter().any(|w| w.contains("group")), "group lines do not apply to roadmaps");
    }

    #[test]
    fn the_example_roadmap_parses_cleanly() {
        let d = parse(include_str!("../examples/roadmap.mmd"));
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let rm = d.roadmap.as_ref().unwrap();
        assert_eq!(rm.milestones, ["v2.0", "v2.1", "v2.2"]);
        assert!(crate::roadmap::analyze(&d).flags.is_empty(), "{:?}", crate::roadmap::analyze(&d).flags);
        assert_eq!(d.groups.len(), 7, "the subgraphs are the epics");
        assert!(d.relationships.iter().any(|r| r.kind == RelKind::Conflict), "WYSIWYG vs plain Markdown");
        assert!(rm.tickets.iter().any(|t| t.plan == Plan::In(1)), "offline editing is planned in v2.1");
        assert!(rm.tickets.iter().any(|t| t.plan == Plan::WontDo));
        assert!(d.entities.iter().any(|e| e.tags.iter().any(|t| t == "mobile")));
    }

    #[test]
    fn ampersands_inside_quoted_titles_stay_in_the_title() {
        let d = parse("flowchart LR\na[\"R & D\"] --> b\n");
        assert_eq!(d.entities.len(), 2, "{:?}", d.entities.iter().map(|e| &e.id).collect::<Vec<_>>());
        assert_eq!(d.entities[0].display_name(), "R & D");
        assert_eq!(d.relationships.len(), 1);
    }

    #[test]
    fn semicolons_end_statements() {
        let d = parse("graph TD;\n A-->B;\n B-->C;\n");
        let ids: Vec<&str> = d.entities.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["A", "B", "C"]);
        assert_eq!(d.relationships.len(), 2);
        let d = parse("graph TD; A-->B; B-->C\n");
        assert_eq!(d.relationships.len(), 2, "statements after the header on the same line");
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }

    #[test]
    fn text_between_the_dashes_is_a_label() {
        let d = parse("flowchart LR\na -- needs --> b\nc -. maybe .-> d\ne == hard ==> f\ng -- excludes --- h\n");
        let edges: Vec<(RelKind, &str)> = d.relationships.iter().map(|r| (r.kind, r.label.as_str())).collect();
        assert_eq!(edges, [(RelKind::Dependency, "needs"), (RelKind::Dependency, "maybe"), (RelKind::Dependency, "hard"), (RelKind::Conflict, "excludes")]);
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
    }

    #[test]
    fn edges_know_their_line_and_whether_it_is_shared() {
        let d = parse("flowchart LR\na --> b\nb --> c --> d\nx[\"X\"] --> y\np & q --> r\n");
        let lines: Vec<(usize, bool)> = d.roadmap.as_ref().unwrap().edge_lines.iter().map(|l| (l.line, l.shared)).collect();
        assert_eq!(lines, [(1, false), (2, true), (2, true), (3, true), (4, true), (4, true)]);
    }
}
