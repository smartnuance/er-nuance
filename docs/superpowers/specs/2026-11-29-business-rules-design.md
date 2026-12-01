# Business rules — design

Status: proposal for review, 2026-11-29; implemented as described on the branch `business-rules`.

## Goal

Let business rules live in the diagram file, attached to the entities and fields they are about, so
the file is the one place a rule is defined. People review rules in the app and in diffs; coding
agents read them before they implement (tables, constraints, policies, validation, tests) and cite
them in the code they write. A checker keeps rules and model from drifting apart.

Success: a rule that names a field which was renamed or removed is reported, with file and line, in
the app and by `ernuance check`; `ernuance context FILE ENTITY` prints everything an implementer has
to respect for that entity; `ernuance trace` says which rules no code cites.

## Non-goals

- Formal expressions (CEL or SQL), evaluating rules against data, generating code.
- Editing rules in the app. Rules are written in the file; the app shows them.
- Proving that two prose rules do not contradict each other. Rules that reach the same element are
  shown and exported together so a reader can see it.
- User-defined lint rules, a config file, plugins, an LSP or MCP server.
- New dependencies.

## Format

Two new comment keywords. Mermaid ignores the lines; older versions of the app skip them.

```text
%% rule <id> <kind> [on <target>, <target>…]: [#tag…] <statement>
%% rule <id> why: <rationale, source or link>
%% rule <id> accepts: <a concrete case the rule allows>
%% rule <id> rejects: <a concrete case the rule forbids>
%% rule <id> example: <an illustration; on a decision: inputs => outputs>
%% rule <id> case: <cond> <cond>… => <out> <out>…
%% rule <id> case: otherwise => <out>…
%% lifecycle <ENTITY.field>: [*] --> a --> b --> c
%% lifecycle <ENTITY.field>: a --> b : <label>
```

The format is strict on purpose: relaxing it later breaks no file, tightening it would. Everything
that could fail silently produces a finding instead.

- `<id>`: a lowercase ASCII letter, then lowercase letters, digits and single underscores; 3 to 48
  characters; unique per file; not a keyword (a kind, a detail keyword, `on`, `group`, `otherwise`).
  It is a valid SQL and TypeScript identifier. Code cites a rule as `rule:<id>`.
- `<kind>`, mandatory, the first that fits:

  | kind | says |
  |---|---|
  | `definition` | what a term means; enforces nothing |
  | `access` | what depends on who is acting |
  | `decision` | what a value is, by listing cases |
  | `derivation` | what a value is in another way: a sum, a formula, a copy |
  | `reaction` | what the system does when an event or a point in time occurs |
  | `transition` | what depends on the operation or on what was there before |
  | `invariant` | what can be verified on the stored data alone |

- `<target>`: `ENTITY` or `ENTITY.field`, several allowed; or one `#tag` (each entity carrying it)
  or one `group <Name>` (each member, as declared in the file); without `on` the rule is about the
  whole model. The first target is where the rule is filed. A token that names an entity as a whole
  is that entity; otherwise every split at a dot is tried and the one that gives an existing entity
  and field wins.
- Statement: one sentence on one line, ending in punctuation; markup as in descriptions. Leading
  `#tags` classify the rule and stay out of the diagram's tag list. `#draft` (written down, not
  settled or not built yet) and `#untraced` (enforced where `trace` does not look) exempt it from
  tracing; `#first-match` is reserved.
- Mentions: backticked `ENTITY`, `ENTITY.field` and `ENTITY.field=value` in a statement count as
  affected, follow renames made in the app, and are checked. `rule:<id>` in a text refers to another
  rule and must resolve. Other backticked text is code, except a near-miss of an entity id, which
  is reported: with a misspelt mention the rule would silently stop reaching the entity.
- Detail lines carry the id of their rule and directly follow it.
- Lifecycle: `[*] --> state` names an initial state (several are allowed), so line order means
  nothing; `state --> [*]` marks an end. A label is allowed on a single transition only. States are
  checked against the field's option list when it is closed (no `...`); without an option list the
  lifecycle's states are the field's domain.
- Case: `<cond>` is `name OP value` without spaces, OP one of `=`, `!=`, `<`, `<=`, `>`, `>=`. A
  value is a token, a quoted string, alternatives `a|b|c` (`!=a|b`: none of), an inclusive range
  `lo..hi` or a half-open one `lo..<hi`. A value starting with a digit or `-` is a plain number,
  unless it is in the domain of the bound field or quoted; units go in the name. An input a case does
  not mention matches anything; naming it twice bounds it on both sides. `<out>` is `name=value`;
  every case sets the same outputs. A name is `ENTITY.field`, or bare: the field of exactly one
  target, the id of a `definition` rule, or an output of another decision. Cases are mutually
  exclusive and unordered; `otherwise` applies when none matches; with no match and no `otherwise`
  the operation is rejected. On a decision, `example: <inputs> => <outputs>` is evaluated.
- No `{` or `}` in rule lines, and rule lines go outside entity blocks: both can break Mermaid.
- The format grows by addition only and carries no version marker: an older binary reports a newer
  detail keyword as unknown.

```text
%% rule refund_cap invariant on PAYMENT.amount: The sum of `REFUND.amount` over a payment's refunds never exceeds `PAYMENT.amount`.
%% rule refund_cap why: Card schemes reject over-refunds, and finance reconciles per payment.
%% rule refund_cap accepts: payment 100.00; refunds 60.00 and 40.00
%% rule refund_cap rejects: payment 100.00; refunds 60.00 and 40.01
%% lifecycle PAYMENT.status: [*] --> pending --> authorized --> captured --> refunded
%% rule loyalty_tier decision on LOYALTY_ACCOUNT.tier, LOYALTY_ACCOUNT.points: The tier follows from the points balance.
%% rule loyalty_tier case: points<1000 => tier=bronze
%% rule loyalty_tier case: points=1000..<5000 => tier=silver
%% rule loyalty_tier case: points>=5000 => tier=gold
%% rule loyalty_tier example: points=4999 => tier=silver
```

## Units

| Unit | Job | Depends on |
|---|---|---|
| `src/rules.rs` (new, pure) | the grammar (`directive`, `target`, `target_spans`, `mention_spans`, `Display`), `Rule`, `Kind`, `Target`, `Lifecycle`, `Rules`, `fold`, `check(&Diagram) -> Vec<Finding>`, `index(&Diagram) -> Index` | `model` |
| `src/decision.rs` (new, pure) | `Case`, `Cond`, `parse_case`, name binding, overlap / gap analysis, example evaluation, `table(&Rule)` for grids and Markdown | `rules` |
| `src/app/rule_view.rs` (new) | view-only widgets: the rules of an entity as rows that open, a rule in full, lifecycle rows, decision grid, the filter by kind, Rules / Issues panel | `scene` |
| `src/export.rs` (new, native) | check report, JSON export (`version: 1`), Markdown rulebook, focused context | `rules`, `serde` |
| `src/trace.rs` (new, native) | walk, `rule:<id>` markers, report, `--since` | `vcs`, `diff` |
| `model.rs` | `Diagram.rules: rules::Rules` | |
| `mermaid.rs` | `Item::Rule(Directive)` in `scan_line`; `parse` folds rule lines once every entity is known | `rules` |
| `er_edit.rs` | `rename_entity` and `set_field` rewrite references; deletes keep rule lines | `rules`, `decision` |
| `diff.rs` | `DiffMarks.{rules, lifecycles, findings}`, `rule_changes`, notes on affected entities | `rules` |
| `scene.rs`, `canvas.rs`, `app.rs` | index and findings in the scene; badge, markers, highlight; panels, search, palette | all |
| `cli.rs`, `main.rs` | `check`, `export`, `context`, `trace`, `guide`: print and exit before any window opens | `clap` |

The grammar is known only to `rules.rs` and `decision.rs`; the editor asks them for spans.

```rust
pub struct Rule { id, kind, targets: Vec<Target>, text, tags, why, examples, cases, line }
pub enum Target { Entity(String), Field(String, String), Tag(String), Group(String) }
pub struct Rules { rules: Vec<Rule>, lifecycles: Vec<Lifecycle>, problems: Vec<Finding> }
pub struct Finding { code: Code, line: usize, rule: Option<String>, entity: Option<String>, message: String }
pub enum Via { Anchor, Target, Mention, Tag, Group }
```

Targets stay as written while scanning and are resolved in `fold`. Unreadable rule lines become
`Rules.problems`, not `Diagram.warnings`, so they carry a code and a line.

## Checker

`rules::check` is pure and the same in the app and the CLI; `Code::name()` is the stable string and
the severity follows from the code. Messages say how to fix ("no entity `PAYMNT`; did you mean
`PAYMENT`?"), with their own wording for the likely slips: kind before id or missing, targets
without `on`, `->` for `-->`, spaces or `==` in a condition, `else` for `otherwise`, `2kg` or
`10-49` as a value, tiers written first-match, curly quotes.

| Level | Codes |
|---|---|
| error | `malformed`, `unknown-kind`, `duplicate-rule`, `unknown-rule`, `unknown-entity`, `unknown-field`, `unknown-tag`, `unknown-group`, `unknown-option`, `value-conflict`, `not-a-decision`, `unknown-name`, `ambiguous-name`, `outputs-differ`, `not-numeric`, `conflicting-cases`, `example-mismatch` |
| warning | `overlapping-cases`, `gap`, `dead-case`, `decision-without-cases`, `no-initial-state`, `unused-option`, `unreachable-state`, `stale-mention`, `wrapped-line`, `detached-line`, `suspect-tag`, `unknown-directive`, `outside-diagram`, `inside-block` |
| note | `not-analysed` |

- `value-conflict`: two derivation or decision rules determine the same field.
- `wrapped-line`: a statement without closing punctuation, i.e. wrapped onto a second line and lost.
- `stale-mention`: a backticked `ENTITY.field` whose field is gone, or backticked text that is a
  near-miss of an entity (an alias; a dotted name close to an id; a single word one slip away from
  an id and written like it, so `REFUNDS` next to `REFUND`, but not the status values `refunded`
  or `REFUNDED`).
- `suspect-tag`: a tag that does not do what it seems to: after or inside the statement, a
  near-miss of `#draft` or `#untraced`, or the reserved `#first-match`.
- One cause gives one finding where the checker can tell: a table with a `case` line that cannot
  be read is not analysed, a missing field is reported as the target and not again as a mention or
  as a name of the table, and a detail line of an unknown rule does not detach the lines after it.
- A `gap` whose witness is "any other value" of a field without a closed option list says so and
  shows the list to write.
- `unknown-directive`: a near-miss of the two keywords (`%% Rule …`, `%% rules …`,
  `%% why refund_cap: …`). A comment that merely starts with `rule ` or `lifecycle ` and has no rule
  shape is this warning, never an error.
- `outside-diagram`: a rule line in Markdown outside a mermaid fence, where nothing reads it.
- Decision tables: representative values per input (a closed option list; or the literals used plus
  "other"; or numeric breakpoints with a point below, between and above, integer fields having no
  point in between) are enumerated over the cartesian product, capped at 20 000 combinations. This
  is a lint over representative values, not a proof.
- In view mode `Scene::with_diff` stores the findings next to `analysis`. A merged diagram cannot be
  checked, so `diff()` checks the new version and carries the result in `DiffMarks.findings`.

## Editing safety

- Rename of an entity or a field: targets, mentions, lifecycle fields and case names are rewritten
  in the same `Change`: distinct lines, replace only, exact spans. `apply` still refuses a stale
  file and undo is one step. No other text is touched.
- Delete of an entity or a field: rule lines stay and are reported at once; the confirmation and
  the status line say how many rules still refer to it.
- A rule line inside the block of a deleted entity survives, as a describe line does.

## Viewing

- Details panel of an entity, in a model with rules or lifecycles: three tabs, *Fields*, *Rules*,
  *Relationships*, each with how many it holds. Rules are texts to read and there may be many of
  them, so they get the panel to themselves; fields that rules name carry a `§` that leads to the
  *Rules* tab. A dot on a tab says that its part differs (diff mode) or that its rules have an
  issue; N / Shift+N land on such a tab. A model without rules has no tabs: its panel is as it was,
  the fields and below them the relationships.
- The *Rules* tab: the lifecycles of the entity (per state a row of the states that may follow it,
  the initial state filled, the label of a transition on a line of its own), then the rules,
  grouped "On this entity", "Also affects it", "Via a tag", "Via its group". A rule is a row that
  opens. Closed: id, tags, a mark when it has an issue, its kind as a pill at the right edge, and
  as much of the statement as fits a line. Open: the statement, then the details as two columns
  (the words `on`, `why`, `accepts`, `rejects`, `example`, and beside them their texts, which all
  start in one line), the table of a decision as a grid, and its findings. A rule that differs or
  has an issue starts open. Above the list: *open all* / *close all*, and a chip per kind (in the
  look of the tag chips) that shows that kind alone; the choice is kept from entity to entity.
- Nothing selected: the model-wide rules as such rows, or the selected rule in full with the
  entities it reaches.
- Left panel, plain ER view: "Issues (n) — N / Shift+N" and "Rules (n)", each rule with a dot in
  the color of its kind. Click selects a rule, double-click expands only its groups. In diff mode
  the issues of the new version join Changes.
- Painted text (pills, lifecycle states, the words of the details) announces itself as a label, so
  that screen readers and tests find it.
- Canvas: a `§n` chip after the tag chips, a `§` at the end of the row of a field that a rule
  names; a selected rule outlines every entity it reaches (the collapsed group, when the entity is
  inside one). Neither badge nor marker is clickable (hit-testing is by row).
- Search and the command palette find rules by id, text and tag. The status line gains
  "· n rules · m issues" when non-zero.
- Roadmaps have no rules; a rule line in a flowchart is a parser warning.

## Diff semantics

- Rules match by id, lifecycles by entity and field. Kind, targets, text, tags, why, examples and
  cases are compared; the line is not, so moving lines is no change. Neither is the order of a
  rule's tags, of the cases of a table or of the transitions of a lifecycle.
- A changed rule says which parts changed and keeps its old statement; a changed lifecycle lists
  the transitions that came and went.
- A differing rule adds a note to each entity it names (a target, a mention, a field of its
  table), which makes a `Same` entity `Changed`. Model-wide, tag and group rules appear in the
  Changes list only; `is_identical` counts them. An entity that gains or loses a tag or a group
  says which rules now apply to it.

## CLI

```sh
ernuance check FILE [--format text|json] [--deny-warnings]
ernuance export FILE [--format json|md]
ernuance context FILE [ENTITY|ENTITY.field]… [--tag TAG]… [--group NAME]… [--rule ID]…
ernuance trace FILE [--in PATH]… [--since REV] [--strict] [--places] [--marker rule:] [--format text|json]
ernuance guide
```

- Exit 0 clean, 1 findings at error level (warnings too with `--deny-warnings` / `--strict`), 2
  usage or I/O. Text findings are `FILE:LINE: severity[code]: message`; what the parser could not
  read of the diagram itself is `warning[diagram]`.
- Every command takes `-o FILE` and then writes UTF-8 itself; JSON escapes non-ASCII. Windows
  PowerShell re-encodes what a program prints into a pipe or a redirect.
- `context` prints the named entities with fields and relationships, their neighbours, and every
  rule, lifecycle and table reaching them, with the rules about the whole model and the rules those
  refer to (a term in a table, `rule:<id>` in a text). `--rule ID` alone prints that rule, what it
  refers to and the entities it names in a line each: the way to read a rule back. Without a
  selection it prints the map: every entity and rule in a line. An unknown name is an error that
  says what is close.
- `export` prints the model as JSON (entities with fields and the rules reaching them,
  relationships, groups, rules with what each reaches and how, lifecycles, findings) or the rules as
  a Markdown rulebook, each under what it is filed on, decision tables as tables.
- `trace` walks the roots (default `.`), skipping hidden directories, `node_modules`, `target`,
  `dist`, `build`, symlinks, files over 1 MiB, non-UTF-8, Markdown and Mermaid files. A marker
  naming no rule is `error[unknown-marker]`; a rule without a marker is `warning[untraced]`, an
  error with `--strict` (`definition`, `#untraced` and `#draft` are exempt). The word after the
  marker is read as far as it goes. `--since REV` lists the rules added, changed or removed since
  REV with their marker locations; with it, `--strict` asks only for the rules added or changed
  since REV, so a project can start with rules that nothing cites yet: the older uncited rules
  are named in one note and fail nothing. `--places` prints where each rule is cited. Notes: a
  `#draft` rule that is cited; a diagram that `check` rejects; `--since` as the way out when
  `--strict` fails without it.
- `guide` prints `docs/rules.md`, which starts with the loop for coding agents.

## Fixes found on the way

- `rename_entity` indexes `doc.lines[s.line]` for the synthetic item `scan` appends for an
  unterminated block, so renaming in a file with an unclosed block panics.
- A UTF-8 byte-order mark hides the first line, and a roadmap with one is read as an ER diagram.

## Testing

- `rules.rs`: every directive form; every finding code with its line; near-misses; file lines
  across Markdown blocks; CRLF and BOM; every prefix of every rule line of the example parses.
- `decision.rs`: literals, binding, overlap, gap, integer fields, half-open ranges, the cap,
  evaluated examples.
- `er_edit.rs`: renames rewrite references and nothing else; apply / invert round trip; deletes
  keep rule lines; inserts never split a rule from its detail lines.
- `diff.rs`: match by id; reorder is no change; a rule-only change is a difference.
- `cli.rs`, `export.rs`, `trace.rs`: exit codes, report format, JSON shape, walk skips, markers,
  `--since` against a temporary repository.
- `app.rs`: headless tests for the panels (the tabs, rows that a click opens and closes, the chips
  that show one kind alone), N / Shift+N, highlight, search, palette, undo.
- `examples/commerce.mmd` gains rules and must stay free of warnings and findings; so must the
  example in the README.
- By hand: the example with its rule lines is rendered once by Mermaid itself, which draws the
  diagram and none of the rules.
- Not done by Claude without asking: pushing the branch, opening the pull request.
