//! Decision tables: the cases of a rule of kind `decision`.
//!
//! ```text
//! %% rule loyalty_tier case: points<1000 => tier=bronze
//! %% rule loyalty_tier case: points=1000..<5000 => tier=silver
//! %% rule loyalty_tier case: otherwise => tier=gold
//! ```
//!
//! A case is conditions (`name OP value`) and outcomes (`name=value`). The cases of a table are
//! mutually exclusive and unordered. [`check`] looks for overlaps, gaps and cases that can never
//! match by trying representative values: a lint, not a proof.

use std::collections::BTreeSet;
use std::fmt;
use std::ops::Range;

use crate::mermaid::tokenize;
use crate::model::Diagram;
use crate::rules::{self, Code, Finding, Kind, Rule, Target, Verdict};

/// Tables with more combinations of representative values than this are not analysed.
pub const MAX_COMBINATIONS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Op {
    fn text(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }

    fn ordered(self) -> bool {
        matches!(self, Self::Lt | Self::Le | Self::Gt | Self::Ge)
    }
}

/// A value as written. A quoted value is text, even if it looks like a number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lit {
    pub text: String,
    pub quoted: bool,
}

impl Lit {
    fn parse(tok: &str) -> Lit {
        match tok.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            Some(inner) => Lit { text: inner.to_owned(), quoted: true },
            None => Lit { text: tok.to_owned(), quoted: false },
        }
    }

    fn number(&self) -> Option<f64> {
        if self.quoted { None } else { number(&self.text) }
    }

    /// Whether it starts like a number (a digit or `-`) without being one.
    fn almost_a_number(&self) -> bool {
        !self.quoted && self.text.starts_with(|c: char| c.is_ascii_digit() || c == '-') && self.number().is_none()
    }
}

impl fmt::Display for Lit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.quoted { write!(f, "\"{}\"", self.text) } else { f.write_str(&self.text) }
    }
}

/// A plain number: digits, an optional leading `-`, an optional `.` and more digits.
fn number(s: &str) -> Option<f64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if all_digits(int) && all_digits(frac) { s.parse().ok() } else { None }
}

/// The right side of a condition.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// One value, or alternatives `a|b|c`.
    Any(Vec<Lit>),
    /// `lo..hi` (both ends included) or `lo..<hi`.
    Range { lo: Lit, hi: Lit, open: bool },
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any(lits) => f.write_str(&lits.iter().map(Lit::to_string).collect::<Vec<_>>().join("|")),
            Self::Range { lo, hi, open } => write!(f, "{lo}..{}{hi}", if *open { "<" } else { "" }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cond {
    pub name: String,
    pub op: Op,
    pub value: Value,
}

impl fmt::Display for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}{}", self.name, self.op.text(), self.value)
    }
}

/// One line of a table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Case {
    pub conds: Vec<Cond>,
    /// The case that applies when no other does. It has no conditions.
    pub otherwise: bool,
    /// (name, value), in the order written.
    pub outs: Vec<(String, Lit)>,
    /// 0-based file line.
    pub line: usize,
}

impl fmt::Display for Case {
    /// The case as it is written after `case:`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let conds: Vec<String> = self.conds.iter().map(Cond::to_string).collect();
        let outs: Vec<String> = self.outs.iter().map(|(n, v)| format!("{n}={v}")).collect();
        let left = if self.otherwise { "otherwise".to_owned() } else { conds.join(" ") };
        write!(f, "{left} => {}", outs.join(" "))
    }
}

/// The position of the first `needle` character of `s` that is not inside quotes.
fn find_unquoted(s: &str, needle: &[char]) -> Option<usize> {
    let mut quoted = false;
    s.char_indices().find_map(|(i, c)| {
        if c == '"' {
            quoted = !quoted;
        }
        (!quoted && needle.contains(&c)).then_some(i)
    })
}

/// Splits at `|` that are not inside quotes.
fn alternatives(s: &str) -> Vec<&str> {
    let (mut parts, mut rest) = (Vec::new(), s);
    while let Some(i) = find_unquoted(rest, &['|']) {
        parts.push(&rest[..i]);
        rest = &rest[i + 1..];
    }
    parts.push(rest);
    parts
}

const COND: &str = "a condition is `name OP value` without spaces, as in `points<1000`";

fn parse_cond(tok: &str) -> Result<Cond, String> {
    let at = find_unquoted(tok, &['<', '>', '=', '!']).filter(|&i| i > 0);
    let Some(at) = at else {
        return Err(match tok {
            "else" | "default" => format!("`{tok}` is not a keyword here: the case for everything else is `otherwise`"),
            "and" | "AND" | "&&" => format!("conditions are separated by spaces, without `{tok}`"),
            _ => format!("`{tok}` is not a condition: {COND}"),
        });
    };
    let (name, rest) = tok.split_at(at);
    let (op, len) = match rest {
        r if r.starts_with("==") => return Err(format!("`{tok}`: write `=`, not `==`")),
        r if r.starts_with("<>") => return Err(format!("`{tok}`: write `!=`, not `<>`")),
        r if r.starts_with("<=") => (Op::Le, 2),
        r if r.starts_with(">=") => (Op::Ge, 2),
        r if r.starts_with("!=") => (Op::Ne, 2),
        r if r.starts_with('=') => (Op::Eq, 1),
        r if r.starts_with('<') => (Op::Lt, 1),
        r if r.starts_with('>') => (Op::Gt, 1),
        _ => return Err(format!("`{tok}` is not a condition: {COND}")),
    };
    let text = &rest[len..];
    if text.is_empty() {
        return Err(format!("`{tok}` has no value: {COND}"));
    }
    if !text.starts_with('"')
        && let Some((lo, hi)) = text.split_once("..")
    {
        let (hi, open) = match hi.strip_prefix('<') {
            Some(hi) => (hi, true),
            None => (hi, false),
        };
        let range = || Value::Range { lo: Lit::parse(lo), hi: Lit::parse(hi), open };
        return match (number(lo), number(hi)) {
            (Some(_), Some(_)) if op != Op::Eq => Err(format!("`{tok}`: a range goes with `=`")),
            (Some(a), Some(b)) if a < b || (a == b && !open) => Ok(Cond { name: name.to_owned(), op, value: range() }),
            (Some(_), Some(_)) => Err(format!("`{tok}`: the range is empty")),
            _ => Err(format!("`{tok}`: a range is two plain numbers, `1000..4999` or `1000..<5000`")),
        };
    }
    let lits: Vec<Lit> = alternatives(text).into_iter().map(Lit::parse).collect();
    if lits.iter().any(|l| l.text.is_empty() && !l.quoted) {
        return Err(format!("`{tok}` has an empty alternative"));
    }
    if op.ordered() && lits.len() > 1 {
        return Err(format!("`{tok}`: `{}` takes one number, not alternatives", op.text()));
    }
    Ok(Cond { name: name.to_owned(), op, value: Value::Any(lits) })
}

fn parse_out(tok: &str) -> Result<(String, Lit), String> {
    let shape = || format!("`{tok}` is not an outcome: write `name=value`, as in `tier=gold`");
    let at = find_unquoted(tok, &['=']).filter(|&i| i > 0).ok_or_else(shape)?;
    let (name, value) = (&tok[..at], &tok[at + 1..]);
    if value.starts_with('=') {
        return Err(format!("`{tok}`: write `=`, not `==`"));
    }
    if value.is_empty() || name.contains(['<', '>', '!']) {
        return Err(shape());
    }
    Ok((name.to_owned(), Lit::parse(value)))
}

/// Reads what follows `case:`.
pub(crate) fn parse_case(body: &str) -> Result<Case, String> {
    let toks = tokenize(body);
    let arrow = toks.iter().position(|t| t == "=>");
    let Some(arrow) = arrow else {
        let other = toks.iter().find(|t| ["->", "-->", "⇒", "→"].contains(&t.as_str()));
        return Err(match (other, toks.iter().any(|t| t.contains("=>"))) {
            (Some(o), _) => format!("write `=>` between conditions and outcomes, not `{o}`"),
            (None, true) => "put spaces around `=>`".to_owned(),
            (None, false) => "a case is `<conditions> => <outcomes>`, as in `points<1000 => tier=bronze`".to_owned(),
        });
    };
    let (left, right) = (&toks[..arrow], &toks[arrow + 1..]);
    if right.is_empty() {
        return Err("a case needs an outcome after `=>`: `name=value`".to_owned());
    }
    if let Some(tok) = toks.iter().find(|t| t.len() > 1 && t.ends_with(',')) {
        return Err(format!("`{tok}`: conditions and outcomes are separated by spaces, not commas"));
    }
    let mut case = Case { otherwise: left.len() == 1 && left[0] == "otherwise", ..Default::default() };
    if left.is_empty() {
        return Err("a case needs conditions before `=>`, or `otherwise`".to_owned());
    }
    if !case.otherwise {
        case.conds = left.iter().map(|t| parse_cond(t)).collect::<Result<_, _>>()?;
    }
    case.outs = right.iter().map(|t| parse_out(t)).collect::<Result<_, _>>()?;
    for (i, (name, _)) in case.outs.iter().enumerate() {
        if case.outs[..i].iter().any(|(n, _)| n == name) {
            return Err(format!("the outcome `{name}` is set twice"));
        }
    }
    Ok(case)
}

/// The byte ranges of the names (of conditions and outcomes) in a line `%% rule <id> case: …`.
pub(crate) fn name_spans(line: &str) -> Vec<Range<usize>> {
    let Some(colon) = crate::mermaid::find_outside_quotes(line, ':') else { return Vec::new() };
    let body = colon + 1;
    let mut spans = Vec::new();
    let (mut start, mut quoted) = (None, false);
    let token = |s: usize, e: usize, spans: &mut Vec<Range<usize>>| {
        let tok = &line[s..e];
        if tok != "=>" && tok != "otherwise"
            && let Some(at) = find_unquoted(tok, &['<', '>', '=', '!']).filter(|&i| i > 0)
        {
            spans.push(s..s + at);
        }
    };
    for (i, c) in line.char_indices().filter(|(i, _)| *i >= body) {
        if c == '"' {
            quoted = !quoted;
        }
        if c.is_whitespace() && !quoted {
            if let Some(s) = start.take() {
                token(s, i, &mut spans);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        token(s, line.len(), &mut spans);
    }
    spans
}

/// What a name in a case stands for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Bound {
    /// A field of the model: entity index, attribute index.
    Field(usize, usize),
    /// A term: there is a `definition` rule with this id.
    Term,
    /// An outcome of another decision.
    Outcome,
    /// Nothing: probably a typo.
    Unknown,
    /// A bare name that is a field of several targets: those fields, as `ENTITY.field`.
    Ambiguous(Vec<String>),
    /// A dotted name that does not resolve: the code and what is missing.
    Missing(Code, String),
}

/// What `name` stands for in the cases of `rule`: `ENTITY.field`, or bare: the field of exactly
/// one target, the id of a definition, or an outcome of another decision.
pub(crate) fn bound(d: &Diagram, rule: &Rule, name: &str) -> Bound {
    let attr = |e: usize, field: &str| d.entities[e].attributes.iter().position(|a| a.name == field);
    if name.contains('.') || name.starts_with('"') {
        return match rules::entity_or_field(name, d) {
            Target::Field(entity, field) => match d.entity_index(&entity) {
                None => Bound::Missing(Code::UnknownEntity, format!("no entity `{entity}`")),
                Some(e) => match attr(e, &field) {
                    Some(a) => Bound::Field(e, a),
                    None => Bound::Missing(Code::UnknownField, format!("`{entity}` has no field `{field}`")),
                },
            },
            _ => Bound::Missing(Code::UnknownField, format!("`{name}` is an entity, not a field")),
        };
    }
    let mut fields: Vec<(usize, usize)> = Vec::new();
    for t in &rule.targets {
        let hit = match t {
            Target::Field(entity, field) if field == name => d.entity_index(entity).and_then(|e| Some((e, attr(e, name)?))),
            Target::Entity(entity) => d.entity_index(entity).and_then(|e| Some((e, attr(e, name)?))),
            _ => None,
        };
        fields.extend(hit.filter(|h| !fields.contains(h)));
    }
    match fields[..] {
        [(e, a)] => return Bound::Field(e, a),
        [] => {}
        _ => return Bound::Ambiguous(fields.iter().map(|&(e, _)| format!("{}.{name}", d.entities[e].id)).collect()),
    }
    let others = || d.rules.rules.iter().filter(|r| r.id != rule.id);
    if others().any(|r| r.kind == Kind::Definition && r.id == name) {
        Bound::Term
    } else if others().any(|r| r.kind == Kind::Decision && r.cases.iter().any(|c| c.outs.iter().any(|(n, _)| n == name))) {
        Bound::Outcome
    } else {
        Bound::Unknown
    }
}

/// The table of a rule as columns and rows of text, for the details grid and for Markdown.
pub struct Table {
    /// Input names, in the order first written.
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    /// One per case: a cell per input (empty: any value), then a cell per output.
    pub rows: Vec<(Vec<String>, Vec<String>)>,
}

pub fn table(rule: &Rule) -> Table {
    let mut inputs: Vec<String> = Vec::new();
    let mut outputs: Vec<String> = Vec::new();
    for c in &rule.cases {
        for cond in &c.conds {
            if !inputs.contains(&cond.name) {
                inputs.push(cond.name.clone());
            }
        }
        for (name, _) in &c.outs {
            if !outputs.contains(name) {
                outputs.push(name.clone());
            }
        }
    }
    let rows = rule
        .cases
        .iter()
        .map(|c| {
            let mut cells: Vec<String> = inputs
                .iter()
                .map(|name| {
                    let conds = c.conds.iter().filter(|k| k.name == *name);
                    conds.map(|k| format!("{}{}", if k.op == Op::Eq { "" } else { k.op.text() }, k.value)).collect::<Vec<_>>().join(" and ")
                })
                .collect();
            if c.otherwise && let Some(first) = cells.first_mut() {
                *first = "otherwise".to_owned();
            }
            let outs = outputs.iter().map(|name| c.outs.iter().find(|(n, _)| n == name).map(|(_, v)| v.text.clone()).unwrap_or_default());
            (cells, outs.collect())
        })
        .collect();
    Table { inputs, outputs, rows }
}

/// What an input of a table stands for: a field, or a name.
#[derive(Clone, Debug, PartialEq)]
enum Key {
    Field(usize, usize),
    Name(String),
}

/// The values an input can take, as far as the table and the model say.
enum Domain {
    /// A closed set: the options of a field, or `true` and `false`.
    Options(Vec<String>),
    /// Numbers; `integral` when the field is an integer.
    Number { integral: bool },
    /// Any text: the values mentioned, and any other.
    Text,
}

struct Input {
    key: Key,
    /// As first written.
    name: String,
    domain: Domain,
}

/// A representative value of an input.
#[derive(Clone, Debug, PartialEq)]
enum Sample {
    /// A value, or (`None`) any value the table does not mention.
    Text(Option<String>),
    Num(f64),
}

impl fmt::Display for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(Some(t)) => f.write_str(t),
            Self::Text(None) => f.write_str("<any other value>"),
            Self::Num(n) => write!(f, "{n}"),
        }
    }
}

fn holds(c: &Cond, s: &Sample) -> bool {
    match (s, &c.value) {
        (Sample::Text(t), Value::Any(lits)) => {
            let is = t.as_ref().is_some_and(|t| lits.iter().any(|l| l.text == *t));
            (c.op == Op::Eq && is) || (c.op == Op::Ne && !is)
        }
        (Sample::Text(_), Value::Range { .. }) => false,
        (Sample::Num(v), Value::Any(lits)) => {
            let mut nums = lits.iter().filter_map(Lit::number);
            match c.op {
                Op::Eq => nums.any(|n| n == *v),
                Op::Ne => !nums.any(|n| n == *v),
                Op::Lt => nums.next().is_some_and(|n| *v < n),
                Op::Le => nums.next().is_some_and(|n| *v <= n),
                Op::Gt => nums.next().is_some_and(|n| *v > n),
                Op::Ge => nums.next().is_some_and(|n| *v >= n),
            }
        }
        (Sample::Num(v), Value::Range { lo, hi, open }) => {
            let (Some(lo), Some(hi)) = (lo.number(), hi.number()) else { return false };
            lo <= *v && if *open { *v < hi } else { *v <= hi }
        }
    }
}

/// Whether two cases have the same outcomes; `7` and `7.00` are the same value.
fn same_outs(a: &Case, b: &Case) -> bool {
    a.outs.len() == b.outs.len()
        && a.outs.iter().all(|(name, v)| {
            b.outs.iter().any(|(n, w)| n == name && (v.text == w.text || (v.number().is_some() && v.number() == w.number())))
        })
}

/// The representative values of an input: every option; or every value mentioned and "any other";
/// or the numbers at the bounds, one below, one between each two and one above.
fn representatives(input: &Input, conds: &[&Cond]) -> Vec<Sample> {
    let lits = || {
        conds.iter().flat_map(|c| match &c.value {
            Value::Any(lits) => lits.iter().collect::<Vec<_>>(),
            Value::Range { lo, hi, .. } => vec![lo, hi],
        })
    };
    match &input.domain {
        Domain::Options(options) => options.iter().map(|o| Sample::Text(Some(o.clone()))).collect(),
        Domain::Text => {
            let mut seen: Vec<String> = Vec::new();
            for l in lits() {
                if !seen.contains(&l.text) {
                    seen.push(l.text.clone());
                }
            }
            seen.into_iter().map(Some).chain([None]).map(Sample::Text).collect()
        }
        Domain::Number { integral } => {
            let mut cuts: Vec<f64> = lits().filter_map(Lit::number).collect();
            cuts.sort_by(f64::total_cmp);
            cuts.dedup();
            let mut out: Vec<f64> = Vec::new();
            for (i, &c) in cuts.iter().enumerate() {
                match i.checked_sub(1).map(|p| cuts[p]) {
                    None => out.push(c - 1.0),
                    Some(prev) if !*integral => out.push((prev + c) / 2.0),
                    Some(prev) if c - prev > 1.0 => out.push(prev + 1.0),
                    Some(_) => {}
                }
                out.push(c);
            }
            out.extend(cuts.last().map(|c| c + 1.0));
            out.into_iter().map(Sample::Num).collect()
        }
    }
}

/// `x=1, y=<any other value>`.
fn witness(inputs: &[Input], combo: &[Sample]) -> String {
    if inputs.is_empty() {
        return "any input".to_owned();
    }
    inputs.iter().zip(combo).map(|(i, s)| format!("{}={s}", i.name)).collect::<Vec<_>>().join(", ")
}

/// Checks the cases of `rule` and its evaluated examples.
pub(crate) fn check(d: &Diagram, rule: &Rule, out: &mut Vec<Finding>) {
    use Code::*;
    let before = out.len();
    let mut found = |code, line, message: String| out.push(Finding::new(code, line, message).about(rule));
    if rule.kind != Kind::Decision {
        if let Some(c) = rule.cases.first() {
            found(NotADecision, c.line, format!("rule `{}` is of kind `{}`: only a `decision` has cases", rule.id, rule.kind.name()));
        }
        return;
    }
    if rule.cases.is_empty() {
        found(DecisionWithoutCases, rule.line, format!("decision `{}` has no cases: add `%% rule {} case: <conditions> => <outcomes>` lines", rule.id, rule.id));
        return;
    }
    let cases = &rule.cases;
    let first: BTreeSet<&str> = cases[0].outs.iter().map(|(n, _)| n.as_str()).collect();
    for c in &cases[1..] {
        let names: BTreeSet<&str> = c.outs.iter().map(|(n, _)| n.as_str()).collect();
        if names != first {
            found(OutputsDiffer, c.line, format!("this case sets {}, the first case sets {}: every case sets the same outcomes", list(&names), list(&first)));
        }
    }
    if let Some(second) = cases.iter().filter(|c| c.otherwise).nth(1) {
        found(ConflictingCases, second.line, format!("decision `{}` has more than one `otherwise`", rule.id));
    }

    // What every name stands for. A name is reported once.
    let mut reported: Vec<String> = Vec::new();
    // A name that stands for nothing because a target of the rule names a field that does not
    // exist: the target is reported, the name is not, and nothing more can be said of the table.
    let broken_target = |name: &str| rule.targets.iter().any(|t| matches!(t, Target::Field(e, f) if f == name && !d.entity_index(e).is_some_and(|e| d.entities[e].attributes.iter().any(|a| a.name == *f))));
    let mut unresolved = false;
    let mut resolve = |name: &str, line: usize, found: &mut dyn FnMut(Code, usize, String)| -> Key {
        let b = bound(d, rule, name);
        let message = match &b {
            Bound::Unknown if broken_target(name) => {
                unresolved = true;
                None
            }
            Bound::Unknown => Some((UnknownName, format!("`{name}` is not a field of a target of `{}`, a `definition` or an outcome of another decision: name the field in `on`, write `ENTITY.field`, or define the term", rule.id))),
            Bound::Ambiguous(fields) => Some((AmbiguousName, format!("`{name}` could be {}: write the one you mean", fields.join(" or ")))),
            Bound::Missing(code, what) => Some((*code, format!("in a case of `{}`: {what}", rule.id))),
            _ => None,
        };
        if let Some((code, message)) = message
            && !reported.iter().any(|r| r == name)
        {
            reported.push(name.to_owned());
            found(code, line, message);
        }
        match b {
            Bound::Field(e, a) => Key::Field(e, a),
            _ => Key::Name(name.to_owned()),
        }
    };

    // The inputs, in order of first appearance, and the conditions on each.
    let mut inputs: Vec<Input> = Vec::new();
    let mut on: Vec<Vec<&Cond>> = Vec::new();
    for c in cases {
        for cond in &c.conds {
            let key = resolve(&cond.name, c.line, &mut found);
            match inputs.iter().position(|i| i.key == key) {
                Some(i) => on[i].push(cond),
                None => {
                    inputs.push(Input { key, name: cond.name.clone(), domain: Domain::Text });
                    on.push(vec![cond]);
                }
            }
        }
    }
    let line_of = |cond: &Cond| cases.iter().find(|c| c.conds.iter().any(|k| std::ptr::eq(k, cond))).map_or(rule.line, |c| c.line);
    for (input, conds) in inputs.iter_mut().zip(&on) {
        let options = match input.key {
            Key::Field(e, a) => rules::domain(d, e, a),
            Key::Name(_) => None,
        };
        let integral = matches!(input.key, Key::Field(e, a) if { let t = d.entities[e].attributes[a].ty.to_lowercase(); t.contains("int") || t.contains("serial") });
        if let Some(options) = options {
            for &cond in conds {
                if ordering(cond) {
                    found(NotNumeric, line_of(cond), format!("`{cond}`: `{}` is one of {}, so only `=` and `!=` apply", input.name, options.join(" | ")));
                }
                for l in lits_of(cond).into_iter().filter(|l| !options.contains(&l.text)) {
                    found(UnknownOption, line_of(cond), format!("`{cond}`: `{l}` is not an option of `{}` ({}){}", input.name, options.join(" | "), rules::hint(&l.text, options.iter().map(String::as_str))));
                }
            }
            input.domain = Domain::Options(options);
            continue;
        }
        let numbers = conds.iter().all(|c| lits_of(c).iter().all(|l| l.number().is_some()));
        if conds.iter().any(|c| ordering(c)) || numbers {
            for &cond in conds {
                for l in lits_of(cond).into_iter().filter(|l| l.number().is_none()) {
                    found(NotNumeric, line_of(cond), format!("`{cond}`: `{}` is compared as a number elsewhere, but `{l}` is not a plain number{}", input.name, unit_hint(l)));
                }
            }
            input.domain = Domain::Number { integral };
            continue;
        }
        for &cond in conds {
            for l in lits_of(cond).into_iter().filter(|l| l.almost_a_number()) {
                found(Malformed, line_of(cond), format!("`{cond}`: `{l}` starts like a number but is not one{}", unit_hint(l)));
            }
        }
    }
    // Outcomes: what they stand for, and their values.
    for c in cases {
        for (name, value) in &c.outs {
            let options = match resolve(name, c.line, &mut found) {
                Key::Field(e, a) => rules::domain(d, e, a),
                Key::Name(_) => None,
            };
            match options {
                Some(options) if !options.contains(&value.text) => {
                    found(UnknownOption, c.line, format!("`{name}={value}`: `{value}` is not an option of `{name}` ({}){}", options.join(" | "), rules::hint(&value.text, options.iter().map(String::as_str))));
                }
                None if value.almost_a_number() => {
                    found(Malformed, c.line, format!("`{name}={value}`: `{value}` starts like a number but is not one{}", unit_hint(value)));
                }
                _ => {}
            }
        }
    }
    if out.len() > before || unresolved || rule.unread_cases > 0 {
        // What is wrong so far makes overlaps and gaps meaningless: so does a name that stands
        // for nothing, and a case line that could not be read (each is reported where it is).
        return;
    }
    let mut found = |code, line, message: String| out.push(Finding::new(code, line, message).about(rule));

    // Every combination of representative values.
    let reps: Vec<Vec<Sample>> = inputs.iter().zip(&on).map(|(i, conds)| representatives(i, conds)).collect();
    let total = reps.iter().try_fold(1usize, |n, r| n.checked_mul(r.len())).filter(|&n| n <= MAX_COMBINATIONS);
    let Some(total) = total else {
        found(NotAnalysed, rule.line, format!("decision `{}` has too many combinations of values to check for overlaps and gaps", rule.id));
        return;
    };
    let index_of = |cond: &Cond| on.iter().position(|conds| conds.iter().any(|k| std::ptr::eq(*k, cond))).expect("every condition has an input");
    let places: Vec<Vec<usize>> = cases.iter().map(|c| c.conds.iter().map(&index_of).collect()).collect();
    let fallback = cases.iter().any(|c| c.otherwise);
    let mut hit = vec![false; cases.len()];
    let mut pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut gaps: (usize, Option<Vec<Sample>>) = (0, None);
    let mut combo: Vec<Sample> = Vec::with_capacity(inputs.len());
    for n in 0..total {
        combo.clear();
        let mut rest = n;
        for r in &reps {
            combo.push(r[rest % r.len()].clone());
            rest /= r.len();
        }
        let matching: Vec<usize> = (0..cases.len())
            .filter(|&c| !cases[c].otherwise && cases[c].conds.iter().zip(&places[c]).all(|(cond, &i)| holds(cond, &combo[i])))
            .collect();
        for &c in &matching {
            hit[c] = true;
        }
        for (k, &a) in matching.iter().enumerate() {
            for &b in &matching[k + 1..] {
                if pairs.insert((a, b)) {
                    let (first, at) = (cases[a].line + 1, witness(&inputs, &combo));
                    if same_outs(&cases[a], &cases[b]) {
                        found(OverlappingCases, cases[b].line, format!("this case and the one on line {first} both match {at}, with the same outcome: one of them is not needed"));
                    } else {
                        found(ConflictingCases, cases[b].line, format!("this case and the one on line {first} both match {at}, with different outcomes: cases are exclusive and unordered, so bound each one (`x=1000..<5000`)"));
                    }
                }
            }
        }
        if matching.is_empty() && !fallback {
            gaps.0 += 1;
            gaps.1.get_or_insert_with(|| combo.clone());
        }
    }
    if let (n, Some(combo)) = gaps {
        let more = match n - 1 {
            0 => String::new(),
            1 => " (and 1 more combination)".to_owned(),
            more => format!(" (and {more} more combinations)"),
        };
        // A field without a list of options can hold any value: that is why there is a gap, and
        // closing the list is the other way to close the gap.
        let open = inputs.iter().zip(&combo).zip(&reps).find_map(|((input, sample), reps)| {
            let (Key::Field(e, a), Sample::Text(None)) = (&input.key, sample) else { return None };
            let (entity, attr) = (&d.entities[*e], &d.entities[*e].attributes[*a]);
            let named: Vec<String> = reps.iter().filter_map(|s| if let Sample::Text(Some(t)) = s { Some(t.clone()) } else { None }).collect();
            let list = if named.len() > 1 { named.join(" | ") } else { "a | b | c".to_owned() };
            Some(format!(
                ": `{}.{}` has no closed list of options, so it can hold any value. Write its options as the comment of the field (`{} {} \"{list}\"`), or add an `otherwise` case",
                entity.id, attr.name, attr.ty, attr.name
            ))
        });
        let at = witness(&inputs, &combo);
        found(Gap, rule.line, format!("no case of `{}` matches {at}{more}, and there is no `otherwise`{}", rule.id, open.unwrap_or_default()));
    }
    for (c, _) in hit.iter().enumerate().filter(|(c, hit)| !**hit && !cases[*c].otherwise) {
        found(DeadCase, cases[c].line, "this case can never match: its conditions exclude each other or a value that does not exist".to_owned());
    }

    // `example: inputs => outcomes` is evaluated.
    for ex in rule.examples.iter().filter(|e| e.verdict == Verdict::Example) {
        let given = match parse_case(&ex.text) {
            Ok(c) if !c.otherwise => c,
            Ok(_) => continue,
            Err(_) => {
                found(Malformed, ex.line, "an example of a decision is `<inputs> => <outcomes>`, as in `points=4999 => tier=silver` (use `accepts` or `rejects` for prose)".to_owned());
                continue;
            }
        };
        let sample = |i: usize| -> Option<Sample> {
            let cond = given.conds.iter().find(|c| inputs[i].key == key_of(d, rule, &c.name))?;
            let Value::Any(lits) = &cond.value else { return None };
            let [lit] = &lits[..] else { return None };
            (cond.op == Op::Eq).then(|| match (&inputs[i].domain, lit.number()) {
                (Domain::Number { .. }, Some(n)) => Sample::Num(n),
                _ => Sample::Text(Some(lit.text.clone())),
            })
        };
        let combo: Option<Vec<Sample>> = (0..inputs.len()).map(sample).collect();
        let Some(combo) = combo else {
            let names: Vec<&str> = inputs.iter().map(|i| i.name.as_str()).collect();
            found(Malformed, ex.line, format!("the example must give one value for every input of the table: {}", names.join(", ")));
            continue;
        };
        let matching: Vec<&Case> = cases.iter().zip(&places).filter(|(c, p)| !c.otherwise && c.conds.iter().zip(*p).all(|(cond, &i)| holds(cond, &combo[i]))).map(|(c, _)| c).collect();
        let result = match matching[..] {
            [one] => Some(one),
            [] => cases.iter().find(|c| c.otherwise),
            _ => continue,
        };
        match result {
            Some(case) if given.outs.iter().all(|(n, v)| case.outs.iter().any(|(m, w)| m == n && (v.text == w.text || (v.number().is_some() && v.number() == w.number())))) => {}
            Some(case) => {
                let gives: Vec<String> = case.outs.iter().map(|(n, v)| format!("{n}={v}")).collect();
                found(ExampleMismatch, ex.line, format!("for {} the table gives {} (line {})", witness(&inputs, &combo), gives.join(" "), case.line + 1));
            }
            None => found(ExampleMismatch, ex.line, format!("no case matches {}, and there is no `otherwise`", witness(&inputs, &combo))),
        }
    }
}

/// Whether a condition compares by order: `<`, `<=`, `>`, `>=` or a range.
fn ordering(c: &Cond) -> bool {
    c.op.ordered() || matches!(c.value, Value::Range { .. })
}

/// The values a condition names.
fn lits_of(c: &Cond) -> Vec<&Lit> {
    match &c.value {
        Value::Any(lits) => lits.iter().collect(),
        Value::Range { lo, hi, .. } => vec![lo, hi],
    }
}

fn key_of(d: &Diagram, rule: &Rule, name: &str) -> Key {
    match bound(d, rule, name) {
        Bound::Field(e, a) => Key::Field(e, a),
        _ => Key::Name(name.to_owned()),
    }
}

/// `a, b and c`, backticked.
fn list(names: &BTreeSet<&str>) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => quoted.join(""),
    }
}

/// What to write instead of a value that is almost a number.
fn unit_hint(l: &Lit) -> String {
    if !l.almost_a_number() {
        return String::new();
    }
    let unsigned = l.text.trim_start_matches('-');
    let digits = unsigned.chars().take_while(|c| c.is_ascii_digit() || *c == '.').count();
    match &unsigned[digits..] {
        "" => String::new(),
        "%" => ": write the fraction (`0.19`) or name the outcome `<name>_percent`".to_owned(),
        t if t.starts_with('-') => ": a range is `lo..hi`".to_owned(),
        t if t.starts_with([',', '\'', '_']) => ": write numbers without separators, with `.` for decimals".to_owned(),
        t if t.chars().all(char::is_alphabetic) => format!(": put the unit in the name (`<name>_{t}`), or quote the value"),
        _ => ": write a plain number or quote the value".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::parse;

    const MODEL: &str = "erDiagram\n    ACCOUNT {\n        int points\n        string tier \"bronze | silver | gold\"\n        decimal balance\n        bool vip\n        string country\n    }\n    ORDER {\n        decimal total\n        string country\n    }\n";

    /// The model with a decision `tab` on `targets` and the given case lines.
    fn table_on(targets: &str, cases: &[&str]) -> Diagram {
        let mut text = format!("{MODEL}    %% rule tab decision on {targets}: The outcome follows from the inputs.\n");
        for c in cases {
            text += &format!("    %% rule tab {c}\n");
        }
        parse(&text)
    }

    fn found(d: &Diagram) -> Vec<(&'static str, usize)> {
        rules::check(d).iter().map(|f| (f.code.name(), f.line)).collect()
    }

    const RULE: usize = 12;

    #[test]
    fn a_case_line_reads_conditions_and_outcomes() {
        let c = parse_case("points>=1000 country=CH|\"Li echtenstein\" vip!=true total=10..<20.5 => tier=gold note=\"two words\"").unwrap();
        assert_eq!(c.conds.len(), 4);
        assert_eq!((c.conds[0].name.as_str(), c.conds[0].op), ("points", Op::Ge));
        assert_eq!(c.conds[1].value, Value::Any(vec![Lit { text: "CH".into(), quoted: false }, Lit { text: "Li echtenstein".into(), quoted: true }]));
        assert!(matches!(&c.conds[3].value, Value::Range { open: true, .. }));
        assert_eq!(c.outs[1], ("note".to_owned(), Lit { text: "two words".into(), quoted: true }));
        assert_eq!(c.to_string(), "points>=1000 country=CH|\"Li echtenstein\" vip!=true total=10..<20.5 => tier=gold note=\"two words\"");
        let o = parse_case("otherwise => tier=bronze").unwrap();
        assert!(o.otherwise && o.conds.is_empty());
        assert_eq!(o.to_string(), "otherwise => tier=bronze");
    }

    #[test]
    fn unreadable_cases_say_what_to_write() {
        let cases = [
            ("points < 1000 => tier=bronze", "without spaces"),
            ("points==5 => tier=bronze", "not `==`"),
            ("points<>5 => tier=bronze", "not `<>`"),
            ("else => tier=bronze", "`otherwise`"),
            ("points<5 and vip=true => tier=bronze", "without `and`"),
            ("points<5 -> tier=bronze", "not `->`"),
            ("points<5=>tier=bronze", "spaces around `=>`"),
            ("points<5 tier=bronze", "`<conditions> => <outcomes>`"),
            ("points<5 =>", "needs an outcome"),
            ("=> tier=bronze", "or `otherwise`"),
            ("points<5 => bronze", "`name=value`"),
            ("points<5 => tier==bronze", "not `==`"),
            ("points<5 => tier=a tier=b", "set twice"),
            ("points<1|2 => tier=a", "one number"),
            ("points<1..5 => tier=a", "goes with `=`"),
            ("points=5..1 => tier=a", "empty"),
            ("points=a..b => tier=a", "two plain numbers"),
            ("points= => tier=a", "no value"),
            ("points<5, vip=true => tier=a", "not commas"),
            ("points<5 => tier=a, note=b", "not commas"),
        ];
        for (body, part) in cases {
            let err = parse_case(body).unwrap_err();
            assert!(err.contains(part), "{body}: {err}");
        }
    }

    #[test]
    fn one_cause_gives_one_finding() {
        // A case line that cannot be read leaves a hole in the table: the hole is not reported
        // as a gap, nor is the example that falls into it.
        let d = table_on("ACCOUNT.tier, ACCOUNT.points", &[
            "case: points < 10 => tier=bronze",
            "case: points>=10 => tier=gold",
            "example: points=5 => tier=bronze",
        ]);
        assert_eq!(found(&d), [("malformed", RULE + 1)], "{:?}", rules::check(&d));
        assert_eq!((d.rules.rules[0].cases.len(), d.rules.rules[0].unread_cases), (1, 1));
        // A target names a field that is not there: the names of the table that mean it are
        // not reported again, and the table is left alone.
        let d = table_on("ACCOUNT.tier, ACCOUNT.poins", &["case: poins<10 => tier=bronze"]);
        assert_eq!(found(&d), [("unknown-field", RULE)], "{:?}", rules::check(&d));
        // A name that no target explains is still reported.
        let d = table_on("ACCOUNT.tier", &["case: poins<10 => tier=bronze", "case: otherwise => tier=gold"]);
        assert_eq!(found(&d), [("unknown-name", RULE + 1)]);
    }

    #[test]
    fn a_gap_on_a_field_without_options_says_how_to_close_the_list() {
        let d = table_on("ACCOUNT.tier, ORDER.country", &["case: country=CH => tier=gold", "case: country=DE|AT => tier=silver"]);
        let f = rules::check(&d);
        assert_eq!(found(&d), [("gap", RULE)]);
        assert_eq!(
            f[0].message,
            "no case of `tab` matches country=<any other value>, and there is no `otherwise`: `ORDER.country` has no closed list of options, so it can hold any value. Write its options as the comment of the field (`string country \"CH | DE | AT\"`), or add an `otherwise` case"
        );
        // One value named: there is no list to propose. A gap between numbers needs no such advice.
        let d = table_on("ACCOUNT.tier, ORDER.country", &["case: country=CH => tier=gold"]);
        assert!(rules::check(&d)[0].message.ends_with("(`string country \"a | b | c\"`), or add an `otherwise` case"));
        let d = table_on("ACCOUNT.tier, ACCOUNT.points", &["case: points<10 => tier=bronze"]);
        assert!(rules::check(&d)[0].message.ends_with("and there is no `otherwise`"), "{:?}", rules::check(&d));
    }

    #[test]
    fn plain_numbers_only() {
        for ok in ["0", "7", "-3", "7.50", "-0.5"] {
            assert!(number(ok).is_some(), "{ok}");
        }
        for bad in ["", "-", "1e3", "1,000", "1'000", "+5", ".5", "5.", "2kg", "10-49", "19%"] {
            assert!(number(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_table_that_tiles_has_no_findings() {
        let d = table_on("ACCOUNT.tier, ACCOUNT.points", &["case: points<1000 => tier=bronze", "case: points=1000..<5000 => tier=silver", "case: points>=5000 => tier=gold", "example: points=4999 => tier=silver"]);
        assert_eq!(found(&d), []);
        let t = table(&d.rules.rules[0]);
        assert_eq!((t.inputs, t.outputs), (vec!["points".to_owned()], vec!["tier".to_owned()]));
        assert_eq!(t.rows[1], (vec!["1000..<5000".to_owned()], vec!["silver".to_owned()]));
        assert_eq!(t.rows[0].0, ["<1000"]);
    }

    #[test]
    fn names_bind_to_target_fields_terms_and_other_outcomes() {
        let d = parse(&format!("{MODEL}    %% rule zone definition: The shipping zone of a country.\n    %% rule fee decision on ORDER.total: The fee follows from zone and total.\n    %% rule fee case: zone=eu total<50 => fee=5\n    %% rule fee case: otherwise => fee=0\n    %% rule tab decision on ACCOUNT: Uses a field of its entity, a dotted field and another outcome.\n    %% rule tab case: vip=true ORDER.total>=100 fee=0 => tier=gold\n    %% rule tab case: otherwise => tier=bronze\n"));
        let unknown: Vec<_> = found(&d).into_iter().filter(|(code, _)| *code == "unknown-name").collect();
        assert_eq!(unknown, [("unknown-name", RULE + 2)], "`fee` as an outcome of its own table is no term: {:?}", rules::check(&d));
        let (fee, tab) = (&d.rules.rules[1], &d.rules.rules[2]);
        assert_eq!(bound(&d, fee, "zone"), Bound::Term);
        assert_eq!(bound(&d, fee, "total"), Bound::Field(1, 0));
        assert_eq!(bound(&d, tab, "vip"), Bound::Field(0, 3));
        assert_eq!(bound(&d, tab, "ORDER.total"), Bound::Field(1, 0));
        assert_eq!(bound(&d, tab, "fee"), Bound::Outcome);
        assert_eq!(bound(&d, tab, "tier"), Bound::Field(0, 1));
        assert_eq!(bound(&d, tab, "zzz"), Bound::Unknown);
        assert!(matches!(bound(&d, tab, "ORDER.nope"), Bound::Missing(Code::UnknownField, _)));
        assert!(matches!(bound(&d, tab, "NOPE.x"), Bound::Missing(Code::UnknownEntity, _)));
    }

    #[test]
    fn a_name_that_fits_several_targets_must_be_qualified() {
        let d = table_on("ACCOUNT.country, ORDER.country, ACCOUNT.vip", &["case: country=CH => vip=true", "case: otherwise => vip=false"]);
        let f = rules::check(&d);
        assert_eq!(found(&d), [("ambiguous-name", RULE + 1)]);
        assert!(f[0].message.contains("ACCOUNT.country or ORDER.country"), "{}", f[0].message);
    }

    #[test]
    fn values_must_fit_the_field() {
        let d = table_on("ACCOUNT.tier, ACCOUNT.points, ACCOUNT.vip", &["case: points<10 vip=true => tier=glod", "case: tier<silver => vip=true", "case: points<2kg => tier=gold", "case: vip=maybe => tier=gold"]);
        let f = rules::check(&d);
        let codes: Vec<_> = f.iter().map(|f| (f.code.name(), f.line - RULE)).collect();
        assert_eq!(codes, [("unknown-option", 1), ("outputs-differ", 2), ("not-numeric", 2), ("not-numeric", 3), ("unknown-option", 4)], "{f:?}");
        assert!(f.iter().any(|f| f.message.contains("did you mean `gold`")), "{f:?}");
        assert!(f.iter().any(|f| f.message.contains("put the unit in the name")), "{f:?}");
    }

    #[test]
    fn an_option_that_starts_with_a_digit_is_not_a_number() {
        let d = parse("erDiagram\n    SHIRT {\n        string size \"s | m | 2xl\"\n        decimal price\n    }\n    %% rule tab decision on SHIRT.price, SHIRT.size: The price follows from the size.\n    %% rule tab case: size=2xl => price=12.50\n    %% rule tab case: size=s|m => price=10\n");
        assert_eq!(found(&d), []);
        let free = parse("erDiagram\n    SHIRT {\n        string size\n        decimal price\n    }\n    %% rule tab decision on SHIRT.price, SHIRT.size: The price follows from the size.\n    %% rule tab case: size=2xl => price=12.50\n    %% rule tab case: size=\"3xl\" => price=13\n    %% rule tab case: otherwise => price=19%\n");
        assert_eq!(found(&free), [("malformed", 6), ("malformed", 8)]);
    }

    #[test]
    fn overlapping_cases_conflict_when_outcomes_differ_and_warn_when_equal() {
        let d = table_on("ACCOUNT.tier, ACCOUNT.points", &["case: points>=1000 => tier=silver", "case: points>=5000 => tier=gold", "case: points>=9000 => tier=gold", "case: otherwise => tier=bronze"]);
        let f = rules::check(&d);
        assert_eq!(found(&d), [("conflicting-cases", RULE + 2), ("conflicting-cases", RULE + 3), ("overlapping-cases", RULE + 3)]);
        assert!(f[0].message.contains(&format!("line {}", RULE + 2)) && f[0].message.contains("points=5000"), "{}", f[0].message);
    }

    #[test]
    fn a_combination_no_case_matches_is_a_gap_unless_there_is_an_otherwise() {
        let d = table_on("ACCOUNT.tier, ACCOUNT.points, ACCOUNT.vip", &["case: points<1000 vip=true => tier=silver", "case: points>=1000 => tier=gold"]);
        let f = rules::check(&d);
        assert_eq!(found(&d), [("gap", RULE)]);
        assert!(f[0].message.contains("matches points=999, vip=false, and there is no `otherwise`"), "{}", f[0].message);
        let d = table_on("ACCOUNT.tier, ACCOUNT.points, ACCOUNT.vip", &["case: points<1000 vip=true => tier=silver", "case: points>=1000 => tier=gold", "case: otherwise => tier=bronze"]);
        assert_eq!(found(&d), []);
    }

    #[test]
    fn whole_numbers_have_nothing_between_neighbours_and_decimals_do() {
        let whole = table_on("ACCOUNT.tier, ACCOUNT.points", &["case: points<=4 => tier=bronze", "case: points>=5 => tier=gold"]);
        assert_eq!(found(&whole), []);
        let real = table_on("ACCOUNT.tier, ACCOUNT.balance", &["case: balance<=4 => tier=bronze", "case: balance>=5 => tier=gold"]);
        let f = rules::check(&real);
        assert_eq!(found(&real), [("gap", RULE)]);
        assert!(f[0].message.contains("balance=4.5"), "{}", f[0].message);
        let bounded = table_on("ACCOUNT.tier, ACCOUNT.balance", &["case: balance<5 => tier=bronze", "case: balance>=5 balance<10 => tier=silver", "case: balance=10..20 => tier=gold", "case: balance>20 => tier=gold"]);
        assert_eq!(found(&bounded), []);
    }

    #[test]
    fn a_case_that_can_never_match_is_found() {
        let d = table_on("ACCOUNT.tier, ACCOUNT.points", &["case: points>5 points<3 => tier=gold", "case: otherwise => tier=bronze"]);
        assert_eq!(found(&d), [("dead-case", RULE + 1)]);
    }

    #[test]
    fn examples_of_a_decision_are_evaluated() {
        let cases = ["case: points<1000 => tier=bronze", "case: points>=1000 => tier=gold"];
        let with = |example: &str| {
            let mut lines = cases.to_vec();
            lines.push(example);
            let d = table_on("ACCOUNT.tier, ACCOUNT.points", &lines);
            rules::check(&d)
        };
        assert!(with("example: points=999 => tier=bronze").is_empty());
        let wrong = with("example: points=1000 => tier=bronze");
        assert_eq!(wrong.iter().map(|f| (f.code.name(), f.line)).collect::<Vec<_>>(), [("example-mismatch", RULE + 3)]);
        assert!(wrong[0].message.contains("tier=gold"), "{}", wrong[0].message);
        assert_eq!(with("example: a gold customer")[0].code.name(), "malformed");
        assert_eq!(with("example: vip=true => tier=gold")[0].code.name(), "malformed");
        assert!(with("accepts: a customer with 2000 points is gold").is_empty(), "prose examples use accepts and rejects");
    }

    #[test]
    fn cases_need_a_decision_and_a_decision_needs_cases() {
        let d = parse(&format!("{MODEL}    %% rule aaa invariant on ACCOUNT.points: Never negative.\n    %% rule aaa case: points<0 => tier=bronze\n    %% rule bbb decision on ACCOUNT.tier: The tier follows from the points.\n"));
        assert_eq!(found(&d), [("not-a-decision", RULE + 1), ("decision-without-cases", RULE + 2)]);
        let two = table_on("ACCOUNT.tier", &["case: otherwise => tier=gold", "case: otherwise => tier=bronze"]);
        assert_eq!(found(&two), [("conflicting-cases", RULE + 2)]);
    }

    #[test]
    fn large_tables_are_not_analysed_and_say_so() {
        let mut cases: Vec<String> = Vec::new();
        for i in 0..30 {
            cases.push(format!("    %% rule tab case: aaa=x{i} bbb=y{i} ccc=z{i} => tier=gold\n"));
        }
        let text = format!("{MODEL}    %% rule aaa definition: A.\n    %% rule bbb definition: B.\n    %% rule ccc definition: C.\n    %% rule tab decision on ACCOUNT.tier: T.\n{}", cases.concat());
        let f = rules::check(&parse(&text));
        assert_eq!(f.iter().map(|f| f.code.name()).collect::<Vec<_>>(), ["not-analysed"], "{f:?}");
        assert_eq!(f[0].code.severity(), rules::Severity::Note);
    }

    #[test]
    fn name_spans_point_at_the_names() {
        let line = "    %% rule tab case: points>=1000 ORDER.total=1..<5 country=\"a b\" => tier=gold";
        let names: Vec<&str> = name_spans(line).into_iter().map(|s| &line[s]).collect();
        assert_eq!(names, ["points", "ORDER.total", "country", "tier"]);
        assert!(name_spans("    %% rule tab case: otherwise => tier=gold").len() == 1);
    }
}
