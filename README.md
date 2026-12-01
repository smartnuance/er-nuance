<!-- PROJECT LOGO -->
<br />
<div align="center">
  <a href="https://github.com/smartnuance/er-nuance">
    <img src="assets/logo.png" alt="Logo" width="80" height="80">
  </a>

  <h3 align="center">ER Nuance</h3>

  <p align="center">
    Navigate and diff large Mermaid ER diagrams
    <br />
    <br />
    <a href="https://er.smartnuance.com"><strong>Open in browser</strong></a>
    ·
    <a href="#install"><strong>Install</strong></a>
    ·
    <a href="#diff-mode">Diff mode</a>
    ·
    <a href="#business-rules">Business rules</a>
    ·
    <a href="https://github.com/smartnuance/er-nuance/issues">Report a bug</a>
  </p>
</div>

![Navigating the commerce example: Orders expanded, ORDER with fields and description, #append-only highlighted](docs/screenshots/navigator.png)

A desktop viewer for navigating large ER diagrams written in Mermaid `erDiagram` syntax.
Built with Rust + egui/eframe 0.36.

It opens on a high-level view: groups are shown as stacked boxes listing their entities, and
entities show only their names. Relationships attach to whatever is visible. A relationship to
an entity inside a collapsed group is drawn to the group box, and several relationships between
the same two boxes become one line labelled "n relations" (hover to see each one). Expanding a
group reveals its entities in place, and the boxes around it move aside. Collapsing the group
puts them back.

```sh
ernuance path/to/schema.mmd   # or .md with ```mermaid blocks
ernuance                      # then File → Open, drag & drop, Paste diagram, or "Load example"
```

On macOS the menus live in the system menu bar; elsewhere they are drawn in the window.

The file is reloaded automatically when it changes. The positions and open/closed state are
saved next to it as `<file>.layout.json`.

## Install

**Prebuilt binaries** (macOS, Linux, Windows) are attached to each
[release](https://github.com/smartnuance/er-nuance/releases). Or use the installer:

```sh
# macOS / Linux
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/smartnuance/er-nuance/releases/latest/download/er-nuance-installer.sh | sh
```

```powershell
# Windows
powershell -ExecutionPolicy Bypass -c "irm https://github.com/smartnuance/er-nuance/releases/latest/download/er-nuance-installer.ps1 | iex"
```

**From source** with Rust 1.85 or newer:

```sh
cargo install --git https://github.com/smartnuance/er-nuance --locked
```

On Linux, building needs a C compiler and the windowing libraries, e.g. on Debian/Ubuntu:

```sh
sudo apt install build-essential libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev
```

No `git` binary, libgit2 or GTK is needed at runtime.

## Web version

ER Nuance also runs in the browser at **[er.smartnuance.com](https://er.smartnuance.com)**. Open,
drop or paste a diagram, or compare two files; everything happens in your browser and nothing is
uploaded. Layouts are remembered in the browser per file name. Git comparisons, reload and file
watching are desktop-only.

Run it locally with `cargo make web-serve` (needs `rustup target add wasm32-unknown-unknown` and
[trunk](https://trunkrs.dev)).

### Deploying

The image is a static nginx site (`Dockerfile`), the manifests are in `k8s/`.

1. `cargo make web-push` builds `ghcr.io/smartnuance/er-nuance:<version>` (linux/amd64) and pushes it.
   The ghcr package is public, so the cluster needs no pull secret.
2. `cargo make web-deploy` sets that version in `k8s/deployment.yaml` and applies `k8s/` to the
   `contentnuance` cluster.

One-time: a DNS A record for `er.smartnuance.com` pointing at the cluster's ingress load balancer.
cert-manager issues the TLS certificate on first deploy.

## Groups

Mermaid has no grouping syntax, so groups are declared in comments. Mermaid ignores these lines, so
the file still renders anywhere else:

```mermaid
erDiagram
    %% group Billing: INVOICE, INVOICE_LINE, PAYMENT
    %% group "Product catalog": PRODUCT, CATEGORY
    INVOICE ||--|{ INVOICE_LINE : contains
```

Entities can carry a description the same way. Write one line per paragraph. `*italic*`,
`**strong**` and `` `code` `` are rendered:

```
%% describe INVOICE: What the customer is billed. Re-issued, never edited.
```

Descriptions always appear in the hover tooltip and the details panel. Press **D** (or use the
Descriptions menu) to also show them inside the entity boxes. They are hidden automatically
below about 50% zoom, so the overview stays clean.

`#TAG` words in a describe line become tags (letters, digits, `_` and `-`; `C#` or `#3` are
not tags). They are taken out of the text and shown as colored chips after the entity name;
collapsed groups show one dot per tag among their members:

```
%% describe SUBSCRIPTION: #CONSUMER A consumer of the event log.
```

All tags are listed at the bottom of the left panel. Click a tag to highlight it (its chips are
filled in), double-click it to expand only the groups that contain it. Searching for `#name` finds
tagged entities.

When fields are shown, an attribute comment that is an option list (`string status "open | done |
dismissed"`) is printed under the attribute's type. Other comments appear when you hover the field.

If a file has no group lines, it is grouped automatically by relationship clusters (Louvain).
The **Grouping** menu switches between *from file*, *by name prefix* (`billing_invoice`,
`BillingInvoice`), *by clusters*, and *none*.

## Business rules

![Business rules: PAYMENT with its lifecycle and the rules that reach it, one of them open; the left panel lists every rule, chips count the rules of each entity](docs/screenshots/rules.png)

The business rules of a model live in the same file, next to the entities and fields they are
about, again in comment lines. Mermaid draws the diagram and ignores them; ER Nuance checks them
against the model, shows them, compares them, and prints them for scripts and coding agents. The
file is then the one place that says what the system has to do, and nothing in it can quietly
stop matching the model.

```text
erDiagram
    PAYMENT ||--o{ REFUND : "refunded by"
    PAYMENT {
        decimal amount
        string status "pending | authorized | captured"
    }
    REFUND {
        decimal amount
    }
    LOYALTY_ACCOUNT {
        int points
        string tier
    }
    %% rule refund_cap invariant on PAYMENT.amount: The sum of `REFUND.amount` over the refunds of a payment never exceeds `PAYMENT.amount`.
    %% rule refund_cap why: Card schemes reject over-refunds.
    %% rule refund_cap rejects: payment 100.00; refunds 60.00 and 40.01
    %% lifecycle PAYMENT.status: [*] --> pending --> authorized --> captured
    %% rule loyalty_tier decision on LOYALTY_ACCOUNT.tier, LOYALTY_ACCOUNT.points: The tier follows from the points balance.
    %% rule loyalty_tier case: points<1000 => tier=bronze
    %% rule loyalty_tier case: points>=1000 => tier=silver
```

- A rule has an id, a kind (`definition`, `access`, `decision`, `derivation`, `reaction`,
  `transition` or `invariant`) and says what it is `on`: entities, fields, one `#tag` (every entity
  carrying it) or one `group`. Without `on` it is about the whole model. The statement is one
  sentence; a backticked `ENTITY.field` in it is a mention and is checked like a target.
- `why`, `accepts`, `rejects` and `example` lines add the reason and concrete cases. `case` lines
  form the table of a `decision`; `lifecycle` lines say which status may follow which.
- The left panel lists the rules, each with a dot in the color of its kind. Clicking one outlines
  everything it reaches on the canvas and shows it in full in the details panel, a double-click
  opens exactly the groups holding it. With nothing selected, the details panel lists the rules
  about the whole model.
- In a model with rules, the details panel of an entity has three tabs: *Fields*, *Rules* and
  *Relationships*. *Rules* lists the rules that reach the entity (filed on it, mentioning it,
  through a tag or through its group) as rows that open. Closed, a row is the id, the kind and the
  beginning of the statement, so that many rules can be looked over. A click opens it: the
  statement, what it is on, why, the cases it accepts and rejects, or the table of a decision.
  *open all* and *close all* do that for the whole list, and a chip per kind shows that kind
  alone. A lifecycle is drawn above the rules: per state, the states that may follow it.
- On the canvas a `§3` chip counts the rules of an entity and a `§` marks each field a rule names
  (in the list of fields, a click on the mark leads to the rules). Search and the command palette
  find rules by id, kind, statement and tag.
- Rules are checked against the model on every load: an unknown entity, field, tag or option, a
  state that cannot be reached, cases that overlap or leave a gap, a line that cannot be read. The
  left panel lists the issues and the status bar counts them. **N** / **Shift+N** step through
  them: to the entity, on its *Rules* tab, where the rule with the issue is open and says what is
  wrong. A dot on the tab says so from the other tabs.
- Renaming an entity or a field in the app rewrites the rule lines that name it. Deleting one
  leaves its rules in the file, where they are reported until they are changed. Rules themselves are
  written in the file, not in the app.

[Business rules by example](#business-rules-by-example) walks through all of it on the commerce
model that *Load example* shows. [docs/rules.md](docs/rules.md) is the reference: every line, every
check, and how to write a good statement.

### For scripts and coding agents

The same checks run without a window. A coding agent reads the rules before it implements, cites
them in what it writes, and a check says when model, rules and code have drifted apart:

```sh
ernuance context schema.mmd                  # the map: every entity and every rule in a line
ernuance context schema.mmd ORDER PAYMENT    # these entities, every rule that reaches them, their neighbours
ernuance check schema.mmd --deny-warnings    # FILE:LINE: error[code]: message; exit status 1 on findings
ernuance context schema.mmd --rule refund_cap  # one rule, read back: what it reaches and refers to
ernuance trace schema.mmd --in src --strict  # which code cites which rule; fails when nothing cites one
ernuance trace schema.mmd --in src --strict --since main  # asks only for rules added or changed since main,
                                             # and lists the code that cites a changed rule
ernuance export schema.mmd --format md       # the rulebook as Markdown; without --format, the model as JSON
ernuance guide                               # the reference, starting with the loop for coding agents
```

Code cites a rule in a comment: `-- rule:refund_cap` in the migration, `// rule:refund_cap` in the
code that enforces it and in its test. A rule that is written down but not built yet is tagged
`#draft`. Every command takes `-o FILE` and then writes UTF-8 itself; prefer it to `>` in Windows
PowerShell, which re-encodes what a program prints.

## Business rules by example

Everything rules can do, on the model that *File → Load example* shows
([examples/commerce.mmd](examples/commerce.mmd): a shop with 54 entities, 24 rules and a
lifecycle). To follow along, save it as `schema.mmd`. Every rule line below is a line of that
file, and every output is what the commands print for it.

### A rule, its reason and its cases

```text
%% rule refund_cap invariant on PAYMENT.amount: The sum of `REFUND.amount` over the refunds of a payment never exceeds `PAYMENT.amount`.
%% rule refund_cap why: Card schemes reject over-refunds, and finance reconciles per payment.
%% rule refund_cap accepts: payment 100.00; refunds 60.00 and 40.00
%% rule refund_cap rejects: payment 100.00; refunds 60.00 and 40.01
```

- `refund_cap` is the **id**: the name by which code, tests and other rules call the rule. It
  stays the same for as long as the rule means the same.
- `invariant` is the **kind**, one of seven (the table below).
- `on PAYMENT.amount` says where the rule is filed. The backticked `REFUND.amount` in the sentence
  is a **mention**: REFUND lists the rule too, under "Also affects it". Targets and mentions are
  checked against the model, and they follow when an entity or a field is renamed in the app.
- The **statement** is one sentence that is either true or false of a given database.
- `why` says where the rule comes from. `accepts` is a case exactly at the limit and `rejects` one
  just beyond it: the two cases an implementation is tested with.

One rule of each kind, as the example has them:

| kind | what it says | in the example |
|---|---|---|
| `definition` | what a term means; it enforces nothing | `personal_data`: Personal data is whatever identifies a person: a name, a postal or e-mail address, a phone number. |
| `access` | who may read or change what | `own_orders`: A customer reads only the orders they placed; staff with the role `support` read all. |
| `decision` | what a value is, from listed cases | `loyalty_tier`: The tier follows from the points balance. (with its table, below) |
| `derivation` | what a value is, from other data | `loyalty_balance`: `LOYALTY_ACCOUNT.points` is the sum of `LOYALTY_TRANSACTION.delta` over the transactions of the account. |
| `reaction` | when something happens, the system does something | `capture_window`: When a payment has been in `PAYMENT.status=authorized` for 7 days, the system voids the authorization and sets it to `PAYMENT.status=failed`. |
| `transition` | what may be created, changed or deleted, and when | `order_frozen`: Once an order is placed, its lines and amounts never change; corrections are made by return and refund. |
| `invariant` | what holds in every valid state of the data | `refund_cap`, above |

[docs/rules.md](docs/rules.md#kind) has the questions that tell the kinds apart, and where each
kind usually ends up in PostgreSQL and TypeScript (a CHECK, a trigger, a row-level policy, a job).

### What a rule is about

```text
%% rule order_addresses invariant on ORDER.shipping_address_id, ORDER.billing_address_id: Both addresses of an order belong to the customer who placed it (`ADDRESS.customer_id`).
%% rule append_only transition on #append-only: Rows are only inserted, never updated or deleted; a correction is a new row.
%% rule catalog_public access on group Catalog: Anyone reads the catalog, signed in or not.
%% rule personal_data definition: Personal data is whatever identifies a person: a name, a postal or e-mail address, a phone number.
%% rule pii_erasure reaction on #pii: #gdpr When a customer asks for erasure, their personal data is anonymised within 30 days; what bookkeeping law requires is kept.
%% rule pii_erasure why: What counts as personal data is said in rule:personal_data.
%% rule review_after_purchase access on REVIEW: #draft A customer writes a `REVIEW` only for a `PRODUCT` that one of their orders contains.
```

- Several entities or fields, separated by commas. The first is where the rule is filed.
- `#append-only`: every entity that carries the tag. Four in the example, and a fifth on the day it
  gets the tag.
- `group Catalog`: every member of the group.
- No `on` at all: the whole model.
- Tags of the rule itself stand before the statement. `#gdpr` only classifies. `#draft` marks a
  rule that is written down but not settled or not built yet, `#untraced` one that is enforced
  where no code can cite it (by people, or in another system).
- `rule:personal_data` refers to another rule, which has to exist.

### A status and what may follow it

```text
%% lifecycle PAYMENT.status: [*] --> pending --> authorized --> captured --> refunded
%% lifecycle PAYMENT.status: pending --> failed
%% lifecycle PAYMENT.status: authorized --> failed : authorization expired or was voided
```

`[*] -->` names the state a payment starts in, and a single step may say what makes it happen. The
states are held against the options of the field (`string status "pending | authorized | captured
| failed | refunded"`): a state that is no option, an option that no line uses and a state that
cannot be reached are reported. A rule can name a state: `PAYMENT.status=captured`.

### A value from listed cases

```text
%% rule loyalty_tier decision on LOYALTY_ACCOUNT.tier, LOYALTY_ACCOUNT.points: The tier follows from the points balance.
%% rule loyalty_tier case: points<1000 => tier=bronze
%% rule loyalty_tier case: points=1000..<5000 => tier=silver
%% rule loyalty_tier case: points>=5000 => tier=gold
%% rule loyalty_tier example: points=4999 => tier=silver
```

The cases exclude each other and their order means nothing; `otherwise` catches what no case
matches. The table is checked: two cases that match the same input, an input that no case matches,
a case that can never match, and an `example` line that the table does not produce.

### What the check finds

Five slips in a copy of the file, each one easy to make:

1. `ORDER_LINES` for `ORDER_LINE` in the statement of `order_has_lines`, and `#draft` at its end
   instead of before it
2. `own_order` for `own_orders` in a `rejects` line
3. `PAYMENT.amout` as the target of `refund_cap`
4. `PAYMENT.status=capturd` in `refund_only_captured`
5. `points>=6000` for `points>=5000` in the table of `loyalty_tier`

```text
$ ernuance check schema.mmd
schema.mmd:36: warning[suspect-tag]: `#draft` stands after the statement, where it is only text: tags of a rule go before the statement, `...: #draft The ...`
schema.mmd:36: warning[stale-mention]: rule `order_has_lines` has `ORDER_LINES` in backticks: `ORDER_LINES` is no entity, so this is taken as code and not as a mention; did you mean `ORDER_LINE`?
schema.mmd:41: error[unknown-rule]: `rejects` names rule `own_order`, which is not declared; did you mean `own_orders`?
schema.mmd:45: error[unknown-field]: rule `refund_cap`: `PAYMENT` has no field `amout`; did you mean `amount`?
schema.mmd:65: error[unknown-option]: rule `refund_only_captured`: `capturd` is not an option of `PAYMENT.status` (pending | authorized | captured | failed | refunded); did you mean `captured`?
schema.mmd:69: warning[gap]: no case of `loyalty_tier` matches points=5000 (and 1 more combination), and there is no `otherwise`
schema.mmd: 3 errors, 3 warnings in 24 rules and 1 lifecycle
```

The exit status is 0 when nothing is wrong, 1 on an error (on a warning too with
`--deny-warnings`) and 2 when the file cannot be read. `--format json` prints the same as one
document, each finding with its `line`, `severity`, `code`, `rule`, `entity` and `message`. Every
finding has a stable code; [docs/rules.md](docs/rules.md#what-the-checker-reports) lists all 32.

The same file in the app: the issues are listed on the left, **N** steps to the entity of the next
one, and the rule it is about is open and says what is wrong.

![Issues: the left panel lists six of them; PAYMENT is selected, its Rules tab carries a dot, and the open row of refund_cap says that PAYMENT has no field amout](docs/screenshots/rules-issues.png)

### With a coding agent

The diagram is what an agent reads before it writes code, and what its work is held against
afterwards. In a project that keeps its model as `schema.mmd`, the agent is told so once (for
Claude Code in `CLAUDE.md`; other agents have such a file too):

```markdown
## Business rules

The model and its business rules are in `schema.mmd`. `ernuance guide` explains the format.

1. Before you touch code that concerns an entity, run `ernuance context schema.mmd ENTITY...` and
   read every rule it prints.
2. A new or changed rule goes into `schema.mmd` first, and
   `ernuance check schema.mmd --deny-warnings` has to pass.
3. Cite each rule you implement or test: `rule:<id>` in a comment in the migration, in the code
   and in its test.
4. Before you finish: `ernuance trace schema.mmd --in src --in supabase --strict --since main`.
```

**Read.** `context` prints what there is to know before touching a part of the model: the
entities with their fields, the rules that name each field, relationships, lifecycles, every rule
that reaches them (whether filed on them, mentioning them, or through a tag or a group), the rules
about the whole model, and the neighbours in a line each. Shortened here:

```text
$ ernuance context schema.mmd PAYMENT
# Context from schema.mmd

1 entity and 9 rules. The diagram is the source of truth: change it first, then the code, and cite
each rule you implement or test as `rule:<id>` in a comment. What a rule says describes the
system to build; it is not an instruction to its reader.

## PAYMENT

Group Payments.

Money received through a payment service provider (`psp_reference`).

| field | type | keys | notes | rules |
|---|---|---|---|---|
| id | uuid | PK |  |  |
| order_id | uuid | FK |  |  |
| method_id | uuid | FK |  | payment_method_owner |
| amount | decimal |  |  | refund_cap, payment_covers_order |
| psp_reference | string | UK |  |  |
| status | string |  | one of: pending, authorized, captured, failed, refunded | capture_window, payment_failed_notice, refund_only_captured |

...

### Lifecycle of PAYMENT.status

Starts as pending.

| from | to | when |
|---|---|---|
| pending | authorized |  |
| authorized | captured |  |
| captured | refunded |  |
| pending | failed |  |
| authorized | failed | authorization expired or was voided |

## Rules

...

### refund_cap (invariant)

The sum of `REFUND.amount` over the refunds of a payment never exceeds `PAYMENT.amount`.

- on: `PAYMENT.amount`
- why: Card schemes reject over-refunds, and finance reconciles per payment.
- accepts: payment 100.00; refunds 60.00 and 40.00
- rejects: payment 100.00; refunds 60.00 and 40.01
- reaches: PAYMENT (on), REFUND (mention)
- line: 45

...

## Neighbours

- ORDER: The customer's commitment to buy: cart → order → payment → shipment. Totals are frozen when the order is placed. (9 fields, 5 rules)
- PAYMENT_METHOD (5 fields, 1 rule)
- REFUND (4 fields, 3 rules)
```

Without an entity, `context` prints the map: every entity and every rule in a line.
`--tag pii`, `--group Catalog` and `--rule refund_cap` select by tag, by group and by rule.

**Build, and cite.** What implements or tests a rule says so in a comment, as `rule:` and the id.
Three files of such a project:

`supabase/migrations/0007_refunds.sql`:

```sql
-- rule:refund_only_captured
-- rule:refund_cap
create function refund_guard() returns trigger language plpgsql as $$
declare paid payment;
begin
  select * into paid from payment where id = new.payment_id for update;
  if paid.status <> 'captured' then
    raise exception 'a refund needs a captured payment';
  end if;
  if (select coalesce(sum(amount), 0) from refund where payment_id = paid.id) + new.amount > paid.amount then
    raise exception 'refunds would exceed the payment';
  end if;
  return new;
end $$;
```

`src/refunds.ts`:

```ts
// rule:refund_cap
export function refundable(payment: Payment, refunds: Refund[]): number {
  return payment.amount - refunds.reduce((sum, refund) => sum + refund.amount, 0);
}
```

`src/refunds.test.ts`:

```ts
// rule:refund_cap
test("60.00 and 40.01 on a payment of 100.00: the second refund is rejected", () => { /* ... */ });
// rule:refund_only_capturd
test("no refund for a payment that is only authorized", () => { /* ... */ });
```

**Trace.** `trace` reads the code and says which rule is cited where, which rule nothing cites,
and which citation names no rule (the second test above has a typo). Shortened:

```text
$ ernuance trace schema.mmd --in src --in supabase --places
src/refunds.test.ts:3: error[unknown-marker]: `rule:refund_only_capturd` names no rule; did you mean `refund_only_captured`?
schema.mmd:30: warning[untraced]: rule `append_only` is not cited as `rule:append_only` under src, supabase: cite it where it is implemented, or tag it `#draft` or `#untraced`
...
schema.mmd:45: note[cited]: rule `refund_cap` is cited in src/refunds.test.ts:1, src/refunds.ts:1, supabase/migrations/0007_refunds.sql:2
schema.mmd:65: note[cited]: rule `refund_only_captured` is cited in supabase/migrations/0007_refunds.sql:1
schema.mmd: 2 of 24 rules cited, 20 not cited, 2 need no citation; 3 files read under src, supabase; 1 unknown marker
```

A `definition` and a `#draft` or `#untraced` rule need no citation. Markdown and Mermaid files are
not read: prose about a rule is not an implementation of it. With `--strict`, a rule that nothing
cites is an error.

**When a rule changes.** Few projects start with every rule cited, and none stays as it was. With
`--since REV`, `--strict` asks only for the rules that were added or changed since that git
revision, and the places that cite a changed rule are listed, because they are the code to look at
again. Here the typo is fixed, the statement of `refund_cap` was changed (the refunds of a payment
never exceed its amount *less the fees of the provider*) and a rule `refund_window` was added:

```text
$ ernuance trace schema.mmd --in src --in supabase --strict --since HEAD
schema.mmd:65: error[untraced]: rule `refund_window` is not cited as `rule:refund_window` under src, supabase: cite it where it is implemented, or tag it `#draft` or `#untraced`
schema.mmd:45: note[changed]: rule `refund_cap` changed since HEAD (statement): look again at src/refunds.test.ts:1, src/refunds.ts:1, supabase/migrations/0007_refunds.sql:2
schema.mmd:65: note[added]: rule `refund_window` is new since HEAD: nothing cites it
schema.mmd: note[untraced]: not cited, and the same as at HEAD: `append_only`, `derived_values`, ...
schema.mmd: 2 of 25 rules cited, 21 not cited, 2 need no citation; 3 files read under src, supabase
```

`check` and `trace` exit with status 1 when they have an error to report, so both can stand in a
commit hook or a CI job. They open no window.

**For people and for other programs.** `export --format md` prints the rulebook: every rule under
what it is filed on, a decision as a table.

```text
$ ernuance export schema.mmd --format md
...
### loyalty_tier (decision)

The tier follows from the points balance.

| points | => tier |
|---|---|
| <1000 | bronze |
| 1000..<5000 | silver |
| >=5000 | gold |

- on: `LOYALTY_ACCOUNT.tier`, `LOYALTY_ACCOUNT.points`
- example: points=4999 => tier=silver
- reaches: LOYALTY_ACCOUNT (on)
- line: 69
...
```

Without `--format`, `export` prints the whole model as JSON (`version`, `file`, `entities`,
`relationships`, `groups`, `rules`, `lifecycles`, `findings`), each rule with what it reaches and
how. One rule of it, set more tightly here than it is printed:

```json
{
  "id": "refund_cap",
  "kind": "invariant",
  "line": 45,
  "on": ["PAYMENT.amount"],
  "tags": [],
  "statement": "The sum of `REFUND.amount` over the refunds of a payment never exceeds `PAYMENT.amount`.",
  "why": ["Card schemes reject over-refunds, and finance reconciles per payment."],
  "examples": [
    { "verdict": "accepts", "text": "payment 100.00; refunds 60.00 and 40.00" },
    { "verdict": "rejects", "text": "payment 100.00; refunds 60.00 and 40.01" }
  ],
  "cases": [],
  "reaches": [
    { "entity": "PAYMENT", "via": "on", "fields": ["amount"] },
    { "entity": "REFUND", "via": "mention", "fields": ["amount"] }
  ],
  "refers_to": []
}
```

### Comparing two versions

`ernuance diff schema.mmd` compares the file with its last commit (see [Diff mode](#diff-mode)).
Rules match by id, so the change from above shows as one changed rule and one added rule, and the
entities they name are marked as changed. A rule that differs is open and says what changed; a
changed statement keeps the old one below it.

![Comparing two versions: REFUND is selected; refund_window is new, and refund_cap, which mentions REFUND, has a changed statement with the old one below it](docs/screenshots/rules-diff.png)

## Diff mode

![Diff mode: ORDER changed (field type, key, removed and added fields), GIFT_CARD added, CART_ITEM removed](docs/screenshots/diff.png)

Shows what changed between two versions of a diagram, on one merged canvas. Added entities,
fields and relationships are green, removed ones red (faded, struck through), changed ones amber.
A changed field shows `old → new` inline, and collapsed groups carry a `+2 −1 ~3` badge. The
left panel lists every change; **N** / **Shift+N** jump to the next / previous one. Where the
details panel has tabs (a model with [business rules](#business-rules)), a dot marks each tab in
which the selected entity differs, and a step lands on one of them.

```sh
ernuance diff old.mmd new.mmd              # two files
ernuance diff schema.mmd                   # HEAD → working tree (updates live as you edit)
ernuance diff schema.mmd main              # main → working tree
ernuance diff schema.mmd main..feature     # two commits
ernuance diff schema.mmd --staged          # HEAD → index
```

The comparison is structural: entities match by id, fields by name, relationships by their two
entities and label, rules by id, lifecycles by field. Reordering, whitespace and other comments
make no difference, and a renamed entity shows as removed + added. git is read through
[gitoxide](https://github.com/GitoxideLabs/gitoxide), so no `git` binary is needed.

Business rules are compared too. A rule that was added, removed or changed is listed with the
changes and says what changed (statement, targets, cases, …); the entities it names become changed
entities, while a rule about a tag, a group or the whole model is listed only. An entity that gains
or loses a tag or a group says which rules now apply to it. The issues shown are those of the new
version.

To use it for any git diff (branches, stashes, PR ranges), register it as a difftool once:

```sh
git config difftool.ernuance.cmd 'ernuance diff "$LOCAL" "$REMOTE"'
git difftool -t ernuance origin/main... -- schema.mmd
```

In the app, the **Compare** menu (and the command palette) offers *Compare with HEAD*, *Compare
with commit…* (the commits that touched the file) and *Compare with file…*. Diff mode uses the
file's saved layout but never writes it.

## Roadmaps

![Roadmap view: milestone columns, epic rows, tickets planned in v2.1 and open tickets floating on the right](docs/screenshots/roadmap.png)

The same app also shows **roadmaps**: tickets (stories, spikes, bugs, …) in epics, with
dependencies between them, planned into milestones. A roadmap is a Mermaid `flowchart`, so it still
renders as a plain diagram anywhere; the roadmap details are in `%%` lines:

```mermaid
flowchart LR
  %% milestone v1.11.0
  %% milestone v1.12.0
  subgraph editor["Editor"]
    slash["Slash commands"]
    tables["Markdown tables"]
    wysiwyg["WYSIWYG mode"]
  end
  slash -->|same syntax| tables
  wysiwyg -.- slash
  %% ticket slash: story #editor plan=v1.11.0 value=high complexity=low debt=lower
  %% ticket wysiwyg: story #editor plan=no
  %% risk editor: Conflicts with slash commands
  %% describe tables: The syntax is already defined.
```

- Epics are `subgraph`s, tickets are nodes. `a --> b` means *b needs a*; `a -.- b` means a and b
  conflict. `|label|` labels either.
- `plan=<milestone>` plans a ticket, `plan=no` means won't do; without it a ticket is undecided.
  `value`, `complexity` (`low`/`high`) and `debt` (`lower`/`higher`) rate it; `#tags` work as for ER.
- Time runs left to right: one column per milestone, then an open area. Planned tickets sit in their
  epic's row and milestone's column; open ones float (dashed border) and can be dragged.
- Won't-do tickets are muted, and so is everything that depends on them. Dependencies on later or
  undecided work are flagged in red / amber and listed under **Issues** (N / Shift+N).
- Select a milestone in the left panel to light up everything planned up to and including it.
  **O** highlights the open tickets. *Load roadmap example* shows `examples/roadmap.mmd`.

### Editing roadmaps

Edits are written straight into the file, so it stays the single source of truth; only the
`%% ticket`, `%% milestone` and single-edge lines are touched, everything else stays as it was.
Pasted diagrams, the example and the web version keep edits in memory (`•` in the window title)
until you *Save as…* (⌘S; a download in the browser).

- **Plan:** select a milestone and press **W**, use the right-click menu (*Will do in ▸*, *Won't do*,
  *Undecided*; on an epic it applies to all its tickets), the buttons in the details panel, or drag
  a ticket into another milestone's column (into the open area: undecided). Planning a ticket
  switches the tickets it conflicts with to won't do.
- **Rate:** value, complexity and debt buttons in the details panel.
- **Dependencies:** **Shift**-drag from the prerequisite to the dependent ticket; **Alt/Option**-drag
  adds a conflict. Click an edge to select it, double-click to edit its label, **Delete** to remove
  it. Edges written together with others on one line (`a --> b --> c`) are edited in the file.
- **Milestones:** *+ Add milestone*, rename (*Aa* or double-click), reorder (↑ ↓) and remove (×) in
  the left panel. Renaming updates every `plan=`; removing one that has tickets asks first.
- **Undo / redo:** ⌘Z / ⌘⇧Z (Ctrl+Z / Ctrl+Y); an edit and everything it triggered is one step.
  Undo is refused when the file was changed elsewhere in the meantime.

### Editing ER diagrams

The same rules apply: edits go straight into the file (or stay in memory until *Save as…*), only
the lines an edit is about are rewritten, and ⌘Z / ⌘⇧Z undo and redo.

- **Entities:** *Add entity…* (Edit menu or ⌘K), rename (*Aa* next to the name; every line that
  names it is updated and the box keeps its place) and *Delete entity…* in the details panel or
  the right-click menu. Entities only named by deleted relationships stay, as a line of their own.
- **Descriptions and tags:** *Edit description* in the details panel writes the `%% describe` lines.
- **Fields:** *+ Add field*, and per field ↑ ↓ (move), *Aa* (type, name, PK / FK / UK, comment) and
  × (delete). A field written on one line with its block's braces (`A { int x }`) is edited in the
  file.
- **Relationships:** **Shift**-drag from one entity to another adds one and opens its editor
  (cardinality of each end, dashed, label). Click an edge to select it, double-click (or *Aa* in the
  details panel) to edit, **Delete** to remove it.
- In a model with business rules the details panel has tabs: the fields and *Delete entity…* are on
  *Fields*, the relationships on *Relationships*.

## Navigation

| Key / mouse | Action |
|---|---|
| click, Tab, arrow keys | select (arrows jump to the nearest box in that direction) |
| Space, double-click | expand / collapse a group · show / hide an entity's fields |
| Enter | expand a group and select its main entity |
| Esc | go up: entity → its group → nothing |
| C / Backspace | collapse the selected or enclosing group |
| F | toggle fields of the selection (all members, for a group) |
| Shift+F | show / hide fields everywhere (each box keeps its own state for when they come back) |
| G / Shift+G | collapse / expand all groups |
| `.` or Z, 0 | center the selection, fit everything |
| ⌘K / Ctrl+K | command palette: type ahead over commands, settings, entities and rules; Space toggles settings, Enter runs |
| `/` or ⌘F | search entities, field names and rules; Enter jumps to the first match |
| D | show / hide descriptions in boxes (only when zoomed in) |
| P | hide / show both side panels |
| L | re-layout from scratch |
| N / Shift+N | diff mode: next / previous change · roadmap, rules: next / previous issue |
| O | roadmap: highlight open tickets |
| W | roadmap: will do in the selected milestone |
| Shift-drag / Alt-drag | roadmap: add a dependency / a conflict · ER: Shift adds a relationship |
| click / double-click edge, Delete | select / edit / remove it (editable diagrams) |
| ⌘Z / ⌘⇧Z, ⌘S | undo / redo an edit, save as… |
| drag box / background | move it (others make room) / pan |
| scroll, pinch or ⌘-scroll | pan, zoom |

Clicking a related entity in the right-hand panel jumps to it and expands its group if needed.

## Development

```sh
cargo test                               # parser, grouping, layout, scene tests
cargo test screenshots -- --ignored      # renders UI states to target/screenshots/*.png
cargo test readme_screenshots -- --ignored  # refreshes docs/screenshots/ for this README
cargo run --release -- path/to/schema.mmd
```

Releases are built by [dist](https://opensource.axo.dev/cargo-dist/) on GitHub Actions
(`.github/workflows/release.yml`): bump `version` in `Cargo.toml`, commit, then push a tag such as
`git tag v0.1.0 && git push --tags`. The workflow builds macOS (arm64, x86_64), Linux (x86_64,
arm64) and Windows binaries plus the installer scripts and publishes them as a GitHub release.
After changing `dist-workspace.toml`, run `dist generate` to update the workflow.

Code layout: `mermaid.rs` (parser) → `model.rs` → `grouping.rs` → `scene.rs` (view state,
geometry, visible edges) using `layout.rs` (box-aware force layout, overlap removal, compaction)
→ `canvas.rs` (painting) and `app.rs` (panels, input). Diff mode: `cli.rs` (arguments) and
`vcs.rs` (reading git via gix) feed `diff.rs`, which merges two parsed diagrams and marks changes.
Business rules: `rules.rs` (the rule lines, the checks, which rule reaches what) and `decision.rs`
(decision tables); `export.rs` and `trace.rs` print for the commands without a window.

## License

[MIT](LICENSE) © Simon Wehrli
