//! Editing ER diagrams in the app: the windows (rename, delete, add entity, description, field,
//! relationship) and the edits they commit. Windows point at entities by id, so they survive a
//! reload; [`ErEdit::retarget`] follows a rename and closes windows whose entity is gone.

use egui::{Context, Key, RichText};

use super::ErApp;
use crate::er_edit::{self, RelSpec};
use crate::model::{Attribute, Cardinality, Diagram};
use crate::scene::NodeRef;

/// The description editor: tags as typed (`#a #b` or `a b`) and the text.
#[derive(Clone, Debug, Default)]
pub(super) struct DescEditor {
    pub id: String,
    pub tags: String,
    pub text: String,
}

/// The field editor; `index: None` adds a field. `expected` is the name of the field being edited,
/// checked against the file when saving.
#[derive(Clone, Debug, Default)]
pub(super) struct FieldEditor {
    pub entity: String,
    pub index: Option<usize>,
    pub expected: String,
    pub ty: String,
    pub name: String,
    pub pk: bool,
    pub fk: bool,
    pub uk: bool,
    pub comment: String,
}

/// The relationship editor: the relationship's index and its ends' ids (checked when saving).
#[derive(Clone, Debug)]
pub(super) struct RelEditor {
    pub index: usize,
    pub a: String,
    pub b: String,
    /// What the relationship said when the window opened: it must still say so when saving.
    pub old: RelSpec,
    pub spec: RelSpec,
}

#[derive(Default)]
pub(super) struct ErEdit {
    /// (entity id, new name being typed).
    pub rename: Option<(String, String)>,
    pub confirm_delete: Option<String>,
    /// The name of a new entity being typed.
    pub add: Option<String>,
    pub desc: Option<DescEditor>,
    pub field: Option<FieldEditor>,
    pub rel: Option<RelEditor>,
    /// Fields (entity id, field index) written on one line with their block's braces.
    pub shared: std::collections::HashSet<(String, usize)>,
}

impl ErEdit {
    /// After a reload: follows a rename (`old` → `new`) and closes windows whose entity or
    /// relationship is gone.
    pub fn retarget(&mut self, d: &Diagram, renamed: Option<(&str, &str)>) {
        let follow = |id: &mut String| {
            if let Some((old, new)) = renamed
                && id == old
            {
                *id = new.to_owned();
            }
            d.entity_index(id).is_some()
        };
        if let Some((id, _)) = &mut self.rename
            && !follow(id)
        {
            self.rename = None;
        }
        if let Some(id) = &mut self.confirm_delete
            && !follow(id)
        {
            self.confirm_delete = None;
        }
        if let Some(e) = &mut self.desc
            && !follow(&mut e.id)
        {
            self.desc = None;
        }
        if let Some(f) = &mut self.field {
            let entity = follow(&mut f.entity).then(|| d.entity_index(&f.entity)).flatten();
            match (entity, f.index) {
                (None, _) => self.field = None,
                (Some(_), None) => {}
                (Some(e), Some(_)) => match d.entities[e].attributes.iter().position(|a| a.name == f.expected) {
                    Some(i) => f.index = Some(i),
                    None => self.field = None,
                },
            }
        }
        if let Some(r) = &mut self.rel {
            let (a_ok, b_ok) = (follow(&mut r.a), follow(&mut r.b));
            let joins = |i: usize| {
                d.relationships.get(i).is_some_and(|x| {
                    d.entities[x.a].id == r.a
                        && d.entities[x.b].id == r.b
                        && (x.card_a, x.card_b, x.identifying) == (r.old.card_a, r.old.card_b, r.old.identifying)
                        && x.label == r.old.label
                })
            };
            if !(a_ok && b_ok) {
                self.rel = None;
            } else if !joins(r.index) {
                match (0..d.relationships.len()).find(|&i| joins(i)) {
                    Some(i) => r.index = i,
                    None => self.rel = None,
                }
            }
        }
    }
}

/// Which entity id disappeared and which appeared, if exactly one each: a rename.
pub(super) fn renamed(old: &Diagram, new: &Diagram) -> Option<(String, String)> {
    let gone: Vec<&str> = old.entities.iter().map(|e| e.id.as_str()).filter(|id| new.entity_index(id).is_none()).collect();
    let came: Vec<&str> = new.entities.iter().map(|e| e.id.as_str()).filter(|id| old.entity_index(id).is_none()).collect();
    match (gone.as_slice(), came.as_slice()) {
        ([g], [c]) => Some(((*g).to_owned(), (*c).to_owned())),
        _ => None,
    }
}

const CARDS: [Cardinality; 4] = [Cardinality::ZeroOrOne, Cardinality::ExactlyOne, Cardinality::ZeroOrMany, Cardinality::OneOrMany];

fn card_label(c: Cardinality, left: bool) -> String {
    format!("{}   {}", c.short(), er_edit::card_symbols(c, left))
}

/// Tags typed as `#a #b`, `a, b` or `a b`.
fn parse_tags(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .map(|t| t.trim_start_matches('#'))
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What a window asked for this frame.
enum Commit {
    Rename,
    Delete,
    Add,
    Desc,
    Field,
    Rel,
}

/// Enter in a single-line field, or a click on the button.
fn ok_cancel(ui: &mut egui::Ui, ok: &str, enter: bool) -> (bool, bool) {
    let mut out = (enter, false);
    ui.horizontal(|ui| {
        out.0 |= ui.button(ok).clicked();
        out.1 = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape));
    });
    out
}

/// A single-line text field that takes the focus when the window opens; returns whether Enter
/// was pressed in it.
fn focused_line(ui: &mut egui::Ui, text: &mut String, hint: &str, focus: bool) -> bool {
    let resp = ui.add(egui::TextEdit::singleline(text).hint_text(hint).desired_width(260.0));
    if focus && !resp.has_focus() && !resp.lost_focus() {
        resp.request_focus();
    }
    resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

fn window(title: &str) -> egui::Window<'_> {
    egui::Window::new(title).collapsible(false).resizable(false)
}

impl ErApp {
    fn er_id(&self, e: usize) -> Option<String> {
        Some(self.scene.as_ref()?.diagram.entities.get(e)?.id.clone())
    }

    fn er_name(&self, id: &str) -> String {
        let d = self.scene.as_ref().map(|s| &s.diagram);
        d.and_then(|d| Some(d.entities[d.entity_index(id)?].display_name().to_owned())).unwrap_or_else(|| id.to_owned())
    }

    /// Opens a window for an ER edit action; returns false for actions it does not handle.
    pub(super) fn er_open(&mut self, ctx: &Context, action: super::Action) -> bool {
        use super::Action as A;
        match action {
            A::RenameEntity(e) => self.er.rename = self.er_id(e).map(|id| (id.clone(), id)),
            A::DeleteEntity(e) => self.er.confirm_delete = self.er_id(e),
            A::AddEntity => self.er.add = Some(String::new()),
            A::EditDescription(e) => {
                let Some(ent) = self.scene.as_ref().and_then(|s| s.diagram.entities.get(e)) else { return true };
                let tags: Vec<String> = ent.tags.iter().map(|t| format!("#{t}")).collect();
                self.er.desc = Some(DescEditor { id: ent.id.clone(), tags: tags.join(" "), text: ent.description.clone().unwrap_or_default() });
            }
            A::EditField(e, index) => {
                let Some(ent) = self.scene.as_ref().and_then(|s| s.diagram.entities.get(e)) else { return true };
                let mut f = FieldEditor { entity: ent.id.clone(), index, ..Default::default() };
                if let Some(a) = index.and_then(|i| ent.attributes.get(i)) {
                    let has = |k: &str| a.keys.iter().any(|x| x == k);
                    (f.expected, f.ty, f.name) = (a.name.clone(), a.ty.clone(), a.name.clone());
                    (f.pk, f.fk, f.uk) = (has("PK"), has("FK"), has("UK"));
                    f.comment = a.comment.clone().unwrap_or_default();
                }
                self.er.field = Some(f);
            }
            A::DeleteField(e, i) => {
                let Some((id, name)) = self.field_of(e, i) else { return true };
                // Rules that name the field stay in the file; the checker reports them.
                let rules = match self.scene.as_ref().map_or(0, |s| s.rules.of_field[e][i].len()) {
                    0 => String::new(),
                    1 => " · 1 rule still names it".to_owned(),
                    n => format!(" · {n} rules still name it"),
                };
                let label = format!("{}: removed field {name}{rules}", self.er_name(&id));
                self.edit(ctx, &label, |t| er_edit::set_field(t, &id, i, &name, None));
            }
            A::MoveField(e, i, up) => {
                let Some((id, name)) = self.field_of(e, i) else { return true };
                let label = format!("{}: moved field {name} {}", self.er_name(&id), if up { "up" } else { "down" });
                self.edit(ctx, &label, |t| er_edit::move_field(t, &id, i, up));
            }
            _ => return false,
        }
        true
    }

    fn field_of(&self, e: usize, i: usize) -> Option<(String, String)> {
        let ent = self.scene.as_ref()?.diagram.entities.get(e)?;
        Some((ent.id.clone(), ent.attributes.get(i)?.name.clone()))
    }

    /// The ends' ids of relationship `ri`.
    pub(super) fn rel_ends(&self, ri: usize) -> Option<(String, String)> {
        let d = &self.scene.as_ref()?.diagram;
        let r = d.relationships.get(ri)?;
        Some((d.entities[r.a].id.clone(), d.entities[r.b].id.clone()))
    }

    pub(super) fn er_edit_rel(&mut self, ri: usize) {
        let Some(r) = self.scene.as_ref().and_then(|s| s.diagram.relationships.get(ri)).cloned() else { return };
        let Some((a, b)) = self.rel_ends(ri) else { return };
        let spec = RelSpec { card_a: r.card_a, card_b: r.card_b, identifying: r.identifying, label: r.label };
        self.er.rel = Some(RelEditor { index: ri, a, b, old: spec.clone(), spec });
    }

    pub(super) fn er_remove_rel(&mut self, ctx: &Context, ri: usize) -> bool {
        let Some((a, b)) = self.rel_ends(ri) else { return false };
        let label = format!("removed relationship {} — {}", self.er_name(&a), self.er_name(&b));
        self.edit(ctx, &label, |t| er_edit::remove_relationship(t, ri, &a, &b))
    }

    /// Adds `a ||--o{ b` and opens its editor.
    pub(super) fn er_add_rel(&mut self, ctx: &Context, a: usize, b: usize) {
        let (Some(ia), Some(ib)) = (self.er_id(a), self.er_id(b)) else { return };
        let spec = RelSpec { card_a: Cardinality::ExactlyOne, card_b: Cardinality::ZeroOrMany, identifying: true, label: String::new() };
        let label = format!("added relationship {} — {}", self.er_name(&ia), self.er_name(&ib));
        if !self.edit(ctx, &label, |t| er_edit::add_relationship(t, &ia, &ib, &spec)) {
            return;
        }
        // Written after every other relationship of a (and so of a and b): the last one joining them.
        let d = &self.scene.as_ref().expect("reloaded").diagram;
        let ends = |i: usize| (d.entities[d.relationships[i].a].id.as_str(), d.entities[d.relationships[i].b].id.as_str());
        if let Some(ri) = (0..d.relationships.len()).rev().find(|&i| ends(i) == (ia.as_str(), ib.as_str())) {
            self.er_edit_rel(ri);
        }
    }

    pub(super) fn er_commit_rename(&mut self, ctx: &Context) {
        let Some((old, new)) = self.er.rename.clone() else { return };
        let new = new.trim().to_owned();
        if new == old {
            self.er.rename = None;
            return;
        }
        if self.edit(ctx, &format!("renamed {old} to {new}"), |t| er_edit::rename_entity(t, &old, &new)) {
            self.er.rename = None;
        }
    }

    pub(super) fn er_commit_delete(&mut self, ctx: &Context) {
        let Some(id) = self.er.confirm_delete.take() else { return };
        let name = self.er_name(&id);
        if self.edit(ctx, &format!("deleted {name}"), |t| er_edit::remove_entity(t, &id)) {
            self.selected = None;
        }
    }

    pub(super) fn er_commit_add(&mut self, ctx: &Context) {
        let Some(id) = self.er.add.clone() else { return };
        let id = id.trim().to_owned();
        if !self.edit(ctx, &format!("added {id}"), |t| er_edit::add_entity(t, &id)) {
            return;
        }
        self.er.add = None;
        if let Some(e) = self.scene.as_ref().and_then(|s| s.diagram.entity_index(&id)) {
            self.selected = Some(NodeRef::Entity(e));
            self.apply(ctx, super::Action::Center(NodeRef::Entity(e)), ctx.input(|i| i.time));
        }
    }

    pub(super) fn er_commit_description(&mut self, ctx: &Context) {
        let Some(d) = self.er.desc.clone() else { return };
        let tags = parse_tags(&d.tags);
        let label = format!("{}: description", self.er_name(&d.id));
        if self.edit(ctx, &label, |t| er_edit::set_description(t, &d.id, &tags, &d.text)) {
            self.er.desc = None;
        }
    }

    pub(super) fn er_commit_field(&mut self, ctx: &Context) {
        let Some(f) = self.er.field.clone() else { return };
        let keys = [("PK", f.pk), ("FK", f.fk), ("UK", f.uk)].into_iter().filter(|(_, on)| *on).map(|(k, _)| k.to_owned()).collect();
        let comment = Some(f.comment.trim().to_owned()).filter(|c| !c.is_empty());
        let attr = Attribute { ty: f.ty.trim().to_owned(), name: f.name.trim().to_owned(), keys, comment };
        let name = self.er_name(&f.entity);
        let ok = match f.index {
            None => self.edit(ctx, &format!("{name}: added field {}", attr.name), |t| er_edit::add_field(t, &f.entity, &attr)),
            Some(i) => self.edit(ctx, &format!("{name}: changed field {}", f.expected), |t| er_edit::set_field(t, &f.entity, i, &f.expected, Some(&attr))),
        };
        if ok {
            self.er.field = None;
        }
    }

    pub(super) fn er_commit_rel(&mut self, ctx: &Context) {
        let Some(r) = self.er.rel.clone() else { return };
        let label = format!("changed relationship {} — {}", self.er_name(&r.a), self.er_name(&r.b));
        if self.edit(ctx, &label, |t| er_edit::set_relationship(t, r.index, &r.a, &r.b, &r.old, &r.spec)) {
            self.er.rel = None;
        }
    }

    /// Draws the open ER edit windows and commits what they asked for.
    pub(super) fn er_windows(&mut self, ctx: &Context) {
        let mut commit = None;
        let mut close = false;
        if let Some((old, new)) = &mut self.er.rename {
            window("Rename entity").show(ctx, |ui| {
                ui.label(format!("New name for {old}:"));
                let enter = focused_line(ui, new, old, true);
                ui.label(RichText::new("Letters, digits, _ and -. Every line that names it is updated.").weak());
                let (ok, cancel) = ok_cancel(ui, "Rename", enter);
                if ok {
                    commit = Some(Commit::Rename);
                }
                close |= cancel;
            });
            if close {
                self.er.rename = None;
            }
        }
        close = false;
        if let Some(id) = self.er.confirm_delete.clone() {
            let rels = self.scene.as_ref().and_then(|s| Some(s.diagram.relationships_of(s.diagram.entity_index(&id)?).count())).unwrap_or(0);
            let rules = self.scene.as_ref().and_then(|s| Some(s.rules.naming(s.diagram.entity_index(&id)?))).unwrap_or(0);
            let name = self.er_name(&id);
            window("Delete entity").show(ctx, |ui| {
                ui.label(format!(
                    "Delete {name}{}? Its fields, description and group memberships go too.",
                    match rels {
                        0 => String::new(),
                        1 => " and its relationship".to_owned(),
                        n => format!(" and its {n} relationships"),
                    }
                ));
                if rules > 0 {
                    ui.label(format!(
                        "{rules} rule{} it. Rules stay in the file and are reported as issues until they are changed there.",
                        if rules == 1 { " names" } else { "s name" }
                    ));
                }
                let (ok, cancel) = ok_cancel(ui, "Delete", false);
                if ok {
                    commit = Some(Commit::Delete);
                }
                close |= cancel;
            });
            if close {
                self.er.confirm_delete = None;
            }
        }
        close = false;
        if let Some(name) = &mut self.er.add {
            window("Add entity").show(ctx, |ui| {
                let enter = focused_line(ui, name, "NEW_ENTITY", true);
                ui.label(RichText::new("Letters, digits, _ and -.").weak());
                let (ok, cancel) = ok_cancel(ui, "Add", enter);
                if ok {
                    commit = Some(Commit::Add);
                }
                close |= cancel;
            });
            if close {
                self.er.add = None;
            }
        }
        close = false;
        if let Some(d) = &mut self.er.desc {
            let title = format!("Description of {}", d.id);
            window(&title).show(ctx, |ui| {
                ui.label("Tags");
                ui.add(egui::TextEdit::singleline(&mut d.tags).hint_text("#pii #ledger").desired_width(360.0));
                ui.label("Description (each line is a paragraph; *italic*, **bold**, `code`)");
                ui.add(egui::TextEdit::multiline(&mut d.text).desired_rows(5).desired_width(360.0));
                let (ok, cancel) = ok_cancel(ui, "Save", false);
                if ok {
                    commit = Some(Commit::Desc);
                }
                close |= cancel;
            });
            if close {
                self.er.desc = None;
            }
        }
        close = false;
        if let Some(f) = &mut self.er.field {
            let title = if f.index.is_some() { format!("Field of {}", f.entity) } else { format!("New field of {}", f.entity) };
            window(&title).show(ctx, |ui| {
                let mut enter = false;
                egui::Grid::new("er-field").num_columns(2).show(ui, |ui| {
                    ui.label("Type");
                    let fresh = f.index.is_none() && f.ty.is_empty() && f.name.is_empty();
                    enter |= focused_line(ui, &mut f.ty, "int", fresh);
                    ui.end_row();
                    ui.label("Name");
                    enter |= focused_line(ui, &mut f.name, "name", false);
                    ui.end_row();
                    ui.label("Keys");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut f.pk, "PK");
                        ui.checkbox(&mut f.fk, "FK");
                        ui.checkbox(&mut f.uk, "UK");
                    });
                    ui.end_row();
                    ui.label("Comment");
                    enter |= focused_line(ui, &mut f.comment, "optional", false);
                    ui.end_row();
                });
                let (ok, cancel) = ok_cancel(ui, "Save", enter);
                if ok {
                    commit = Some(Commit::Field);
                }
                close |= cancel;
            });
            if close {
                self.er.field = None;
            }
        }
        close = false;
        if let Some(r) = &mut self.er.rel {
            let names = (r.a.clone(), r.b.clone());
            window("Relationship").show(ctx, |ui| {
                let mut enter = false;
                egui::Grid::new("er-rel").num_columns(2).show(ui, |ui| {
                    for (left, name, card) in [(true, &names.0, &mut r.spec.card_a), (false, &names.1, &mut r.spec.card_b)] {
                        ui.label(name.as_str());
                        egui::ComboBox::from_id_salt(("er-card", left)).selected_text(card_label(*card, left)).show_ui(ui, |ui| {
                            for c in CARDS {
                                ui.selectable_value(card, c, card_label(c, left));
                            }
                        });
                        ui.end_row();
                    }
                    ui.label("");
                    let mut dashed = !r.spec.identifying;
                    ui.checkbox(&mut dashed, "dashed (not identifying)");
                    r.spec.identifying = !dashed;
                    ui.end_row();
                    ui.label("Label");
                    enter = focused_line(ui, &mut r.spec.label, "label", false);
                    ui.end_row();
                });
                let (ok, cancel) = ok_cancel(ui, "Save", enter);
                if ok {
                    commit = Some(Commit::Rel);
                }
                close |= cancel;
            });
            if close {
                self.er.rel = None;
            }
        }
        match commit {
            Some(Commit::Rename) => self.er_commit_rename(ctx),
            Some(Commit::Delete) => self.er_commit_delete(ctx),
            Some(Commit::Add) => self.er_commit_add(ctx),
            Some(Commit::Desc) => self.er_commit_description(ctx),
            Some(Commit::Field) => self.er_commit_field(ctx),
            Some(Commit::Rel) => self.er_commit_rel(ctx),
            None => {}
        }
    }
}
