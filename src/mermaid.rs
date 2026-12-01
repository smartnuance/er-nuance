//! Parser for Mermaid `erDiagram` sources.
//!
//! Besides standard Mermaid syntax this understands group directives in comments, which
//! Mermaid itself ignores:
//!
//! ```text
//! %% group Billing: INVOICE, PAYMENT, "LINE ITEM"
//! %% describe INVOICE: What the customer is billed. Repeated lines start new paragraphs.
//! ```

use crate::model::{Attribute, Cardinality, Diagram, GroupDef, Relationship};

/// Parses either kind of diagram: a roadmap (`flowchart` / `graph`) or an ER diagram. The first
/// line that starts with a diagram keyword decides.
pub fn parse_any(text: &str) -> Diagram {
    let src = extract_source(text);
    match diagram_keyword(&src) {
        Some("flowchart" | "graph") => crate::flowchart::parse(&src),
        // The ER parser finds the diagram blocks itself, keeping file line numbers.
        _ => parse(text),
    }
}

const KEYWORDS: [&str; 3] = ["erDiagram", "flowchart", "graph"];

/// `text` without the byte-order mark some editors put first. It is on the first line only, so
/// line numbers stay the same.
fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn diagram_keyword(src: &str) -> Option<&'static str> {
    src.lines().find_map(|l| KEYWORDS.iter().copied().find(|k| l.trim_start().starts_with(k)))
}

/// If `src` is Markdown, returns its ```` ```mermaid ```` blocks of the kind the first one decides:
/// all `erDiagram` blocks, concatenated, or the first `flowchart` / `graph` block. Otherwise returns
/// `src` unchanged.
pub fn extract_source(src: &str) -> String {
    let src = without_bom(src);
    if !src.contains("```") {
        return src.to_owned();
    }
    let mut blocks: Vec<String> = Vec::new();
    let mut block: Option<String> = None;
    for line in src.lines() {
        let t = line.trim();
        match &mut block {
            None if t.starts_with("```") && t[3..].trim().eq_ignore_ascii_case("mermaid") => {
                block = Some(String::new());
            }
            None => {}
            Some(b) if t.starts_with("```") => {
                blocks.push(std::mem::take(b));
                block = None;
            }
            Some(b) => {
                b.push_str(line);
                b.push('\n');
            }
        }
    }
    let er = |b: &String| diagram_keyword(b) == Some("erDiagram");
    match blocks.iter().find(|b| diagram_keyword(b).is_some()) {
        None => src.to_owned(),
        Some(first) if er(first) => blocks.iter().filter(|b| er(b)).map(String::as_str).collect(),
        Some(first) => first.clone(),
    }
}

/// The 0-based content line ranges of the ```` ```mermaid ```` blocks of `text`, in order.
fn fenced_blocks(lines: &[&str]) -> Vec<std::ops::Range<usize>> {
    let mut start: Option<usize> = None;
    let mut blocks = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        match start {
            None if t.starts_with("```") && t[3..].trim().eq_ignore_ascii_case("mermaid") => start = Some(i + 1),
            None => {}
            Some(s) if t.starts_with("```") => {
                blocks.push(s..i);
                start = None;
            }
            Some(_) => {}
        }
    }
    if let Some(s) = start {
        blocks.push(s..lines.len());
    }
    blocks
}

fn block_keyword(lines: &[&str], r: &std::ops::Range<usize>) -> Option<&'static str> {
    diagram_keyword(&lines[r.clone()].join("\n"))
}

/// The 0-based line range of the roadmap source inside `text`: the content lines of the first
/// ```` ```mermaid ```` block whose diagram is a `flowchart` / `graph`, or all lines without fences.
/// `extract_source` returns exactly these lines for a roadmap.
pub fn diagram_lines(text: &str) -> std::ops::Range<usize> {
    let text = without_bom(text);
    let lines: Vec<&str> = text.lines().collect();
    if !text.contains("```") {
        return 0..lines.len();
    }
    let blocks = fenced_blocks(&lines);
    match blocks.iter().find(|r| block_keyword(&lines, r).is_some()) {
        Some(r) if block_keyword(&lines, r) != Some("erDiagram") => r.clone(),
        _ => 0..lines.len(),
    }
}

/// The 0-based line ranges of the ER diagram inside `text`: every ```` ```mermaid ```` block whose
/// diagram is an `erDiagram`, in order (the blocks `extract_source` concatenates), or all lines
/// when there are no such blocks.
#[allow(clippy::single_range_in_vec_init)]
pub fn er_blocks(text: &str) -> Vec<std::ops::Range<usize>> {
    let text = without_bom(text);
    let lines: Vec<&str> = text.lines().collect();
    if !text.contains("```") {
        return vec![0..lines.len()];
    }
    let er: Vec<_> = fenced_blocks(&lines)
        .into_iter()
        .filter(|r| block_keyword(&lines, r) == Some("erDiagram"))
        .collect();
    if er.is_empty() { vec![0..lines.len()] } else { er }
}

/// Takes the `#TAG` words out of a description line: `#` then a letter or `_`, then letters,
/// digits, `_` or `-`, as a whole word (trailing `.,;:` allowed). `C#` and `#3` are not tags.
pub(crate) fn split_tags(text: &str) -> (Vec<String>, String) {
    let tag = |w: &str| {
        let t = w.strip_prefix('#')?.trim_end_matches(['.', ',', ';', ':']);
        let mut cs = t.chars();
        let ok = cs.next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && cs.all(|c| c.is_alphanumeric() || c == '_' || c == '-');
        ok.then(|| t.to_owned())
    };
    if !text.split_whitespace().any(|w| tag(w).is_some()) {
        return (Vec::new(), text.to_owned());
    }
    let mut tags = Vec::new();
    let mut rest = Vec::new();
    for w in text.split_whitespace() {
        match tag(w) {
            Some(t) => tags.push(t),
            None => rest.push(w),
        }
    }
    (tags, rest.join(" "))
}

/// What one line of an ER diagram is (see [`scan`]).
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// The `erDiagram` line.
    Erd,
    /// `ID {`, `ID { … }`, `ID { field`: an entity block starts (and `closes` on the same line).
    Header {
        id: String,
        label: Option<String>,
        inline: Option<Attribute>,
        closes: bool,
    },
    /// A field line in a block; `closes` when the line also ends the block (`int x }`).
    Field {
        id: String,
        attr: Attribute,
        closes: bool,
    },
    /// A line that only closes a block: `}`.
    Close,
    /// A bare entity declaration.
    Bare { id: String, label: Option<String> },
    /// A relationship; `a_tok` / `b_tok` are the entity references as written.
    Rel {
        a: String,
        b: String,
        a_tok: String,
        b_tok: String,
        la: Option<String>,
        lb: Option<String>,
        card_a: Cardinality,
        card_b: Cardinality,
        identifying: bool,
        label: String,
    },
    /// `%% describe ID: text`.
    Describe { id: String, text: String },
    /// `%% group Name: A, B`.
    Group { name: String, members: Vec<String> },
    /// A business rule line: `%% rule …` (see [`crate::rules`]).
    Rule(crate::rules::Directive),
    /// Blank lines, comments, front matter, keywords the navigator ignores.
    Skip,
    /// A line that could not be read: the warning.
    Bad(String),
    /// A line in a block that could not be read but ends the block (`bad }`): the warning.
    BadClose(String),
}

/// A line of the text (0-based, in the whole text) and what it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Scanned {
    pub line: usize,
    pub item: Item,
}

/// Classifies every line of the ER diagram blocks of `text` (see [`er_blocks`]), in order. The
/// n-th `Rel` is the n-th relationship of [`parse`]; the fields of an entity come in the order of
/// its attributes.
pub fn scan(text: &str) -> Vec<Scanned> {
    let text = without_bom(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let mut front_matter = false;
    let mut seen_content = false;
    for block in er_blocks(text) {
        for no in block {
            let item = scan_line(lines[no], no + 1, &mut current, &mut front_matter, &mut seen_content);
            out.push(Scanned { line: no, item });
        }
    }
    if current.is_some() {
        out.push(Scanned {
            line: lines.len(),
            item: Item::Bad("unterminated entity block at end of file".to_owned()),
        });
    }
    out
}

fn scan_line(
    raw: &str,
    lineno: usize,
    current: &mut Option<String>,
    front_matter: &mut bool,
    seen_content: &mut bool,
) -> Item {
    let line = raw.trim();
    if line.is_empty() {
        return Item::Skip;
    }
    if line == "---" && (*front_matter || !*seen_content) {
        *front_matter = !*front_matter;
        return Item::Skip;
    }
    *seen_content = true;
    if *front_matter {
        return Item::Skip;
    }
    if let Some(rest) = line.strip_prefix("%%") {
        let rest = rest.trim();
        if let Some(body) = directive(rest, "describe") {
            return match body.split_once(':') {
                Some((id, text)) => Item::Describe {
                    id: unquote(id.trim()).to_owned(),
                    text: text.trim().to_owned(),
                },
                None => Item::Bad(format!("line {lineno}: describe directive without `:`")),
            };
        }
        let Some(group) = directive(rest, "group") else {
            return crate::rules::directive(rest).map_or(Item::Skip, Item::Rule);
        };
        let Some((name, members)) = group.split_once(':') else {
            return Item::Bad(format!("group directive without `:` — `{rest}`"));
        };
        return Item::Group {
            name: unquote(name.trim()).to_owned(),
            members: members
                .split(',')
                .map(|m| unquote(m.trim()).to_owned())
                .filter(|m| !m.is_empty())
                .collect(),
        };
    }

    if let Some(id) = current.clone() {
        let (content, closes) = match line.strip_suffix('}') {
            Some(c) => (c.trim(), true),
            None => (line, false),
        };
        if closes {
            *current = None;
        }
        if content.is_empty() {
            return if closes { Item::Close } else { Item::Skip };
        }
        let warning = format!("line {lineno}: cannot parse attribute `{content}`");
        return match parse_attribute(content) {
            Some(attr) => Item::Field { id, attr, closes },
            None if closes => Item::BadClose(warning),
            None => Item::Bad(warning),
        };
    }

    let first_word = line.split_whitespace().next().unwrap_or("");
    if first_word.starts_with("erDiagram") {
        return Item::Erd;
    }
    if matches!(
        first_word,
        "direction" | "title" | "accTitle" | "accDescr" | "classDef" | "class" | "style"
    ) || first_word.starts_with("accTitle:")
        || first_word.starts_with("accDescr:")
        || first_word.starts_with("title:")
    {
        return Item::Skip;
    }

    if let Some(rel) = relationship_item(line) {
        return rel;
    }

    if let Some(brace) = find_outside_quotes(line, '{') {
        let head = line[..brace].trim();
        let tail = line[brace + 1..].trim();
        let Some((id, label)) = parse_entity_ref(head) else {
            return Item::Bad(format!("line {lineno}: cannot parse entity `{head}`"));
        };
        let (inner, closes) = match tail.strip_suffix('}') {
            Some(inner) => (inner.trim(), true),
            None => (tail, false),
        };
        let inline = if inner.is_empty() { None } else { parse_attribute(inner) };
        if !closes {
            *current = Some(id.clone());
        }
        return Item::Header { id, label, inline, closes };
    }

    let toks = tokenize(line);
    if toks.len() == 1
        && let Some((id, label)) = parse_entity_ref(&toks[0])
    {
        return Item::Bare { id, label };
    }
    Item::Bad(format!("line {lineno}: ignored `{line}`"))
}

pub fn parse(src: &str) -> Diagram {
    let mut d = Diagram::default();
    let mut descriptions: Vec<(String, String)> = Vec::new();
    let set_label = |d: &mut Diagram, id: &str, label: Option<String>| {
        let e = d.ensure_entity(id);
        if label.is_some() {
            d.entities[e].label = label;
        }
        e
    };
    let mut rule_lines: Vec<(usize, crate::rules::Directive)> = Vec::new();
    // Whether an entity block is open, and the rule lines written inside one.
    let (mut open, mut in_block) = (false, Vec::new());
    for s in scan(src) {
        match s.item {
            Item::Erd | Item::Skip => {}
            Item::Close => open = false,
            Item::Header { id, label, inline, closes } => {
                let e = set_label(&mut d, &id, label);
                d.entities[e].attributes.extend(inline);
                open = !closes;
            }
            Item::Field { id, attr, closes } => {
                let e = d.ensure_entity(&id);
                d.entities[e].attributes.push(attr);
                open &= !closes;
            }
            Item::Rule(dir) => {
                if open && dir.is_rule_line() {
                    in_block.push(s.line);
                }
                rule_lines.push((s.line, dir));
            }
            Item::Bare { id, label } => {
                set_label(&mut d, &id, label);
            }
            Item::Rel { a, b, la, lb, card_a, card_b, identifying, label, .. } => {
                let a = set_label(&mut d, &a, la);
                let b = set_label(&mut d, &b, lb);
                d.relationships.push(Relationship {
                    a,
                    b,
                    card_a,
                    card_b,
                    identifying,
                    label,
                    kind: crate::model::RelKind::Er,
                });
            }
            Item::Describe { id, text } => descriptions.push((id, text)),
            Item::Group { name, members } => match d.groups.iter_mut().find(|g| g.name == name) {
                Some(g) => g.members.extend(members),
                None => d.groups.push(GroupDef { name, members }),
            },
            Item::Bad(w) => d.warnings.push(w),
            Item::BadClose(w) => {
                open = false;
                d.warnings.push(w);
            }
        }
    }

    for (id, text) in descriptions {
        let Some(e) = d.entity_index(&id) else {
            d.warnings.push(format!("describe: unknown entity `{id}`"));
            continue;
        };
        let (tags, text) = split_tags(&text);
        for t in tags {
            if !d.tags.contains(&t) {
                d.tags.push(t.clone());
            }
            if !d.entities[e].tags.contains(&t) {
                d.entities[e].tags.push(t);
            }
        }
        if text.is_empty() {
            continue;
        }
        let desc = d.entities[e].description.get_or_insert_with(String::new);
        if !desc.is_empty() {
            desc.push('\n');
        }
        desc.push_str(&text);
    }
    for g in &d.groups {
        for m in &g.members {
            if d.entity_index(m).is_none() {
                d.warnings
                    .push(format!("group `{}`: unknown entity `{m}`", g.name));
            }
        }
    }
    let mut rules = crate::rules::fold(rule_lines, &d);
    rules.misplaced(in_block, stray_rule_lines(src));
    d.rules = rules;
    d
}

/// The lines of a Markdown text that read as rule lines but stand outside every code fence, where
/// nothing reads them. None when the text has no fenced ER diagram.
fn stray_rule_lines(text: &str) -> Vec<usize> {
    let text = without_bom(text);
    let lines: Vec<&str> = text.lines().collect();
    let blocks = er_blocks(text);
    if blocks.len() == 1 && blocks[0] == (0..lines.len()) {
        return Vec::new();
    }
    let (mut fenced, mut stray) = (false, Vec::new());
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with("```") {
            fenced = !fenced;
        } else if !fenced
            && let Some(rest) = t.strip_prefix("%%")
            && crate::rules::directive(rest.trim()).is_some_and(|d| d.is_rule_line())
        {
            stray.push(i);
        }
    }
    stray
}

/// `group …` / `@group …` → the text after the keyword.
pub(crate) fn directive<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let text = text.strip_prefix('@').unwrap_or(text);
    text.strip_prefix(keyword)
        .filter(|r| r.starts_with(char::is_whitespace))
}

/// A relationship line, if `line` is one.
fn relationship_item(line: &str) -> Option<Item> {
    let (lhs, label) = match find_label_colon(line) {
        Some(i) => (&line[..i], unquote(line[i + 1..].trim()).to_owned()),
        None => (line, String::new()),
    };
    let toks = tokenize(lhs);
    if toks.len() < 3 {
        return None;
    }
    let (card_a, identifying, card_b) = if toks.len() == 3 {
        parse_symbolic(&toks[1])
    } else {
        None
    }
    .or_else(|| parse_words(&toks[1..toks.len() - 1].join(" ")))?;
    let a_tok = toks[0].clone();
    let b_tok = toks[toks.len() - 1].clone();
    let (a, la) = parse_entity_ref(&a_tok)?;
    let (b, lb) = parse_entity_ref(&b_tok)?;
    Some(Item::Rel { a, b, a_tok, b_tok, la, lb, card_a, card_b, identifying, label })
}

/// `||--o{`, `}|..|{`, …
fn parse_symbolic(tok: &str) -> Option<(Cardinality, bool, Cardinality)> {
    let (sep, identifying) = if tok.contains("--") {
        ("--", true)
    } else if tok.contains("..") {
        ("..", false)
    } else {
        return None;
    };
    let (l, r) = tok.split_once(sep)?;
    let valid = |s: &str| s.len() == 2 && s.chars().all(|c| matches!(c, '|' | 'o' | '{' | '}'));
    if !valid(l) || !valid(r) {
        return None;
    }
    Some((symbol_card(l), identifying, symbol_card(r)))
}

fn symbol_card(s: &str) -> Cardinality {
    let many = s.contains('{') || s.contains('}');
    let zero = s.contains('o');
    match (many, zero) {
        (true, true) => Cardinality::ZeroOrMany,
        (true, false) => Cardinality::OneOrMany,
        (false, true) => Cardinality::ZeroOrOne,
        (false, false) => Cardinality::ExactlyOne,
    }
}

/// `one or more to zero or many`, `1 optionally to 0+`, …
fn parse_words(text: &str) -> Option<(Cardinality, bool, Cardinality)> {
    let text = text.to_ascii_lowercase();
    let (l, r, identifying) = if let Some((l, r)) = text.split_once(" optionally to ") {
        (l, r, false)
    } else {
        let (l, r) = text.split_once(" to ")?;
        (l, r, true)
    };
    Some((word_card(l.trim())?, identifying, word_card(r.trim())?))
}

fn word_card(s: &str) -> Option<Cardinality> {
    Some(match s {
        "one or zero" | "zero or one" => Cardinality::ZeroOrOne,
        "only one" | "1" | "one" => Cardinality::ExactlyOne,
        "zero or more" | "zero or many" | "many(0)" | "0+" => Cardinality::ZeroOrMany,
        "one or more" | "one or many" | "many(1)" | "1+" => Cardinality::OneOrMany,
        _ => return None,
    })
}

/// `type name PK, FK "comment"`
fn parse_attribute(text: &str) -> Option<Attribute> {
    let toks = tokenize(text);
    if toks.len() < 2 {
        return None;
    }
    let mut a = Attribute {
        ty: toks[0].clone(),
        name: unquote(&toks[1]).to_owned(),
        ..Default::default()
    };
    for t in &toks[2..] {
        if t.starts_with('"') {
            a.comment = Some(unquote(t).to_owned());
        } else {
            a.keys.extend(
                t.split(',')
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    Some(a)
}

/// `NAME`, `"Name with spaces"`, `p["Person"]`, `p[Person]`, `NAME:::cssClass`.
pub(crate) fn parse_entity_ref(tok: &str) -> Option<(String, Option<String>)> {
    let tok = tok.trim();
    let tok = match tok.find(":::") {
        Some(i) if !tok.starts_with('"') => &tok[..i],
        _ => tok,
    };
    if tok.is_empty() {
        return None;
    }
    if tok.starts_with('"') {
        return Some((unquote(tok).to_owned(), None));
    }
    if let Some(open) = tok.find('[') {
        let id = &tok[..open];
        let alias = tok[open + 1..].strip_suffix(']')?;
        return Some((id.to_owned(), Some(unquote(alias.trim()).to_owned())));
    }
    if tok
        .chars()
        .any(|c| matches!(c, '{' | '}' | '|' | ':' | '"'))
    {
        return None;
    }
    Some((tok.to_owned(), None))
}

/// Whitespace split that keeps quoted sections (including their quotes) together.
pub(crate) fn tokenize(s: &str) -> Vec<String> {
    let mut toks = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        if c == '"' {
            quoted = !quoted;
            cur.push(c);
        } else if c.is_whitespace() && !quoted {
            if !cur.is_empty() {
                toks.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    toks
}

pub(crate) fn unquote(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s)
}

pub(crate) fn find_outside_quotes(s: &str, needle: char) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        if c == '"' {
            quoted = !quoted;
        } else if c == needle && !quoted {
            return Some(i);
        }
    }
    None
}

/// The `:` separating a relationship from its label, skipping `:::class` markers.
pub(crate) fn find_label_colon(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut quoted = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => quoted = !quoted,
            b':' if !quoted => {
                if b[i..].starts_with(b":::") {
                    i += 3;
                    continue;
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn diagram_lines_point_into_the_markdown_block() {
        let md = "# Plan\n\ntext\n```mermaid\nflowchart LR\na --> b\n```\nmore\n";
        assert_eq!(super::diagram_lines(md), 4..6);
        assert_eq!(super::diagram_lines("flowchart LR\na --> b\n"), 0..2);
    }

    #[test]
    fn scan_reports_file_lines_across_markdown_blocks() {
        let md = "# T\n```mermaid\nerDiagram\n  A ||--o{ B : \"x\"\n```\nprose\n```mermaid\nerDiagram\n  C {\n    int id PK\n  }\n```\n";
        assert_eq!(er_blocks(md), vec![2..4, 7..11]);
        let items = scan(md);
        let at = |l: usize| &items.iter().find(|s| s.line == l).unwrap().item;
        assert!(matches!(at(3), Item::Rel { a_tok, b, .. } if a_tok == "A" && b == "B"));
        assert!(matches!(at(8), Item::Header { id, .. } if id == "C"));
        assert!(matches!(at(9), Item::Field { id, attr, closes: false } if id == "C" && attr.name == "id"));
        assert!(matches!(at(10), Item::Close));
        assert!(items.iter().all(|s| s.line != 5), "prose is not scanned");
    }

    #[test]
    fn a_byte_order_mark_is_not_part_of_the_first_line() {
        let d = parse("\u{feff}erDiagram\nA ||--o{ B : x\n");
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        assert_eq!(d.entities.len(), 2);
        assert!(parse_any("\u{feff}flowchart LR\na --> b\n").is_roadmap());
        let md = "\u{feff}```mermaid\nerDiagram\nA ||--o{ B : x\n```\n";
        assert_eq!(er_blocks(md), vec![1..3]);
        assert_eq!(parse_any(md).entities.len(), 2);
        assert_eq!(diagram_lines("\u{feff}```mermaid\nflowchart LR\na --> b\n```\n"), 1..3);
        assert!(extract_source("\u{feff}```mermaid\nflowchart LR\na --> b\n```\n").starts_with("flowchart"));
    }

    #[test]
    fn scan_marks_one_line_fields() {
        let items = scan("erDiagram\nA { int x }\nB {\n int y }\n");
        assert!(matches!(&items[1].item, Item::Header { inline: Some(a), closes: true, .. } if a.name == "x"));
        assert!(matches!(&items[3].item, Item::Field { closes: true, .. }));
    }

    #[test]
    fn scan_reads_rule_lines_and_leaves_other_comments() {
        let items = scan("erDiagram\n%% rule aaa invariant on A: A.\n%% a comment\n%% group G: A\nA\n");
        assert!(matches!(&items[1].item, Item::Rule(crate::rules::Directive::Rule { id, .. }) if id == "aaa"));
        assert_eq!(items[2].item, Item::Skip);
        assert!(matches!(&items[3].item, Item::Group { name, .. } if name == "G"));
    }

    #[test]
    fn scan_keeps_alias_tokens() {
        let items = scan("erDiagram\np[\"Person\"] ||--|{ q : has\n");
        assert!(matches!(&items[1].item, Item::Rel { a, a_tok, la, .. }
            if a == "p" && a_tok == "p[\"Person\"]" && la.as_deref() == Some("Person")));
    }

    #[test]
    fn parse_any_picks_the_diagram_kind() {
        assert!(parse_any("flowchart LR\na --> b\n").is_roadmap());
        assert!(!parse_any("erDiagram\nA ||--o{ B : x\n").is_roadmap());
        let md = "# Plan\n```mermaid\nflowchart LR\na --> b\n```\n";
        assert!(parse_any(md).is_roadmap());
    }

    use super::*;
    use Cardinality::*;

    const SAMPLE: &str = r#"
---
title: Shop
---
erDiagram
    %% group Sales: CUSTOMER, ORDER
    %% group "Catalog": PRODUCT
    CUSTOMER ||--o{ ORDER : places
    ORDER ||--|{ LINE-ITEM : contains
    PRODUCT }|..o| LINE-ITEM : "is in"
    CUSTOMER {
        string name PK "the name"
        string email UK
        int addressId FK, UK
    }
    p["Person Alias"] {
        varchar(255) title
    }
    "Spaced Name" {}
    CAR 1 to zero or more DRIVER : allows
    CAR one or more optionally to 1 GARAGE : parks
    LONELY
"#;

    #[test]
    fn parses_entities_relationships_and_groups() {
        let d = parse(SAMPLE);
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        let names: Vec<_> = d.entities.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            names,
            [
                "CUSTOMER",
                "ORDER",
                "LINE-ITEM",
                "PRODUCT",
                "p",
                "Spaced Name",
                "CAR",
                "DRIVER",
                "GARAGE",
                "LONELY"
            ]
        );
        assert_eq!(d.entities[4].display_name(), "Person Alias");

        let r = &d.relationships;
        assert_eq!(r.len(), 5);
        assert_eq!(
            (r[0].card_a, r[0].card_b, r[0].identifying),
            (ExactlyOne, ZeroOrMany, true)
        );
        assert_eq!(r[1].card_b, OneOrMany);
        assert_eq!(
            (r[2].card_a, r[2].card_b, r[2].identifying),
            (OneOrMany, ZeroOrOne, false)
        );
        assert_eq!(r[2].label, "is in");
        assert_eq!((r[3].card_a, r[3].card_b), (ExactlyOne, ZeroOrMany));
        assert_eq!(
            (r[4].card_a, r[4].card_b, r[4].identifying),
            (OneOrMany, ExactlyOne, false)
        );

        let c = &d.entities[0].attributes;
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].comment.as_deref(), Some("the name"));
        assert_eq!(c[0].keys, ["PK"]);
        assert_eq!(c[2].keys, ["FK", "UK"]);
        assert_eq!(d.entities[4].attributes[0].ty, "varchar(255)");

        assert_eq!(d.groups.len(), 2);
        assert_eq!(d.groups[0].members, ["CUSTOMER", "ORDER"]);
        assert_eq!(d.groups[1].name, "Catalog");
    }

    #[test]
    fn descriptions_attach_to_entities() {
        let d = parse(
            "erDiagram\n%% describe A: First: with colon.\n%% describe A: Second.\n%% @describe \"B\": *b*\n%% describe NOPE: x\nA ||--|| B : r\n",
        );
        assert_eq!(
            d.entities[0].description.as_deref(),
            Some("First: with colon.\nSecond.")
        );
        assert_eq!(d.entities[1].description.as_deref(), Some("*b*"));
        assert_eq!(d.warnings.len(), 1);
    }

    #[test]
    fn tags_come_out_of_descriptions() {
        let d = parse(
            "erDiagram\n%% describe A: #CONSUMER A consumer of #events, see C# and issue #3.\n%% describe B: #ops #CONSUMER\n%% describe A: #ops\nA ||--|| B : r\n",
        );
        assert_eq!(d.entities[0].tags, ["CONSUMER", "events", "ops"]);
        assert_eq!(
            d.entities[0].description.as_deref(),
            Some("A consumer of see C# and issue #3.")
        );
        assert_eq!(d.entities[1].tags, ["ops", "CONSUMER"]);
        assert_eq!(
            d.entities[1].description, None,
            "a line of only tags adds no text"
        );
        assert_eq!(d.tags, ["CONSUMER", "events", "ops"]);
        assert_eq!(d.tag_index("ops"), Some(2));
        assert_eq!(
            split_tags("x #a-b_1: y"),
            (vec!["a-b_1".to_owned()], "x y".to_owned())
        );
        assert_eq!(split_tags("keep  spacing # here").1, "keep  spacing # here");
    }

    #[test]
    fn warns_on_unknown_group_members() {
        let d = parse("erDiagram\n%% group G: A, NOPE\nA ||--|| B : x\n");
        assert_eq!(d.warnings.len(), 1);
    }

    #[test]
    fn extracts_mermaid_from_markdown() {
        let md = "# Doc\n```mermaid\nerDiagram\nA ||--|| B : x\n```\ntext\n```mermaid\nflowchart LR\nA-->B\n```\n```mermaid\nerDiagram\nC ||--|| D : y\n```\n";
        let d = parse(&extract_source(md));
        assert_eq!(d.entities.len(), 4, "all ER blocks, concatenated");
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        // The first diagram block decides the kind.
        let md = "```mermaid\nflowchart LR\nA-->B\n```\n```mermaid\nerDiagram\nA ||--|| B : x\n```\n";
        assert!(extract_source(md).starts_with("flowchart"));
    }

    #[test]
    fn class_shorthand_is_ignored() {
        let d = parse("erDiagram\nA:::foo ||--o{ B:::bar : rel\n");
        assert_eq!(d.entities[0].id, "A");
        assert_eq!(d.relationships[0].label, "rel");
    }
}
