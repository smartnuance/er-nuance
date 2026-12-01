//! Showing business rules (see [`crate::rules`]): the rules that reach an entity, and a rule with
//! its details. View-only: rules are written in the file.
//!
//! A list of rules is a list of rows that open. Closed, a row is the name of a rule, its kind and
//! as much of its statement as fits a line, so that many rules can be looked over. Open, it is
//! the whole rule, set with room around it, because it is there to be read.

use egui::collapsing_header::CollapsingState;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Sense, Stroke, vec2};

use super::{Action, Tab, chip, status_text};
use crate::canvas::Palette;
use crate::diff::{DiffMarks, Status};
use crate::model::Diagram;
use crate::rules::{Kind, Lifecycle, Severity, Target, Verdict, Via};
use crate::scene::Scene;

/// How the rules that reach an entity are grouped: a caption, and the ways that fall under it.
const PARTS: [(&str, &[Via]); 4] = [
    ("On this entity", &[Via::Anchor]),
    ("Also affects it", &[Via::Target, Via::Mention]),
    ("Via a tag", &[Via::Tag]),
    ("Via its group", &[Via::Group]),
];

/// The height of a row of running text, in font sizes.
const LEADING: f32 = 1.45;
/// The width of the column of the words of the details (`on`, `why`, `accepts`): the texts beside
/// them all start in one line.
const WORD_W: f32 = 48.0;
/// The room between that column and the texts.
const WORD_GAP: f32 = 10.0;
/// How far the name of a rule stands in from the triangle that opens its row.
const GUTTER: f32 = 18.0;

// ---- the look -----------------------------------------------------------------------------------

/// The colour of a kind of rule: of its pill, of its dot in a list, of its chip in the filter.
fn kind_color(kind: Kind, dark: bool) -> Color32 {
    let (d, l) = match kind {
        Kind::Definition => ([0x9a, 0xa5, 0xb8], [0x5b, 0x64, 0x72]),
        Kind::Access => ([0x5a, 0xa9, 0xff], [0x1f, 0x6f, 0xeb]),
        Kind::Decision => ([0x2e, 0xc4, 0xb6], [0x0f, 0x8f, 0x83]),
        Kind::Derivation => ([0x4c, 0xc9, 0xf0], [0x0b, 0x87, 0xb0]),
        Kind::Reaction => ([0xff, 0x9f, 0x1c], [0xb8, 0x6a, 0x00]),
        Kind::Transition => ([0xff, 0x6f, 0xae], [0xc2, 0x33, 0x7a]),
        Kind::Invariant => ([0x5c, 0xc9, 0x8a], [0x1f, 0x9d, 0x55]),
    };
    let [r, g, b] = if dark { d } else { l };
    Color32::from_rgb(r, g, b)
}

/// What a kind of rule means, in a line.
fn kind_meaning(kind: Kind) -> &'static str {
    match kind {
        Kind::Definition => "explains a term; enforces nothing",
        Kind::Access => "who may read or change which rows",
        Kind::Decision => "what a value is, from the listed cases",
        Kind::Derivation => "what a value is, from other data",
        Kind::Reaction => "when something happens, the system does something",
        Kind::Transition => "allows or forbids a create, a change, a delete or a change of status",
        Kind::Invariant => "holds in every valid state",
    }
}

fn kind_hint(kind: Kind) -> String {
    format!("{}: {}", kind.name(), kind_meaning(kind))
}

fn body_size(ui: &egui::Ui) -> f32 {
    egui::TextStyle::Body.resolve(ui.style()).size
}

/// The font of the small words next to running text. Not `small()`: that is too small to read.
fn word_font(ui: &egui::Ui) -> FontId {
    FontId::proportional(body_size(ui) - 1.5)
}

/// The colour of the statement of a rule: between normal and strong text.
fn ink(ui: &egui::Ui) -> Color32 {
    ui.visuals().text_color().lerp_to_gamma(ui.visuals().strong_text_color(), 0.55)
}

/// The colour of the quiet words beside running text (`on`, `why`): dimmer than the text, but not
/// as dim as weak text, which is hard to read at their size.
fn quiet(ui: &egui::Ui) -> Color32 {
    ui.visuals().text_color().gamma_multiply(0.8)
}

/// The colours of a case that a rule accepts, and of one that it rejects.
fn verdict_colors(dark: bool) -> (Color32, Color32) {
    if dark {
        (Color32::from_rgb(0x5c, 0xc9, 0x8a), Color32::from_rgb(0xff, 0x7b, 0x72))
    } else {
        (Color32::from_rgb(0x1f, 0x9d, 0x55), Color32::from_rgb(0xc9, 0x3c, 0x37))
    }
}

/// Says what a painted widget shows, to screen readers and to tests: painted text is no label.
fn says(resp: &egui::Response, text: &str) {
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
}

/// The kind of a rule as a small pill in its colour.
fn kind_pill(ui: &mut egui::Ui, kind: Kind) {
    let c = kind_color(kind, ui.visuals().dark_mode);
    let galley = ui.painter().layout_no_wrap(kind.name().to_owned(), word_font(ui), c);
    let (rect, resp) = ui.allocate_exact_size(galley.size() + vec2(14.0, 4.0), Sense::hover());
    says(&resp, kind.name());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, 9, c.gamma_multiply(0.16));
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, c);
    }
    resp.on_hover_text(kind_hint(kind));
}

/// How wide [`kind_pill`] is.
fn pill_width(ui: &egui::Ui, kind: Kind) -> f32 {
    ui.painter().layout_no_wrap(kind.name().to_owned(), word_font(ui), Color32::WHITE).size().x + 14.0
}

/// The kind of a rule as a dot in its colour: for the list of all rules.
fn kind_dot(ui: &mut egui::Ui, kind: Kind) {
    let (rect, resp) = ui.allocate_exact_size(vec2(8.0, body_size(ui) + 3.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, kind_color(kind, ui.visuals().dark_mode));
    resp.on_hover_text(kind_hint(kind));
}

/// Running text with the markup of descriptions, `grow` points larger than body text, with air
/// between its lines. Code and strong text are in `accent`.
fn prose(ui: &egui::Ui, text: &str, grow: f32, color: Color32, accent: Color32) -> LayoutJob {
    let size = body_size(ui) + grow;
    let mut job = crate::richtext::job(text, size, color, accent, ui.available_width());
    for s in &mut job.sections {
        s.format.line_height = Some(size * LEADING);
    }
    job
}

/// The title of a part of the panel: larger than the text, with how many there are, and room
/// above.
fn section(ui: &mut egui::Ui, title: RichText, count: Option<usize>) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(title.strong().size(body_size(ui) + 2.0));
        if let Some(n) = count {
            ui.label(RichText::new(n.to_string()).weak());
        }
    });
    ui.add_space(4.0);
}

/// A caption over a group of rules: small spaced capitals.
fn caption(ui: &mut egui::Ui, text: &str) {
    ui.add_space(8.0);
    let text = RichText::new(text.to_uppercase()).font(FontId::proportional(body_size(ui) - 2.5)).extra_letter_spacing(0.8);
    ui.label(text.color(ui.visuals().weak_text_color()));
    ui.add_space(4.0);
}

/// A thin line across.
fn hairline(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    let color = ui.visuals().widgets.noninteractive.bg_stroke.color.gamma_multiply(0.7);
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, color));
}

// ---- a rule -------------------------------------------------------------------------------------

/// The word of a detail in its column. Laid out like the first line of the text beside it, so that
/// the two stand level.
fn word_cell(ui: &mut egui::Ui, word: &str, color: Color32) {
    let mut job = LayoutJob::default();
    job.append(word, 0.0, TextFormat { font_id: word_font(ui), color, line_height: Some(body_size(ui) * LEADING), ..Default::default() });
    let galley = ui.painter().layout_job(job);
    let (rect, resp) = ui.allocate_exact_size(vec2(WORD_W, galley.size().y), Sense::hover());
    says(&resp, word);
    ui.painter().galley(rect.left_top(), galley, color);
}

/// A detail of a rule: a word in `color`, and its text in the column beside the words.
fn detail(ui: &mut egui::Ui, word: &str, color: Color32, text: &str) {
    let (plain, strong) = (ui.visuals().text_color(), ink(ui));
    ui.add_space(3.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = WORD_GAP;
        word_cell(ui, word, color);
        ui.vertical(|ui| ui.label(prose(ui, text, 0.0, plain, strong)));
    });
}

/// The entity a target leads to, if it names one.
fn target_entity(d: &Diagram, t: &Target) -> Option<usize> {
    match t {
        Target::Entity(e) | Target::Field(e, _) => d.entity_index(e),
        Target::Tag(_) | Target::Group(_) => None,
    }
}

/// What a rule is filed on, as links to the entities, in the column of the texts.
fn targets(ui: &mut egui::Ui, scene: &Scene, r: usize, actions: &mut Vec<Action>) {
    let d = &scene.diagram;
    ui.add_space(3.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = WORD_GAP;
        // A label in a cell as high as a row of links: so the word and the links stand level.
        let word = RichText::new("on").font(word_font(ui)).color(quiet(ui));
        let cell = vec2(WORD_W, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(cell, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_size(cell);
            ui.add(egui::Label::new(word).selectable(false));
        });
        ui.horizontal_wrapped(|ui| {
            for t in &d.rules.rules[r].targets {
                match target_entity(d, t) {
                    Some(e) => {
                        if ui.link(t.to_string()).clicked() {
                            actions.push(Action::Reveal(e));
                        }
                    }
                    None => {
                        ui.label(t.to_string());
                    }
                }
            }
        });
    });
}

/// The table of a decision: a column per input, an arrow, a column per outcome; a row per case.
fn cases(ui: &mut egui::Ui, r: usize, table: &crate::decision::Table) {
    egui::ScrollArea::horizontal().id_salt(("cases-scroll", r)).show(ui, |ui| {
        egui::Grid::new(("cases", r)).striped(true).spacing(vec2(18.0, 7.0)).show(ui, |ui| {
            let head = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).monospace().strong());
            for name in &table.inputs {
                head(ui, name);
            }
            head(ui, "→");
            for name in &table.outputs {
                head(ui, name);
            }
            ui.end_row();
            for (inputs, outputs) in &table.rows {
                for cell in inputs {
                    let text = RichText::new(if cell.is_empty() { "any" } else { cell }).monospace();
                    ui.label(if cell.is_empty() { text.weak() } else { text });
                }
                ui.label("→");
                for cell in outputs {
                    ui.label(RichText::new(cell).monospace());
                }
                ui.end_row();
            }
        });
    });
}

/// The findings about rule `r`.
fn findings_of(scene: &Scene, r: usize) -> impl Iterator<Item = &crate::rules::Finding> {
    let id = scene.diagram.rules.rules[r].id.as_str();
    scene.findings.iter().filter(move |f| f.rule.as_deref() == Some(id))
}

fn severity_color(ui: &egui::Ui, severity: Severity) -> Color32 {
    let pal = Palette::new(ui.visuals().dark_mode);
    match severity {
        Severity::Error => pal.removed,
        Severity::Warning => pal.changed,
        Severity::Note => ui.visuals().weak_text_color(),
    }
}

/// The first line of a rule: its name (marked as in a comparison), its tags, a mark when something
/// is wrong with it, and its kind as a pill at the right edge.
fn rule_head(ui: &mut egui::Ui, scene: &Scene, r: usize) {
    let rule = &scene.diagram.rules.rules[r];
    let status = scene.diff.as_ref().and_then(|d| d.rules.get(r)).map_or(Status::Same, |m| m.status);
    ui.horizontal_wrapped(|ui| {
        let name = status_text(ui, format!("{} {}", status.sign(), rule.id).trim_start(), status).monospace();
        // An unchanged rule is in the strong colour; one that differs keeps the colour of that.
        let name = if status == Status::Same { name.strong() } else { name };
        // Not selectable, here and below: a click on the line opens the row.
        ui.add(egui::Label::new(name).selectable(false));
        for tag in &rule.tags {
            let text = RichText::new(format!("#{tag}")).font(word_font(ui)).color(ui.visuals().weak_text_color());
            ui.add(egui::Label::new(text).selectable(false));
        }
        // What is wrong shows on the closed row too; the texts are in the open one.
        let worst = findings_of(scene, r).map(|f| f.code.severity()).min_by_key(|s| match s {
            Severity::Error => 0,
            Severity::Warning => 1,
            Severity::Note => 2,
        });
        if let Some(worst) = worst {
            let texts: Vec<String> = findings_of(scene, r).map(|f| format!("{}: {}", f.code.name(), f.message)).collect();
            let mark = RichText::new("⚠").color(severity_color(ui, worst));
            ui.add(egui::Label::new(mark).selectable(false)).on_hover_text(texts.join("\n"));
        }
        // The kind goes to the right edge when the line has room for it; else it follows.
        let rest = ui.available_size_before_wrap().x - pill_width(ui, rule.kind) - 1.0;
        if rest > 0.0 {
            ui.add_space(rest);
        }
        kind_pill(ui, rule.kind);
    });
}

/// A rule below its first line: what changed (in a comparison), the statement, what it is filed
/// on, why, its table, its examples, and what is wrong with it.
fn rule_body(ui: &mut egui::Ui, scene: &Scene, r: usize, actions: &mut Vec<Action>) {
    let rule = &scene.diagram.rules.rules[r];
    let changed = Palette::new(ui.visuals().dark_mode).changed;
    let weak = quiet(ui);
    // Diff mode: how this rule differs.
    let mark = scene.diff.as_ref().and_then(|d| d.rules.get(r));
    if let Some(what) = mark.and_then(|m| m.note.as_ref()) {
        ui.label(status_text(ui, format!("changed: {what}"), Status::Changed));
    }
    ui.label(prose(ui, &rule.text, 0.5, ink(ui), ui.visuals().strong_text_color()));
    if let Some(was) = mark.and_then(|m| m.was.as_ref()) {
        // The old statement, with its markup, in the colour of a change.
        ui.label(prose(ui, &format!("was: {was}"), 0.0, changed, changed));
    }
    if !(rule.targets.is_empty() && rule.why.is_empty() && rule.examples.is_empty()) {
        ui.add_space(4.0);
    }
    if !rule.targets.is_empty() {
        targets(ui, scene, r, actions);
    }
    for why in &rule.why {
        detail(ui, "why", weak, why);
    }
    if !rule.cases.is_empty() {
        ui.add_space(8.0);
        cases(ui, r, &crate::decision::table(rule));
        ui.add_space(2.0);
    }
    let (accepts, rejects) = verdict_colors(ui.visuals().dark_mode);
    for ex in &rule.examples {
        let color = match ex.verdict {
            Verdict::Accepts => accepts,
            Verdict::Rejects => rejects,
            Verdict::Example => weak,
        };
        detail(ui, ex.verdict.word(), color, &ex.text);
    }
    for (i, f) in findings_of(scene, r).enumerate() {
        if i == 0 {
            ui.add_space(6.0);
        }
        let text = RichText::new(format!("{}: {}", f.code.name(), f.message));
        ui.label(text.color(severity_color(ui, f.code.severity())));
    }
}

/// Whether the row of rule `r` is open. Kept by the id of the rule, so that a rule stays open
/// wherever it is listed; and apart for a comparison. What differs and what has an issue starts
/// open: it is what one came to see.
fn row_state(ctx: &egui::Context, scene: &Scene, r: usize) -> CollapsingState {
    let id = &scene.diagram.rules.rules[r].id;
    let differs = scene.diff.as_ref().and_then(|d| d.rules.get(r)).is_some_and(|m| m.status.differs());
    let open = differs || findings_of(scene, r).next().is_some();
    CollapsingState::load_with_default_open(ctx, egui::Id::new(("rule-open", scene.diff.is_some(), id)), open)
}

/// Opens or closes the row of rule `r`.
pub(super) fn set_open(ctx: &egui::Context, scene: &Scene, r: usize, open: bool) {
    let mut state = row_state(ctx, scene, r);
    state.set_open(open);
    state.store(ctx);
}

/// A rule as a row that opens. Closed, it shows as much of the statement as fits a line.
fn rule_row(ui: &mut egui::Ui, scene: &Scene, r: usize, actions: &mut Vec<Action>) {
    let mut state = row_state(ui.ctx(), scene, r);
    let openness = state.openness(ui.ctx());
    let back = ui.painter().add(egui::Shape::Noop);
    let builder = egui::UiBuilder::new().id_salt(("rule-row", r)).sense(Sense::click());
    let head = ui
        .scope_builder(builder, |ui| {
            ui.set_width(ui.available_width());
            ui.add_space(7.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (_, icon) = ui.allocate_exact_size(vec2(GUTTER - 6.0, body_size(ui) + 3.0), Sense::hover());
                egui::collapsing_header::paint_default_icon(ui, openness, &icon);
                ui.vertical(|ui| {
                    rule_head(ui, scene, r);
                    if !state.is_open() {
                        let color = ui.visuals().text_color();
                        let text = prose(ui, &scene.diagram.rules.rules[r].text, 0.0, color, color);
                        ui.add(egui::Label::new(text).truncate().selectable(false));
                    }
                });
            });
            ui.add_space(7.0);
        })
        .response;
    if head.hovered() {
        let tint = if ui.visuals().dark_mode { Color32::from_white_alpha(9) } else { Color32::from_black_alpha(10) };
        ui.painter().set(back, egui::epaint::RectShape::filled(head.rect.expand2(vec2(4.0, 0.0)), 4, tint));
    }
    if head.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        state.toggle(ui);
    }
    state.show_body_unindented(ui, |ui| {
        // Below the name of the rule, not below the triangle.
        ui.horizontal_top(|ui| {
            ui.add_space(GUTTER);
            ui.vertical(|ui| {
                rule_body(ui, scene, r, actions);
                ui.add_space(12.0);
            });
        });
    });
    hairline(ui);
}

/// The head of a list of rules: its title and how many there are, links that open and close all
/// of them, and a chip per kind that shows that kind alone. Returns the kind shown alone, if any.
fn list_head(ui: &mut egui::Ui, scene: &Scene, title: &str, listed: &[usize], only: Option<Kind>, actions: &mut Vec<Action>) -> Option<Kind> {
    let rules = &scene.diagram.rules.rules;
    let count = |kind: Kind| listed.iter().filter(|&&r| rules[r].kind == kind).count();
    // A kind that nothing here is of filters nothing: the choice is kept for the next entity.
    let only = only.filter(|kind| count(*kind) > 0);
    let shown: Vec<usize> = listed.iter().copied().filter(|&r| only.is_none_or(|kind| rules[r].kind == kind)).collect();
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).strong().size(body_size(ui) + 2.0));
        let n = match only {
            Some(_) => format!("{} of {}", shown.len(), listed.len()),
            None => listed.len().to_string(),
        };
        ui.label(RichText::new(n).weak());
        if shown.len() > 1 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (text, open) in [("close all", false), ("open all", true)] {
                    if ui.link(RichText::new(text).font(word_font(ui))).clicked() {
                        for &r in &shown {
                            set_open(ui.ctx(), scene, r, open);
                        }
                    }
                }
            });
        }
    });
    ui.add_space(4.0);
    let kinds: Vec<Kind> = Kind::ALL.into_iter().filter(|kind| count(*kind) > 0).collect();
    // With one kind only there is nothing to choose.
    if kinds.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let text = |ui: &egui::Ui, word: &str, n: usize| RichText::new(format!("{word}  {n}")).font(word_font(ui));
            let all = chip(ui, ui.visuals().text_color(), text(ui, "all", listed.len()), only.is_none());
            if ui.add(all).clicked() {
                actions.push(Action::OnlyKind(None));
            }
            for kind in kinds {
                let on = only == Some(kind);
                let one = chip(ui, kind_color(kind, ui.visuals().dark_mode), text(ui, kind.name(), count(kind)), on);
                if ui.add(one).on_hover_text(kind_meaning(kind)).clicked() {
                    actions.push(Action::OnlyKind((!on).then_some(kind)));
                }
            }
        });
        ui.add_space(4.0);
    }
    only
}

// ---- lifecycles ---------------------------------------------------------------------------------

/// A state of a lifecycle as a small box; filled where the field starts.
fn state_chip(ui: &mut egui::Ui, name: &str, start: bool, min_width: f32) {
    let (text, line) = (ink(ui), ui.visuals().widgets.noninteractive.bg_stroke.color);
    let accent = kind_color(Kind::Decision, ui.visuals().dark_mode);
    let galley = ui.painter().layout_no_wrap(name.to_owned(), FontId::monospace(body_size(ui) - 1.0), text);
    let size = vec2((galley.size().x + 14.0).max(min_width), galley.size().y + 6.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    says(&resp, name);
    if ui.is_rect_visible(rect) {
        let (fill, stroke) = if start { (accent.gamma_multiply(0.18), accent) } else { (Color32::TRANSPARENT, line) };
        ui.painter().rect(rect, 4, fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
        ui.painter().galley(rect.center() - galley.size() / 2.0, galley, text);
    }
    if start {
        resp.on_hover_text("The field starts in this state.");
    }
}

/// How wide [`state_chip`] is for this name.
fn chip_width(ui: &egui::Ui, name: &str) -> f32 {
    ui.painter().layout_no_wrap(name.to_owned(), FontId::monospace(body_size(ui) - 1.0), Color32::WHITE).size().x + 14.0
}

/// What can follow what: a row per state, the state the field starts in filled.
fn lifecycle_body(ui: &mut egui::Ui, lc: &Lifecycle) {
    let weak = quiet(ui);
    let word = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).font(word_font(ui)).color(weak));
    let column = lc.transitions.iter().map(|t| chip_width(ui, &t.from)).fold(0.0, f32::max);
    ui.spacing_mut().item_spacing.y = 6.0;
    if !lc.initial.is_empty() {
        ui.horizontal_wrapped(|ui| {
            word(ui, "starts as");
            for state in &lc.initial {
                state_chip(ui, state, true, 0.0);
            }
        });
    }
    for state in lc.states() {
        let next: Vec<_> = lc.transitions.iter().filter(|t| t.from == state).collect();
        if next.is_empty() {
            continue;
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            state_chip(ui, state, lc.initial.iter().any(|s| s == state), column);
            ui.label(RichText::new("→").color(weak));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.horizontal_wrapped(|ui| {
                    for t in &next {
                        state_chip(ui, &t.to, false, 0.0);
                    }
                });
                // What makes a step happen goes on a line of its own: beside the boxes it would
                // break in the middle.
                for t in next.iter().filter(|t| !t.label.is_empty()) {
                    word(ui, &format!("{}: {}", t.to, t.label));
                }
            });
        });
    }
    if !lc.ends.is_empty() {
        ui.horizontal_wrapped(|ui| {
            word(ui, "ends as");
            for state in &lc.ends {
                state_chip(ui, state, false, 0.0);
            }
        });
    }
}

// ---- what the panels call -----------------------------------------------------------------------

/// The lifecycles of the fields of entity `e`: where a status starts, and what can follow what.
pub(super) fn lifecycles(ui: &mut egui::Ui, scene: &Scene, e: usize) {
    let id = &scene.diagram.entities[e].id;
    for (l, lc) in scene.diagram.rules.lifecycles.iter().enumerate().filter(|(_, l)| l.entity == *id) {
        // Diff mode: how this lifecycle differs.
        let mark = scene.diff.as_ref().and_then(|d| d.lifecycles.get(l));
        let status = mark.map_or(Status::Same, |m| m.status);
        section(ui, status_text(ui, format!("{} Lifecycle of {}", status.sign(), lc.field).trim_start(), status), None);
        if let Some(what) = mark.and_then(|m| m.note.as_ref()) {
            ui.label(status_text(ui, format!("changed: {what}"), Status::Changed));
        }
        // In a scope: the spacing of its rows is its own.
        ui.scope(|ui| lifecycle_body(ui, lc));
    }
}

/// The rules that reach entity `e`, by how they do; of kind `only` alone, if one is chosen.
pub(super) fn entity_rules(ui: &mut egui::Ui, scene: &Scene, e: usize, only: Option<Kind>, actions: &mut Vec<Action>) {
    let reaching = &scene.rules.of_entity[e];
    let rules = &scene.diagram.rules;
    if reaching.is_empty() {
        let id = &scene.diagram.entities[e].id;
        if !rules.lifecycles.iter().any(|l| l.entity == *id) {
            ui.add_space(10.0);
            ui.label(RichText::new("No business rule is about this entity.").weak());
        }
        return;
    }
    let all: Vec<usize> = reaching.iter().map(|(r, _)| *r).collect();
    let only = list_head(ui, scene, "Rules", &all, only, actions);
    for (title, ways) in PARTS {
        let part: Vec<usize> = reaching
            .iter()
            .filter(|(r, via)| ways.contains(via) && only.is_none_or(|kind| rules.rules[*r].kind == kind))
            .map(|(r, _)| *r)
            .collect();
        if part.is_empty() {
            continue;
        }
        caption(ui, title);
        hairline(ui);
        for r in part {
            rule_row(ui, scene, r, actions);
        }
    }
}

/// The rules about the whole model: those without targets.
pub(super) fn model_rules(ui: &mut egui::Ui, scene: &Scene, only: Option<Kind>, actions: &mut Vec<Action>) {
    let rules = &scene.diagram.rules.rules;
    let all: Vec<usize> = (0..rules.len()).filter(|&r| rules[r].targets.is_empty()).collect();
    if all.is_empty() {
        return;
    }
    let only = list_head(ui, scene, "Rules about the whole model", &all, only, actions);
    ui.add_space(4.0);
    hairline(ui);
    for r in all.into_iter().filter(|&r| only.is_none_or(|kind| rules[r].kind == kind)) {
        rule_row(ui, scene, r, actions);
    }
}

/// The selected rule in full, and the entities it reaches.
pub(super) fn selected_rule(ui: &mut egui::Ui, scene: &Scene, r: usize, actions: &mut Vec<Action>) {
    section(ui, RichText::new("Selected rule"), None);
    ui.add_space(2.0);
    rule_head(ui, scene, r);
    ui.add_space(4.0);
    rule_body(ui, scene, r, actions);
    let reach = &scene.rules.reach[r];
    section(ui, RichText::new("Reaches"), Some(reach.len()));
    for &e in reach {
        if ui.link(scene.diagram.entities[e].display_name()).clicked() {
            actions.push(Action::Reveal(e));
        }
    }
}

/// The left panel's part for rules: what is wrong with them, then every rule. A click on a rule
/// selects it (the canvas outlines what it reaches), a double-click opens only its groups.
pub(super) fn rules_panel(ui: &mut egui::Ui, scene: &Scene, selected: Option<usize>, actions: &mut Vec<Action>) {
    let rules = &scene.diagram.rules.rules;
    if !scene.findings.is_empty() {
        ui.label(RichText::new(format!("Issues ({})  —  N / Shift+N", scene.findings.len())).strong());
        issues(ui, scene, actions);
        ui.add_space(4.0);
    }
    ui.label(RichText::new(format!("Rules ({})", rules.len())).strong());
    for (r, rule) in rules.iter().enumerate() {
        let on = selected == Some(r);
        // The kind as a dot in its colour, and as a quiet word after the id.
        let resp = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                kind_dot(ui, rule.kind);
                let resp = ui.selectable_label(on, rule.id.as_str());
                let kind = RichText::new(rule.kind.name()).font(FontId::proportional(body_size(ui) - 2.5));
                ui.add(egui::Label::new(kind.color(ui.visuals().weak_text_color())).selectable(false));
                resp
            })
            .inner;
        // The tooltip is put together only when it is shown: there may be thousands of rules.
        let resp = resp.on_hover_ui(|ui| {
            ui.label(format!("{}\n\nclick: outline what it reaches · double-click: open only its groups", rule.text));
        });
        if resp.double_clicked() {
            actions.push(Action::FocusRule(r));
        } else if resp.clicked() {
            actions.push(Action::SelectRule((!on).then_some(r)));
        }
    }
}

/// A row per finding: its line, its code and the rule it is about. A click reveals the entity to
/// look at, with its rules, or selects the rule when there is no entity.
pub(super) fn issues(ui: &mut egui::Ui, scene: &Scene, actions: &mut Vec<Action>) {
    for f in &scene.findings {
        let about = f.rule.as_deref().map(|id| format!(" · {id}")).unwrap_or_default();
        let text = RichText::new(format!("{}: {}{about}", f.line + 1, f.code.name()));
        let text = text.color(severity_color(ui, f.code.severity()));
        if ui.selectable_label(false, text).on_hover_text(&f.message).clicked() {
            let rule = f.rule.as_ref().and_then(|id| scene.diagram.rules.rules.iter().position(|r| r.id == *id));
            match f.entity.as_deref().and_then(|id| scene.diagram.entity_index(id)) {
                Some(e) => actions.extend([Action::Reveal(e), Action::DetailsTab(Tab::Rules)]),
                None => actions.extend(rule.map(|r| Action::SelectRule(Some(r)))),
            }
        }
    }
}

/// Diff mode: a row per rule and per lifecycle that differs. A click selects the rule (the canvas
/// outlines what it reaches), or reveals the entity of the lifecycle, with its rules.
pub(super) fn changes(ui: &mut egui::Ui, scene: &Scene, d: &DiffMarks, selected: Option<usize>, actions: &mut Vec<Action>) {
    let rules = &scene.diagram.rules;
    for (r, mark) in d.rules.iter().enumerate().filter(|(_, m)| m.status.differs()) {
        let rule = &rules.rules[r];
        let text = status_text(ui, format!("{} rule {}", mark.status.sign(), rule.id), mark.status);
        let hover = match &mark.note {
            Some(what) => format!("changed: {what}\n\n{}", rule.text),
            None => rule.text.clone(),
        };
        if ui.selectable_label(selected == Some(r), text).on_hover_text(hover).clicked() {
            actions.push(Action::SelectRule((selected != Some(r)).then_some(r)));
        }
    }
    for (l, mark) in d.lifecycles.iter().enumerate().filter(|(_, m)| m.status.differs()) {
        let lc = &rules.lifecycles[l];
        let text = status_text(ui, format!("{} lifecycle {}.{}", mark.status.sign(), lc.entity, lc.field), mark.status);
        let mut resp = ui.selectable_label(false, text);
        if let Some(what) = &mark.note {
            resp = resp.on_hover_text(what);
        }
        if resp.clicked() {
            let e = scene.diagram.entity_index(&lc.entity);
            actions.extend(e.into_iter().flat_map(|e| [Action::Reveal(e), Action::DetailsTab(Tab::Rules)]));
        }
    }
}
