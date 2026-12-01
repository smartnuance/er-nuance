use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use egui::{
    Align, Color32, Context, Event, Key, Layout, Modifiers, PointerButton, RichText, Sense, Vec2,
    vec2,
};

use crate::canvas::{Camera, Canvas, Highlight, Palette, distance_to_segment};
use crate::diff::{self, DiffMarks, Status};
use crate::grouping::GroupingMode;
use crate::model::{Diagram, RelKind};
use crate::palette::{CommandPalette, Item};
use crate::picker::{Picked, Picker, Purpose};
use crate::scene::{Font, Hit, Measure, NodeRef, RULE_MARK, SavedLayout, Scene, Which};
use crate::editor::{self, Editor};
use crate::roadmap::{Plan, Rating, RatingKind};
use crate::rules::Kind;
use crate::roadmap_edit::Change;
use crate::source::{Side, Source};
use crate::vcs::{self, Rev};

mod er;
mod rule_view;

const SEARCH_ID: &str = "entity-search";
/// The project's home, from `Cargo.toml`.
pub const GITHUB_URL: &str = env!("CARGO_PKG_REPOSITORY");
/// Running in the browser: no files on disk, no git.
const WEB: bool = cfg!(target_arch = "wasm32");

struct EguiMeasure<'a>(&'a Context);

impl Measure for EguiMeasure<'_> {
    fn width(&self, text: &str, font: Font) -> f32 {
        let id = match font {
            f if f.monospace() => egui::FontId::monospace(f.size()),
            f => egui::FontId::proportional(f.size()),
        };
        self.0.fonts_mut(|f| {
            f.layout_no_wrap(text.to_owned(), id, Color32::WHITE)
                .size()
                .x
        })
    }

    fn rich_height(&self, text: &str, wrap: f32) -> f32 {
        let job = crate::richtext::job(
            text,
            Font::Small.size(),
            Color32::WHITE,
            Color32::WHITE,
            wrap,
        );
        self.0.fonts_mut(|f| f.layout_job(job).size().y)
    }

    fn wrapped_height(&self, text: &str, font: Font, wrap: f32) -> f32 {
        let id = if font.monospace() {
            egui::FontId::monospace(font.size())
        } else {
            egui::FontId::proportional(font.size())
        };
        self.0
            .fonts_mut(|f| f.layout(text.to_owned(), id, Color32::WHITE, wrap).size().y)
    }
}

/// Descriptions appear above this zoom and disappear below the lower one (hysteresis, so a
/// zoom level right at the threshold does not make boxes flicker).
const DESC_ZOOM_ON: f32 = 0.55;
const DESC_ZOOM_OFF: f32 = 0.45;

#[derive(Clone, Copy)]
enum Drag {
    Pan,
    Node(NodeRef),
    /// Roadmaps: drawing a dependency (Shift-drag) or conflict (Alt-drag) from this ticket.
    Link { from: usize, kind: RelKind },
}

/// The parts of the details panel of an entity: one is shown at a time, so that a long list of
/// rules has the panel to itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Fields,
    Rules,
    Relationships,
}

impl Tab {
    const ALL: [Self; 3] = [Self::Fields, Self::Rules, Self::Relationships];

    fn title(self) -> &'static str {
        match self {
            Self::Fields => "Fields",
            Self::Rules => "Rules",
            Self::Relationships => "Relationships",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    Select(Option<NodeRef>),
    /// Expand/collapse a group, or show/hide an entity's fields.
    Toggle(NodeRef),
    /// Group: expand and select a member. Entity: toggle fields.
    Dive(NodeRef),
    /// Entity in a group → select the group; otherwise deselect.
    Up,
    CollapseParent(NodeRef),
    ToggleFields(NodeRef),
    AllFields(bool),
    AllGroups(bool),
    /// Expand the entity's group if needed, select it and bring it into view.
    Reveal(usize),
    Center(NodeRef),
    Navigate(Vec2),
    Cycle(bool),
    Fit,
    ZoomBy(f32),
    Relayout,
    Mode(GroupingMode),
    Open,
    Reload,
    LoadExample,
    ToggleDescriptions,
    /// The "show fields" master switch.
    ToggleFieldsVisible,
    FocusSearch,
    ShowHelp,
    /// Open the command palette, or close it if open.
    OpenPalette,
    /// Hide / show both side panels.
    TogglePanels,
    /// Highlight / unhighlight the tag at this index of the diagram's tags.
    ToggleTag(usize),
    /// Expand exactly the groups holding entities with this tag; highlight it.
    FocusTag(usize),
    /// Diff mode: select the next / previous change.
    NextChange(bool),
    /// Select a business rule (or none): the canvas outlines what it reaches.
    SelectRule(Option<usize>),
    /// Expand exactly the groups holding what this rule reaches; select it.
    FocusRule(usize),
    /// Show this part of the details panel of an entity.
    DetailsTab(Tab),
    /// List the business rules of this kind alone (or of every kind).
    OnlyKind(Option<Kind>),
    /// Compare the current file's working tree with HEAD.
    CompareHead,
    /// List the commits that touched the current file to compare with.
    PickCommit,
    /// Compare with `history[i]`.
    CompareCommit(usize),
    /// Compare with another file picked in a dialog.
    CompareFile,
    /// Open the "Paste diagram" window.
    Paste,
    /// Show the "About ER Nuance" window.
    ShowAbout,
    /// Roadmaps: select a milestone (or none).
    SelectMilestone(Option<usize>),
    /// Roadmaps: highlight open tickets.
    ToggleFocusOpen,
    LoadRoadmapExample,
    /// Open the GitHub repository in the browser.
    OpenGithub,
    /// Open the text in the paste window.
    OpenPasted,
    /// Roadmaps: undo / redo the last edit.
    Undo,
    Redo,
    /// Save the roadmap to a file (a download in the browser).
    SaveAs,
    /// Roadmaps: plan a ticket, or every ticket of an epic.
    SetPlan(NodeRef, Plan),
    SetRating(usize, RatingKind, Rating),
    /// Roadmaps: plan the selected ticket or epic in the selected milestone (W).
    PlanSelected,
    /// A roadmap ticket was dropped after dragging: re-plan it if it changed columns.
    DropTicket(NodeRef),
    /// Open the milestone name editor: rename this one, or `None` for a new one.
    MilestoneEdit(Option<usize>),
    CommitMilestone,
    /// Move a milestone earlier (`true`) or later.
    MoveMilestone(usize, bool),
    /// Remove a milestone; asks first if tickets are planned in it.
    RemoveMilestone(usize),
    ConfirmRemoveMilestone,
    /// Roadmaps: add a dependency (a before b) or a conflict between two tickets.
    AddEdge(usize, usize, RelKind),
    /// Select a roadmap edge (relationship index), or none.
    SelectEdge(Option<usize>),
    RemoveEdge(usize),
    /// Open the label editor for this edge.
    EditEdgeLabel(usize),
    CommitEdgeLabel,
    ExitDiff,
    /// ER diagrams: open the rename window for this entity.
    RenameEntity(usize),
    /// ER diagrams: ask whether to delete this entity.
    DeleteEntity(usize),
    /// ER diagrams: open the "add entity" window.
    AddEntity,
    EditDescription(usize),
    /// ER diagrams: edit a field of an entity (`None`: add one).
    EditField(usize, Option<usize>),
    DeleteField(usize, usize),
    /// Move a field up (`true`) or down within its block.
    MoveField(usize, usize, bool),
}

#[derive(Clone, Copy, PartialEq)]
enum PaletteMode {
    Commands,
    /// Choosing a commit from `history`.
    History,
}

pub struct ErApp {
    scene: Option<Scene>,
    source: Option<Source>,
    pending: Option<Source>,
    /// Live files and their modification times when last read.
    watched: Vec<(PathBuf, Option<SystemTime>)>,
    last_poll: f64,
    cam: Camera,
    cam_goal: Option<Camera>,
    canvas: egui::Rect,
    fit_pending: bool,
    selected: Option<NodeRef>,
    search: String,
    focus_search: bool,
    drag: Option<Drag>,
    context_node: Option<NodeRef>,
    /// ER diagrams: the relationship right-clicked (when no node was).
    context_edge: Option<usize>,
    hovered_edge: Option<usize>,
    show_help: bool,
    palette: Option<CommandPalette>,
    palette_mode: PaletteMode,
    /// Commits that touched the current file, for "Compare with commit…".
    history: Vec<vcs::Commit>,
    /// The current file's place in a git work tree, if any.
    git: Option<vcs::GitFile>,
    /// File dialogs and dropped files; results arrive via `take` (later, in the browser).
    picker: Picker,
    /// Text of the open "Paste diagram" window.
    paste: Option<String>,
    show_about: bool,
    #[cfg(target_os = "macos")]
    native_menu: Option<crate::native_menu::NativeMenu>,
    /// The user's "show descriptions" toggle; whether they are drawn also depends on zoom.
    desc_toggle: bool,
    panels_hidden: bool,
    /// Highlighted tags, by name (so they survive reloads).
    tag_highlight: std::collections::BTreeSet<String>,
    /// Roadmaps: the selected milestone.
    milestone: Option<usize>,
    /// Roadmaps: highlight open tickets.
    focus_open: bool,
    dirty_at: Option<f64>,
    status: String,
    /// Roadmap edits, for undo / redo.
    editor: Editor,
    /// An in-memory roadmap was edited and not saved yet.
    unsaved: bool,
    /// The window title without the unsaved mark.
    title: String,
    /// The open milestone name editor: which milestone (`None`: a new one) and the name typed.
    milestone_editor: Option<(Option<usize>, String)>,
    /// Roadmaps: the selected edge (relationship index).
    selected_edge: Option<usize>,
    /// The open edge label editor: relationship index and the label typed.
    label_editor: Option<(usize, String)>,
    /// ER diagrams: the open edit windows.
    er: er::ErEdit,
    /// Asking whether to remove this milestone and move its tickets to undecided.
    confirm_remove: Option<usize>,
    /// The selected business rule, by index into the diagram's rules.
    rule: Option<usize>,
    /// The part of the details panel that is shown for an entity.
    details_tab: Tab,
    /// The kind of business rule that the lists of rules show alone.
    rule_kind: Option<Kind>,
    /// Set when a browser download of *Save as…* finished.
    saved: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl ErApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<Source>) -> Self {
        install_fonts(&cc.egui_ctx);
        Self {
            scene: None,
            source: None,
            pending: initial,
            watched: Vec::new(),
            last_poll: 0.0,
            cam: Camera::default(),
            cam_goal: None,
            canvas: egui::Rect::NOTHING,
            fit_pending: false,
            selected: None,
            search: String::new(),
            focus_search: false,
            drag: None,
            context_node: None,
            context_edge: None,
            hovered_edge: None,
            show_help: false,
            palette: None,
            palette_mode: PaletteMode::Commands,
            history: Vec::new(),
            git: None,
            picker: Picker::default(),
            paste: None,
            show_about: false,
            // Not in tests: they render headlessly and must not touch the process' menu bar.
            #[cfg(target_os = "macos")]
            native_menu: if cfg!(test) {
                None
            } else {
                crate::native_menu::NativeMenu::install(&cc.egui_ctx)
            },
            desc_toggle: false,
            panels_hidden: false,
            tag_highlight: Default::default(),
            milestone: None,
            focus_open: false,
            dirty_at: None,
            status: String::new(),
            editor: Editor::default(),
            unsaved: false,
            title: String::new(),
            milestone_editor: None,
            confirm_remove: None,
            rule: None,
            details_tab: Tab::default(),
            rule_kind: None,
            selected_edge: None,
            label_editor: None,
            er: er::ErEdit::default(),
            saved: Default::default(),
        }
    }

    // ---- loading & saving --------------------------------------------------------------------

    fn load(&mut self, ctx: &Context, source: Source) {
        let (diagram, marks, title) = match source.read() {
            Ok(r) => r,
            Err(e) => {
                self.status = e;
                return;
            }
        };
        // A layout stored under the same name may belong to another diagram: use it only if it
        // knows at least one of this diagram's entities, so its camera cannot point at nothing.
        let saved = crate::persist::load(&source.current().layout_key()).filter(|s| {
            diagram
                .entities
                .iter()
                .any(|e| s.entities.contains_key(&e.id))
        });
        let mode = saved
            .as_ref()
            .and_then(|s| s.mode)
            .unwrap_or_else(|| GroupingMode::default_for(&diagram));
        self.watched = source
            .live_paths()
            .into_iter()
            .map(|p| (p.clone(), modified(&p)))
            .collect();
        let current = source.current();
        self.git = current
            .git_file()
            .cloned()
            .or_else(|| current.path().and_then(|p| vcs::locate(&p)));
        self.source = Some(source);
        self.set_scene(ctx, diagram, marks, mode, saved.as_ref());
        self.desc_toggle = saved.as_ref().is_some_and(|s| s.descriptions);
        self.panels_hidden = saved.as_ref().is_some_and(|s| s.panels_hidden);
        self.tag_highlight = saved
            .as_ref()
            .map(|s| s.tags.iter().cloned().collect())
            .unwrap_or_default();
        self.focus_open = saved.as_ref().is_some_and(|s| s.focus_open);
        self.milestone = saved.as_ref().and_then(|s| s.milestone.as_ref()).and_then(|name| {
            let rm = self.scene.as_ref()?.diagram.roadmap.as_ref()?;
            rm.milestones.iter().position(|m| m == name)
        });
        match saved.and_then(|s| s.camera) {
            Some([x, y, z]) => {
                self.cam = Camera {
                    offset: vec2(x, y),
                    zoom: z,
                }
            }
            None => self.fit_pending = true,
        }
        self.cam_goal = None;
        self.selected = None;
        self.editor = Editor::default();
        self.unsaved = false;
        self.selected_edge = None;
        self.label_editor = None;
        self.er = er::ErEdit { shared: std::mem::take(&mut self.er.shared), ..Default::default() };
        self.milestone_editor = None;
        self.confirm_remove = None;
        self.rule = None;
        self.title = title;
        self.show_title(ctx);
    }

    fn show_title(&self, ctx: &Context) {
        let mark = if self.unsaved { "• " } else { "" };
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{mark}ER Nuance — {}", self.title)));
    }

    /// The current view state, as saved next to the file.
    fn saved_layout(&self) -> Option<SavedLayout> {
        let mut saved = self.scene.as_ref()?.to_saved(self.camera_array());
        saved.descriptions = self.desc_toggle;
        saved.panels_hidden = self.panels_hidden;
        saved.tags = self.tag_highlight.iter().cloned().collect();
        saved.milestone = self.milestone_name();
        saved.focus_open = self.focus_open;
        Some(saved)
    }

    // ---- editing roadmaps ----------------------------------------------------------------------

    /// Builds a change on the current text, writes it, and reloads keeping the layout.
    fn edit(&mut self, ctx: &Context, label: &str, build: impl FnOnce(&str) -> Result<Change, String>) -> bool {
        let Some(Source::View(side)) = &mut self.source else {
            self.status = "Cannot edit: only a single diagram can be edited".to_owned();
            return false;
        };
        let result = self.editor.commit(side, label, build).map_err(|e| format!("Cannot save the edit: {e}"));
        self.after_edit(ctx, result)
    }

    fn after_edit(&mut self, ctx: &Context, result: Result<String, String>) -> bool {
        match result {
            Ok(status) => {
                if matches!(self.source, Some(Source::View(Side::Text { .. }))) {
                    self.unsaved = true;
                }
                self.reload(ctx);
                self.status = status;
                self.show_title(ctx);
                true
            }
            Err(e) => {
                let mut cs = e.chars();
                self.status = cs.next().map(|c| c.to_uppercase().chain(cs).collect()).unwrap_or_default();
                false
            }
        }
    }

    fn undo_redo(&mut self, ctx: &Context, redo: bool) {
        let Some(Source::View(side)) = &mut self.source else { return };
        let result = if redo { self.editor.redo(side) } else { self.editor.undo(side) };
        self.after_edit(ctx, result);
    }

    /// Plans a ticket or every ticket of an epic; conflicting tickets switch to won't do.
    fn set_plan(&mut self, ctx: &Context, n: NodeRef, plan: Plan) -> bool {
        let Some(scene) = &self.scene else { return false };
        let Some(rm) = &scene.diagram.roadmap else { return false };
        if let Plan::In(m) = plan
            && m >= rm.milestones.len()
        {
            self.status = "Select a milestone first".to_owned();
            return false;
        }
        let tickets = match n {
            NodeRef::Entity(e) => vec![e],
            NodeRef::Group(g) => scene.grouping.groups[g].members.clone(),
        };
        let changes = crate::roadmap::plan_changes(&scene.diagram, &tickets, plan);
        if changes.is_empty() {
            self.status = "Nothing to change".to_owned();
            return false;
        }
        let word = |p: Plan| match p {
            Plan::In(m) => rm.milestones.get(m).cloned(),
            Plan::WontDo => Some("no".to_owned()),
            Plan::Undecided => None,
        };
        let plans: Vec<(String, Option<String>)> =
            changes.iter().map(|&(e, p)| (scene.diagram.entities[e].id.clone(), word(p))).collect();
        let name = |e: usize| scene.diagram.entities[e].display_name().to_owned();
        let subject = match n {
            NodeRef::Entity(e) => name(e),
            NodeRef::Group(g) => format!("{} ({} tickets)", scene.grouping.groups[g].name, tickets.len()),
        };
        let what = match plan {
            Plan::In(m) => format!("will do in {}", rm.milestones.get(m).map_or("?", String::as_str)),
            Plan::WontDo => "won't do".to_owned(),
            Plan::Undecided => "undecided".to_owned(),
        };
        let switched: Vec<String> = changes.iter().filter(|(e, _)| !tickets.contains(e)).map(|&(e, _)| name(e)).collect();
        let mut label = format!("{subject}: {what}");
        if !switched.is_empty() {
            label += &format!(" · {} switched to won't do (conflict)", switched.join(", "));
        }
        self.edit(ctx, &label, |text| crate::roadmap_edit::set_plans(text, &plans))
    }

    /// The milestone name editor, the "remove milestone?" question and the edge label editor.
    fn milestone_windows(&mut self, ctx: &Context, now: f64) {
        let mut act = None;
        if let Some((i, name)) = &mut self.milestone_editor {
            let (mut open, mut cancel) = (true, false);
            let title = if i.is_some() { "Rename milestone" } else { "Add milestone" };
            egui::Window::new(title).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                let resp = ui.add(egui::TextEdit::singleline(name).hint_text("v1.2.0").desired_width(220.0));
                if !resp.has_focus() && !resp.lost_focus() {
                    resp.request_focus();
                }
                ui.label(RichText::new("No spaces; unique.").weak());
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() || enter {
                        act = Some(Action::CommitMilestone);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel = true;
                    }
                });
            });
            if !open || cancel {
                self.milestone_editor = None;
                act = None;
            }
        }
        if let Some(i) = self.confirm_remove {
            let n = self.planned_in(i);
            let name = self.milestone_names().get(i).cloned().unwrap_or_default();
            egui::Window::new("Remove milestone").collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label(format!("{n} ticket{} planned in {name}. Remove the milestone and move them to undecided?", if n == 1 { " is" } else { "s are" }));
                ui.horizontal(|ui| {
                    if ui.button("Remove").clicked() {
                        act = Some(Action::ConfirmRemoveMilestone);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_remove = None;
                    }
                });
            });
        }
        if let Some((ri, label)) = &mut self.label_editor {
            let what = self.scene.as_ref().and_then(|s| {
                let r = s.diagram.relationships.get(*ri)?;
                let name = |e: usize| s.diagram.entities[e].display_name().to_owned();
                Some(match r.kind {
                    RelKind::Conflict => format!("{} — {}", name(r.a), name(r.b)),
                    _ => format!("{} → {}", name(r.a), name(r.b)),
                })
            });
            let (mut open, mut cancel) = (true, false);
            egui::Window::new("Edge label").open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.label(what.unwrap_or_default());
                let resp = ui.add(egui::TextEdit::singleline(label).hint_text("no label").desired_width(260.0));
                if !resp.has_focus() && !resp.lost_focus() {
                    resp.request_focus();
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() || enter {
                        act = Some(Action::CommitEdgeLabel);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel = true;
                    }
                });
            });
            if !open || cancel {
                self.label_editor = None;
                act = act.filter(|a| !matches!(a, Action::CommitEdgeLabel));
            }
        }
        if let Some(a) = act {
            self.apply(ctx, a, now);
        }
    }

    /// Where a roadmap edge is written and what it connects: (line, a's id, b's id, kind).
    fn edge_info(&mut self, ri: usize) -> Option<(crate::roadmap::EdgeLine, String, String, RelKind)> {
        let d = &self.scene.as_ref()?.diagram;
        let rel = d.relationships.get(ri)?;
        let at = *d.roadmap.as_ref()?.edge_lines.get(ri)?;
        Some((at, d.entities[rel.a].id.clone(), d.entities[rel.b].id.clone(), rel.kind))
    }

    fn add_edge(&mut self, ctx: &Context, a: usize, b: usize, kind: RelKind) {
        let Some(d) = self.scene.as_ref().map(|s| &s.diagram) else { return };
        if a == b {
            self.status = "A ticket cannot depend on or conflict with itself".to_owned();
            return;
        }
        let exists = d.relationships.iter().any(|r| {
            r.kind == kind && ((r.a, r.b) == (a, b) || (kind == RelKind::Conflict && (r.a, r.b) == (b, a)))
        });
        let (ia, ib) = (d.entities[a].id.clone(), d.entities[b].id.clone());
        if exists {
            self.status = format!("There is already a {}", edge_words(&ia, &ib, kind));
            return;
        }
        let what = if kind == RelKind::Conflict { "conflict added" } else { "dependency added" };
        self.edit(ctx, &format!("{what}: {}", edge_words(&ia, &ib, kind)), |t| crate::roadmap_edit::add_edge(t, &ia, &ib, kind, ""));
    }

    /// Whether the open diagram can be edited: a single diagram (not a comparison).
    fn editable(&self) -> bool {
        matches!(self.source, Some(Source::View(_)))
    }

    fn milestone_names(&self) -> Vec<String> {
        let rm = self.scene.as_ref().and_then(|s| s.diagram.roadmap.as_ref());
        rm.map(|r| r.milestones.clone()).unwrap_or_default()
    }

    /// How many tickets are planned in milestone `i`.
    fn planned_in(&self, i: usize) -> usize {
        let rm = self.scene.as_ref().and_then(|s| s.diagram.roadmap.as_ref());
        rm.map_or(0, |r| r.tickets.iter().filter(|t| t.plan == Plan::In(i)).count())
    }

    /// Adds or renames a milestone from the name editor; it stays open if the name is refused.
    fn commit_milestone(&mut self, ctx: &Context) {
        let Some((i, name)) = self.milestone_editor.clone() else { return };
        let name = name.trim().to_owned();
        let ok = match i {
            None => self.edit(ctx, &format!("added milestone {name}"), |t| crate::roadmap_edit::add_milestone(t, &name)),
            Some(i) => {
                let Some(old) = self.milestone_names().get(i).cloned() else { return };
                let was = self.milestone;
                let ok = self.edit(ctx, &format!("renamed milestone {old} to {name}"), |t| crate::roadmap_edit::rename_milestone(t, &old, &name));
                if ok && was == Some(i) {
                    self.milestone = was;
                }
                ok
            }
        };
        if ok {
            self.milestone_editor = None;
        }
    }

    fn remove_milestone(&mut self, ctx: &Context, i: usize) {
        let Some(name) = self.milestone_names().get(i).cloned() else { return };
        let n = self.planned_in(i);
        let moved = if n > 0 { format!(" · {n} ticket{} now undecided", if n == 1 { "" } else { "s" }) } else { String::new() };
        self.edit(ctx, &format!("removed milestone {name}{moved}"), |t| crate::roadmap_edit::remove_milestone(t, &name));
    }

    /// After dragging a roadmap ticket: into another milestone's column re-plans it, into the open
    /// area makes it undecided (and it stays where it was dropped). Otherwise the usual rules:
    /// planned tickets go back to their cell, floating ones stay.
    fn drop_ticket(&mut self, ctx: &Context, n: NodeRef) {
        let editable = self.editable();
        let Some(scene) = &mut self.scene else { return };
        let NodeRef::Entity(e) = n else { return scene.drag_finished(n) };
        let center = scene.entity_rect(e, Which::Target).center();
        let plan = match (scene.column_of(e), scene.drop_column(e)) {
            (Some(a), Some(b)) if a != b => Some(Plan::In(b)),
            (Some(_), None) if center.x >= 0.0 => Some(Plan::Undecided),
            (None, Some(b)) => Some(Plan::In(b)),
            _ => None,
        };
        let replanned = editable && plan.is_some_and(|p| self.set_plan(ctx, n, p));
        let Some(scene) = &mut self.scene else { return };
        if replanned && scene.column_of(e).is_none() {
            let d = center - scene.entity_rect(e, Which::Target).center();
            scene.drag(n, d);
        }
        if !replanned || scene.column_of(e).is_none() {
            scene.drag_finished(n);
        }
        self.dirty_at = Some(ctx.input(|i| i.time));
    }

    fn set_rating(&mut self, ctx: &Context, e: usize, kind: RatingKind, r: Rating) {
        let Some(ent) = self.scene.as_ref().and_then(|s| s.diagram.entities.get(e)) else { return };
        let (id, name) = (ent.id.clone(), ent.display_name().to_owned());
        let word = kind.word(r).map(str::to_owned);
        let label = format!("{name}: {} {}", kind.key(), word.as_deref().unwrap_or("unknown"));
        self.edit(ctx, &label, |text| {
            crate::roadmap_edit::ticket_change(text, &id, |t| {
                let slot = match kind {
                    RatingKind::Value => &mut t.value,
                    RatingKind::Complexity => &mut t.complexity,
                    RatingKind::Debt => &mut t.debt,
                };
                *slot = word;
            })
        });
    }

    /// Saves the roadmap to a file the user picks (natively: then shows that file; in the
    /// browser: a download).
    fn save_as(&mut self, ctx: &Context) {
        let Some(Source::View(side)) = &self.source else { return };
        let text = match editor::current_text(side) {
            Ok(t) => t,
            Err(e) => {
                self.status = format!("Cannot save: {e}");
                return;
            }
        };
        let name = side.label();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(p) = rfd::FileDialog::new().set_title("Save roadmap as").set_file_name(&name).save_file() else {
                return;
            };
            let mut new = Side::File(p);
            if let Err(e) = editor::write(&mut new, text) {
                self.status = format!("Cannot save: {e}");
                return;
            }
            if let Some(saved) = self.saved_layout() {
                let _ = crate::persist::save(&new.layout_key(), &saved);
            }
            let (editor, cam) = (std::mem::take(&mut self.editor), self.cam);
            let label = new.label();
            self.load(ctx, Source::View(new));
            (self.editor, self.cam, self.fit_pending) = (editor, cam, false);
            self.status = format!("Saved as {label}");
        }
        #[cfg(target_arch = "wasm32")]
        {
            let (done, ctx) = (self.saved.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                let Some(file) = rfd::AsyncFileDialog::new().set_file_name(&name).save_file().await else {
                    return;
                };
                if file.write(text.as_bytes()).await.is_ok() {
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                    ctx.request_repaint();
                }
            });
        }
    }

    fn set_scene(
        &mut self,
        ctx: &Context,
        diagram: Diagram,
        marks: Option<DiffMarks>,
        mode: GroupingMode,
        saved: Option<&SavedLayout>,
    ) {
        let n = diagram.warnings.len();
        // ER fields written on one line with their block's braces cannot be edited here.
        self.er.shared = match (&self.source, diagram.is_roadmap()) {
            (Some(Source::View(side)), false) => editor::current_text(side).map(|t| crate::er_edit::shared_fields(&t)).unwrap_or_default(),
            _ => Default::default(),
        };
        let scene = Scene::with_diff(diagram, marks, mode, saved, &EguiMeasure(ctx));
        let warnings = if n > 0 {
            format!(" · {n} warnings")
        } else {
            String::new()
        };
        self.status = match (&scene.diff, &self.diff_labels()) {
            (Some(d), Some((old, new))) => {
                let summary = |what: &str, c: diff::Counts| {
                    if c.is_empty() {
                        None
                    } else {
                        Some(format!("{what} {}", c.badge()))
                    }
                };
                let parts: Vec<String> = [
                    summary("entities", d.entity_counts()),
                    summary("relationships", d.relationship_counts()),
                    summary("rules", d.rule_counts()),
                    summary("lifecycles", d.lifecycle_counts()),
                ]
                .into_iter()
                .flatten()
                .collect();
                let changes = if d.is_identical() {
                    "no differences".to_owned()
                } else {
                    parts.join(" · ")
                };
                // What the checker says about the rules of the new version.
                let issues = match scene.findings.len() {
                    0 => String::new(),
                    1 => " · 1 issue".to_owned(),
                    n => format!(" · {n} issues"),
                };
                format!("{old} → {new} · {changes}{issues}{warnings}")
            }
            _ if scene.is_roadmap() => {
                let rm = scene.diagram.roadmap.as_ref().expect("a roadmap");
                let issues = scene.analysis.flags.len();
                format!(
                    "{} tickets · {} epics · {} milestones · {issues} issue{}{warnings}",
                    scene.diagram.entities.len(),
                    scene.grouping.groups.len(),
                    rm.milestones.len(),
                    if issues == 1 { "" } else { "s" },
                )
            }
            _ => {
                // Rules and their issues are only mentioned when the diagram has any.
                let rules = match (scene.diagram.rules.rules.len(), scene.findings.len()) {
                    (0, 0) => String::new(),
                    (r, 0) => format!(" · {r} rules"),
                    (r, i) => format!(" · {r} rules · {i} issue{}", if i == 1 { "" } else { "s" }),
                };
                format!(
                    "{} entities · {} relationships · {} groups{rules}{warnings}",
                    scene.diagram.entities.len(),
                    scene.diagram.relationships.len(),
                    scene.grouping.groups.len(),
                )
            }
        };
        self.scene = Some(scene);
    }

    /// The selected milestone's name.
    fn milestone_name(&self) -> Option<String> {
        let rm = self.scene.as_ref()?.diagram.roadmap.as_ref()?;
        rm.milestones.get(self.milestone?).cloned()
    }

    fn is_roadmap(&self) -> bool {
        self.scene.as_ref().is_some_and(Scene::is_roadmap)
    }

    /// Labels of the two sides of the diff shown.
    fn diff_labels(&self) -> Option<(String, String)> {
        match self.source.as_ref()? {
            Source::Diff { old, new } => Some((old.label(), new.label())),
            _ => None,
        }
    }

    /// Re-reads the file, keeping positions and open/closed state by name.
    fn reload(&mut self, ctx: &Context) {
        let (Some(source), Some(scene)) = (&self.source, &self.scene) else {
            return;
        };
        let Ok((diagram, marks, _)) = source.read() else {
            return;
        };
        let Some(mut saved) = self.saved_layout() else { return };
        // A rename (one id gone, one new): the entity keeps its place and state.
        let renamed = er::renamed(&scene.diagram, &diagram);
        if let Some((old, new)) = &renamed
            && let Some(node) = saved.entities.remove(old)
        {
            saved.entities.insert(new.clone(), node);
        }
        let mode = scene.mode;
        // Open dialogs and the selected milestone point at things by index: remember what they
        // point at, to find it again in the reloaded diagram (or close the dialog).
        let d = &scene.diagram;
        let rm = d.roadmap.as_ref();
        let milestone_at = |i: usize| rm.and_then(|r| r.milestones.get(i).cloned());
        let edge_at = |ri: usize| {
            d.relationships.get(ri).map(|r| (d.entities[r.a].id.clone(), d.entities[r.b].id.clone(), r.kind))
        };
        let label_target = self.label_editor.as_ref().and_then(|(ri, _)| edge_at(*ri));
        let rename_target = self.milestone_editor.as_ref().and_then(|(i, _)| i.and_then(milestone_at));
        let remove_target = self.confirm_remove.and_then(milestone_at);
        self.watched = source
            .live_paths()
            .into_iter()
            .map(|p| (p.clone(), modified(&p)))
            .collect();
        let selected_name = self.selected.and_then(|n| match n {
            NodeRef::Entity(e) => Some(scene.diagram.entities[e].id.clone()),
            NodeRef::Group(_) => None,
        });
        let selected_name = match (&renamed, selected_name) {
            (Some((old, new)), Some(s)) if *old == s => Some(new.clone()),
            (_, s) => s,
        };
        let rule = self.rule.and_then(|r| Some(scene.diagram.rules.rules.get(r)?.id.clone()));
        self.set_scene(ctx, diagram, marks, mode, Some(&saved));
        // The selected rule is found again by its id.
        let rules = &self.scene.as_ref().expect("just set").diagram.rules.rules;
        self.rule = rule.and_then(|id| rules.iter().position(|r| r.id == id));
        // Relationship indices may have changed.
        self.selected_edge = None;
        let (names, edge_index) = {
            let d = &self.scene.as_ref().expect("just set").diagram;
            let names = d.roadmap.as_ref().map(|r| r.milestones.clone()).unwrap_or_default();
            let edge_index = |(a, b, kind): (String, String, RelKind)| {
                d.relationships.iter().position(|r| r.kind == kind && d.entities[r.a].id == a && d.entities[r.b].id == b)
            };
            (names, label_target.and_then(edge_index))
        };
        let find = |name: Option<String>| name.and_then(|n| names.iter().position(|m| *m == n));
        self.milestone = find(saved.milestone.clone());
        match (&mut self.label_editor, edge_index) {
            (Some((ri, _)), Some(now)) => *ri = now,
            (Some(_), None) => self.label_editor = None,
            _ => {}
        }
        if let Some((Some(i), _)) = &mut self.milestone_editor {
            match find(rename_target) {
                Some(now) => *i = now,
                None => self.milestone_editor = None,
            }
        }
        if self.confirm_remove.is_some() {
            self.confirm_remove = find(remove_target);
        }
        self.selected = selected_name
            .and_then(|id| self.scene.as_ref()?.diagram.entity_index(&id))
            .map(NodeRef::Entity);
        let d = &self.scene.as_ref().expect("just set").diagram;
        self.er.retarget(d, renamed.as_ref().map(|(o, n)| (o.as_str(), n.as_str())));
    }

    fn poll_file(&mut self, ctx: &Context, now: f64) {
        if now - self.last_poll < 1.0 {
            return;
        }
        self.last_poll = now;
        if self.watched.iter().any(|(p, t)| modified(p) != *t) {
            self.reload(ctx);
        }
    }

    fn camera_array(&self) -> [f32; 3] {
        [self.cam.offset.x, self.cam.offset.y, self.cam.zoom]
    }

    fn mark_dirty(&mut self, now: f64) {
        self.dirty_at = Some(now);
    }

    fn save_if_due(&mut self, now: f64) {
        let Some(t) = self.dirty_at else { return };
        if now - t < 1.0 {
            return;
        }
        self.dirty_at = None;
        if let (Some(Source::View(side)), Some(saved)) = (&self.source, self.saved_layout()) {
            if let Err(e) = crate::persist::save(&side.layout_key(), &saved) {
                self.status = format!("Cannot save layout: {e}");
            }
        }
    }

    // ---- camera ------------------------------------------------------------------------------

    fn animate_camera(&mut self, dt: f32) -> bool {
        let Some(goal) = self.cam_goal else {
            return false;
        };
        let t = 1.0 - (-dt * 10.0).exp();
        self.cam = self.cam.lerp(&goal, t);
        if (self.cam.offset - goal.offset).length() < 0.5
            && (self.cam.zoom - goal.zoom).abs() < 0.001
        {
            self.cam = goal;
            self.cam_goal = None;
        }
        true
    }

    fn fit(&mut self, animate: bool) {
        let Some(scene) = &self.scene else { return };
        let b = scene.bounds(Which::Target);
        if !b.is_positive() || !self.canvas.is_positive() {
            return;
        }
        let goal = Camera::fitting(self.canvas, b, 1.5);
        if animate {
            self.cam_goal = Some(goal)
        } else {
            self.cam = goal
        }
    }

    /// Pans (and zooms in, if very far out) so that `n` is comfortably visible.
    fn bring_into_view(&mut self, n: NodeRef, force_center: bool) {
        let Some(scene) = &self.scene else { return };
        let r = scene.node_rect(n, Which::Target);
        let cam = self.cam_goal.unwrap_or(self.cam);
        let on_screen = cam.rect_to_screen(self.canvas, r);
        let readable = cam.zoom >= 0.6;
        if !force_center && readable && self.canvas.shrink(30.0).contains_rect(on_screen) {
            return;
        }
        let mut zoom = cam.zoom.max(0.8);
        // Make sure the whole node fits.
        zoom = zoom
            .min(self.canvas.width() * 0.9 / r.width())
            .min(self.canvas.height() * 0.9 / r.height());
        self.cam_goal = Some(Camera::centered_on(self.canvas, r.center(), zoom.max(0.05)));
    }

    // ---- actions -----------------------------------------------------------------------------

    fn apply(&mut self, ctx: &Context, action: Action, now: f64) {
        match action {
            Action::Open => {
                self.picker.pick(Purpose::Open, ctx);
                return;
            }
            Action::Paste => {
                self.paste.get_or_insert_with(String::new);
                return;
            }
            Action::ShowAbout => {
                self.show_about = true;
                return;
            }
            Action::OpenGithub => return ctx.open_url(egui::OpenUrl::new_tab(GITHUB_URL)),
            Action::OpenPasted => {
                let text = self.paste.clone().unwrap_or_default();
                if text.trim().is_empty() {
                    self.status = "Nothing to open: paste a Mermaid erDiagram first".to_owned();
                    return;
                }
                self.paste = None;
                return self.load(
                    ctx,
                    Source::View(Side::Text {
                        name: "pasted.mmd".into(),
                        text,
                    }),
                );
            }
            Action::LoadExample => return self.load(ctx, Source::View(Side::example())),
            Action::LoadRoadmapExample => return self.load(ctx, Source::View(Side::roadmap_example())),
            Action::SelectMilestone(m) => {
                self.milestone = m;
                self.mark_dirty(now);
                return;
            }
            Action::ToggleFocusOpen => {
                self.focus_open = !self.focus_open;
                self.mark_dirty(now);
                return;
            }
            Action::DetailsTab(tab) => {
                self.details_tab = tab;
                return;
            }
            Action::OnlyKind(kind) => {
                self.rule_kind = kind;
                return;
            }
            Action::OpenPalette => {
                self.palette = match self.palette {
                    Some(_) => None,
                    None => Some(CommandPalette::new()),
                };
                self.palette_mode = PaletteMode::Commands;
                return;
            }
            Action::CompareHead => {
                let Some(file) = self.current_git_file() else {
                    return;
                };
                self.load(
                    ctx,
                    Source::Diff {
                        old: Side::git(&file, Rev::Commit("HEAD".into())),
                        new: Side::git(&file, Rev::WorkTree),
                    },
                );
                return;
            }
            Action::PickCommit => {
                let Some(file) = self.current_git_file() else {
                    return;
                };
                match vcs::history(&file, 500) {
                    Ok(h) if h.is_empty() => {
                        self.status = "No commits touch this file yet".to_owned()
                    }
                    Ok(h) => {
                        self.history = h;
                        self.palette = Some(CommandPalette::new());
                        self.palette_mode = PaletteMode::History;
                    }
                    Err(e) => self.status = e,
                }
                return;
            }
            Action::CompareCommit(i) => {
                let (Some(file), Some(c)) = (self.current_git_file(), self.history.get(i)) else {
                    return;
                };
                let old = Side::git(&file, Rev::Commit(c.id.clone()));
                self.load(
                    ctx,
                    Source::Diff {
                        old,
                        new: Side::git(&file, Rev::WorkTree),
                    },
                );
                return;
            }
            Action::CompareFile => {
                if self.source.is_some() {
                    self.picker.pick(Purpose::CompareWith, ctx);
                }
                return;
            }
            Action::ExitDiff => {
                // Back to the diagram on the new side: the same text in memory, or the file on disk.
                let back = match self.source.as_ref().map(Source::current) {
                    Some(side @ Side::Text { .. }) => Some(side.clone()),
                    Some(side) => side.path().filter(|p| p.is_file()).map(Side::File),
                    None => None,
                };
                if let Some(side) = back {
                    self.load(ctx, Source::View(side));
                }
                return;
            }
            Action::ShowHelp => {
                self.show_help = true;
                return;
            }
            Action::TogglePanels => {
                self.panels_hidden = !self.panels_hidden;
                self.mark_dirty(now);
                return;
            }
            Action::Reload => return self.reload(ctx),
            Action::Undo => return self.undo_redo(ctx, false),
            Action::Redo => return self.undo_redo(ctx, true),
            Action::SaveAs => return self.save_as(ctx),
            Action::SetPlan(n, plan) => {
                self.set_plan(ctx, n, plan);
                return;
            }
            Action::SetRating(e, kind, r) => return self.set_rating(ctx, e, kind, r),
            Action::PlanSelected => {
                match (self.milestone, self.selected) {
                    (Some(m), Some(n)) => {
                        self.set_plan(ctx, n, Plan::In(m));
                    }
                    _ => {
                        self.status = "To plan with W: select a milestone in the left panel, then a ticket or epic".to_owned()
                    }
                }
                return;
            }
            Action::DropTicket(n) => return self.drop_ticket(ctx, n),
            Action::MilestoneEdit(i) => {
                let name = i.and_then(|i| self.milestone_names().get(i).cloned()).unwrap_or_default();
                self.milestone_editor = Some((i, name));
                return;
            }
            Action::CommitMilestone => return self.commit_milestone(ctx),
            Action::AddEdge(a, b, RelKind::Er) => return self.er_add_rel(ctx, a, b),
            Action::AddEdge(a, b, kind) => return self.add_edge(ctx, a, b, kind),
            Action::RemoveEdge(ri) if !self.is_roadmap() => {
                if self.er_remove_rel(ctx, ri) {
                    self.selected_edge = None;
                }
                return;
            }
            Action::EditEdgeLabel(ri) if !self.is_roadmap() => return self.er_edit_rel(ri),
            a @ (Action::RenameEntity(_)
            | Action::DeleteEntity(_)
            | Action::AddEntity
            | Action::EditDescription(_)
            | Action::EditField(..)
            | Action::DeleteField(..)
            | Action::MoveField(..)) => {
                if self.editable() && !self.is_roadmap() {
                    self.er_open(ctx, a);
                }
                return;
            }
            Action::SelectEdge(ri) => {
                self.selected_edge = ri;
                if ri.is_some() {
                    self.selected = None;
                }
                return;
            }
            Action::RemoveEdge(ri) => {
                if let Some((at, a, b, kind)) = self.edge_info(ri)
                    && self.edit(ctx, &format!("removed {}", edge_words(&a, &b, kind)), |t| crate::roadmap_edit::remove_edge(t, at, &a, &b, kind))
                {
                    self.selected_edge = None;
                }
                return;
            }
            Action::EditEdgeLabel(ri) => {
                if let Some(rel) = self.scene.as_ref().and_then(|s| s.diagram.relationships.get(ri)) {
                    self.label_editor = Some((ri, rel.label.clone()));
                }
                return;
            }
            Action::CommitEdgeLabel => {
                let Some((ri, label)) = self.label_editor.clone() else { return };
                let Some((at, a, b, kind)) = self.edge_info(ri) else { return };
                let label = label.trim().to_owned();
                if self.edit(ctx, &format!("label changed: {}", edge_words(&a, &b, kind)), |t| crate::roadmap_edit::set_edge_label(t, at, &a, &b, kind, &label)) {
                    self.label_editor = None;
                }
                return;
            }
            Action::MoveMilestone(i, up) => {
                if let Some(name) = self.milestone_names().get(i).cloned() {
                    let dir = if up { "earlier" } else { "later" };
                    self.edit(ctx, &format!("moved milestone {name} {dir}"), |t| crate::roadmap_edit::move_milestone(t, &name, up));
                }
                return;
            }
            Action::RemoveMilestone(i) => {
                if self.planned_in(i) > 0 {
                    self.confirm_remove = Some(i);
                } else {
                    self.remove_milestone(ctx, i);
                }
                return;
            }
            Action::ConfirmRemoveMilestone => {
                if let Some(i) = self.confirm_remove.take() {
                    self.remove_milestone(ctx, i);
                }
                return;
            }
            _ => {}
        }
        let Some(scene) = &mut self.scene else { return };
        match action {
            Action::Select(n) => self.selected = n,
            Action::Toggle(NodeRef::Group(g)) => {
                let open = !scene.grps[g].expanded;
                scene.set_group_expanded(g, open);
                self.mark_dirty(now);
                if open {
                    self.bring_into_view(NodeRef::Group(g), false);
                }
            }
            Action::Toggle(NodeRef::Entity(e)) => {
                let show = !scene.fields_shown(e);
                scene.set_fields(&[e], show);
                if show {
                    scene.set_fields_visible(true);
                }
                self.mark_dirty(now);
                if show {
                    self.bring_into_view(NodeRef::Entity(e), false);
                }
            }
            Action::Dive(NodeRef::Group(g)) => {
                scene.set_group_expanded(g, true);
                let first = scene.grouping.groups[g]
                    .members
                    .iter()
                    .copied()
                    .max_by_key(|&e| {
                        (
                            scene.diagram.relationships_of(e).count(),
                            std::cmp::Reverse(e),
                        )
                    });
                self.selected = first.map(NodeRef::Entity);
                self.mark_dirty(now);
                self.bring_into_view(NodeRef::Group(g), false);
            }
            Action::Dive(n @ NodeRef::Entity(_)) => self.apply(ctx, Action::Toggle(n), now),
            Action::Up => {
                if self.selected.is_none() {
                    self.rule = None;
                }
                self.selected = match self.selected {
                    Some(NodeRef::Entity(e)) => scene.group_of(e).map(NodeRef::Group),
                    _ => None,
                };
            }
            Action::CollapseParent(n) => {
                let g = match n {
                    NodeRef::Group(g) => Some(g),
                    NodeRef::Entity(e) => scene.group_of(e),
                };
                if let Some(g) = g {
                    scene.set_group_expanded(g, false);
                    self.selected = Some(NodeRef::Group(g));
                    self.mark_dirty(now);
                }
            }
            Action::ToggleFields(NodeRef::Entity(e)) => {
                self.apply(ctx, Action::Toggle(NodeRef::Entity(e)), now)
            }
            Action::ToggleFields(NodeRef::Group(g)) => {
                let members = scene.grouping.groups[g].members.clone();
                let show = !members.iter().any(|&e| scene.fields_shown(e));
                scene.set_fields(&members, show);
                if show {
                    scene.set_fields_visible(true);
                    scene.set_group_expanded(g, true);
                }
                self.mark_dirty(now);
                self.bring_into_view(NodeRef::Group(g), false);
            }
            Action::AllFields(show) => {
                let all: Vec<usize> = (0..scene.ents.len()).collect();
                scene.set_fields(&all, show);
                if show {
                    scene.set_fields_visible(true);
                }
                self.mark_dirty(now);
            }
            Action::AllGroups(open) => {
                scene.set_all_groups_expanded(open);
                self.mark_dirty(now);
                self.fit(true);
            }
            Action::Reveal(e) => {
                if let Some(g) = scene.group_of(e) {
                    scene.set_group_expanded(g, true);
                }
                self.selected = Some(NodeRef::Entity(e));
                self.mark_dirty(now);
                self.bring_into_view(NodeRef::Entity(e), true);
            }
            Action::Center(n) => {
                self.selected = Some(n);
                self.bring_into_view(n, true);
            }
            Action::Navigate(dir) => {
                if let Some(n) = self.spatial_neighbour(dir) {
                    self.selected = Some(n);
                    self.bring_into_view(n, false);
                }
            }
            Action::Cycle(forward) => {
                let order = self.navigable();
                if order.is_empty() {
                    return;
                }
                let i = self
                    .selected
                    .and_then(|s| order.iter().position(|&n| n == s));
                let next = match (i, forward) {
                    (None, _) => 0,
                    (Some(i), true) => (i + 1) % order.len(),
                    (Some(i), false) => (i + order.len() - 1) % order.len(),
                };
                self.selected = Some(order[next]);
                self.bring_into_view(order[next], false);
            }
            Action::ToggleFieldsVisible => {
                let visible = !scene.fields_visible;
                scene.set_fields_visible(visible);
                self.mark_dirty(now);
            }
            Action::FocusSearch => self.focus_search = true,
            Action::ToggleDescriptions => {
                self.desc_toggle = !self.desc_toggle;
                self.mark_dirty(now);
            }
            Action::Fit => self.fit(true),
            Action::ZoomBy(f) => {
                let mut goal = self.cam_goal.unwrap_or(self.cam);
                goal.zoom_around(self.canvas, self.canvas.center(), f);
                self.cam_goal = Some(goal);
            }
            Action::Relayout => {
                scene.relayout();
                self.mark_dirty(now);
                self.fit(true);
            }
            Action::ToggleTag(t) => {
                let tag = scene.diagram.tags[t].clone();
                if !self.tag_highlight.remove(&tag) {
                    self.tag_highlight.insert(tag);
                }
                self.mark_dirty(now);
            }
            Action::FocusTag(t) => {
                let tag = scene.diagram.tags[t].clone();
                let open: Vec<bool> = scene
                    .grouping
                    .groups
                    .iter()
                    .map(|g| {
                        g.members
                            .iter()
                            .any(|&e| scene.diagram.entities[e].tags.contains(&tag))
                    })
                    .collect();
                scene.set_groups_expanded(&open);
                self.tag_highlight.insert(tag);
                self.mark_dirty(now);
                self.fit(true);
            }
            Action::SelectRule(r) => {
                self.rule = r.filter(|&r| r < scene.rules.reach.len());
                if self.rule.is_some() {
                    self.selected = None;
                }
            }
            Action::FocusRule(r) => {
                let Some(reach) = scene.rules.reach.get(r) else { return };
                let open: Vec<bool> = scene.grouping.groups.iter().map(|g| g.members.iter().any(|e| reach.contains(e))).collect();
                scene.set_groups_expanded(&open);
                self.rule = Some(r);
                self.selected = None;
                self.mark_dirty(now);
                self.fit(true);
            }
            Action::NextChange(forward) => {
                let targets = change_targets(scene);
                if targets.is_empty() {
                    return;
                }
                let at = match self.selected {
                    Some(NodeRef::Entity(e)) => targets.iter().position(|&t| t == e),
                    _ => None,
                };
                let next = match (at, forward) {
                    (None, true) => 0,
                    (None, false) => targets.len() - 1,
                    (Some(i), true) => (i + 1) % targets.len(),
                    (Some(i), false) => (i + targets.len() - 1) % targets.len(),
                };
                self.apply(ctx, Action::Reveal(targets[next]), now);
                // Land on a part that shows what the step is about: an issue, or a difference.
                if let Some(scene) = self.scene.as_ref().filter(|s| !s.is_roadmap()) {
                    let marks = tab_marks(scene, targets[next], &ctx.global_style().visuals);
                    let marked = Tab::ALL.into_iter().find(|tab| marks[*tab as usize].is_some());
                    if marks[self.details_tab as usize].is_none() && let Some(tab) = marked {
                        self.details_tab = tab;
                    }
                }
            }
            Action::Mode(mode) => {
                if mode != scene.mode {
                    let (diagram, marks) = (scene.diagram.clone(), scene.diff.clone());
                    self.set_scene(ctx, diagram, marks, mode, None);
                    self.selected = None;
                    self.mark_dirty(now);
                    self.fit_pending = true;
                }
            }
            Action::Open
            | Action::LoadExample
            | Action::Reload
            | Action::OpenPalette
            | Action::ShowHelp
            | Action::TogglePanels
            | Action::CompareHead
            | Action::PickCommit
            | Action::CompareCommit(_)
            | Action::CompareFile
            | Action::Paste
            | Action::ShowAbout
            | Action::SelectMilestone(_)
            | Action::ToggleFocusOpen
            | Action::DetailsTab(_)
            | Action::OnlyKind(_)
            | Action::LoadRoadmapExample
            | Action::OpenGithub
            | Action::OpenPasted
            | Action::Undo
            | Action::Redo
            | Action::SaveAs
            | Action::SetPlan(..)
            | Action::SetRating(..)
            | Action::PlanSelected
            | Action::DropTicket(_)
            | Action::MilestoneEdit(_)
            | Action::CommitMilestone
            | Action::MoveMilestone(..)
            | Action::RemoveMilestone(_)
            | Action::ConfirmRemoveMilestone
            | Action::AddEdge(..)
            | Action::SelectEdge(_)
            | Action::RemoveEdge(_)
            | Action::EditEdgeLabel(_)
            | Action::CommitEdgeLabel
            | Action::ExitDiff
            | Action::RenameEntity(_)
            | Action::DeleteEntity(_)
            | Action::AddEntity
            | Action::EditDescription(_)
            | Action::EditField(..)
            | Action::DeleteField(..)
            | Action::MoveField(..) => unreachable!(),
        }
    }

    /// A file chosen in a dialog or dropped: open it, or compare it with the open diagram.
    fn handle_picked(&mut self, ctx: &Context, picked: Picked) {
        match picked.purpose {
            Purpose::Open => self.load(ctx, Source::View(picked.side)),
            Purpose::CompareWith => {
                let Some(current) = self.source.as_ref().map(|s| s.current().clone()) else {
                    return;
                };
                self.load(
                    ctx,
                    Source::Diff {
                        old: picked.side,
                        new: current,
                    },
                );
            }
        }
    }

    /// The current file, when it is in a git work tree.
    fn current_git_file(&self) -> Option<vcs::GitFile> {
        self.git.clone()
    }

    /// The view is about a file on disk (not an in-memory diagram, never in the browser).
    fn has_file(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|s| s.current().path().is_some())
    }

    fn in_diff(&self) -> bool {
        self.source.as_ref().is_some_and(Source::is_diff)
    }

    fn has_native_menu(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.native_menu.is_some();
        #[cfg(not(target_os = "macos"))]
        false
    }

    #[cfg(target_os = "macos")]
    fn native_menu_actions(&mut self, actions: &mut Vec<Action>) {
        let Some(menu) = &mut self.native_menu else {
            return;
        };
        let chosen = menu.take_actions();
        if !chosen.is_empty() {
            // A click toggles a check item natively; rewrite all marks from the app's state.
            menu.invalidate();
        }
        actions.extend(chosen);
    }

    /// Checkmarks and enabled items follow the app state (call after applying actions).
    #[cfg(target_os = "macos")]
    fn sync_native_menu(&mut self) {
        let state = crate::native_menu::MenuState {
            has_scene: self.scene.is_some(),
            has_file: self
                .source
                .as_ref()
                .is_some_and(|s| s.current().path().is_some()),
            has_git: self.git.is_some(),
            in_diff: self.in_diff(),
            has_descriptions: self.scene.as_ref().is_some_and(Scene::has_descriptions),
            fields: self.scene.as_ref().is_some_and(|s| s.fields_visible),
            descriptions: self.desc_toggle,
            panels_hidden: self.panels_hidden,
            mode: self.scene.as_ref().map(|s| s.mode),
            roadmap: self.is_roadmap(),
            editable: self.editable(),
            focus_open: self.focus_open,
        };
        if let Some(menu) = &mut self.native_menu {
            menu.sync(state);
        }
    }

    /// Everything the command palette offers, in the order shown before typing.
    fn palette_items(&self) -> Vec<Item<Action>> {
        let sc = |m: Modifiers, k: Key| Some(egui::KeyboardShortcut::new(m, k));
        let none = Modifiers::NONE;
        let mut v = Vec::new();
        if self.palette_mode == PaletteMode::History {
            return self
                .history
                .iter()
                .enumerate()
                .map(|(i, c)| Item {
                    detail: Some(format!("{} · {}", c.short_id(), c.date)),
                    ..Item::command(c.summary.clone(), None, Action::CompareCommit(i))
                })
                .collect();
        }
        let Some(scene) = &self.scene else {
            v.push(Item::command(
                "Open file…",
                sc(Modifiers::COMMAND, Key::O),
                Action::Open,
            ));
            v.push(Item::command("Paste diagram…", None, Action::Paste));
            v.push(Item::command("Load example", None, Action::LoadExample));
            v.push(Item::command("Load roadmap example", None, Action::LoadRoadmapExample));
            v.push(Item::command("About ER Nuance", None, Action::ShowAbout));
            v.push(Item::command(
                "Open GitHub repository",
                None,
                Action::OpenGithub,
            ));
            return v;
        };

        v.push(Item::flag(
            "Show fields",
            scene.fields_visible,
            sc(Modifiers::SHIFT, Key::F),
            Action::ToggleFieldsVisible,
        ));
        if scene.has_descriptions() {
            v.push(Item::flag(
                "Show descriptions",
                self.desc_toggle,
                sc(none, Key::D),
                Action::ToggleDescriptions,
            ));
        }
        v.push(Item::flag(
            "Hide panels",
            self.panels_hidden,
            sc(none, Key::P),
            Action::TogglePanels,
        ));
        match self.selected {
            Some(n @ NodeRef::Group(g)) => {
                let name = &scene.grouping.groups[g].name;
                v.push(Item::flag(
                    format!("Expanded: {name}"),
                    scene.grps[g].expanded,
                    sc(none, Key::Space),
                    Action::Toggle(n),
                ));
                let any = scene.grouping.groups[g]
                    .members
                    .iter()
                    .any(|&e| scene.fields_shown(e));
                v.push(Item::flag(
                    format!("Fields of all members: {name}"),
                    any,
                    sc(none, Key::F),
                    Action::ToggleFields(n),
                ));
                v.push(Item::command(
                    format!("Center: {name}"),
                    sc(none, Key::Period),
                    Action::Center(n),
                ));
            }
            Some(n @ NodeRef::Entity(e)) => {
                let name = scene.diagram.entities[e].display_name();
                v.push(Item::flag(
                    format!("Fields: {name}"),
                    scene.fields_shown(e),
                    sc(none, Key::Space),
                    Action::Toggle(n),
                ));
                v.push(Item::command(
                    format!("Center: {name}"),
                    sc(none, Key::Period),
                    Action::Center(n),
                ));
                if let Some(g) = scene.group_of(e) {
                    let group = &scene.grouping.groups[g].name;
                    v.push(Item::command(
                        format!("Collapse group: {group}"),
                        sc(none, Key::C),
                        Action::CollapseParent(n),
                    ));
                }
            }
            None => {}
        }
        v.extend([
            Item::command("Fit all", sc(none, Key::Num0), Action::Fit),
            Item::command("Zoom in", sc(none, Key::Plus), Action::ZoomBy(1.25)),
            Item::command("Zoom out", sc(none, Key::Minus), Action::ZoomBy(0.8)),
            Item::command(
                "Collapse all groups",
                sc(none, Key::G),
                Action::AllGroups(false),
            ),
            Item::command(
                "Expand all groups",
                sc(Modifiers::SHIFT, Key::G),
                Action::AllGroups(true),
            ),
            Item::command("Show fields of all entities", None, Action::AllFields(true)),
            Item::command(
                "Hide fields of all entities",
                None,
                Action::AllFields(false),
            ),
            Item::command("Re-layout", sc(none, Key::L), Action::Relayout),
            Item::command(
                "Search entities and fields",
                sc(none, Key::Slash),
                Action::FocusSearch,
            ),
        ]);
        if matches!(self.source, Some(Source::View(_))) {
            if !scene.is_roadmap() {
                v.push(Item::command("Add entity…", None, Action::AddEntity));
            }
            v.push(Item::command("Undo", sc(Modifiers::COMMAND, Key::Z), Action::Undo));
            v.push(Item::command("Redo", sc(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z), Action::Redo));
            v.push(Item::command("Save as…", sc(Modifiers::COMMAND, Key::S), Action::SaveAs));
        }
        if scene.is_roadmap() {
            v.push(Item::flag("Focus: open tickets", self.focus_open, sc(none, Key::O), Action::ToggleFocusOpen));
            v.push(Item::command("Next issue", sc(none, Key::N), Action::NextChange(true)));
            v.push(Item::command("Previous issue", sc(Modifiers::SHIFT, Key::N), Action::NextChange(false)));
            if let Some(rm) = &scene.diagram.roadmap {
                for (i, m) in rm.milestones.iter().enumerate() {
                    let target = if self.milestone == Some(i) { None } else { Some(i) };
                    v.push(Item { needs_query: true, ..Item::flag(format!("Milestone: {m}"), self.milestone == Some(i), None, Action::SelectMilestone(target)) });
                }
            }
        } else {
            for m in GroupingMode::ALL {
                v.push(Item::flag(
                    format!("Grouping: {}", m.label()),
                    scene.mode == m,
                    None,
                    Action::Mode(m),
                ));
            }
            if scene.diff.is_none() && !scene.findings.is_empty() {
                v.push(Item::command("Next issue", sc(none, Key::N), Action::NextChange(true)));
                v.push(Item::command("Previous issue", sc(Modifiers::SHIFT, Key::N), Action::NextChange(false)));
            }
            if self.rule.is_some() {
                v.push(Item::command("Clear rule highlight", None, Action::SelectRule(None)));
            }
            for (r, rule) in scene.diagram.rules.rules.iter().enumerate() {
                v.push(Item {
                    detail: Some(format!("{} rule", rule.kind.name())),
                    needs_query: true,
                    ..Item::command(format!("{}: {}", rule.id, rule.text), None, Action::SelectRule(Some(r)))
                });
            }
        }
        for (t, tag) in scene.diagram.tags.iter().enumerate() {
            v.push(Item {
                needs_query: true,
                ..Item::flag(
                    format!("Highlight tag: #{tag}"),
                    self.tag_highlight.contains(tag),
                    None,
                    Action::ToggleTag(t),
                )
            });
            v.push(Item {
                needs_query: true,
                ..Item::command(
                    format!("Focus tag: #{tag} (expand only its groups)"),
                    None,
                    Action::FocusTag(t),
                )
            });
        }
        if scene.diff.is_some() {
            v.push(Item::command(
                "Next change",
                sc(none, Key::N),
                Action::NextChange(true),
            ));
            v.push(Item::command(
                "Previous change",
                sc(Modifiers::SHIFT, Key::N),
                Action::NextChange(false),
            ));
            v.push(Item::command("Exit diff", None, Action::ExitDiff));
        }
        if self.source.is_some() && !scene.is_roadmap() {
            if self.current_git_file().is_some() {
                v.push(Item::command(
                    "Compare with HEAD",
                    None,
                    Action::CompareHead,
                ));
                v.push(Item::command(
                    "Compare with commit…",
                    None,
                    Action::PickCommit,
                ));
            }
            v.push(Item::command(
                "Compare with file…",
                None,
                Action::CompareFile,
            ));
        }
        v.extend([
            Item::command("Open file…", sc(Modifiers::COMMAND, Key::O), Action::Open),
            Item::command("Paste diagram…", None, Action::Paste),
            Item::command("Load example", None, Action::LoadExample),
            Item::command("Load roadmap example", None, Action::LoadRoadmapExample),
            Item::command("Keyboard shortcuts", sc(none, Key::F1), Action::ShowHelp),
            Item::command("About ER Nuance", None, Action::ShowAbout),
            Item::command("Open GitHub repository", None, Action::OpenGithub),
        ]);
        if self.has_file() {
            v.push(Item::command(
                "Reload file",
                sc(Modifiers::COMMAND, Key::R),
                Action::Reload,
            ));
        }
        // Navigation targets, listed once something is typed.
        for (g, group) in scene.grouping.groups.iter().enumerate() {
            v.push(Item {
                detail: Some(format!("group · {} entities", group.members.len())),
                needs_query: true,
                ..Item::command(group.name.clone(), None, Action::Center(NodeRef::Group(g)))
            });
        }
        for (e, ent) in scene.diagram.entities.iter().enumerate() {
            let detail = match scene.group_of(e) {
                Some(g) => format!("entity in {}", scene.grouping.groups[g].name),
                None => "entity".to_owned(),
            };
            v.push(Item {
                detail: Some(detail),
                needs_query: true,
                ..Item::command(ent.display_name(), None, Action::Reveal(e))
            });
        }
        v
    }

    /// Nodes reachable by keyboard navigation, in reading order.
    fn navigable(&self) -> Vec<NodeRef> {
        let Some(scene) = &self.scene else {
            return Vec::new();
        };
        let mut v: Vec<NodeRef> = scene
            .paint_order()
            .into_iter()
            .filter(|n| !matches!(n, NodeRef::Group(g) if scene.grps[*g].expanded))
            .collect();
        v.sort_by(|a, b| {
            let (pa, pb) = (
                scene.node_rect(*a, Which::Target).center(),
                scene.node_rect(*b, Which::Target).center(),
            );
            ((pa.y / 60.0).round(), pa.x)
                .partial_cmp(&((pb.y / 60.0).round(), pb.x))
                .unwrap()
        });
        v
    }

    fn spatial_neighbour(&self, dir: Vec2) -> Option<NodeRef> {
        let scene = self.scene.as_ref()?;
        let candidates = self.navigable();
        let from = match self.selected {
            Some(n) => scene.node_rect(n, Which::Target).center(),
            None => return candidates.first().copied(),
        };
        candidates
            .into_iter()
            .filter(|&n| Some(n) != self.selected)
            .filter_map(|n| {
                let d = scene.node_rect(n, Which::Target).center() - from;
                let along = d.dot(dir);
                (along > 1.0).then(|| (n, along + 2.5 * d.dot(dir.rot90()).abs()))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(n, _)| n)
    }

    // ---- input -------------------------------------------------------------------------------

    fn keyboard(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let typing = ctx.egui_wants_keyboard_input();
        let sel = self.selected;
        let native_menu = self.has_native_menu();
        let editable = self.editable();
        let roadmap = self.is_roadmap();
        let selected_edge = self.selected_edge;
        ctx.input_mut(|i| {
            let mut key = |m: Modifiers, k: Key| i.consume_key(m, k);
            if editable && !native_menu && key(Modifiers::COMMAND, Key::S) {
                actions.push(Action::SaveAs);
            }
            // With a native menu bar these are its key equivalents, handled there.
            if !native_menu {
                for (k, a) in [
                    (Key::O, Action::Open),
                    (Key::R, Action::Reload),
                    (Key::F, Action::FocusSearch),
                    (Key::K, Action::OpenPalette),
                ] {
                    if key(Modifiers::COMMAND, k) {
                        actions.push(a);
                    }
                }
            }
            // The palette handles its own keys while open.
            if typing || self.palette.is_some() {
                return;
            }
            // Before plain Z (center): the shifted one first, as Shift is matched loosely.
            if editable {
                if key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || key(Modifiers::CTRL, Key::Y) {
                    actions.push(Action::Redo);
                }
                if key(Modifiers::COMMAND, Key::Z) {
                    actions.push(Action::Undo);
                }
            }
            if key(Modifiers::NONE, Key::Slash) {
                self.focus_search = true;
            }
            if key(Modifiers::NONE, Key::F1)
                || key(Modifiers::SHIFT, Key::Questionmark)
                || key(Modifiers::NONE, Key::Questionmark)
            {
                self.show_help = !self.show_help;
            }
            if key(Modifiers::SHIFT, Key::F) {
                actions.push(Action::ToggleFieldsVisible);
            }
            if key(Modifiers::SHIFT, Key::G) {
                actions.push(Action::AllGroups(true));
            }
            if key(Modifiers::NONE, Key::G) {
                actions.push(Action::AllGroups(false));
            }
            if key(Modifiers::SHIFT, Key::Tab) {
                actions.push(Action::Cycle(false));
            }
            if key(Modifiers::NONE, Key::Tab) {
                actions.push(Action::Cycle(true));
            }
            for (k, d) in [
                (Key::ArrowLeft, vec2(-1.0, 0.0)),
                (Key::ArrowRight, vec2(1.0, 0.0)),
                (Key::ArrowUp, vec2(0.0, -1.0)),
                (Key::ArrowDown, vec2(0.0, 1.0)),
            ] {
                if key(Modifiers::NONE, k) {
                    actions.push(Action::Navigate(d));
                }
            }
            if key(Modifiers::NONE, Key::Num0) || key(Modifiers::NONE, Key::Home) {
                actions.push(Action::Fit);
            }
            if key(Modifiers::NONE, Key::Plus) || key(Modifiers::NONE, Key::Equals) {
                actions.push(Action::ZoomBy(1.25));
            }
            if key(Modifiers::NONE, Key::Minus) {
                actions.push(Action::ZoomBy(0.8));
            }
            if key(Modifiers::NONE, Key::O) {
                actions.push(Action::ToggleFocusOpen);
            }
            if editable && roadmap && key(Modifiers::NONE, Key::W) {
                actions.push(Action::PlanSelected);
            }
            if key(Modifiers::NONE, Key::P) {
                actions.push(Action::TogglePanels);
            }
            if key(Modifiers::NONE, Key::D) {
                actions.push(Action::ToggleDescriptions);
            }
            if key(Modifiers::NONE, Key::L) {
                actions.push(Action::Relayout);
            }
            if key(Modifiers::SHIFT, Key::N) {
                actions.push(Action::NextChange(false));
            }
            if key(Modifiers::NONE, Key::N) {
                actions.push(Action::NextChange(true));
            }
            if let Some(ri) = selected_edge.filter(|_| sel.is_none()) {
                if editable && (key(Modifiers::NONE, Key::Delete) || key(Modifiers::NONE, Key::Backspace)) {
                    actions.push(Action::RemoveEdge(ri));
                }
                if key(Modifiers::NONE, Key::Escape) {
                    actions.push(Action::SelectEdge(None));
                }
            }
            if key(Modifiers::NONE, Key::Escape) {
                actions.push(Action::Up);
            }
            if let Some(n) = sel {
                if key(Modifiers::NONE, Key::Space) {
                    actions.push(Action::Toggle(n));
                }
                if key(Modifiers::NONE, Key::Enter) {
                    actions.push(Action::Dive(n));
                }
                if key(Modifiers::NONE, Key::F) {
                    actions.push(Action::ToggleFields(n));
                }
                if key(Modifiers::NONE, Key::C) || key(Modifiers::NONE, Key::Backspace) {
                    actions.push(Action::CollapseParent(n));
                }
                if key(Modifiers::NONE, Key::Period) || key(Modifiers::NONE, Key::Z) {
                    actions.push(Action::Center(n));
                }
            }
            // `?` often arrives only as text.
            if i.events
                .iter()
                .any(|e| matches!(e, Event::Text(t) if t == "?"))
            {
                self.show_help = !self.show_help;
            }
        });
    }

    fn canvas_ui(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>, now: f64) {
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        // When the canvas changes size (panels toggled, window resized), keep the same world point
        // in its center instead of letting the diagram jump sideways.
        if self.canvas.is_positive() && rect.size() != self.canvas.size() {
            let shift = (rect.size() - self.canvas.size()) * 0.5;
            self.cam.offset += shift;
            if let Some(goal) = &mut self.cam_goal {
                goal.offset += shift;
            }
        }
        self.canvas = rect;
        let editable = self.editable();
        if self.fit_pending && self.scene.is_some() {
            self.fit_pending = false;
            self.fit(false);
        }
        let Some(scene) = &mut self.scene else { return };

        // Camera: scroll pans, pinch / ctrl+scroll zooms.
        if resp.hovered() {
            let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta()));
            if let Some(p) = resp.hover_pos()
                && zoom != 1.0
            {
                self.cam_goal = None;
                self.cam.zoom_around(rect, p, zoom);
            }
            if scroll != Vec2::ZERO {
                self.cam_goal = None;
                self.cam.offset += scroll;
            }
        }

        let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
        let hit = pointer.and_then(|p| scene.hit_test(self.cam.to_world(rect, p)));

        if resp.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or_default();
            let target = scene.hit_test(self.cam.to_world(rect, origin));
            let (shift, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));
            self.drag = match target {
                Some(Hit { node: NodeRef::Entity(from), .. })
                    if editable && resp.dragged_by(PointerButton::Primary) && (shift || (alt && scene.is_roadmap())) =>
                {
                    let kind = match (scene.is_roadmap(), alt) {
                        (false, _) => RelKind::Er,
                        (true, true) => RelKind::Conflict,
                        (true, false) => RelKind::Dependency,
                    };
                    Some(Drag::Link { from, kind })
                }
                Some(h) if resp.dragged_by(PointerButton::Primary) => {
                    self.selected = Some(h.node);
                    Some(Drag::Node(h.node))
                }
                _ => Some(Drag::Pan),
            };
        }
        if resp.dragged() {
            let d = resp.drag_delta();
            match self.drag {
                Some(Drag::Pan) => {
                    self.cam_goal = None;
                    self.cam.offset += d;
                }
                Some(Drag::Node(n)) => scene.drag(n, d / self.cam.zoom),
                Some(Drag::Link { .. }) | None => {}
            }
        }
        if resp.drag_stopped() {
            if let Some(Drag::Link { from, kind }) = self.drag {
                match hit.map(|h| h.node) {
                    Some(NodeRef::Entity(to)) => actions.push(Action::AddEdge(from, to, kind)),
                    _ if kind == RelKind::Er => self.status = "Drop on an entity to connect them".to_owned(),
                    _ => self.status = "Drop on another ticket to connect them".to_owned(),
                }
            }
            if let Some(Drag::Node(n)) = self.drag {
                if scene.is_roadmap() {
                    actions.push(Action::DropTicket(n));
                } else {
                    scene.drag_finished(n);
                }
                self.dirty_at = Some(now);
            }
            self.drag = None;
        }
        // Roadmaps, and ER diagrams that can be edited: a click on a single (not bundled) edge
        // selects it.
        let edge_rel = match (hit, self.hovered_edge) {
            (None, Some(i)) if scene.is_roadmap() || editable => {
                let edges = scene.visible_edges();
                edges.get(i).filter(|e| e.rels.len() == 1).map(|e| e.rels[0])
            }
            _ => None,
        };
        if resp.clicked() {
            match edge_rel {
                Some(ri) => actions.push(Action::SelectEdge(Some(ri))),
                None => {
                    actions.push(Action::SelectEdge(None));
                    actions.push(Action::Select(hit.map(|h| h.node)));
                }
            }
        }
        if resp.double_clicked() {
            match (hit, edge_rel) {
                (Some(h), _) => actions.push(Action::Toggle(h.node)),
                (None, Some(ri)) if editable => actions.push(Action::EditEdgeLabel(ri)),
                _ => {}
            }
        }
        if resp.secondary_clicked() {
            self.context_edge = edge_rel.filter(|_| editable && !scene.is_roadmap());
            self.context_node = hit.map(|h| h.node);
            if self.context_node.is_some() {
                self.selected = self.context_node;
            }
        }

        // Highlights.
        let neighbours: HashSet<NodeRef> = self
            .selected
            .map(|s| {
                scene
                    .neighbours(s)
                    .into_iter()
                    .map(|e| scene.visible_node(e))
                    .collect()
            })
            .unwrap_or_default();
        let query = self.search.trim().to_lowercase();
        let search: HashSet<usize> = if query.is_empty() {
            HashSet::new()
        } else {
            (0..scene.ents.len())
                .filter(|&e| matches(scene, e, &query))
                .collect()
        };

        let pal = Palette::new(ui.visuals().dark_mode);
        let painter = ui.painter_at(rect);
        let edges = scene.visible_edges();
        let hovered_edge = self.hovered_edge.filter(|&i| i < edges.len());
        let tags = self
            .tag_highlight
            .iter()
            .filter_map(|t| scene.diagram.tag_index(t))
            .collect();
        let reached = self.rule.and_then(|r| scene.rules.reach.get(r));
        let rule = reached.map(|es| es.iter().map(|&e| scene.visible_node(e)).collect()).unwrap_or_default();
        let hl = Highlight {
            selected: self.selected,
            neighbours,
            search,
            rule,
            hovered_edge,
            tags,
            milestone: self.milestone,
            focus_open: self.focus_open,
            selected_edge: self.selected_edge,
            link: match self.drag {
                Some(Drag::Link { from, kind }) => {
                    let start = self.cam.rect_to_screen(rect, scene.entity_rect(from, Which::Shown)).center();
                    pointer.map(|p| (start, p, kind))
                }
                _ => None,
            },
        };
        let late = std::cell::RefCell::new(Vec::new());
        let c = Canvas {
            painter: &painter,
            rect,
            cam: self.cam,
            pal: &pal,
            hl: &hl,
            late: &late,
        };
        c.background();
        c.timeline(scene);
        let order = scene.paint_order();
        for &n in &order {
            if let NodeRef::Group(g) = n
                && scene.grps[g].expanded
            {
                c.group_frame(scene, g);
            }
        }
        let edge_hits = c.edges(scene, &edges);
        for &n in &order {
            match n {
                NodeRef::Group(g) if !scene.grps[g].expanded => c.collapsed_group(scene, g),
                NodeRef::Entity(e) => c.entity(scene, e),
                NodeRef::Group(_) => {}
            }
        }
        c.paint_late();
        c.rubber_line();

        // Hover: edges take precedence over the frame of an expanded group, not over boxes.
        let over_box =
            hit.is_some_and(|h| !matches!(h.node, NodeRef::Group(g) if scene.grps[g].expanded));
        self.hovered_edge = None;
        if let Some(p) = resp.hover_pos()
            && !over_box
            && self.drag.is_none()
        {
            self.hovered_edge = edge_hits
                .iter()
                .map(|h| (h.edge, distance_to_segment(p, h.a, h.b)))
                .filter(|(_, d)| *d < 6.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i);
        }

        // Each hovered item gets its own tooltip id: a tooltip keeps the size it opened with, so
        // sharing one between items would squeeze longer texts into the previous item's width.
        if self.drag.is_none() && resp.hovered() {
            let tip = |id: egui::Id, add: &mut dyn FnMut(&mut egui::Ui)| {
                egui::Tooltip::always_open(
                    ui.ctx().clone(),
                    ui.layer_id(),
                    id,
                    egui::PopupAnchor::Pointer,
                )
                .gap(12.0)
                .show(|ui| add(ui));
            };
            if let Some(i) = self.hovered_edge {
                let edge = &edges[i];
                tip(egui::Id::new(("edge-tip", edge.a, edge.b)), &mut |ui| {
                    for &ri in &edge.rels {
                        relationship_line(ui, scene, ri);
                    }
                });
            } else if let Some(h) = hit {
                tip(egui::Id::new(("node-tip", h.node, h.field)), &mut |ui| {
                    node_tooltip(ui, scene, h.node, h.field)
                });
            }
        }

        let ctx_node = self.context_node;
        let milestones: Vec<String> = match (&scene.diagram.roadmap, editable) {
            (Some(rm), true) => rm.milestones.clone(),
            _ => Vec::new(),
        };
        let ctx_edge = self.context_edge;
        resp.context_menu(|ui| {
            if let Some(n) = ctx_node
                && editable
            {
                if scene.is_roadmap() {
                    plan_menu(ui, n, &milestones, actions);
                } else {
                    er_entity_menu(ui, n, actions);
                }
                ui.separator();
            }
            if let (None, Some(ri)) = (ctx_node, ctx_edge) {
                if ui.button("Edit relationship…").clicked() {
                    actions.push(Action::EditEdgeLabel(ri));
                }
                if ui.button("Delete relationship  (Delete)").clicked() {
                    actions.push(Action::RemoveEdge(ri));
                }
                return;
            }
            context_items(ui, scene, ctx_node, actions)
        });
    }
}

/// ER diagrams: Rename…, Edit description…, Add field…, Delete… for an entity.
fn er_entity_menu(ui: &mut egui::Ui, n: NodeRef, actions: &mut Vec<Action>) {
    let NodeRef::Entity(e) = n else { return };
    for (label, a) in [
        ("Rename…", Action::RenameEntity(e)),
        ("Edit description…", Action::EditDescription(e)),
        ("Add field…", Action::EditField(e, None)),
        ("Delete…", Action::DeleteEntity(e)),
    ] {
        if ui.button(label).clicked() {
            actions.push(a);
        }
    }
}

/// "dependency a → b" / "conflict a — b", for status lines.
fn edge_words(a: &str, b: &str, kind: RelKind) -> String {
    match kind {
        RelKind::Conflict => format!("conflict {a} — {b}"),
        _ => format!("dependency {a} → {b}"),
    }
}

/// Roadmaps: "Will do in ▸", "Won't do", "Undecided" for a ticket or an epic.
fn plan_menu(ui: &mut egui::Ui, n: NodeRef, milestones: &[String], actions: &mut Vec<Action>) {
    ui.menu_button("Will do in", |ui| {
        if milestones.is_empty() {
            ui.label(RichText::new("No milestones yet").weak());
        }
        for (i, m) in milestones.iter().enumerate() {
            if ui.button(m).clicked() {
                actions.push(Action::SetPlan(n, Plan::In(i)));
            }
        }
    });
    if ui.button("Won't do").clicked() {
        actions.push(Action::SetPlan(n, Plan::WontDo));
    }
    if ui.button("Undecided").clicked() {
        actions.push(Action::SetPlan(n, Plan::Undecided));
    }
}

fn context_items(ui: &mut egui::Ui, scene: &Scene, ctx_node: Option<NodeRef>, actions: &mut Vec<Action>) {
    match ctx_node {
            Some(n @ NodeRef::Group(g)) => {
                let open = scene.grps[g].expanded;
                if ui
                    .button(if open {
                        "Collapse group  (Space)"
                    } else {
                        "Expand group  (Space)"
                    })
                    .clicked()
                {
                    actions.push(Action::Toggle(n));
                }
                if ui.button("Toggle fields of all members  (F)").clicked() {
                    actions.push(Action::ToggleFields(n));
                }
                if ui.button("Center  (.)").clicked() {
                    actions.push(Action::Center(n));
                }
            }
            Some(n @ NodeRef::Entity(e)) => {
                let label = if scene.fields_shown(e) {
                    "Hide fields  (Space)"
                } else {
                    "Show fields  (Space)"
                };
                if ui.button(label).clicked() {
                    actions.push(Action::Toggle(n));
                }
                if scene.group_of(e).is_some() && ui.button("Collapse group  (C)").clicked() {
                    actions.push(Action::CollapseParent(n));
                }
                if ui.button("Center  (.)").clicked() {
                    actions.push(Action::Center(n));
                }
            }
            None => {
                if ui.button("Fit all  (0)").clicked() {
                    actions.push(Action::Fit);
                }
                if ui.button("Collapse all groups  (G)").clicked() {
                    actions.push(Action::AllGroups(false));
                }
                if ui.button("Expand all groups  (Shift+G)").clicked() {
                    actions.push(Action::AllGroups(true));
                }
                if ui.button("Re-layout  (L)").clicked() {
                    actions.push(Action::Relayout);
                }
            }
    }
}

impl ErApp {
    fn sidebar(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .id(egui::Id::new(SEARCH_ID))
                .hint_text("Search entities / fields / rules  ( / )")
                .desired_width(f32::INFINITY),
        );
        if self.focus_search {
            self.focus_search = false;
            resp.request_focus();
        }
        let Some(scene) = &self.scene else { return };
        let query = self.search.trim().to_lowercase();
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.search.clear();
        }
        ui.add_space(4.0);

        // Diff mode: the changes get their own resizable, separately scrolling part on top.
        if let Some(d) = &scene.diff {
            let rules = d.rules.iter().chain(&d.lifecycles);
            let rows = d.entities.iter().filter(|e| e.status.differs()).count()
                + d.relationships
                    .iter()
                    .filter(|r| r.status.differs())
                    .count()
                + rules.filter(|r| r.status.differs()).count();
            // The issues of the new version are listed below the changes, under their own title.
            let issues = match scene.findings.len() {
                0 => 0,
                n => n + 1,
            };
            let row_h = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
            let avail = ui.available_height();
            let fit = (rows.max(1) + issues + 1) as f32 * row_h + 12.0;
            // Keyed by the compared pair: a new diff starts at its fitted size.
            egui::Panel::top(egui::Id::new(("changes", self.diff_labels())))
                .resizable(true)
                .frame(egui::Frame::NONE)
                .default_size(fit.min(avail * 0.4))
                .size_range(row_h * 2.0..=(avail * 0.85).max(row_h * 2.0))
                .show(ui, |ui| {
                    ui.label(RichText::new(format!("Changes ({rows})  —  N / Shift+N")).strong());
                    egui::ScrollArea::vertical()
                        .id_salt("changes")
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            changes_list(ui, scene, d, self.selected, self.rule, actions);
                        });
                });
            ui.add_space(4.0);
        }

        // Roadmaps: milestones and issues get their own part on top, like diff changes.
        if let Some(rm) = &scene.diagram.roadmap {
            let rows = rm.milestones.len() + scene.analysis.flags.len() + 5;
            let row_h = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
            let avail = ui.available_height();
            egui::Panel::top("roadmap-panel")
                .resizable(true)
                .frame(egui::Frame::NONE)
                .default_size((rows as f32 * row_h + 12.0).min(avail * 0.45))
                .size_range(row_h * 3.0..=(avail * 0.85).max(row_h * 3.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("roadmap").auto_shrink(false).show(ui, |ui| {
                        roadmap_panel(ui, scene, self.milestone, self.editable(), actions);
                    });
                });
            ui.add_space(4.0);
        }

        // ER diagrams with rules: the issues and the rules get their own part on top, too.
        let ruled = !(scene.diagram.rules.rules.is_empty() && scene.findings.is_empty());
        if ruled && scene.diff.is_none() && !scene.is_roadmap() {
            let rows = scene.diagram.rules.rules.len() + scene.findings.len() + 3;
            let row_h = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
            let avail = ui.available_height();
            egui::Panel::top("rules-panel")
                .resizable(true)
                .frame(egui::Frame::NONE)
                .default_size((rows as f32 * row_h + 12.0).min(avail * 0.35))
                .size_range(row_h * 3.0..=(avail * 0.85).max(row_h * 3.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("rules").auto_shrink(false).show(ui, |ui| {
                        rule_view::rules_panel(ui, scene, self.rule, actions);
                    });
                });
            ui.add_space(4.0);
        }

        egui::ScrollArea::vertical()
            .id_salt("tree")
            .auto_shrink(false)
            .show(ui, |ui| {
                if !query.is_empty() {
                    for (r, rule) in scene.diagram.rules.rules.iter().enumerate() {
                        if scene.rules.matches(r, &query)
                            && ui.selectable_label(self.rule == Some(r), format!("rule  {}", rule.id)).on_hover_text(&rule.text).clicked()
                        {
                            actions.push(Action::SelectRule(Some(r)));
                        }
                    }
                    let hits: Vec<usize> = (0..scene.ents.len())
                        .filter(|&e| matches(scene, e, &query))
                        .collect();
                    if enter && let Some(&e) = hits.first() {
                        actions.push(Action::Reveal(e));
                    }
                    ui.label(
                        RichText::new(format!("{} matches — Enter jumps to the first", hits.len()))
                            .weak(),
                    );
                    for e in hits {
                        let group = scene
                            .group_of(e)
                            .map(|g| scene.grouping.groups[g].name.as_str())
                            .unwrap_or("—");
                        let sel = self.selected == Some(NodeRef::Entity(e));
                        let r = ui.selectable_label(
                            sel,
                            format!("{}   ", scene.diagram.entities[e].display_name()),
                        );
                        let r = r.on_hover_text(format!("group: {group}"));
                        if r.clicked() {
                            actions.push(Action::Reveal(e));
                        }
                    }
                    return;
                }
                for (g, group) in scene.grouping.groups.iter().enumerate() {
                    let open = scene.grps[g].expanded;
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(if open { "⏷" } else { "⏵" })
                            .on_hover_text("Expand / collapse on canvas")
                            .clicked()
                        {
                            actions.push(Action::Toggle(NodeRef::Group(g)));
                        }
                        let sel = self.selected == Some(NodeRef::Group(g));
                        let text =
                            RichText::new(format!("{}  ({})", group.name, group.members.len()))
                                .color(
                                    Palette::new(ui.visuals().dark_mode).group(scene.grps[g].hue),
                                )
                                .strong();
                        if ui.selectable_label(sel, text).clicked() {
                            actions.push(Action::Center(NodeRef::Group(g)));
                        }
                    });
                    if open {
                        ui.indent(("members", g), |ui| {
                            for &e in &group.members {
                                entity_row(ui, scene, e, self.selected, actions);
                            }
                        });
                    }
                }
                let loose: Vec<usize> = (0..scene.ents.len())
                    .filter(|&e| scene.group_of(e).is_none())
                    .collect();
                if !loose.is_empty() {
                    if !scene.grouping.groups.is_empty() {
                        ui.separator();
                        ui.label(RichText::new("Ungrouped").weak());
                    }
                    for e in loose {
                        entity_row(ui, scene, e, self.selected, actions);
                    }
                }
            });
    }

    /// Every tag with its entity count. Click: highlight; double-click: expand only its groups.
    fn tags_panel(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(scene) = &self.scene else { return };
        ui.add_space(4.0);
        ui.label(RichText::new("Tags").strong());
        ui.horizontal_wrapped(|ui| {
            for (t, tag) in scene.diagram.tags.iter().enumerate() {
                let n = scene.diagram.entities.iter().filter(|e| e.tags.contains(tag)).count();
                let on = self.tag_highlight.contains(tag);
                let r = ui.add(tag_chip(ui, t, &format!("{tag}  {n}"), on)).on_hover_text(
                    "click: highlight on the canvas\ndouble-click: expand only the groups with this tag",
                );
                if r.clicked() {
                    actions.push(Action::ToggleTag(t));
                }
                if r.double_clicked() {
                    actions.push(Action::FocusTag(t));
                }
            }
        });
        ui.add_space(4.0);
    }

    fn details(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let (Some(scene), Some(sel)) = (&self.scene, self.selected) else {
            ui.label(
                RichText::new("Select an entity or group to see its fields and relationships.")
                    .weak(),
            );
            if let Some(scene) = &self.scene {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| match self.rule {
                    Some(r) if r < scene.rules.reach.len() => rule_view::selected_rule(ui, scene, r, actions),
                    _ => rule_view::model_rules(ui, scene, self.rule_kind, actions),
                });
            }
            return;
        };
        let er_edit = self.editable() && !scene.is_roadmap();
        let tab = self.details_tab;
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| match sel {
                NodeRef::Entity(e) => {
                    let ent = &scene.diagram.entities[e];
                    ui.horizontal(|ui| {
                        ui.heading(status_text(ui, ent.display_name(), scene.entity_status(e)));
                        if er_edit && ui.small_button("Aa").on_hover_text("Rename").clicked() {
                            actions.push(Action::RenameEntity(e));
                        }
                    });
                    if let Some(d) = &scene.diff {
                        let ed = &d.entities[e];
                        match ed.status {
                            Status::Same => {}
                            Status::Added => {
                                ui.label(status_text(ui, "added", Status::Added));
                            }
                            Status::Removed => {
                                ui.label(status_text(ui, "removed", Status::Removed));
                            }
                            Status::Changed => {
                                for n in &ed.notes {
                                    ui.label(status_text(ui, n.as_str(), Status::Changed));
                                }
                            }
                        }
                    }
                    if ent.label.is_some() {
                        ui.label(RichText::new(format!("id: {}", ent.id)).weak());
                    }
                    if !ent.tags.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for tag in &ent.tags {
                                let Some(t) = scene.diagram.tag_index(tag) else {
                                    continue;
                                };
                                if ui
                                    .add(tag_chip(ui, t, tag, self.tag_highlight.contains(tag)))
                                    .clicked()
                                {
                                    actions.push(Action::ToggleTag(t));
                                }
                            }
                        });
                    }
                    if let Some(d) = &ent.description {
                        ui.add_space(4.0);
                        ui.label(description_job(ui, d, ui.available_width()));
                        ui.add_space(4.0);
                    }
                    if er_edit {
                        let label = if ent.description.is_some() || !ent.tags.is_empty() {
                            "Aa  Edit description"
                        } else {
                            "+ Add description"
                        };
                        if ui.small_button(label).clicked() {
                            actions.push(Action::EditDescription(e));
                        }
                    }
                    if scene.is_roadmap() {
                        return ticket_details(ui, scene, e, self.editable(), actions);
                    }
                    if let Some(g) = scene.group_of(e)
                        && ui
                            .link(format!("group: {}", scene.grouping.groups[g].name))
                            .clicked()
                    {
                        actions.push(Action::Center(NodeRef::Group(g)));
                    }
                    ui.horizontal(|ui| {
                        let label = if scene.fields_shown(e) {
                            "Hide fields on canvas"
                        } else {
                            "Show fields on canvas"
                        };
                        if ui.button(label).clicked() {
                            actions.push(Action::Toggle(sel));
                        }
                    });
                    // A model with business rules shows one part at a time, on tabs: rules are texts
                    // to read, and there may be many. Without rules the panel is as it always was,
                    // the fields and below them the relationships.
                    let rels: Vec<usize> = scene.diagram.relationships_of(e).collect();
                    let rules = &scene.diagram.rules;
                    let ruled = !(rules.rules.is_empty() && rules.lifecycles.is_empty());
                    if ruled {
                        let lifecycles = rules.lifecycles.iter().filter(|l| l.entity == ent.id).count();
                        let counts = [ent.attributes.len(), scene.rules.of_entity[e].len() + lifecycles, rels.len()];
                        if let Some(tab) = tab_bar(ui, tab, counts, tab_marks(scene, e, ui.visuals())) {
                            actions.push(Action::DetailsTab(tab));
                        }
                    }
                    let shown = |part: Tab| !ruled || part == tab;
                    if shown(Tab::Fields) {
                        if ruled {
                            ui.add_space(6.0);
                        } else {
                            ui.separator();
                            ui.label(RichText::new(format!("Fields ({})", ent.attributes.len())).strong());
                        }
                        let attr_diffs = scene.diff.as_ref().map(|d| &d.entities[e].attrs);
                        let n_fields = ent.attributes.len();
                        egui::Grid::new("fields")
                            .striped(true)
                            .num_columns(if er_edit { 4 } else { 3 })
                            .show(ui, |ui| {
                                for (i, a) in ent.attributes.iter().enumerate() {
                                    let ad = attr_diffs.map(|d| &d[i]);
                                    let st = ad.map_or(Status::Same, |d| d.status);
                                    ui.label(
                                        RichText::new(diff::keys_text(a, ad))
                                            .monospace()
                                            .color(ui.visuals().warn_fg_color),
                                    );
                                    // After the name: the mark of a field that business rules name.
                                    let name = ui
                                        .horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            let name = ui.label(status_text(ui, a.name.as_str(), st).monospace());
                                            let rules = rule_ids(scene, e, i);
                                            if !rules.is_empty() {
                                                // The rules are on a tab of their own: the mark leads there.
                                                let violet = Palette::new(ui.visuals().dark_mode).rule;
                                                let mark = egui::Label::new(RichText::new(RULE_MARK).color(violet)).selectable(false).sense(Sense::click());
                                                let mark = ui.add(mark).on_hover_text(format!("named by {rules}\nclick: show the rules"));
                                                if mark.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                                    actions.push(Action::DetailsTab(Tab::Rules));
                                                }
                                            }
                                            name
                                        })
                                        .inner;
                                    if let Some(c) = &a.comment {
                                        match ad
                                            .and_then(|d| d.old.as_ref())
                                            .and_then(|o| o.comment.as_ref())
                                            .filter(|o| *o != c)
                                        {
                                            Some(old) => name.on_hover_text(format!("{old}\n→ {c}")),
                                            None => name.on_hover_text(c),
                                        };
                                    }
                                    ui.label(RichText::new(diff::type_text(a, ad)).monospace().weak());
                                    if er_edit {
                                        ui.horizontal(|ui| {
                                            if self.er.shared.contains(&(ent.id.clone(), i)) {
                                                ui.label(RichText::new("—").weak()).on_hover_text(
                                                    "Written on one line with its block's braces; edit it in the file",
                                                );
                                                return;
                                            }
                                            // Disabled rather than hidden, so the buttons line up.
                                            if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text("Move up").clicked() {
                                                actions.push(Action::MoveField(e, i, true));
                                            }
                                            if ui.add_enabled(i + 1 < n_fields, egui::Button::new("↓").small()).on_hover_text("Move down").clicked() {
                                                actions.push(Action::MoveField(e, i, false));
                                            }
                                            if ui.small_button("Aa").on_hover_text("Edit").clicked() {
                                                actions.push(Action::EditField(e, Some(i)));
                                            }
                                            if ui.small_button("×").on_hover_text("Delete").clicked() {
                                                actions.push(Action::DeleteField(e, i));
                                            }
                                        });
                                    }
                                    ui.end_row();
                                }
                            });
                        if er_edit && ui.small_button("+ Add field").clicked() {
                            actions.push(Action::EditField(e, None));
                        }
                    }
                    if ruled && tab == Tab::Rules {
                        rule_view::lifecycles(ui, scene, e);
                        rule_view::entity_rules(ui, scene, e, self.rule_kind, actions);
                    }
                    if shown(Tab::Relationships) {
                        if ruled {
                            ui.add_space(6.0);
                        } else {
                            ui.separator();
                            ui.label(RichText::new(format!("Relationships ({})", rels.len())).strong());
                        }
                        for ri in rels {
                            let r = &scene.diagram.relationships[ri];
                            let (other, mine, theirs) = if r.a == e {
                                (r.b, r.card_a, r.card_b)
                            } else {
                                (r.a, r.card_b, r.card_a)
                            };
                            let st = scene.rel_status(ri);
                            ui.horizontal_wrapped(|ui| {
                                if st.differs() {
                                    ui.label(status_text(ui, st.sign(), st).strong());
                                }
                                ui.label(
                                    RichText::new(format!("{} → {}", mine.short(), theirs.short()))
                                        .monospace()
                                        .weak(),
                                );
                                if ui
                                    .link(scene.diagram.entities[other].display_name())
                                    .clicked()
                                {
                                    actions.push(Action::Reveal(other));
                                }
                                if !r.label.is_empty() {
                                    ui.label(RichText::new(&r.label).italics());
                                }
                                if er_edit {
                                    if ui.small_button("Aa").on_hover_text("Edit").clicked() {
                                        actions.push(Action::EditEdgeLabel(ri));
                                    }
                                    if ui.small_button("×").on_hover_text("Delete").clicked() {
                                        actions.push(Action::RemoveEdge(ri));
                                    }
                                }
                            });
                        }
                        if er_edit {
                            ui.label(RichText::new("Shift-drag from this entity to another to add a relationship.").weak().small());
                        }
                    }
                    // Deleting comes last: below the relationships, or, with tabs, below the fields.
                    if er_edit && shown(Tab::Fields) {
                        ui.separator();
                        if ui.button("Delete entity…").clicked() {
                            actions.push(Action::DeleteEntity(e));
                        }
                    }
                }
                NodeRef::Group(g) => {
                    let group = &scene.grouping.groups[g];
                    ui.heading(&group.name);
                    if let Some(risks) = scene.diagram.roadmap.as_ref().and_then(|rm| rm.epic_risks.get(&group.name)) {
                        ui.label(RichText::new("Risks").strong());
                        for r in risks {
                            ui.label(format!("•  {r}"));
                        }
                        ui.separator();
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .button(if scene.grps[g].expanded {
                                "Collapse"
                            } else {
                                "Expand"
                            })
                            .clicked()
                        {
                            actions.push(Action::Toggle(sel));
                        }
                        if ui.button("Toggle all fields").clicked() {
                            actions.push(Action::ToggleFields(sel));
                        }
                    });
                    ui.separator();
                    ui.label(RichText::new(format!("Members ({})", group.members.len())).strong());
                    for &e in &group.members {
                        if ui.link(scene.diagram.entities[e].display_name()).clicked() {
                            actions.push(Action::Reveal(e));
                        }
                    }
                    ui.separator();
                    let outside = scene.neighbours(sel);
                    ui.label(
                        RichText::new(format!("Related outside the group ({})", outside.len()))
                            .strong(),
                    );
                    for e in outside {
                        ui.horizontal(|ui| {
                            if ui.link(scene.diagram.entities[e].display_name()).clicked() {
                                actions.push(Action::Reveal(e));
                            }
                            if let Some(og) = scene.group_of(e) {
                                ui.label(
                                    RichText::new(format!("in {}", scene.grouping.groups[og].name))
                                        .weak(),
                                );
                            }
                        });
                    }
                }
            });
    }

    fn menu(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Open…  (⌘O)").clicked() {
                    actions.push(Action::Open);
                }
                if ui.button("Paste diagram…").clicked() {
                    actions.push(Action::Paste);
                }
                if self.has_file() && ui.button("Reload  (⌘R)").clicked() {
                    actions.push(Action::Reload);
                }
                if ui.button("Load example").clicked() {
                    actions.push(Action::LoadExample);
                }
                if ui.button("Load roadmap example").clicked() {
                    actions.push(Action::LoadRoadmapExample);
                }
            });
            let roadmap = self.is_roadmap();
            if self.editable() {
                ui.menu_button("Edit", |ui| {
                    let (can_undo, can_redo) = (!self.editor.undo.is_empty(), !self.editor.redo.is_empty());
                    let mut items = vec![
                        ("Undo  (⌘Z / Ctrl+Z)", can_undo, Action::Undo),
                        ("Redo  (⌘⇧Z / Ctrl+Y)", can_redo, Action::Redo),
                        ("Save as…  (⌘S / Ctrl+S)", true, Action::SaveAs),
                    ];
                    if !roadmap {
                        items.push(("Add entity…", true, Action::AddEntity));
                    }
                    for (label, enabled, a) in items {
                        if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                            actions.push(a);
                        }
                    }
                });
            }
            if !roadmap { ui.menu_button("Compare", |ui| {
                let has_file = self.source.is_some();
                let has_git = self.git.is_some();
                let in_diff = self.in_diff();
                for (label, enabled, a) in [
                    ("Compare with HEAD", has_git, Action::CompareHead),
                    ("Compare with commit…", has_git, Action::PickCommit),
                    ("Compare with file…", has_file, Action::CompareFile),
                    ("Next change  (N)", in_diff, Action::NextChange(true)),
                    (
                        "Previous change  (Shift+N)",
                        in_diff,
                        Action::NextChange(false),
                    ),
                    ("Exit diff", in_diff, Action::ExitDiff),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        actions.push(a);
                    }
                }
            }); }
            ui.menu_button("View", |ui| {
                if ui.button("Command palette  (⌘K / Ctrl+K)").clicked() {
                    self.palette = Some(CommandPalette::new());
                    self.palette_mode = PaletteMode::Commands;
                    ui.close();
                }
                let mut fields = self.scene.as_ref().is_none_or(|s| s.fields_visible);
                if ui.checkbox(&mut fields, "Show fields  (Shift+F)").clicked() {
                    actions.push(Action::ToggleFieldsVisible);
                }
                if roadmap {
                    let mut focus = self.focus_open;
                    if ui.checkbox(&mut focus, "Focus: open tickets  (O)").clicked() {
                        actions.push(Action::ToggleFocusOpen);
                    }
                }
                let mut hidden = self.panels_hidden;
                if ui.checkbox(&mut hidden, "Hide panels  (P)").clicked() {
                    actions.push(Action::TogglePanels);
                }
                ui.separator();
                for (label, a) in [
                    ("Fit all  (0)", Action::Fit),
                    ("Collapse all groups  (G)", Action::AllGroups(false)),
                    ("Expand all groups  (Shift+G)", Action::AllGroups(true)),
                    ("Show all fields", Action::AllFields(true)),
                    ("Hide all fields", Action::AllFields(false)),
                    ("Re-layout  (L)", Action::Relayout),
                ] {
                    if ui.button(label).clicked() {
                        actions.push(a);
                    }
                }
            });
            ui.menu_button("Descriptions", |ui| {
                let has = self.scene.as_ref().is_some_and(Scene::has_descriptions);
                let mut on = self.desc_toggle;
                let r = ui.add_enabled(
                    has,
                    egui::Checkbox::new(&mut on, "Show descriptions in boxes  (D)"),
                );
                if r.clicked() {
                    actions.push(Action::ToggleDescriptions);
                }
                ui.label(
                    RichText::new(if has {
                        "Hidden automatically when zoomed out."
                    } else {
                        "Add `%% describe ENTITY: text` lines to the file."
                    })
                    .weak(),
                );
            });
            if !roadmap { ui.menu_button("Grouping", |ui| {
                let current = self.scene.as_ref().map(|s| s.mode);
                for m in GroupingMode::ALL {
                    if ui.radio(current == Some(m), m.label()).clicked() {
                        actions.push(Action::Mode(m));
                    }
                }
            }); }
            ui.menu_button("Help", |ui| {
                for (label, a) in [
                    ("Keyboard shortcuts  (?)", Action::ShowHelp),
                    ("About ER Nuance…", Action::ShowAbout),
                    ("GitHub repository", Action::OpenGithub),
                ] {
                    if ui.button(label).clicked() {
                        actions.push(a);
                    }
                }
            });
        });
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(&self.status);
            if let Some(scene) = &self.scene
                && !(scene.diagram.warnings.is_empty() && scene.findings.is_empty())
            {
                // Diff mode: warnings say which version they are about, and so do the findings.
                let version = if scene.diff.is_some() { "new: " } else { "" };
                let findings = scene.findings.iter().map(|f| format!("{version}{}", f.text()));
                let all: Vec<String> = scene.diagram.warnings.iter().cloned().chain(findings).collect();
                ui.label(RichText::new("⚠").color(ui.visuals().warn_fg_color))
                    .on_hover_text(all.join("\n"));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(format!("{:.0}%", self.cam.zoom * 100.0));
                if self.desc_toggle && self.scene.as_ref().is_some_and(|s| !s.show_descriptions) {
                    ui.label(
                        RichText::new("descriptions hidden at this zoom")
                            .color(ui.visuals().warn_fg_color),
                    );
                }
                ui.label(
                    RichText::new("scroll: pan · pinch / ⌘-scroll: zoom · ? shortcuts").weak(),
                );
            });
        });
    }

    fn welcome(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("ER Nuance");
            ui.label("Open a Mermaid erDiagram (.mmd, or Markdown with ```mermaid blocks), or drop a file here.");
            ui.add_space(12.0);
            if ui.button("Open file…").clicked() {
                actions.push(Action::Open);
            }
            if ui.button("Paste diagram…").clicked() {
                actions.push(Action::Paste);
            }
            if ui.button("Load example").clicked() {
                actions.push(Action::LoadExample);
            }
            if ui.button("Load roadmap example").clicked() {
                actions.push(Action::LoadRoadmapExample);
            }
            if WEB {
                ui.add_space(8.0);
                ui.label(RichText::new("Files are read in your browser and never uploaded.").weak());
            }
            if !self.status.is_empty() {
                ui.add_space(12.0);
                ui.colored_label(ui.visuals().warn_fg_color, &self.status);
            }
        });
    }
}

impl eframe::App for ErApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let dt = ctx.input(|i| i.stable_dt).min(0.1);

        if let Some(src) = self.pending.take() {
            self.load(&ctx, src);
        }
        for file in ctx.input(|i| i.raw.dropped_files.clone()) {
            self.picker.dropped(&file, &ctx);
        }
        for picked in self.picker.take() {
            self.handle_picked(&ctx, picked);
        }
        if self.saved.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.unsaved = false;
            self.status = "Saved (downloaded)".to_owned();
            self.show_title(&ctx);
        }
        self.poll_file(&ctx, now);

        if let Some(scene) = &mut self.scene {
            let zoom = self.cam.zoom;
            let show = self.desc_toggle
                && if scene.show_descriptions {
                    zoom >= DESC_ZOOM_OFF
                } else {
                    zoom >= DESC_ZOOM_ON
                };
            scene.set_descriptions(show);
        }

        let mut actions = Vec::new();
        self.keyboard(&ctx, &mut actions);

        #[cfg(target_os = "macos")]
        self.native_menu_actions(&mut actions);
        if !self.has_native_menu() {
            egui::Panel::top("menu").show(ui, |ui| self.menu(ui, &mut actions));
        }
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.scene.is_some() && !self.panels_hidden {
            egui::Panel::left("tree")
                .default_size(250.0)
                .show(ui, |ui| {
                    if self
                        .scene
                        .as_ref()
                        .is_some_and(|s| !s.diagram.tags.is_empty())
                    {
                        egui::Panel::bottom("tags")
                            .show(ui, |ui| self.tags_panel(ui, &mut actions));
                    }
                    self.sidebar(ui, &mut actions);
                });
            // Rules are texts to read: a model that has some starts with a wider panel.
            let rules = self.scene.as_ref().map(|s| &s.diagram.rules);
            let ruled = rules.is_some_and(|r| !(r.rules.is_empty() && r.lifecycles.is_empty()));
            let (id, width) = if ruled { ("details-rules", 340.0) } else { ("details", 290.0) };
            egui::Panel::right(id)
                .default_size(width)
                .show(ui, |ui| self.details(ui, &mut actions));
        }
        // The canvas paints its own background; the welcome screen needs the panel's.
        let frame = if self.scene.is_some() {
            egui::Frame::NONE
        } else {
            egui::Frame::central_panel(ui.style())
        };
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if self.scene.is_some() {
                self.canvas_ui(ui, &mut actions, now);
            } else {
                self.welcome(ui, &mut actions);
            }
        });

        if let Some(mut palette) = self.palette.take() {
            let items = self.palette_items();
            let out = palette.show(&ctx, &items);
            actions.extend(out.run);
            if out.close {
                self.palette_mode = PaletteMode::Commands;
            } else {
                self.palette = Some(palette);
            }
        }

        for a in actions {
            self.apply(&ctx, a, now);
        }
        #[cfg(target_os = "macos")]
        self.sync_native_menu();

        if let Some(text) = &mut self.paste {
            let mut open = true;
            let mut go = false;
            egui::Window::new("Paste diagram")
                .open(&mut open)
                .default_size([520.0, 420.0])
                .show(&ctx, |ui| {
                    ui.label("Paste a Mermaid erDiagram (or Markdown with ```mermaid blocks):");
                    egui::ScrollArea::vertical()
                        .max_height(320.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(text)
                                    .code_editor()
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(14),
                            );
                        });
                    go = ui.button("Open").clicked();
                });
            if go {
                self.apply(&ctx, Action::OpenPasted, now);
            } else if !open {
                self.paste = None;
            }
        }

        self.milestone_windows(&ctx, now);
        self.er_windows(&ctx);

        if self.show_help {
            let mut open = true;
            egui::Window::new("Shortcuts")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(&ctx, help_ui);
            self.show_help = open;
        }
        if self.show_about {
            let mut open = true;
            egui::Window::new("About ER Nuance")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(&ctx, about_ui);
            self.show_about = open;
        }

        let mut moving = self.scene.as_mut().is_some_and(|s| s.animate(dt));
        moving |= self.animate_camera(dt);
        if moving {
            ctx.request_repaint();
        }
        self.save_if_due(now);
        if self.dirty_at.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(1100));
        }
        if !self.watched.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
    }
}

/// Entities to visit with N / Shift+N: changed entities, and one end of each changed
/// relationship between unchanged entities, in list order.
fn change_targets(scene: &Scene) -> Vec<usize> {
    if scene.is_roadmap() {
        // Roadmaps: the tickets with issues — the dependent of a dependency, the first end of a conflict.
        let mut v: Vec<usize> = Vec::new();
        for f in &scene.analysis.flags {
            let r = &scene.diagram.relationships[f.rel];
            let e = if r.kind == crate::model::RelKind::Dependency { r.b } else { r.a };
            if !v.contains(&e) {
                v.push(e);
            }
        }
        return v;
    }
    let Some(d) = &scene.diff else {
        // A plain ER diagram: the entities its rule issues are about.
        let mut v: Vec<usize> = Vec::new();
        for f in &scene.findings {
            if let Some(e) = f.entity.as_deref().and_then(|id| scene.diagram.entity_index(id))
                && !v.contains(&e)
            {
                v.push(e);
            }
        }
        return v;
    };
    let mut v: Vec<usize> = (0..d.entities.len())
        .filter(|&e| d.entities[e].status.differs())
        .collect();
    for (ri, rd) in d.relationships.iter().enumerate() {
        let r = &scene.diagram.relationships[ri];
        if rd.status.differs() && !v.contains(&r.a) && !v.contains(&r.b) {
            v.push(r.a);
        }
    }
    v
}

fn status_text(ui: &egui::Ui, text: impl Into<String>, s: Status) -> RichText {
    let t = RichText::new(text.into());
    match Palette::new(ui.visuals().dark_mode).status(s) {
        Some(c) if s == Status::Removed => t.color(c).strikethrough(),
        Some(c) => t.color(c),
        None => t,
    }
}

fn matches(scene: &Scene, e: usize, query: &str) -> bool {
    let ent = &scene.diagram.entities[e];
    ent.display_name().to_lowercase().contains(query)
        || ent.id.to_lowercase().contains(query)
        || ent
            .attributes
            .iter()
            .any(|a| a.name.to_lowercase().contains(query))
        || ent
            .tags
            .iter()
            .any(|t| format!("#{}", t.to_lowercase()).contains(query))
        || scene.rules.of_entity[e].iter().any(|(r, _)| scene.rules.matches(*r, query))
}

/// Diff mode: every change, entities first; clicking one reveals it.
/// Roadmaps: milestones (click to select; lights what is planned up to it), then issues.
/// Roadmaps: a ticket's plan, ratings, risks and links.
fn ticket_details(ui: &mut egui::Ui, scene: &Scene, e: usize, editable: bool, actions: &mut Vec<Action>) {
    use crate::model::RelKind;
    use crate::roadmap::Plan;
    let Some(rm) = &scene.diagram.roadmap else { return };
    let t = &rm.tickets[e];
    let plan = match t.plan {
        Plan::Undecided => "undecided".to_owned(),
        Plan::In(m) => format!("will do in {}", rm.milestones[m]),
        Plan::WontDo => "won't do".to_owned(),
    };
    if editable {
        ui.label(t.ty.name());
        ui.horizontal_wrapped(|ui| {
            let mut choice = |ui: &mut egui::Ui, p: Plan, text: &str| {
                if ui.selectable_label(t.plan == p, text).clicked() && t.plan != p {
                    actions.push(Action::SetPlan(NodeRef::Entity(e), p));
                }
            };
            choice(ui, Plan::Undecided, "Undecided");
            for (i, m) in rm.milestones.iter().enumerate() {
                choice(ui, Plan::In(i), m);
            }
            choice(ui, Plan::WontDo, "Won't do");
        });
    } else {
        ui.label(format!("{} · {plan}", t.ty.name()));
    }
    if let Some(cause) = scene.analysis.muted.get(e).copied().flatten()
        && cause != e
    {
        ui.label(RichText::new(format!("muted: needs {}, which won't be done", scene.diagram.entities[cause].display_name())).color(ui.visuals().warn_fg_color));
    }
    if let Some(g) = scene.group_of(e)
        && ui.link(format!("epic: {}", scene.grouping.groups[g].name)).clicked()
    {
        actions.push(Action::Center(NodeRef::Group(g)));
    }
    ui.separator();
    egui::Grid::new("ratings").num_columns(2).show(ui, |ui| {
        let word = |r: crate::roadmap::Rating, low: &str, high: &str| match r {
            crate::roadmap::Rating::Unknown => "unknown".to_owned(),
            crate::roadmap::Rating::Low => low.to_owned(),
            crate::roadmap::Rating::High => high.to_owned(),
        };
        use crate::roadmap::{Rating, RatingKind};
        for (label, kind, r, low, high) in [
            ("Value for customer", RatingKind::Value, t.value, "low", "high"),
            ("Build complexity", RatingKind::Complexity, t.complexity, "low", "high"),
            ("Technical debt", RatingKind::Debt, t.debt, "lower", "higher"),
        ] {
            ui.label(label);
            if editable {
                ui.horizontal(|ui| {
                    for (choice, text) in [(Rating::Unknown, "?"), (Rating::Low, low), (Rating::High, high)] {
                        let resp = ui.selectable_label(r == choice, text);
                        let resp = if choice == Rating::Unknown { resp.on_hover_text("unknown") } else { resp };
                        if resp.clicked() && r != choice {
                            actions.push(Action::SetRating(e, kind, choice));
                        }
                    }
                });
            } else {
                ui.label(format!("{}  {}", r.mark(), word(r, low, high)));
            }
            ui.end_row();
        }
    });
    if !t.risks.is_empty() {
        ui.separator();
        ui.label(RichText::new("Risks").strong());
        for r in &t.risks {
            ui.label(format!("•  {r}"));
        }
    }
    ui.separator();
    let name = |i: usize| scene.diagram.entities[i].display_name();
    let mut section = |ui: &mut egui::Ui, title: &str, others: Vec<(usize, &str)>| {
        if others.is_empty() {
            return;
        }
        ui.label(RichText::new(title).strong());
        for (o, label) in others {
            ui.horizontal_wrapped(|ui| {
                if ui.link(name(o)).clicked() {
                    actions.push(Action::Reveal(o));
                }
                if !label.is_empty() {
                    ui.label(RichText::new(label).italics().weak());
                }
            });
        }
    };
    let rels = &scene.diagram.relationships;
    section(ui, "Depends on", rels.iter().filter(|r| r.kind == RelKind::Dependency && r.b == e).map(|r| (r.a, r.label.as_str())).collect());
    section(ui, "Needed by", rels.iter().filter(|r| r.kind == RelKind::Dependency && r.a == e).map(|r| (r.b, r.label.as_str())).collect());
    section(
        ui,
        "Conflicts with",
        rels.iter()
            .filter(|r| r.kind == RelKind::Conflict && (r.a == e || r.b == e))
            .map(|r| (if r.a == e { r.b } else { r.a }, r.label.as_str()))
            .collect(),
    );
}

fn roadmap_panel(ui: &mut egui::Ui, scene: &Scene, selected: Option<usize>, editable: bool, actions: &mut Vec<Action>) {
    use crate::roadmap::{FlagKind, Plan};
    let Some(rm) = &scene.diagram.roadmap else { return };
    let count = |p: &dyn Fn(Plan) -> bool| rm.tickets.iter().filter(|t| p(t.plan)).count();
    ui.label(RichText::new("Milestones").strong());
    for (i, m) in rm.milestones.iter().enumerate() {
        let n = count(&|p| p == Plan::In(i));
        let on = selected == Some(i);
        let text = format!("{}  {m}   {n}", if on { "●" } else { "○" });
        ui.horizontal(|ui| {
            let hint = if editable { "lights everything planned up to and including it · double-click to rename" } else { "lights everything planned up to and including it" };
            let resp = ui.selectable_label(on, text).on_hover_text(hint);
            if resp.clicked() {
                actions.push(Action::SelectMilestone(if on { None } else { Some(i) }));
            }
            if !editable {
                return;
            }
            if resp.double_clicked() {
                actions.push(Action::MilestoneEdit(Some(i)));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let last = i + 1 == rm.milestones.len();
                if ui.small_button("×").on_hover_text("remove").clicked() {
                    actions.push(Action::RemoveMilestone(i));
                }
                if ui.add_enabled(!last, egui::Button::new("↓").small()).on_hover_text("later").clicked() {
                    actions.push(Action::MoveMilestone(i, false));
                }
                if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text("earlier").clicked() {
                    actions.push(Action::MoveMilestone(i, true));
                }
                if ui.small_button("Aa").on_hover_text("rename").clicked() {
                    actions.push(Action::MilestoneEdit(Some(i)));
                }
            });
        });
    }
    if rm.milestones.is_empty() && !editable {
        ui.label(RichText::new("No milestones yet (`%% milestone v1.0` lines).").weak());
    }
    if editable && ui.small_button("+ Add milestone").clicked() {
        actions.push(Action::MilestoneEdit(None));
    }
    ui.label(RichText::new(format!("Unplanned {}  ·  Won't do {}", count(&|p| p == Plan::Undecided), count(&|p| p == Plan::WontDo))).weak());
    ui.add_space(4.0);
    let flags = &scene.analysis.flags;
    ui.label(RichText::new(format!("Issues ({})  —  N / Shift+N", flags.len())).strong());
    if flags.is_empty() {
        ui.label(RichText::new("No issues.").weak());
    }
    let pal = Palette::new(ui.visuals().dark_mode);
    for f in flags {
        let r = &scene.diagram.relationships[f.rel];
        let name = |e: usize| scene.diagram.entities[e].display_name();
        let (text, color, target) = match f.kind {
            FlagKind::NeedsLater => (format!("{} needs later work: {}", name(r.b), name(r.a)), pal.removed, r.b),
            FlagKind::NeedsUndecided => (format!("{} needs undecided {}", name(r.b), name(r.a)), pal.changed, r.b),
            FlagKind::ConflictBothPlanned => (format!("conflict, both planned: {} / {}", name(r.a), name(r.b)), pal.removed, r.a),
        };
        if ui.selectable_label(false, RichText::new(text).color(color)).clicked() {
            actions.push(Action::Reveal(target));
        }
    }
}

fn changes_list(
    ui: &mut egui::Ui,
    scene: &Scene,
    d: &DiffMarks,
    selected: Option<NodeRef>,
    rule: Option<usize>,
    actions: &mut Vec<Action>,
) {
    let ents: Vec<usize> = (0..d.entities.len())
        .filter(|&e| d.entities[e].status.differs())
        .collect();
    let rels: Vec<usize> = (0..d.relationships.len())
        .filter(|&r| d.relationships[r].status.differs())
        .collect();
    if d.is_identical() {
        ui.label(RichText::new("No differences.").weak());
    }
    for e in ents {
        let st = d.entities[e].status;
        let text = status_text(
            ui,
            format!("{} {}", st.sign(), scene.diagram.entities[e].display_name()),
            st,
        );
        let mut r = ui.selectable_label(selected == Some(NodeRef::Entity(e)), text);
        if !d.entities[e].notes.is_empty() {
            r = r.on_hover_text(d.entities[e].notes.join("\n"));
        }
        if r.clicked() {
            actions.push(Action::Reveal(e));
        }
    }
    for ri in rels {
        let rel = &scene.diagram.relationships[ri];
        let st = d.relationships[ri].status;
        let name = |e: usize| scene.diagram.entities[e].display_name();
        let text = status_text(
            ui,
            format!(
                "{} {} — {} — {}",
                st.sign(),
                name(rel.a),
                rel.label,
                name(rel.b)
            ),
            st,
        );
        let mut r = ui.selectable_label(false, text);
        if let Some(n) = &d.relationships[ri].note {
            r = r.on_hover_text(n);
        }
        if r.clicked() {
            actions.push(Action::Reveal(rel.a));
        }
    }
    rule_view::changes(ui, scene, d, rule, actions);
    if !scene.findings.is_empty() {
        ui.add_space(4.0);
        let title = format!("Issues in the new version ({})", scene.findings.len());
        ui.label(RichText::new(title).strong());
        rule_view::issues(ui, scene, actions);
    }
}

/// A rounded button in a color: outlined, or filled when `on`. Tags look like this, and so does
/// what filters a list.
fn chip(ui: &egui::Ui, c: Color32, text: RichText, on: bool) -> egui::Button<'static> {
    let (fill, fg) = if on {
        (c, Palette::new(ui.visuals().dark_mode).tag_text_on_fill())
    } else {
        (Color32::TRANSPARENT, c)
    };
    egui::Button::new(text.color(fg))
        .fill(fill)
        .stroke(egui::Stroke::new(1.2, c))
        .corner_radius(8)
}

/// A tag as a chip in its color.
fn tag_chip(ui: &egui::Ui, t: usize, text: &str, on: bool) -> egui::Button<'static> {
    let c = Palette::new(ui.visuals().dark_mode).tag(t);
    chip(ui, c, RichText::new(text.to_owned()).small(), on)
}

/// The tabs of the details panel of an entity, each with how many it holds. A dot in the color of
/// `marks` says that a part wants a look: it differs (in a comparison), or its rules have an
/// issue. Returns the tab that was clicked.
fn tab_bar(ui: &mut egui::Ui, shown: Tab, counts: [usize; 3], marks: [Option<Color32>; 3]) -> Option<Tab> {
    use egui::text::{LayoutJob, TextFormat};
    let mut clicked = None;
    ui.add_space(10.0);
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        let size = egui::TextStyle::Body.resolve(ui.style()).size + 1.0;
        for tab in Tab::ALL {
            let on = tab == shown;
            let color = if on { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
            let mut job = LayoutJob::default();
            job.append(tab.title(), 0.0, TextFormat { font_id: egui::FontId::proportional(size), color, ..Default::default() });
            // With a space of its own: the label then reads "Rules 8", not "Rules8".
            let count = TextFormat { font_id: egui::FontId::proportional(size - 2.0), color: ui.visuals().weak_text_color(), ..Default::default() };
            job.append(&format!(" {}", counts[tab as usize]), 2.0, count);
            let resp = ui.add(egui::Label::new(job).selectable(false).sense(Sense::click()));
            if let Some(mark) = marks[tab as usize] {
                ui.painter().circle_filled(resp.rect.right_top() + vec2(5.0, 3.0), 2.5, mark);
            }
            if on {
                let under = egui::Stroke::new(2.0, ui.visuals().hyperlink_color);
                ui.painter().hline(resp.rect.x_range(), resp.rect.bottom() + 5.0, under);
            }
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                clicked = Some(tab);
            }
        }
    });
    let line = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().hline(ui.max_rect().x_range(), row.response.rect.bottom() + 6.0, line);
    ui.add_space(6.0);
    clicked
}

/// What the tabs of entity `e` are marked with: the color of a change where a part differs (in a
/// comparison), and for the rules the color of their worst issue, which outweighs a difference.
fn tab_marks(scene: &Scene, e: usize, visuals: &egui::Visuals) -> [Option<Color32>; 3] {
    use crate::rules::Severity;
    let pal = Palette::new(visuals.dark_mode);
    let id = scene.diagram.entities[e].id.as_str();
    let rules = &scene.diagram.rules;
    let reaching = &scene.rules.of_entity[e];
    let mut marks = [None; 3];
    if let Some(d) = &scene.diff {
        let lifecycle = |l: usize| rules.lifecycles[l].entity == id && d.lifecycles[l].status.differs();
        let differs = [
            d.entities[e].attrs.iter().any(|a| a.status.differs()),
            reaching.iter().any(|(r, _)| d.rules[*r].status.differs()) || (0..d.lifecycles.len()).any(lifecycle),
            scene.diagram.relationships_of(e).any(|ri| scene.rel_status(ri).differs()),
        ];
        marks = differs.map(|differs| differs.then_some(pal.changed));
    }
    let about = |f: &&crate::rules::Finding| {
        let rule = f.rule.as_deref();
        f.entity.as_deref() == Some(id) || reaching.iter().any(|(r, _)| rule == Some(rules.rules[*r].id.as_str()))
    };
    let worst = scene.findings.iter().filter(about).map(|f| f.code.severity()).min_by_key(|s| match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Note => 2,
    });
    if let Some(worst) = worst {
        marks[Tab::Rules as usize] = Some(match worst {
            Severity::Error => pal.removed,
            Severity::Warning => pal.changed,
            Severity::Note => visuals.weak_text_color(),
        });
    }
    marks
}

fn entity_row(
    ui: &mut egui::Ui,
    scene: &Scene,
    e: usize,
    selected: Option<NodeRef>,
    actions: &mut Vec<Action>,
) {
    let ent = &scene.diagram.entities[e];
    ui.horizontal(|ui| {
        let open = scene.fields_shown(e);
        let toggle = ui.add_enabled(
            !ent.attributes.is_empty(),
            egui::Button::new(if open { "−" } else { "+" }).small(),
        );
        if toggle.on_hover_text("Show / hide fields").clicked() {
            actions.push(Action::Toggle(NodeRef::Entity(e)));
        }
        if ui
            .selectable_label(selected == Some(NodeRef::Entity(e)), ent.display_name())
            .clicked()
        {
            actions.push(Action::Reveal(e));
        }
    });
}

/// The ids of the business rules that name field `f` of entity `e`: `refund_cap, tier_of`.
fn rule_ids(scene: &Scene, e: usize, f: usize) -> String {
    let ids = scene.rules.of_field[e][f].iter().map(|&r| scene.diagram.rules.rules[r].id.as_str());
    ids.collect::<Vec<_>>().join(", ")
}

fn description_job(ui: &egui::Ui, text: &str, wrap: f32) -> egui::text::LayoutJob {
    let v = ui.visuals();
    let size = egui::TextStyle::Body.resolve(ui.style()).size;
    crate::richtext::job(text, size, v.text_color(), v.strong_text_color(), wrap)
}

fn relationship_line(ui: &mut egui::Ui, scene: &Scene, ri: usize) {
    let r = &scene.diagram.relationships[ri];
    let a = scene.diagram.entities[r.a].display_name();
    let b = scene.diagram.entities[r.b].display_name();
    let dash = if r.identifying { "──" } else { "┄┄" };
    let st = scene.rel_status(ri);
    let line = format!(
        "{a} ({}) {dash} {} {dash} ({}) {b}",
        r.card_a.short(),
        r.label,
        r.card_b.short()
    );
    match scene
        .diff
        .as_ref()
        .and_then(|d| d.relationships[ri].note.as_ref())
    {
        Some(note) => ui.label(status_text(ui, format!("{line}   was {note}"), st)),
        None if st.differs() => ui.label(status_text(ui, format!("{} {line}", st.sign()), st)),
        None => ui.label(line),
    };
}

fn node_tooltip(ui: &mut egui::Ui, scene: &Scene, n: NodeRef, field: Option<usize>) {
    match (n, field) {
        (NodeRef::Entity(e), Some(f)) => {
            let a = &scene.diagram.entities[e].attributes[f];
            ui.label(
                RichText::new(format!("{} {}", a.ty, a.name))
                    .monospace()
                    .strong(),
            );
            if let Some(ad) = scene.diff.as_ref().map(|d| &d.entities[e].attrs[f]) {
                match &ad.old {
                    Some(old) => {
                        let keys = if old.keys.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", old.keys.join(","))
                        };
                        let comment = old
                            .comment
                            .as_ref()
                            .map(|c| format!("  \"{c}\""))
                            .unwrap_or_default();
                        ui.label(
                            status_text(
                                ui,
                                format!("was: {} {}{keys}{comment}", old.ty, old.name),
                                Status::Changed,
                            )
                            .monospace(),
                        );
                    }
                    None if ad.status.differs() && ad.status != scene.entity_status(e) => {
                        let word = if ad.status == Status::Added {
                            "added"
                        } else {
                            "removed"
                        };
                        ui.label(status_text(ui, word, ad.status));
                    }
                    None => {}
                }
            }
            if !a.keys.is_empty() {
                ui.label(a.keys.join(", "));
            }
            if let Some(c) = &a.comment {
                ui.label(c);
            }
            let rules = rule_ids(scene, e, f);
            if !rules.is_empty() {
                let violet = Palette::new(ui.visuals().dark_mode).rule;
                ui.label(RichText::new(format!("{RULE_MARK} {rules}")).color(violet));
            }
        }
        (NodeRef::Entity(e), None) => {
            let ent = &scene.diagram.entities[e];
            ui.label(RichText::new(ent.display_name()).strong());
            if let Some(cause) = scene.analysis.muted.get(e).copied().flatten() {
                let why = if cause == e {
                    "won't do".to_owned()
                } else {
                    format!("won't do: needs {}", scene.diagram.entities[cause].display_name())
                };
                ui.label(RichText::new(why).color(ui.visuals().warn_fg_color));
            }
            if let Some(d) = &scene.diff {
                let ed = &d.entities[e];
                match ed.status {
                    Status::Same => {}
                    Status::Added => {
                        ui.label(status_text(ui, "added", Status::Added));
                    }
                    Status::Removed => {
                        ui.label(status_text(ui, "removed", Status::Removed));
                    }
                    Status::Changed => {
                        for n in &ed.notes {
                            ui.label(status_text(ui, n.as_str(), Status::Changed));
                        }
                    }
                }
            }
            if !ent.tags.is_empty() {
                let tags: Vec<String> = ent.tags.iter().map(|t| format!("#{t}")).collect();
                ui.label(RichText::new(tags.join(" ")).weak());
            }
            if let Some(d) = &ent.description {
                ui.set_max_width(380.0);
                ui.label(description_job(ui, d, 380.0));
            }
            let rules = match scene.rules.of_entity[e].len() {
                0 => String::new(),
                1 => " · 1 rule".to_owned(),
                n => format!(" · {n} rules"),
            };
            ui.label(format!(
                "{} fields · {} relationships{rules}",
                ent.attributes.len(),
                scene.diagram.relationships_of(e).count()
            ));
            ui.label(RichText::new("double-click / Space: toggle fields").weak());
        }
        (NodeRef::Group(g), _) => {
            ui.label(RichText::new(&scene.grouping.groups[g].name).strong());
            if let Some(d) = &scene.diff {
                let c = d.counts_of(&scene.grouping.groups[g].members);
                if !c.is_empty() {
                    ui.label(format!(
                        "changes: {} (added, removed, changed entities)",
                        c.badge()
                    ));
                }
            }
            ui.label(format!(
                "{} entities · {} related outside",
                scene.grouping.groups[g].members.len(),
                scene.neighbours(n).len()
            ));
            let hint = if scene.grps[g].expanded {
                "double-click / Space: collapse"
            } else {
                "double-click / Space: expand · Enter: expand & dive in"
            };
            ui.label(RichText::new(hint).weak());
        }
    }
}

fn about_ui(ui: &mut egui::Ui) {
    ui.vertical_centered(|ui| {
        ui.heading("ER Nuance");
        ui.label(RichText::new(format!("version {}", env!("CARGO_PKG_VERSION"))).weak());
        ui.add_space(6.0);
        ui.label(env!("CARGO_PKG_DESCRIPTION"));
        ui.add_space(6.0);
        ui.hyperlink_to("GitHub: smartnuance/er-nuance", GITHUB_URL);
        ui.add_space(6.0);
        ui.label(RichText::new(format!("MIT License · © {}", env!("CARGO_PKG_AUTHORS"))).weak());
    });
}

fn help_ui(ui: &mut egui::Ui) {
    egui::Grid::new("help")
        .num_columns(2)
        .spacing([24.0, 4.0])
        .show(ui, |ui| {
            for (k, v) in [
                (
                    "click / Tab / arrows",
                    "select (arrows move to the nearest box in that direction)",
                ),
                (
                    "Space, double-click",
                    "expand / collapse group · show / hide entity fields",
                ),
                ("Enter", "group: expand and select its main entity"),
                ("Esc", "go up: entity → its group → nothing"),
                (
                    "C / Backspace",
                    "collapse the selected (or enclosing) group",
                ),
                ("F", "toggle fields of entity / all group members"),
                (
                    "Shift+F",
                    "show / hide fields everywhere (each box keeps its own state)",
                ),
                ("G / Shift+G", "collapse / expand all groups"),
                (". or Z", "center the selection"),
                ("0 / Home", "fit everything"),
                ("+ / −", "zoom"),
                (
                    "D",
                    "show / hide descriptions in boxes (only when zoomed in)",
                ),
                ("P", "hide / show both side panels"),
                ("L", "re-layout from scratch"),
                ("O", "roadmap: highlight open tickets"),
                ("N / Shift+N", "roadmap, business rules: next / previous issue"),
                ("W", "roadmap: will do in the selected milestone"),
                ("Shift-drag / Alt-drag", "roadmap: add a dependency / a conflict · ER: Shift adds a relationship"),
                ("click / double-click edge", "select it / edit it (label; ER: also cardinalities)"),
                ("Delete / Backspace", "remove the selected edge"),
                ("⌘Z / ⌘⇧Z (Ctrl+Z / Ctrl+Y)", "undo / redo an edit"),
                ("⌘S / Ctrl+S", "save as…"),
                ("drag ticket to a column", "roadmap: re-plan it (open area: undecided)"),
                ("N / Shift+N", "diff: next / previous change"),
                (
                    "⌘K / Ctrl+K",
                    "command palette: type ahead, Space toggles settings",
                ),
                ("/ or ⌘F", "search (Enter jumps to first match)"),
                ("⌘O / ⌘R", "open / reload (files also reload on change)"),
                ("drag box", "move it (others make room)"),
                ("drag background, scroll", "pan"),
                ("pinch, ⌘/Ctrl+scroll", "zoom"),
                ("right-click", "context menu"),
            ] {
                ui.label(RichText::new(k).monospace().strong());
                ui.label(v);
                ui.end_row();
            }
        });
    ui.separator();
    ui.label(
        RichText::new("Groups come from `%% group Name: A, B, C` lines in the Mermaid source,")
            .weak(),
    );
    ui.label(
        RichText::new(
            "or automatically (Grouping menu). Layout is saved next to the file as *.layout.json.",
        )
        .weak(),
    );
    ui.label(RichText::new("Tags: `#TAG` in `%% describe` lines. Tags panel: click highlights, double-click expands only its groups.").weak());
    ui.label(RichText::new("Business rules: `%% rule <id> <kind> on <target>: <statement>` lines. Rules panel: click outlines what a rule reaches, double-click expands only its groups. `ernuance guide` prints the reference.").weak());
    ui.label(
        RichText::new(
            "Diff: `ernuance diff FILE [REV | A..B | OTHER_FILE] [--staged]`, or Compare menu.",
        )
        .weak(),
    );
}

/// egui's default proportional font (Ubuntu Light) lacks arrows and box-drawing characters such
/// as `→` `─` `┄`; fall back to the bundled monospace font (Hack), which has them.
fn install_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.push("Hack".to_owned());
    }
    ctx.set_fonts(fonts);
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod screenshots {
    use super::*;
    use egui::pos2;
    use egui_kittest::Harness;

    /// Renders the example in several navigation states to `target/screenshots/`.
    /// Run with `cargo test screenshots -- --ignored`.
    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_states() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| {
                let mut app = ErApp::new(cc, None);
                app.pending = Some(Source::View(Side::example()));
                app
            });
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(90);
            h.render()
                .unwrap()
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        };
        shot(&mut h, "1-overview");

        let orders = h
            .state()
            .scene
            .as_ref()
            .unwrap()
            .grouping
            .groups
            .iter()
            .position(|g| g.name == "Orders")
            .unwrap();
        h.state_mut().selected = Some(NodeRef::Group(orders));
        h.key_press(Key::Enter);
        shot(&mut h, "2-orders-expanded");

        h.key_press(Key::F);
        h.key_press(Key::ArrowRight);
        shot(&mut h, "3-fields-and-nav");

        h.key_press(Key::C);
        shot(&mut h, "4-collapsed-again");

        h.key_press_modifiers(Modifiers::SHIFT, Key::G);
        shot(&mut h, "5-all-expanded");
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_descriptions() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        // Work on a copy so the layout sidecar does not land in examples/.
        let file = dir.join("commerce.mmd");
        std::fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/examples/commerce.mmd"),
            &file,
        )
        .unwrap();
        let _ = std::fs::remove_file(crate::persist::sidecar_path(&file));
        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| {
                let mut app = ErApp::new(cc, None);
                app.pending = Some(Source::View(Side::File(file.clone())));
                app
            });
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(90);
            h.render()
                .unwrap()
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        };
        let g = h
            .state()
            .scene
            .as_ref()
            .unwrap()
            .grouping
            .groups
            .iter()
            .position(|g| g.name == "Orders")
            .unwrap();
        h.state_mut().selected = Some(NodeRef::Group(g));
        h.key_press(Key::Enter);
        h.key_press(Key::D);
        shot(&mut h, "6-descriptions");
        h.key_press(Key::Num0);
        shot(&mut h, "7-descriptions-fit");
        // ORDER's description contains `→`, which the default proportional font lacks.
        let e = h
            .state()
            .scene
            .as_ref()
            .unwrap()
            .diagram
            .entity_index("ORDER")
            .unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::Reveal(e), 0.0);
        shot(&mut h, "9-arrows-in-description");
        let e = h
            .state()
            .scene
            .as_ref()
            .unwrap()
            .diagram
            .entity_index("PAYMENT")
            .unwrap();
        h.state_mut().apply(&ctx, Action::Reveal(e), 0.0);
        h.state_mut()
            .apply(&ctx, Action::Toggle(NodeRef::Entity(e)), 0.0);
        shot(&mut h, "10-enum-options");
        // Hover a short field first, then a long one: the second tooltip must not keep the
        // first one's width.
        let field_pos = |h: &Harness<'_, ErApp>, i: usize| {
            let app = h.state();
            let scene = app.scene.as_ref().unwrap();
            let r = scene.entity_rect(e, Which::Shown);
            let rows: f32 = scene.ents[e].geom.rows[..i].iter().sum();
            let y = r.min.y + crate::scene::HEADER_H + scene.desc_block_h(e) + 3.0 + rows + 6.0;
            app.cam.to_screen(app.canvas, pos2(r.center().x, y))
        };
        let p = field_pos(&h, 0);
        h.hover_at(p);
        h.run_steps(5);
        let p = field_pos(&h, 5);
        h.hover_at(p);
        shot(&mut h, "11-tooltip-after-short-one");
        for _ in 0..3 {
            h.key_press(Key::Minus);
        }
        shot(&mut h, "8-descriptions-hidden-when-far");
        assert!(!h.state().scene.as_ref().unwrap().show_descriptions);
    }

    /// Writes `old.mmd` (the example) and `new.mmd` (a few changes) into `dir`.
    fn diff_fixture(dir: &Path) -> (PathBuf, PathBuf) {
        let old = crate::source::EXAMPLE.to_owned();
        // New version: CART_ITEM dropped, GIFT_CARD added, ORDER's fields and CART–ORDER changed.
        let start = old.find("    CART_ITEM {").unwrap();
        let end = start + old[start..].find("    }\n").unwrap() + "    }\n".len();
        let mut new = format!("{}{}", &old[..start], &old[end..]);
        new = new.replace("CART, CART_ITEM, ORDER", "CART, ORDER, GIFT_CARD");
        new = new
            .lines()
            .filter(|l| !l.contains("CART_ITEM"))
            .collect::<Vec<_>>()
            .join("\n");
        new = new
            .replace(
                "        char(3) currency\n        decimal total\n",
                "        string currency FK\n",
            )
            .replacen(
                "        timestamp placed_at\n    }",
                "        timestamp placed_at\n        string notes\n    }",
                1,
            )
            .replace("CART |o..o| ORDER", "CART |o--|| ORDER")
            .replace(
                "ORDER ||--o{ PAYMENT : \"paid by\"",
                "ORDER ||--o{ PAYMENT : \"paid by\"\n    ORDER ||--o{ GIFT_CARD : \"paid with\"",
            );
        let (old_p, new_p) = (dir.join("old.mmd"), dir.join("new.mmd"));
        std::fs::write(&old_p, old).unwrap();
        std::fs::write(&new_p, new).unwrap();
        let _ = std::fs::remove_file(crate::persist::sidecar_path(&new_p));
        (old_p, new_p)
    }

    /// Renders the README screenshots to `docs/screenshots/`.
    /// Run with `cargo test readme_screenshots -- --ignored`.
    #[test]
    #[ignore = "needs a GPU; writes the README screenshots"]
    fn readme_screenshots() {
        let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/screenshots");
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/readme");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let size = vec2(1480.0, 920.0);
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(120);
            h.render()
                .unwrap()
                .save(out.join(format!("{name}.png")))
                .unwrap();
        };
        let entity = |h: &Harness<'_, ErApp>, id: &str| {
            h.state()
                .scene
                .as_ref()
                .unwrap()
                .diagram
                .entity_index(id)
                .unwrap()
        };

        // Navigator: Orders expanded, ORDER's fields and descriptions shown, a tag highlighted.
        let file = dir.join("commerce.mmd");
        std::fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/examples/commerce.mmd"),
            &file,
        )
        .unwrap();
        let _ = std::fs::remove_file(crate::persist::sidecar_path(&file));
        let mut h = Harness::builder()
            .with_size(size)
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::File(file.clone())))));
        h.run_steps(30);
        let ctx = h.ctx.clone();
        let order = entity(&h, "ORDER");
        h.state_mut().apply(&ctx, Action::Reveal(order), 0.0);
        h.state_mut()
            .apply(&ctx, Action::Toggle(NodeRef::Entity(order)), 0.0);
        h.state_mut().apply(&ctx, Action::ToggleDescriptions, 0.0);
        let t = h
            .state()
            .scene
            .as_ref()
            .unwrap()
            .diagram
            .tag_index("append-only")
            .unwrap();
        h.state_mut().apply(&ctx, Action::ToggleTag(t), 0.0);
        h.state_mut()
            .apply(&ctx, Action::Center(NodeRef::Entity(order)), 0.0);
        shot(&mut h, "navigator");

        // Business rules: PAYMENT with its lifecycle and the rules that reach it, one of them open;
        // on the canvas, the fields they name.
        let _ = std::fs::remove_file(crate::persist::sidecar_path(&file));
        let mut h = Harness::builder()
            .with_size(size)
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::File(file.clone())))));
        h.run_steps(30);
        let ctx = h.ctx.clone();
        let payment = entity(&h, "PAYMENT");
        h.state_mut().apply(&ctx, Action::Reveal(payment), 0.0);
        h.state_mut()
            .apply(&ctx, Action::Toggle(NodeRef::Entity(payment)), 0.0);
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Rules), 0.0);
        let scene = h.state().scene.as_ref().unwrap();
        let open = scene.diagram.rules.rules.iter().position(|r| r.id == "payment_covers_order").unwrap();
        rule_view::set_open(&ctx, scene, open, true);
        shot(&mut h, "rules");

        // Diff: the first change (ORDER) with its fields.
        let (old_p, new_p) = diff_fixture(&dir);
        let mut h = Harness::builder()
            .with_size(size)
            .wgpu()
            .build_eframe(|cc| {
                ErApp::new(
                    cc,
                    Some(Source::Diff {
                        old: Side::File(old_p.clone()),
                        new: Side::File(new_p.clone()),
                    }),
                )
            });
        h.run_steps(30);
        h.key_press(Key::N);
        h.key_press(Key::F);
        shot(&mut h, "diff");

        // "Business rules by example": the example with its five slips, at the issue of PAYMENT.
        let slips = text("schema.mmd", &crate::source::readme::with_slips());
        let mut h = Harness::builder()
            .with_size(size)
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::View(slips.clone()))));
        h.run_steps(30);
        let payment = entity(&h, "PAYMENT");
        for _ in 0..4 {
            if h.state().selected != Some(NodeRef::Entity(payment)) {
                h.key_press(Key::N);
                h.run_steps(2);
            }
        }
        assert_eq!((h.state().selected, h.state().details_tab), (Some(NodeRef::Entity(payment)), Tab::Rules));
        assert_eq!(h.state().scene.as_ref().unwrap().findings.len(), 6);
        shot(&mut h, "rules-issues");

        // And its change, compared with the example: REFUND has a new rule and a changed one.
        let changed = text("schema.mmd", &crate::source::readme::changed());
        let mut h = Harness::builder()
            .with_size(size)
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::Diff { old: Side::example(), new: changed.clone() })));
        h.run_steps(30);
        let ctx = h.ctx.clone();
        let refund = entity(&h, "REFUND");
        h.state_mut().apply(&ctx, Action::Reveal(refund), 0.0);
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Rules), 0.0);
        assert_eq!(h.state().status, "commerce.mmd → schema.mmd · entities ~2 · rules +1 ~1");
        shot(&mut h, "rules-diff");

        // Roadmap: the example with v2.1 selected.
        let mut h = Harness::builder()
            .with_size(size)
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::roadmap_example()))));
        h.run_steps(30);
        h.state_mut().milestone = Some(1);
        // Zoomed in on the first epics, where the text is readable.
        let ctx = h.ctx.clone();
        let e = entity(&h, "offline_mode");
        h.state_mut().apply(&ctx, Action::Center(NodeRef::Entity(e)), 0.0);
        h.state_mut().selected = None;
        shot(&mut h, "roadmap");
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_diff() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/diff");
        std::fs::create_dir_all(&dir).unwrap();
        let (old_p, new_p) = diff_fixture(&dir);

        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| {
                ErApp::new(
                    cc,
                    Some(Source::Diff {
                        old: Side::File(old_p.clone()),
                        new: Side::File(new_p.clone()),
                    }),
                )
            });
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(90);
            h.render()
                .unwrap()
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        };
        shot(&mut h, "1-overview");
        let d = h.state().scene.as_ref().unwrap().diff.clone().unwrap();
        assert_eq!(
            d.entity_counts(),
            diff::Counts {
                added: 1,
                removed: 1,
                changed: 1
            }
        );
        assert!(
            h.state().status.contains("old.mmd → new.mmd"),
            "{}",
            h.state().status
        );

        h.key_press(Key::N);
        shot(&mut h, "2-first-change");
        h.key_press(Key::F);
        shot(&mut h, "3-first-change-fields");
        h.key_press(Key::N);
        h.key_press(Key::F);
        shot(&mut h, "4-next-change-fields");
        assert!(
            !crate::persist::sidecar_path(&new_p).exists(),
            "diff mode never writes a layout"
        );

        // A long diff: the main entities renamed. Changes and tree scroll separately.
        let ctx = h.ctx.clone();
        let renamed = ["ORDER", "PRODUCT", "CUSTOMER", "PAYMENT", "STOCK"]
            .iter()
            .fold(crate::source::EXAMPLE.to_owned(), |s, w| {
                s.replace(w, &format!("V2_{w}"))
            });
        std::fs::write(dir.join("renamed.mmd"), renamed).unwrap();
        let long = Source::Diff {
            old: Side::File(old_p.clone()),
            new: Side::File(dir.join("renamed.mmd")),
        };
        h.state_mut().load(&ctx, long);
        h.state_mut().apply(&ctx, Action::AllGroups(true), 0.0);
        shot(&mut h, "5-long-diff");
        h.hover_at(egui::pos2(120.0, 150.0));
        for _ in 0..10 {
            h.event(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, -3.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
            });
            h.run_steps(2);
        }
        shot(&mut h, "6-long-diff-changes-scrolled");
    }

    const ROADMAP_FIXTURE: &str = r#"flowchart LR
  %% milestone v1.11.0
  %% milestone v1.12.0
  %% milestone v1.13.0
  subgraph editor["Editor"]
    slash["Slash commands"]
    tables["Markdown tables"]
    public_api["Public API"]
    wysiwyg["WYSIWYG mode"]
  end
  subgraph sync["Sync"]
    offline["Offline editing"]
    conflicts["Conflict resolution view"]
    export_md["Export notes as Markdown"]
  end
  subgraph shared["Platform"]
    sync_engine["New sync engine"]
    semantic["Semantic search"]
    webhooks["Webhooks"]
  end
  slash -->|same syntax| tables
  sync_engine --> offline
  conflicts --> offline
  tables --> public_api
  semantic --> webhooks
  wysiwyg -.- slash
  %% ticket slash: story #editor plan=v1.11.0 value=high complexity=low
  %% ticket tables: story #editor plan=v1.12.0 value=low
  %% ticket public_api: story #editor #sync
  %% ticket wysiwyg: story #editor plan=no
  %% ticket offline: story #sync plan=v1.12.0 value=high complexity=high
  %% ticket conflicts: spike #sync #mobile plan=v1.13.0 complexity=low
  %% ticket export_md: story #sync
  %% ticket sync_engine: story #all plan=v1.11.0 value=low complexity=high debt=higher
  %% ticket semantic: spike #all #mobile
  %% ticket webhooks: story #all plan=v1.12.0
"#;

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_roadmap() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/roadmap");
        std::fs::create_dir_all(&dir).unwrap();
        let side = Side::Text { name: "roadmap.mmd".into(), text: ROADMAP_FIXTURE.into() };
        let mut h = Harness::builder().with_size(vec2(1480.0, 920.0)).wgpu().build_eframe(|cc| ErApp::new(cc, Some(Source::View(side.clone()))));
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(90);
            h.render().unwrap().save(dir.join(format!("{name}.png"))).unwrap();
        };
        h.run_steps(5);
        assert!(h.state().scene.as_ref().unwrap().is_roadmap());
        h.state_mut().milestone = Some(1);
        shot(&mut h, "1-roadmap");
        h.state_mut().focus_open = true;
        shot(&mut h, "2-roadmap-focus");
        h.state_mut().focus_open = false;
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::Toggle(NodeRef::Group(1)), 0.0);
        shot(&mut h, "3-roadmap-collapsed-epic");
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_roadmap_editing() {
        use crate::model::RelKind;
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/roadmap");
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = Harness::builder().with_size(vec2(1480.0, 920.0)).wgpu().build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::roadmap_example()))));
        h.run_steps(5);
        let ctx = h.ctx.clone();
        let id = |h: &Harness<'_, ErApp>, s: &str| h.state().scene.as_ref().unwrap().diagram.entity_index(s).unwrap();
        let (sa, nr, pdf) = (id(&h, "slash_commands"), id(&h, "wysiwyg"), id(&h, "markdown_tables"));
        h.state_mut().apply(&ctx, Action::Center(NodeRef::Entity(sa)), 0.0);
        h.state_mut().apply(&ctx, Action::AddEdge(sa, pdf, RelKind::Dependency), 0.0);
        let rels = h.state().scene.as_ref().unwrap().diagram.relationships.clone();
        let conflict = rels.iter().position(|r| r.kind == RelKind::Conflict && (r.a == nr || r.b == nr)).unwrap();
        h.state_mut().label_editor = Some((conflict, "budget".into()));
        h.state_mut().apply(&ctx, Action::CommitEdgeLabel, 0.0);
        h.state_mut().apply(&ctx, Action::SelectEdge(Some(conflict)), 0.0);
        h.run_steps(60);
        // A dependency being drawn from the full-text search ticket to the pointer.
        let ri = id(&h, "full_text");
        h.state_mut().drag = Some(Drag::Link { from: ri, kind: RelKind::Dependency });
        h.event(egui::Event::PointerMoved(pos2(900.0, 300.0)));
        h.run_steps(30);
        h.render().unwrap().save(dir.join("4-roadmap-editing.png")).unwrap();
        h.state_mut().drag = None;
        h.state_mut().selected = Some(NodeRef::Entity(sa));
        h.state_mut().selected_edge = None;
        h.run_steps(30);
        h.render().unwrap().save(dir.join("5-roadmap-ticket-details.png")).unwrap();
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_er_editing() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/er-editing");
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = Harness::builder().with_size(vec2(1480.0, 920.0)).wgpu().build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::example()))));
        h.run_steps(5);
        let ctx = h.ctx.clone();
        let e = 0;
        h.state_mut().selected = Some(NodeRef::Entity(e));
        h.state_mut().apply(&ctx, Action::Center(NodeRef::Entity(e)), 0.0);
        h.state_mut().apply(&ctx, Action::Toggle(NodeRef::Entity(e)), 0.0);
        h.run_steps(60);
        h.render().unwrap().save(dir.join("1-details.png")).unwrap();
        h.state_mut().apply(&ctx, Action::EditField(e, Some(0)), 0.0);
        h.run_steps(10);
        h.render().unwrap().save(dir.join("2-field.png")).unwrap();
        h.state_mut().er.field = None;
        let ri = h.state().scene.as_ref().unwrap().diagram.relationships_of(e).next().unwrap();
        h.state_mut().apply(&ctx, Action::SelectEdge(Some(ri)), 0.0);
        h.state_mut().apply(&ctx, Action::EditEdgeLabel(ri), 0.0);
        h.run_steps(30);
        h.render().unwrap().save(dir.join("3-relationship.png")).unwrap();
        h.state_mut().er.rel = None;
        h.state_mut().apply(&ctx, Action::EditDescription(e), 0.0);
        h.state_mut().drag = Some(Drag::Link { from: e, kind: RelKind::Er });
        h.event(egui::Event::PointerMoved(pos2(900.0, 300.0)));
        h.run_steps(30);
        h.render().unwrap().save(dir.join("4-description-and-link.png")).unwrap();
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_tags() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/tags");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("commerce.mmd");
        std::fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/examples/commerce.mmd"),
            &file,
        )
        .unwrap();
        let _ = std::fs::remove_file(crate::persist::sidecar_path(&file));
        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::File(file.clone())))));
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(90);
            h.render()
                .unwrap()
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        };
        shot(&mut h, "1-overview-dots");
        let ctx = h.ctx.clone();
        let tag = |h: &Harness<'_, ErApp>, name: &str| {
            h.state()
                .scene
                .as_ref()
                .unwrap()
                .diagram
                .tag_index(name)
                .unwrap()
        };
        let derived = tag(&h, "derived");
        h.state_mut().apply(&ctx, Action::FocusTag(derived), 0.0);
        shot(&mut h, "2-focus-derived");
        let app = h.state();
        let scene = app.scene.as_ref().unwrap();
        for (g, group) in scene.grouping.groups.iter().enumerate() {
            let has = group.members.iter().any(|&e| {
                scene.diagram.entities[e]
                    .tags
                    .iter()
                    .any(|t| t == "derived")
            });
            assert_eq!(scene.grps[g].expanded, has, "{}", group.name);
        }
        assert!(app.tag_highlight.contains("derived"));
        let other = tag(&h, "append-only");
        h.state_mut().apply(&ctx, Action::ToggleTag(other), 0.0);
        h.state_mut().apply(&ctx, Action::ToggleTag(derived), 0.0);
        shot(&mut h, "3-highlight-append-only");
        assert_eq!(
            h.state().tag_highlight.iter().collect::<Vec<_>>(),
            ["append-only"]
        );
    }

    #[test]
    fn git_diff_source_reads_both_sides() {
        let f = crate::vcs::tests::Fixture::new();
        f.commit("s.mmd", "erDiagram\nA ||--o{ B : x\n", "one");
        f.write("s.mmd", "erDiagram\nA ||--o{ B : x\nB ||--o{ C : y\n");
        f.write("new.mmd", "erDiagram\nN { int id }\n");
        let side = |rel: &str, rev: Rev| Side::git(&f.file(rel), rev);

        let src = Source::Diff {
            old: side("s.mmd", Rev::Commit("HEAD".into())),
            new: side("s.mmd", Rev::WorkTree),
        };
        let (merged, marks, title) = src.read().unwrap();
        assert_eq!(merged.entities.len(), 3);
        assert_eq!(
            marks.unwrap().entity_counts(),
            diff::Counts {
                added: 1,
                removed: 0,
                changed: 0
            }
        );
        assert!(title.starts_with("diff: HEAD → working tree"), "{title}");
        assert_eq!(
            src.live_paths(),
            [f.file("s.mmd").disk_path()],
            "only the work tree side is polled"
        );

        // Not committed yet: the old side is empty.
        let src = Source::Diff {
            old: side("new.mmd", Rev::Commit("HEAD".into())),
            new: side("new.mmd", Rev::WorkTree),
        };
        let (_, marks, _) = src.read().unwrap();
        assert_eq!(
            marks.unwrap().entity_counts(),
            diff::Counts {
                added: 1,
                removed: 0,
                changed: 0
            }
        );
    }

    #[test]
    fn proportional_font_covers_used_symbols() {
        let ctx = Context::default();
        install_fonts(&ctx);
        let mut out = ctx.run_ui(Default::default(), |_| {});
        out.textures_delta.clear();
        let used: String = [
            include_str!("../examples/commerce.mmd"),
            include_str!("app.rs"),
            include_str!("app/rule_view.rs"),
            include_str!("canvas.rs"),
            include_str!("scene.rs"),
            include_str!("diff.rs"),
            include_str!("roadmap.rs"),
            include_str!("canvas_roadmap.rs"),
        ]
        .concat()
        .chars()
        .filter(|c| !c.is_ascii())
        // Drawn from egui's emoji font, which `has_glyph` does not report.
        .filter(|&c| c != '⚠')
        .collect();
        let id = egui::FontId::proportional(12.0);
        let missing: String =
            ctx.fonts_mut(|f| used.chars().filter(|&c| !f.has_glyph(&id, c)).collect());
        assert!(missing.is_empty(), "missing glyphs: {missing:?}");
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn command_palette() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| {
                let mut app = ErApp::new(cc, None);
                app.pending = Some(Source::View(Side::example()));
                app
            });
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(30);
            h.render()
                .unwrap()
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        };
        let type_text = |h: &mut Harness<'_, ErApp>, t: &str| {
            for c in t.chars() {
                h.event(Event::Text(c.to_string()));
                h.run_steps(1);
            }
        };
        h.run_steps(30);
        let order = h
            .state()
            .scene
            .as_ref()
            .unwrap()
            .grouping
            .groups
            .iter()
            .position(|g| g.name == "Orders")
            .unwrap();
        h.state_mut().selected = Some(NodeRef::Group(order));

        h.key_press_modifiers(Modifiers::COMMAND, Key::K);
        shot(&mut h, "12-palette");
        assert!(h.state().palette.is_some());

        type_text(&mut h, "sf");
        shot(&mut h, "13-palette-filtered");
        h.key_press(Key::Space);
        h.run_steps(3);
        assert!(
            !h.state().scene.as_ref().unwrap().fields_visible,
            "Space toggles the flag"
        );
        assert!(h.state().palette.is_some(), "and keeps the palette open");
        shot(&mut h, "14-palette-flag-toggled");

        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.state().palette.is_none());

        h.key_press_modifiers(Modifiers::COMMAND, Key::K);
        h.run_steps(2);
        type_text(&mut h, "order line");
        shot(&mut h, "15-palette-goto");
        h.key_press(Key::Enter);
        shot(&mut h, "16-after-goto");
        let app = h.state();
        let scene = app.scene.as_ref().unwrap();
        assert_eq!(
            app.selected,
            scene
                .diagram
                .entity_index("ORDER_LINE")
                .map(NodeRef::Entity)
        );
        assert!(app.palette.is_none());

        let center_before = app.cam.to_world(app.canvas, app.canvas.center());
        let width_before = app.canvas.width();
        h.key_press(Key::P);
        shot(&mut h, "17-panels-hidden");
        let app = h.state();
        assert!(app.panels_hidden);
        assert!(
            app.canvas.width() > width_before + 400.0,
            "canvas takes the panels' space"
        );
        let center_after = app.cam.to_world(app.canvas, app.canvas.center());
        assert!(
            (center_after - center_before).length() < 1.0,
            "view stays centered"
        );
    }

    #[test]
    fn planning_writes_the_file_cascades_and_undoes_in_one_step() {
        use crate::roadmap::Plan;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r.mmd");
        std::fs::write(&p, "flowchart LR\n%% milestone m1\na -.- b\n").unwrap();
        let mut h = headless(Some(Source::View(Side::File(p.clone()))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let a = h.state().scene.as_ref().unwrap().diagram.entity_index("a").unwrap();
        // The file gained a ticket line from outside since it was loaded: edits still land right.
        std::fs::write(&p, "flowchart LR\n%% milestone m1\na -.- b\n%% ticket b: value=high\n").unwrap();
        h.state_mut().apply(&ctx, Action::SetPlan(NodeRef::Entity(a), Plan::In(0)), 0.0);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("%% ticket a: plan=m1") && text.contains("%% ticket b: plan=no value=high"), "{text}");
        assert!(h.state().status.contains("won't do"), "{}", h.state().status);
        h.state_mut().apply(&ctx, Action::Undo, 0.0);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "flowchart LR\n%% milestone m1\na -.- b\n%% ticket b: value=high\n");
        h.state_mut().apply(&ctx, Action::Redo, 0.0);
        assert!(std::fs::read_to_string(&p).unwrap().contains("plan=m1"));
    }

    #[test]
    fn in_memory_roadmaps_are_edited_and_marked_unsaved() {
        use crate::roadmap::{Rating, RatingKind};
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\na\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::SetRating(0, RatingKind::Value, Rating::High), 0.0);
        let Some(Source::View(Side::Text { text, .. })) = &h.state().source else { panic!() };
        assert!(text.contains("%% ticket a: value=high"));
        assert!(h.state().unsaved);
        assert_eq!(h.state().scene.as_ref().unwrap().diagram.roadmap.as_ref().unwrap().tickets[0].value, Rating::High);
    }

    #[test]
    fn a_failed_write_changes_nothing() {
        use crate::roadmap::{Rating, RatingKind};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r.mmd");
        std::fs::write(&p, "flowchart LR\na\n").unwrap();
        let mut h = headless(Some(Source::View(Side::File(p.clone()))));
        h.run_steps(2);
        let mut perm = std::fs::metadata(dir.path()).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(dir.path(), perm.clone()).unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::SetRating(0, RatingKind::Value, Rating::High), 0.0);
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(dir.path(), perm).unwrap();
        assert!(h.state().status.starts_with("Cannot"), "{}", h.state().status);
        assert!(h.state().editor.undo.is_empty());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "flowchart LR\na\n");
    }

    #[test]
    fn w_plans_the_selection_in_the_selected_milestone_and_epics_plan_all() {
        use crate::roadmap::Plan;
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\n%% milestone m1\nsubgraph E[\"Epic\"]\na\nb\nend\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::PlanSelected, 0.0);
        assert!(h.state().status.contains("milestone"), "nothing selected: says what to do");
        h.state_mut().milestone = Some(0);
        h.state_mut().selected = Some(NodeRef::Group(0));
        h.state_mut().apply(&ctx, Action::PlanSelected, 0.0);
        let rm = h.state().scene.as_ref().unwrap().diagram.roadmap.clone().unwrap();
        assert!(rm.tickets.iter().all(|t| t.plan == Plan::In(0)));
    }

    #[test]
    fn milestones_are_added_renamed_and_removed_with_confirmation() {
        use crate::roadmap::Plan;
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\n%% milestone m1\na\n%% ticket a: plan=m1\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::MilestoneEdit(None), 0.0);
        h.state_mut().milestone_editor.as_mut().unwrap().1 = "m2".into();
        h.state_mut().apply(&ctx, Action::CommitMilestone, 0.0);
        h.state_mut().apply(&ctx, Action::MilestoneEdit(Some(0)), 0.0);
        h.state_mut().milestone_editor.as_mut().unwrap().1 = "v1.0".into();
        h.state_mut().apply(&ctx, Action::CommitMilestone, 0.0);
        let rm = |h: &Harness<'_, ErApp>| h.state().scene.as_ref().unwrap().diagram.roadmap.clone().unwrap();
        assert_eq!(rm(&h).milestones, ["v1.0", "m2"]);
        assert_eq!(rm(&h).tickets[0].plan, Plan::In(0));
        h.state_mut().apply(&ctx, Action::RemoveMilestone(0), 0.0);
        assert_eq!(h.state().confirm_remove, Some(0), "has a ticket: asks first");
        h.state_mut().apply(&ctx, Action::ConfirmRemoveMilestone, 0.0);
        assert_eq!(rm(&h).milestones, ["m2"]);
        assert_eq!(rm(&h).tickets[0].plan, Plan::Undecided);
    }

    #[test]
    fn dragging_a_planned_ticket_to_another_column_replans_it() {
        use crate::roadmap::Plan;
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\n%% milestone m1\n%% milestone m2\na\n%% ticket a: plan=m1\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let plan = |h: &Harness<'_, ErApp>| h.state().scene.as_ref().unwrap().diagram.roadmap.as_ref().unwrap().tickets[0].plan;
        h.state_mut().scene.as_mut().unwrap().drag(NodeRef::Entity(0), vec2(crate::timeline::COL_W, 0.0));
        h.state_mut().drop_ticket(&ctx, NodeRef::Entity(0));
        assert_eq!(plan(&h), Plan::In(1));
        h.state_mut().scene.as_mut().unwrap().drag(NodeRef::Entity(0), vec2(crate::timeline::COL_W * 1.5, 0.0));
        let dropped = h.state().scene.as_ref().unwrap().entity_rect(0, Which::Target).center();
        h.state_mut().drop_ticket(&ctx, NodeRef::Entity(0));
        assert_eq!(plan(&h), Plan::Undecided);
        let now = h.state().scene.as_ref().unwrap().entity_rect(0, Which::Target).center();
        assert!((now - dropped).length() < 1.0, "stays where it was dropped: {now:?} vs {dropped:?}");
    }

    #[test]
    fn edges_are_added_relabelled_and_removed() {
        use crate::model::RelKind;
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\na\nb\nc --> d --> e\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let i = |h: &Harness<'_, ErApp>, id: &str| h.state().scene.as_ref().unwrap().diagram.entity_index(id).unwrap();
        let (a, b) = (i(&h, "a"), i(&h, "b"));
        h.state_mut().apply(&ctx, Action::AddEdge(a, b, RelKind::Dependency), 0.0);
        let rels = |h: &Harness<'_, ErApp>| h.state().scene.as_ref().unwrap().diagram.relationships.clone();
        let ri = rels(&h).iter().position(|r| r.a == a && r.b == b).unwrap();
        h.state_mut().apply(&ctx, Action::EditEdgeLabel(ri), 0.0);
        h.state_mut().label_editor.as_mut().unwrap().1 = "first".into();
        h.state_mut().apply(&ctx, Action::CommitEdgeLabel, 0.0);
        assert_eq!(rels(&h)[ri].label, "first");
        h.state_mut().apply(&ctx, Action::RemoveEdge(ri), 0.0);
        assert!(!rels(&h).iter().any(|r| r.a == a && r.b == b));
        // A chained edge cannot be removed from the app.
        let chained = rels(&h).iter().position(|r| r.label.is_empty()).unwrap();
        h.state_mut().apply(&ctx, Action::RemoveEdge(chained), 0.0);
        assert!(h.state().status.contains("written together with others"), "{}", h.state().status);
    }

    #[test]
    fn an_edge_to_itself_or_a_duplicate_is_not_added() {
        use crate::model::RelKind;
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\na --> b\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::AddEdge(0, 0, RelKind::Dependency), 0.0);
        h.state_mut().apply(&ctx, Action::AddEdge(0, 1, RelKind::Dependency), 0.0);
        assert_eq!(h.state().scene.as_ref().unwrap().diagram.relationships.len(), 1);
    }

    #[test]
    fn the_selected_milestone_follows_its_name_across_edits() {
        use crate::roadmap::Plan;
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\n%% milestone m1\n%% milestone m2\na -.- b\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().milestone = Some(1);
        h.state_mut().apply(&ctx, Action::MoveMilestone(1, true), 0.0);
        assert_eq!(h.state().milestone, Some(0), "m2 moved first and stays selected");
        h.state_mut().apply(&ctx, Action::RemoveMilestone(0), 0.0);
        assert_eq!(h.state().milestone, None, "the selected milestone is gone");
        // W now has no milestone: nothing is written, not even the conflict cascade.
        h.state_mut().selected = Some(NodeRef::Entity(0));
        h.state_mut().apply(&ctx, Action::PlanSelected, 0.0);
        let Some(Source::View(Side::Text { text, .. })) = &h.state().source else { panic!() };
        assert!(!text.contains("%% ticket"), "{text}");
        // An out-of-range milestone is refused too.
        h.state_mut().apply(&ctx, Action::SetPlan(NodeRef::Entity(0), Plan::In(7)), 0.0);
        let Some(Source::View(Side::Text { text, .. })) = &h.state().source else { panic!() };
        assert!(!text.contains("%% ticket"), "{text}");
    }

    #[test]
    fn open_dialogs_follow_their_target_across_an_outside_change() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("r.mmd");
        std::fs::write(&p, "flowchart LR\n%% milestone m1\n%% milestone m2\na --> b\n").unwrap();
        let mut h = headless(Some(Source::View(Side::File(p.clone()))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::EditEdgeLabel(0), 0.0);
        h.state_mut().milestone_editor = Some((Some(1), "m2".into()));
        // Saved in another editor: a new edge and milestone come first.
        std::fs::write(&p, "flowchart LR\n%% milestone m0\n%% milestone m1\n%% milestone m2\nx --> y\na --> b\n").unwrap();
        h.state_mut().apply(&ctx, Action::Reload, 0.0);
        let st = h.state();
        let d = &st.scene.as_ref().unwrap().diagram;
        let (ri, _) = st.label_editor.clone().unwrap();
        assert_eq!(d.entities[d.relationships[ri].a].id, "a", "still the a → b edge");
        assert_eq!(st.milestone_editor.as_ref().unwrap().0, Some(2), "still m2");
    }

    #[test]
    fn backspace_on_a_selected_ticket_does_not_remove_an_old_edge_selection() {
        let mut h = headless(Some(Source::View(text("r.mmd", "flowchart LR\na --> b\nc\n"))));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::SelectEdge(Some(0)), 0.0);
        h.state_mut().apply(&ctx, Action::Cycle(true), 0.0);
        assert!(h.state().selected.is_some());
        h.key_press(Key::Backspace);
        h.run_steps(2);
        assert_eq!(h.state().scene.as_ref().unwrap().diagram.relationships.len(), 1);
    }

    fn headless(initial: Option<Source>) -> Harness<'static, ErApp> {
        Harness::builder()
            .with_size(vec2(1200.0, 800.0))
            .build_eframe(move |cc| ErApp::new(cc, initial.clone()))
    }

    fn text(name: &str, t: &str) -> Side {
        Side::Text {
            name: name.into(),
            text: t.into(),
        }
    }


    // ---- editing ER diagrams ----

    fn er_file(t: &str) -> (tempfile::TempDir, PathBuf, Harness<'static, ErApp>) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.mmd");
        std::fs::write(&p, t).unwrap();
        let mut h = headless(Some(Source::View(Side::File(p.clone()))));
        h.run_steps(2);
        (dir, p, h)
    }

    fn idx(h: &Harness<'static, ErApp>, id: &str) -> usize {
        h.state().scene.as_ref().unwrap().diagram.entity_index(id).unwrap_or_else(|| panic!("no {id}"))
    }

    const ER: &str = "erDiagram\n    A ||--o{ B : x\n    A {\n        int id PK\n        text name\n    }\n";

    #[test]
    fn er_rename_keeps_position_and_selection() {
        let (_d, p, mut h) = er_file(ER);
        let ctx = h.ctx.clone();
        let a = idx(&h, "A");
        h.state_mut().scene.as_mut().unwrap().drag(NodeRef::Entity(a), vec2(500.0, 300.0));
        h.state_mut().scene.as_mut().unwrap().drag_finished(NodeRef::Entity(a));
        let pos = h.state().scene.as_ref().unwrap().entity_rect(a, Which::Target).center();
        h.state_mut().selected = Some(NodeRef::Entity(a));
        h.state_mut().apply(&ctx, Action::RenameEntity(a), 0.0);
        h.state_mut().er.rename.as_mut().expect("rename window").1 = "Z".into();
        h.state_mut().er_commit_rename(&ctx);
        assert!(std::fs::read_to_string(&p).unwrap().contains("    Z ||--o{ B : x\n    Z {"));
        let z = idx(&h, "Z");
        let st = h.state();
        assert_eq!(st.scene.as_ref().unwrap().entity_rect(z, Which::Target).center(), pos);
        assert_eq!(st.selected, Some(NodeRef::Entity(z)));
        assert!(st.er.rename.is_none());
        h.state_mut().apply(&ctx, Action::Undo, 0.0);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), ER);
        let a = idx(&h, "A");
        assert_eq!(h.state().scene.as_ref().unwrap().entity_rect(a, Which::Target).center(), pos);
    }

    #[test]
    fn er_description_edit_writes_file() {
        let (_d, p, mut h) = er_file(ER);
        let ctx = h.ctx.clone();
        let a = idx(&h, "A");
        h.state_mut().apply(&ctx, Action::EditDescription(a), 0.0);
        {
            let d = h.state_mut().er.desc.as_mut().expect("description window");
            d.tags = "#pii x".into();
            d.text = "Hello".into();
        }
        h.state_mut().er_commit_description(&ctx);
        assert!(std::fs::read_to_string(&p).unwrap().contains("    %% describe A: #pii #x Hello\n"));
        let e = &h.state().scene.as_ref().unwrap().diagram.entities[idx(&h, "A")];
        assert_eq!(e.description.as_deref(), Some("Hello"));
        let a = idx(&h, "A");
        h.state_mut().apply(&ctx, Action::EditDescription(a), 0.0);
        assert_eq!(h.state().er.desc.as_ref().unwrap().tags, "#pii #x", "prefilled");
    }

    #[test]
    fn er_delete_entity_confirms() {
        let (_d, p, mut h) = er_file(ER);
        let ctx = h.ctx.clone();
        let a = idx(&h, "A");
        h.state_mut().apply(&ctx, Action::DeleteEntity(a), 0.0);
        assert_eq!(h.state().er.confirm_delete.as_deref(), Some("A"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), ER, "asks first");
        h.state_mut().er_commit_delete(&ctx);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "erDiagram\n    B\n");
    }

    #[test]
    fn er_add_entity_selects_it() {
        let (_d, p, mut h) = er_file(ER);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::AddEntity, 0.0);
        *h.state_mut().er.add.as_mut().expect("add window") = "NEW".into();
        h.state_mut().er_commit_add(&ctx);
        assert!(std::fs::read_to_string(&p).unwrap().ends_with("    }\n    NEW\n"));
        assert_eq!(h.state().selected, Some(NodeRef::Entity(idx(&h, "NEW"))));
    }

    #[test]
    fn er_edit_disabled_in_diff() {
        let a = text("a.mmd", ER);
        let mut h = headless(Some(Source::Diff { old: a.clone(), new: a }));
        h.run_steps(2);
        assert!(!h.state().editable());
        let h = headless(Some(Source::View(text("a.mmd", ER))));
        assert!(h.state().editable());
    }

    #[test]
    fn er_field_add_edit_move_delete() {
        let (_d, p, mut h) = er_file(ER);
        let ctx = h.ctx.clone();
        let a = idx(&h, "A");
        h.state_mut().apply(&ctx, Action::EditField(a, None), 0.0);
        {
            let f = h.state_mut().er.field.as_mut().expect("field window");
            (f.ty, f.name, f.fk) = ("int".into(), "owner".into(), true);
        }
        h.state_mut().er_commit_field(&ctx);
        assert!(std::fs::read_to_string(&p).unwrap().contains("        text name\n        int owner FK\n    }"));
        h.state_mut().apply(&ctx, Action::EditField(a, Some(1)), 0.0);
        {
            let f = h.state_mut().er.field.as_mut().unwrap();
            assert_eq!((f.ty.as_str(), f.name.as_str()), ("text", "name"), "prefilled");
            f.comment = "shown".into();
        }
        h.state_mut().er_commit_field(&ctx);
        assert!(std::fs::read_to_string(&p).unwrap().contains("        text name \"shown\"\n"));
        h.state_mut().apply(&ctx, Action::MoveField(a, 2, true), 0.0);
        assert!(std::fs::read_to_string(&p).unwrap().contains("        int owner FK\n        text name"));
        h.state_mut().apply(&ctx, Action::DeleteField(a, 0), 0.0);
        assert!(!std::fs::read_to_string(&p).unwrap().contains("int id PK"));
    }

    #[test]
    fn er_one_line_field_is_refused_with_reason() {
        let (_d, _p, mut h) = er_file("erDiagram\n    A { int x }\n");
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::DeleteField(0, 0), 0.0);
        assert!(h.state().status.contains("one line"), "{}", h.state().status);
    }

    #[test]
    fn er_new_relationship_opens_its_editor() {
        let (_d, p, mut h) = er_file("erDiagram\n    A ||--o{ B : x\n    C\n");
        let ctx = h.ctx.clone();
        let (a, c) = (idx(&h, "A"), idx(&h, "C"));
        h.state_mut().apply(&ctx, Action::AddEdge(a, c, RelKind::Er), 0.0);
        assert!(std::fs::read_to_string(&p).unwrap().contains("    A ||--o{ C : \"\"\n"));
        let st = h.state();
        let r = st.er.rel.as_ref().expect("relationship window");
        let d = &st.scene.as_ref().unwrap().diagram;
        assert_eq!((d.entities[d.relationships[r.index].a].id.as_str(), d.entities[d.relationships[r.index].b].id.as_str()), ("A", "C"));
    }

    #[test]
    fn er_relationship_window_follows_its_relationship_across_undo() {
        let t = "erDiagram\n    X ||--o{ Y : zero\n    A ||--o{ B : first\n    A ||--o{ B : second\n";
        let (_d, p, mut h) = er_file(t);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::RemoveEdge(0), 0.0);
        h.state_mut().apply(&ctx, Action::EditEdgeLabel(1), 0.0);
        assert_eq!(h.state().er.rel.as_ref().unwrap().spec.label, "second");
        h.state_mut().apply(&ctx, Action::Undo, 0.0);
        assert_eq!(h.state().er.rel.as_ref().unwrap().index, 2, "still `second`");
        h.state_mut().er.rel.as_mut().unwrap().spec.label = "changed".into();
        h.state_mut().er_commit_rel(&ctx);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(": first\n") && text.contains(": \"changed\"\n"), "{text}");
    }

    #[test]
    fn er_relationship_edit_and_delete_by_key() {
        let (_d, p, mut h) = er_file(ER);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::EditEdgeLabel(0), 0.0);
        {
            let r = h.state_mut().er.rel.as_mut().expect("relationship window");
            assert_eq!(r.spec.label, "x");
            r.spec.card_b = crate::model::Cardinality::OneOrMany;
            r.spec.identifying = false;
            r.spec.label = "has".into();
        }
        h.state_mut().er_commit_rel(&ctx);
        assert!(std::fs::read_to_string(&p).unwrap().contains("    A ||..|{ B : \"has\"\n"));
        h.state_mut().apply(&ctx, Action::SelectEdge(Some(0)), 0.0);
        h.key_press(Key::Backspace);
        h.run_steps(2);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "erDiagram\n    A {\n        int id PK\n        text name\n    }\n    B\n");
    }

    #[test]
    fn picked_files_open_and_compare() {
        let mut h = headless(Some(Source::View(Side::example())));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let a = text("a.mmd", "erDiagram\nA ||--o{ B : x\n");
        h.state_mut().handle_picked(
            &ctx,
            Picked {
                purpose: Purpose::Open,
                side: a.clone(),
            },
        );
        assert_eq!(h.state().source, Some(Source::View(a.clone())));
        // The open diagram becomes the new side of the comparison.
        let old = text("old.mmd", "erDiagram\nA ||--o{ B : x\nB ||--o{ C : y\n");
        h.state_mut().handle_picked(
            &ctx,
            Picked {
                purpose: Purpose::CompareWith,
                side: old.clone(),
            },
        );
        assert_eq!(h.state().source, Some(Source::Diff { old, new: a }));
    }

    #[test]
    fn compare_with_file_works_on_the_example() {
        let mut h = headless(Some(Source::View(Side::example())));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let old = text("old.mmd", "erDiagram\nCUSTOMER { int id }\n");
        h.state_mut().handle_picked(
            &ctx,
            Picked {
                purpose: Purpose::CompareWith,
                side: old.clone(),
            },
        );
        assert_eq!(
            h.state().source,
            Some(Source::Diff {
                old,
                new: Side::example()
            })
        );
        assert!(h.state().scene.as_ref().unwrap().diff.is_some());
    }

    #[test]
    fn cancelled_dialog_changes_nothing() {
        let mut h = headless(Some(Source::View(Side::example())));
        h.run_steps(2);
        let picker = h.state().picker.clone();
        assert!(
            picker.take().is_empty(),
            "nothing delivered: nothing to handle"
        );
        h.run_steps(2);
        assert_eq!(h.state().source, Some(Source::View(Side::example())));
    }

    #[test]
    fn non_utf8_and_non_mermaid_files_open_without_crashing() {
        let side = crate::picker::text_side("weird.mmd", &[0xff, 0xfe, b'x', b'\n']);
        let Side::Text { name, text: t } = &side else {
            panic!("in-memory side expected")
        };
        assert_eq!(name, "weird.mmd");
        assert!(t.contains('\u{FFFD}'));
        let mut h = headless(None);
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().handle_picked(
            &ctx,
            Picked {
                purpose: Purpose::Open,
                side,
            },
        );
        assert!(h.state().scene.is_some());
    }

    #[derive(Debug)]
    struct DroppedPath(PathBuf);

    impl egui::DroppedFile for DroppedPath {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn dropped_files_are_opened_by_path_on_the_desktop() {
        let ctx = Context::default();
        let picker = crate::picker::Picker::default();
        picker.dropped(
            &(std::sync::Arc::new(DroppedPath("/tmp/x.mmd".into())) as egui::DroppedFileHandle),
            &ctx,
        );
        picker.dropped(
            &(std::sync::Arc::new(DroppedPath(PathBuf::new())) as egui::DroppedFileHandle),
            &ctx,
        );
        let got: Vec<(Purpose, Side)> = picker
            .take()
            .into_iter()
            .map(|p| (p.purpose, p.side))
            .collect();
        assert_eq!(
            got,
            [(Purpose::Open, Side::File("/tmp/x.mmd".into()))],
            "a drop without a path is ignored"
        );
    }

    #[test]
    fn pasting_opens_text_and_empty_paste_keeps_the_diagram() {
        let mut h = headless(Some(Source::View(Side::example())));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::Paste, 0.0);
        h.state_mut().paste = Some("   \n".into());
        h.state_mut().apply(&ctx, Action::OpenPasted, 0.0);
        assert_eq!(
            h.state().source,
            Some(Source::View(Side::example())),
            "empty paste: nothing replaced"
        );
        assert!(h.state().paste.is_some(), "window stays open");
        assert!(h.state().status.contains("Nothing to open"));
        h.state_mut().paste = Some("erDiagram\nP ||--o{ Q : r\n".into());
        h.state_mut().apply(&ctx, Action::OpenPasted, 0.0);
        assert_eq!(
            h.state().source,
            Some(Source::View(text(
                "pasted.mmd",
                "erDiagram\nP ||--o{ Q : r\n"
            )))
        );
        assert!(h.state().paste.is_none());
    }

    #[test]
    fn exit_diff_returns_to_an_in_memory_diagram() {
        let (old, new) = (
            text("old.mmd", "erDiagram\nA ||--o{ B : x\n"),
            text("new.mmd", "erDiagram\nA ||--o{ C : y\n"),
        );
        let mut h = headless(Some(Source::Diff {
            old,
            new: new.clone(),
        }));
        h.run_steps(2);
        assert!(h.state().in_diff());
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::ExitDiff, 0.0);
        assert_eq!(h.state().source, Some(Source::View(new)));
    }

    #[test]
    fn a_layout_saved_for_another_diagram_is_not_applied() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("schema.mmd");
        std::fs::write(&file, "erDiagram\nA ||--o{ B : x\n").unwrap();
        // Same file name, unrelated diagram: far-away camera, panels hidden.
        let foreign = SavedLayout {
            entities: [(
                "X".to_owned(),
                crate::scene::SavedNode {
                    open: true,
                    x: 9000.0,
                    y: 9000.0,
                },
            )]
            .into(),
            camera: Some([-9000.0, -9000.0, 3.0]),
            panels_hidden: true,
            ..Default::default()
        };
        crate::persist::save(&crate::persist::LayoutKey::Path(file.clone()), &foreign).unwrap();
        let mut h = headless(Some(Source::View(Side::File(file))));
        h.run_steps(3);
        let app = h.state();
        assert!(
            !app.panels_hidden,
            "a foreign layout's view state is ignored"
        );
        assert!(
            app.cam.zoom < 3.0,
            "the view is fitted, not the foreign camera"
        );
    }

    #[test]
    fn about_window_and_github_link() {
        let mut h = headless(None);
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::ShowAbout, 0.0);
        assert!(h.state().show_about);
        h.run_steps(1);
        h.state_mut().apply(&ctx, Action::OpenGithub, 0.0);
        let opened: Vec<String> = ctx.output(|o| {
            o.commands
                .iter()
                .filter_map(|c| match c {
                    egui::OutputCommand::OpenUrl(u) => Some(u.url.clone()),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(opened, [GITHUB_URL]);
        assert_eq!(GITHUB_URL, "https://github.com/smartnuance/er-nuance");
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_about() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let mut h = Harness::builder()
            .with_size(vec2(1000.0, 640.0))
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, None));
        h.run_steps(5);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::ShowAbout, 0.0);
        h.run_steps(10);
        h.render().unwrap().save(dir.join("18-about.png")).unwrap();
    }

    #[test]
    fn roadmap_milestone_focus_and_issue_navigation() {
        let mut h = headless(Some(Source::View(Side::Text {
            name: "r.mmd".into(),
            text: "flowchart LR\n%% milestone m1\n%% milestone m2\nlate --> early\na\n%% ticket late: plan=m2\n%% ticket early: plan=m1\n".into(),
        })));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::SelectMilestone(Some(1)), 0.0);
        assert_eq!(h.state().milestone, Some(1));
        h.state_mut().apply(&ctx, Action::ToggleFocusOpen, 0.0);
        assert!(h.state().focus_open);
        h.state_mut().apply(&ctx, Action::NextChange(true), 0.0);
        let scene = h.state().scene.as_ref().unwrap();
        assert_eq!(h.state().selected, scene.diagram.entity_index("early").map(NodeRef::Entity), "N steps to the flagged dependent");
        assert!(h.state().status.contains("1 issue"), "{}", h.state().status);
    }

    #[test]
    fn view_state_of_a_roadmap_is_saved_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("r.mmd");
        std::fs::write(&file, "flowchart LR\n%% milestone m1\na\n%% ticket a: plan=m1\n").unwrap();
        let saved = SavedLayout {
            milestone: Some("m1".into()),
            focus_open: true,
            entities: [("a".into(), crate::scene::SavedNode { open: false, x: 0.0, y: 0.0 })].into(),
            ..Default::default()
        };
        crate::persist::save(&crate::persist::LayoutKey::Path(file.clone()), &saved).unwrap();
        let mut h = headless(Some(Source::View(Side::File(file))));
        h.run_steps(2);
        assert_eq!(h.state().milestone, Some(0));
        assert!(h.state().focus_open);
    }

    #[test]
    fn roadmap_example_loads_and_er_only_commands_are_absent() {
        let mut h = headless(None);
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::LoadRoadmapExample, 0.0);
        assert!(h.state().scene.as_ref().unwrap().is_roadmap());
        let titles: Vec<String> = h.state().palette_items().into_iter().map(|i| i.title).collect();
        assert!(titles.iter().any(|t| t == "Focus: open tickets"));
        assert!(!titles.iter().any(|t| t.starts_with("Grouping:")), "grouping does not apply");
        assert!(!titles.iter().any(|t| t.starts_with("Compare with")), "no diff for roadmaps");
    }

    // ---- business rules ----

    const RULES: &str = "erDiagram\n    %% describe A: #core The main thing.\n    A ||--o{ B : x\n    A {\n        int id PK\n        text name\n    }\n    %% rule name_set invariant on A.name: #draft Every `A` has a name.\n    %% rule name_set why: Lists show it.\n    %% rule name_set accepts: name \"x\"\n    %% rule core_kept transition on #core: A core entity is never deleted.\n    %% rule all_ids definition: An id is a whole number.\n    %% lifecycle A.name: [*] --> draft --> dropped\n    %% lifecycle A.name: draft --> final : when reviewed\n";

    /// How many labels on screen say exactly `text`.
    fn shown(h: &Harness<'static, ErApp>, text: &str) -> usize {
        use egui_kittest::kittest::Queryable as _;
        h.query_all_by_label(text).count()
    }

    /// A click with the mouse on what says `text`. Of several, the one furthest to the right:
    /// the one in the details panel.
    fn click(h: &mut Harness<'static, ErApp>, text: &str) {
        use egui_kittest::kittest::Queryable as _;
        let at = h.query_all_by_label(text).map(|n| n.rect().center()).max_by(|a, b| a.x.total_cmp(&b.x));
        let at = at.unwrap_or_else(|| panic!("nothing says {text}"));
        h.hover_at(at);
        h.run_steps(1);
        h.drag_at(at);
        h.run_steps(1);
        h.drop_at(at);
        // Long enough for a row to open or close.
        h.run_steps(20);
    }

    /// Opens or closes the row of the rule with this id, as a click on it does.
    fn open_rule(h: &mut Harness<'static, ErApp>, id: &str, open: bool) {
        let scene = h.state().scene.as_ref().unwrap();
        let r = scene.diagram.rules.rules.iter().position(|r| r.id == id).unwrap_or_else(|| panic!("no rule {id}"));
        rule_view::set_open(&h.ctx, scene, r, open);
        h.run_steps(20);
    }

    #[test]
    fn rules_reach_the_scene_and_the_details_panel_shows_them() {
        let mut h = headless(Some(Source::View(text("m.mmd", RULES))));
        h.run_steps(2);
        let (a, b) = (idx(&h, "A"), idx(&h, "B"));
        let scene = h.state().scene.as_ref().unwrap();
        assert_eq!(scene.diagram.rules.rules.len(), 3);
        assert!(scene.findings.is_empty(), "{:?}", scene.findings);
        assert_eq!(scene.rules.of_entity[a].len(), 2);
        assert!(scene.rules.of_entity[b].is_empty());
        assert!(h.state().status.ends_with("· 3 rules"), "{}", h.state().status);
        // Every rule is in the list on the left, by its id. With nothing selected, the details
        // panel lists the rules about the whole model as well.
        assert_eq!((shown(&h, "all_ids"), shown(&h, "name_set"), shown(&h, "Rules about the whole model")), (2, 1, 1));
        // An entity: its rules are on a tab of their own, by how they reach it. A rule is a row
        // that says its kind and begins its statement.
        h.state_mut().selected = Some(NodeRef::Entity(a));
        h.state_mut().details_tab = Tab::Rules;
        h.run_steps(2);
        assert_eq!((shown(&h, "all_ids"), shown(&h, "name_set"), shown(&h, "core_kept")), (1, 2, 2));
        assert_eq!((shown(&h, "ON THIS ENTITY"), shown(&h, "VIA A TAG"), shown(&h, "#draft")), (1, 1, 1));
        assert_eq!((shown(&h, "invariant"), shown(&h, "transition")), (2, 2), "in the list on the left, and on the row");
        assert_eq!((shown(&h, "Every A has a name."), shown(&h, "Lists show it.")), (1, 0), "closed: the statement, not the details");
        // Open, the row is the rule in full: a detail is a word and, beside it, its text.
        open_rule(&mut h, "name_set", true);
        for text in ["Every A has a name.", "on", "A.name", "why", "Lists show it.", "accepts", "name \"x\""] {
            assert_eq!(shown(&h, text), 1, "{text}");
        }
        // The lifecycle of a field: the state it starts in, what can follow what, and why.
        for (text, n) in [("Lifecycle of name", 1), ("starts as", 1), ("draft", 2), ("dropped", 1), ("final", 1), ("final: when reviewed", 1)] {
            assert_eq!(shown(&h, text), n, "{text}");
        }
        // The field a rule names carries the mark, in the list of fields. The mark leads to the rules.
        h.state_mut().details_tab = Tab::Fields;
        h.run_steps(2);
        assert_eq!((shown(&h, RULE_MARK), rule_ids(h.state().scene.as_ref().unwrap(), a, 1)), (1, "name_set".to_owned()));
        assert_eq!(shown(&h, "Lifecycle of name"), 0);
        click(&mut h, RULE_MARK);
        assert_eq!((h.state().details_tab, shown(&h, "Lifecycle of name")), (Tab::Rules, 1));
        h.state_mut().selected = Some(NodeRef::Entity(b));
        h.run_steps(2);
        assert_eq!((shown(&h, "name_set"), shown(&h, "No business rule is about this entity.")), (1, 1), "B has no rules");
    }

    #[test]
    fn a_click_on_the_row_of_a_rule_opens_and_closes_it() {
        let mut h = headless(Some(Source::View(text("m.mmd", RULES))));
        h.run_steps(2);
        h.state_mut().selected = Some(NodeRef::Entity(idx(&h, "A")));
        h.state_mut().details_tab = Tab::Rules;
        h.run_steps(2);
        for open in [1, 0] {
            click(&mut h, "name_set");
            assert_eq!(shown(&h, "Lists show it."), open);
        }
        // The links above the list open and close every row.
        click(&mut h, "open all");
        assert_eq!((shown(&h, "Lists show it."), shown(&h, "#core")), (1, 1));
        click(&mut h, "close all");
        assert_eq!((shown(&h, "Lists show it."), shown(&h, "#core")), (0, 0));
    }

    #[test]
    fn the_details_of_an_entity_are_on_tabs() {
        let mut h = headless(Some(Source::View(text("m.mmd", RULES))));
        h.run_steps(2);
        h.state_mut().selected = Some(NodeRef::Entity(idx(&h, "A")));
        h.run_steps(2);
        // A tab says how many it holds; the lifecycle of a field counts as a rule.
        for tab in ["Fields 2", "Rules 3", "Relationships 1"] {
            assert_eq!(shown(&h, tab), 1, "{tab}");
        }
        // The fields come first. One part is shown at a time.
        let parts = |h: &Harness<'static, ErApp>| (h.state().details_tab, shown(h, RULE_MARK), shown(h, "Lifecycle of name"), shown(h, "B"));
        assert_eq!(parts(&h), (Tab::Fields, 1, 0, 1));
        click(&mut h, "Rules 3");
        assert_eq!(parts(&h), (Tab::Rules, 0, 1, 1));
        click(&mut h, "Relationships 1");
        assert_eq!(parts(&h), (Tab::Relationships, 0, 0, 2), "B is in the tree on the left, and the other end of a relationship");
        // The part stays when another entity is selected.
        h.state_mut().selected = Some(NodeRef::Entity(idx(&h, "B")));
        h.run_steps(2);
        assert_eq!((h.state().details_tab, shown(&h, "Relationships 1"), shown(&h, "A")), (Tab::Relationships, 1, 2));
        // A model without business rules has nothing to give a tab to: its panel is as it always
        // was, the fields and below them the relationships, whatever tab was shown last.
        let mut h = headless(Some(Source::View(text("m.mmd", ER))));
        h.state_mut().details_tab = Tab::Rules;
        h.run_steps(2);
        h.state_mut().selected = Some(NodeRef::Entity(idx(&h, "A")));
        h.run_steps(2);
        for (text, n) in [("Fields (2)", 1), ("Relationships (1)", 1), ("Fields 2", 0), ("Rules 0", 0), ("B", 2)] {
            assert_eq!(shown(&h, text), n, "{text}");
        }
    }

    #[test]
    fn a_chip_shows_one_kind_of_rule_alone() {
        let mut h = headless(Some(Source::View(text("m.mmd", RULES))));
        h.run_steps(2);
        h.state_mut().selected = Some(NodeRef::Entity(idx(&h, "A")));
        h.state_mut().details_tab = Tab::Rules;
        h.run_steps(2);
        // A chip per kind that is there, and one for all of them.
        for chip in ["all  2", "invariant  1", "transition  1"] {
            assert_eq!(shown(&h, chip), 1, "{chip}");
        }
        let listed = |h: &Harness<'static, ErApp>| (h.state().rule_kind, shown(h, "name_set"), shown(h, "core_kept"));
        assert_eq!(listed(&h), (None, 2, 2), "in the list on the left, and in the panel");
        click(&mut h, "transition  1");
        assert_eq!((listed(&h), shown(&h, "1 of 2")), ((Some(Kind::Transition), 1, 2), 1));
        // The same chip again shows every kind, and so does the chip for all.
        click(&mut h, "transition  1");
        assert_eq!(listed(&h), (None, 2, 2));
        click(&mut h, "invariant  1");
        click(&mut h, "all  2");
        assert_eq!(listed(&h), (None, 2, 2));
        // The choice is kept from entity to entity; a kind that nothing here is of hides nothing.
        h.state_mut().rule_kind = Some(Kind::Decision);
        h.run_steps(2);
        assert_eq!((shown(&h, "name_set"), shown(&h, "core_kept"), shown(&h, "all  2")), (2, 2, 1));
        // One kind only: nothing to choose from.
        h.state_mut().selected = None;
        h.run_steps(2);
        assert_eq!((shown(&h, "Rules about the whole model"), shown(&h, "all  1")), (1, 0));
    }

    #[test]
    fn a_decision_shows_its_table() {
        let t = "erDiagram\n    A {\n        int points\n        string tier\n    }\n    %% rule tier_of decision on A.tier, A.points: The tier follows from the points.\n    %% rule tier_of case: points<10 => tier=low\n    %% rule tier_of case: otherwise => tier=high\n";
        let mut h = headless(Some(Source::View(text("m.mmd", t))));
        h.run_steps(2);
        let a = idx(&h, "A");
        assert!(h.state().scene.as_ref().unwrap().findings.is_empty());
        h.state_mut().selected = Some(NodeRef::Entity(a));
        h.state_mut().details_tab = Tab::Rules;
        h.run_steps(2);
        assert_eq!((shown(&h, "tier_of"), shown(&h, "<10")), (2, 0), "the table is in the open row");
        open_rule(&mut h, "tier_of", true);
        assert_eq!((shown(&h, "<10"), shown(&h, "low"), shown(&h, "otherwise"), shown(&h, "high")), (1, 1, 1, 1));
    }

    #[test]
    fn rule_issues_show_in_the_status_line() {
        let broken = RULES.replace("on A.name", "on A.nam");
        let mut h = headless(Some(Source::View(text("m.mmd", &broken))));
        h.run_steps(2);
        let app = h.state();
        assert!(app.status.ends_with("· 3 rules · 1 issue"), "{}", app.status);
        let f = &app.scene.as_ref().unwrap().findings[0];
        assert_eq!((f.code.name(), f.line, f.rule.as_deref()), ("unknown-field", 7, Some("name_set")));
        assert!(f.message.contains("did you mean `name`"), "{}", f.message);
    }

    #[test]
    fn n_steps_through_rule_issues_in_a_plain_er_diagram() {
        let t = format!("{}    %% rule bee_rule invariant on B.zzz: Something about B.\n", RULES.replace("on A.name", "on A.nam"));
        let mut h = headless(Some(Source::View(text("m.mmd", &t))));
        h.run_steps(2);
        let (a, b) = (idx(&h, "A"), idx(&h, "B"));
        let ctx = h.ctx.clone();
        for (forward, entity) in [(true, a), (true, b), (true, a), (false, b)] {
            h.state_mut().apply(&ctx, Action::NextChange(forward), 0.0);
            assert_eq!(h.state().selected, Some(NodeRef::Entity(entity)));
        }
        h.run_steps(2);
        assert_eq!((shown(&h, "Issues (2)  —  N / Shift+N"), shown(&h, "Rules (4)")), (1, 1));
        // A step lands on the rules of the entity, and the rule with the issue is open: its row
        // says what is wrong without a click.
        let f = &h.state().scene.as_ref().unwrap().findings[1];
        let wrong = format!("{}: {}", f.code.name(), f.message);
        assert_eq!((h.state().details_tab, f.rule.as_deref(), shown(&h, &wrong)), (Tab::Rules, Some("bee_rule"), 1));
        let titles: Vec<String> = h.state().palette_items().into_iter().map(|i| i.title).collect();
        assert!(titles.iter().any(|t| t == "Next issue") && !titles.iter().any(|t| t == "Clear rule highlight"));
    }

    #[test]
    fn selecting_a_rule_shows_what_it_reaches_and_survives_a_reload() {
        let (_d, p, mut h) = er_file(RULES);
        let ctx = h.ctx.clone();
        let rule = |h: &Harness<'static, ErApp>, id: &str| {
            h.state().scene.as_ref().unwrap().diagram.rules.rules.iter().position(|r| r.id == id).unwrap()
        };
        let (core, b) = (rule(&h, "core_kept"), idx(&h, "B"));
        h.state_mut().selected = Some(NodeRef::Entity(b));
        h.state_mut().apply(&ctx, Action::SelectRule(Some(core)), 0.0);
        assert_eq!((h.state().rule, h.state().selected), (Some(core), None));
        h.run_steps(2);
        // The rule in full, and the one entity that carries the tag it is about.
        assert_eq!((shown(&h, "Selected rule"), shown(&h, "Reaches"), shown(&h, "A core entity is never deleted."), shown(&h, "#core")), (1, 1, 1, 1));
        assert!(h.state().palette_items().iter().any(|i| i.title == "Clear rule highlight"));
        // The file gains a rule above it: the selection follows the id.
        let text = std::fs::read_to_string(&p).unwrap().replace("    %% rule name_set invariant", "    %% rule zero_rule definition: A new first rule.\n    %% rule name_set invariant");
        std::fs::write(&p, text).unwrap();
        h.state_mut().apply(&ctx, Action::Reload, 0.0);
        assert_eq!((h.state().rule, rule(&h, "core_kept")), (Some(core + 1), core + 1));
        // Escape with nothing selected clears it.
        h.state_mut().apply(&ctx, Action::Up, 0.0);
        assert_eq!(h.state().rule, None);
    }

    #[test]
    fn focusing_a_rule_opens_only_its_groups() {
        let mut h = headless(Some(Source::View(Side::example())));
        h.run_steps(2);
        let ctx = h.ctx.clone();
        let r = h.state().scene.as_ref().unwrap().diagram.rules.rules.iter().position(|r| r.id == "refund_cap").unwrap();
        h.state_mut().apply(&ctx, Action::FocusRule(r), 0.0);
        let scene = h.state().scene.as_ref().unwrap();
        let open: Vec<&str> = (0..scene.grps.len()).filter(|&g| scene.grps[g].expanded).map(|g| scene.grouping.groups[g].name.as_str()).collect();
        assert_eq!(open, ["Payments"]);
        assert_eq!(h.state().rule, Some(r));
    }

    #[test]
    fn search_and_the_palette_find_rules() {
        let mut h = headless(Some(Source::View(text("m.mmd", RULES))));
        h.run_steps(2);
        let (a, b) = (idx(&h, "A"), idx(&h, "B"));
        let scene = h.state().scene.as_ref().unwrap();
        assert!(matches(scene, a, "name_set") && matches(scene, a, "#draft") && matches(scene, a, "never deleted"));
        assert!(!matches(scene, b, "name_set"));
        let items = h.state().palette_items();
        assert!(items.iter().any(|i| i.title.starts_with("name_set: Every") && i.needs_query));
        h.state_mut().search = "core_kept".into();
        h.run_steps(2);
        assert_eq!(shown(&h, "rule  core_kept"), 1);
    }

    #[test]
    fn diff_mode_lists_rule_changes_and_the_issues_of_the_new_version() {
        let new = RULES
            .replace("Every `A` has a name.", "Every `A` has a short name.")
            .replace("on #core", "on #cor")
            .replace("draft --> dropped", "draft --> gone");
        let mut h = headless(Some(Source::Diff { old: text("old.mmd", RULES), new: text("new.mmd", &new) }));
        h.run_steps(2);
        assert_eq!(h.state().status, "old.mmd → new.mmd · entities ~1 · rules ~2 · lifecycles ~1 · 1 issue");
        for row in ["Changes (4)  —  N / Shift+N", "~ A", "~ rule name_set", "~ rule core_kept", "~ lifecycle A.name", "Issues in the new version (1)", "11: unknown-tag · core_kept"] {
            assert_eq!(shown(&h, row), 1, "{row}");
        }
        // The rule about a tag changed, but only the entity that a changed rule names is a changed entity.
        let (a, b) = (idx(&h, "A"), idx(&h, "B"));
        let ctx = h.ctx.clone();
        h.state_mut().apply(&ctx, Action::NextChange(true), 0.0);
        assert_eq!(h.state().selected, Some(NodeRef::Entity(a)));
        h.state_mut().apply(&ctx, Action::NextChange(true), 0.0);
        assert_eq!(h.state().selected, Some(NodeRef::Entity(a)), "B is the same");
        assert_eq!(h.state().scene.as_ref().unwrap().entity_status(b), Status::Same);
        h.run_steps(2);
        // The step lands on the part that differs, the rules; and a rule that differs is open.
        assert_eq!(h.state().details_tab, Tab::Rules);
        for line in ["rule changed: name_set (statement)", "~ name_set", "changed: statement", "was: Every A has a name.", "~ Lifecycle of name", "changed: +draft → gone, −draft → dropped"] {
            assert_eq!(shown(&h, line), 1, "{line}");
        }
        // A rule row selects the rule: what it reaches is outlined, and the panel shows the rule.
        let core = h.state().scene.as_ref().unwrap().diagram.rules.rules.iter().position(|r| r.id == "core_kept").unwrap();
        h.state_mut().apply(&ctx, Action::SelectRule(Some(core)), 0.0);
        h.run_steps(2);
        assert_eq!((shown(&h, "Selected rule"), shown(&h, "changed: targets"), shown(&h, "Reaches")), (1, 1, 1));
        // The same file on both sides: nothing differs, rules included.
        let mut h = headless(Some(Source::Diff { old: text("old.mmd", RULES), new: text("new.mmd", RULES) }));
        h.run_steps(2);
        assert_eq!(h.state().status, "old.mmd → new.mmd · no differences");
        assert_eq!(shown(&h, "No differences."), 1);
    }

    #[test]
    #[ignore = "needs a GPU; writes PNGs for manual inspection"]
    fn render_rules() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/screenshots/rules");
        std::fs::create_dir_all(&dir).unwrap();
        let example = |theme: egui::Theme| {
            Harness::builder()
                .with_size(vec2(1480.0, 920.0))
                .with_theme(theme)
                .wgpu()
                .build_eframe(|cc| ErApp::new(cc, Some(Source::View(Side::example()))))
        };
        let mut h = example(egui::Theme::Dark);
        let shot = |h: &mut Harness<'_, ErApp>, name: &str| {
            h.run_steps(90);
            h.render().unwrap().save(dir.join(format!("{name}.png"))).unwrap();
        };
        let ctx = h.ctx.clone();
        let entity = |h: &Harness<'_, ErApp>, id: &str| h.state().scene.as_ref().unwrap().diagram.entity_index(id).unwrap();
        let rule = |h: &Harness<'_, ErApp>, id: &str| {
            h.state().scene.as_ref().unwrap().diagram.rules.rules.iter().position(|r| r.id == id).unwrap()
        };
        let open = |h: &Harness<'_, ErApp>, id: &str| rule_view::set_open(&h.ctx, h.state().scene.as_ref().unwrap(), rule(h, id), true);
        shot(&mut h, "01-overview");
        // An entity with many rules: its fields, then its rules as closed rows, then two open.
        let payment = entity(&h, "PAYMENT");
        h.state_mut().apply(&ctx, Action::Reveal(payment), 0.0);
        h.state_mut().apply(&ctx, Action::Toggle(NodeRef::Entity(payment)), 0.0);
        shot(&mut h, "02-fields");
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Rules), 0.0);
        shot(&mut h, "03-rules-closed");
        open(&h, "payment_covers_order");
        shot(&mut h, "04-rules-one-open");
        h.state_mut().apply(&ctx, Action::OnlyKind(Some(Kind::Reaction)), 0.0);
        open(&h, "payment_failed_notice");
        shot(&mut h, "05-one-kind-alone");
        h.state_mut().apply(&ctx, Action::OnlyKind(None), 0.0);
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Relationships), 0.0);
        shot(&mut h, "06-relationships");
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Rules), 0.0);
        // The panel dragged wide: the rows show more of a statement, the details keep their column.
        // The edge of the panel is grabbed just inside it: on the line, the canvas takes the drag.
        let edge = h.state().canvas.right_center() + vec2(2.0, 0.0);
        h.hover_at(edge);
        h.run_steps(2);
        h.drag_at(edge);
        h.run_steps(2);
        h.hover_at(edge - vec2(220.0, 0.0));
        h.run_steps(2);
        h.drop_at(edge - vec2(220.0, 0.0));
        h.run_steps(2);
        assert!(h.state().canvas.right() < edge.x - 200.0, "the panel is wider now");
        shot(&mut h, "07-wide-panel");
        let account = entity(&h, "LOYALTY_ACCOUNT");
        h.state_mut().apply(&ctx, Action::Reveal(account), 0.0);
        open(&h, "loyalty_tier");
        shot(&mut h, "08-decision-table-wide");
        let r = rule(&h, "append_only");
        h.state_mut().apply(&ctx, Action::SelectRule(Some(r)), 0.0);
        shot(&mut h, "09-rule-selected");
        h.state_mut().apply(&ctx, Action::FocusRule(r), 0.0);
        shot(&mut h, "10-rule-focused");

        // The light theme.
        let mut h = example(egui::Theme::Light);
        h.run_steps(30);
        let payment = entity(&h, "PAYMENT");
        h.state_mut().apply(&ctx, Action::Reveal(payment), 0.0);
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Rules), 0.0);
        open(&h, "payment_covers_order");
        shot(&mut h, "11-light");
        let account = entity(&h, "LOYALTY_ACCOUNT");
        h.state_mut().apply(&ctx, Action::Reveal(account), 0.0);
        open(&h, "loyalty_tier");
        shot(&mut h, "12-light-decision-table");

        // An issue: the row of the rule is open and says what is wrong; its tab is marked.
        let broken = crate::source::EXAMPLE.replace("on PAYMENT.method_id:", "on PAYMENT.method:");
        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::View(text("broken.mmd", &broken)))));
        h.run_steps(30);
        h.state_mut().apply(&ctx, Action::NextChange(true), 0.0);
        assert_eq!((h.state().selected, h.state().details_tab), (Some(NodeRef::Entity(entity(&h, "PAYMENT"))), Tab::Rules));
        shot(&mut h, "13-issue");
        h.state_mut().apply(&ctx, Action::DetailsTab(Tab::Fields), 0.0);
        shot(&mut h, "14-issue-marked-on-its-tab");

        // Diff mode: a changed statement, a changed table (which opens a gap), a lifecycle that
        // lost a transition, a removed rule.
        let new = crate::source::EXAMPLE
            .replace("never exceeds `PAYMENT.amount`.", "never exceeds `PAYMENT.amount` less the fees.")
            .replace("points>=5000 => tier=gold", "points>=6000 => tier=gold")
            .replace("    %% lifecycle PAYMENT.status: pending --> failed\n", "")
            .replace("    %% rule category_tree invariant on CATEGORY.parent_id: A category is never its own ancestor.\n", "");
        let mut h = Harness::builder()
            .with_size(vec2(1480.0, 920.0))
            .wgpu()
            .build_eframe(|cc| ErApp::new(cc, Some(Source::Diff { old: Side::example(), new: text("new.mmd", &new) })));
        h.run_steps(30);
        // PAYMENT, REFUND, LOYALTY_ACCOUNT and CATEGORY are named by what differs; the issue is the gap.
        assert_eq!(h.state().status, "commerce.mmd → new.mmd · entities ~4 · rules −1 ~2 · lifecycles ~1 · 1 issue");
        // N steps to what differs, and lands on the part that does: the rules.
        for name in ["15-diff-first", "16-diff-second", "17-diff-third", "18-diff-fourth"] {
            h.state_mut().apply(&ctx, Action::NextChange(true), 0.0);
            assert_eq!(h.state().details_tab, Tab::Rules);
            shot(&mut h, name);
        }
    }

    #[test]
    fn er_rename_carries_rule_lines_and_undoes_in_one_step() {
        let (_d, p, mut h) = er_file(RULES);
        let ctx = h.ctx.clone();
        let rename = |h: &mut Harness<'static, ErApp>| {
            let a = idx(h, "A");
            h.state_mut().apply(&ctx, Action::RenameEntity(a), 0.0);
            h.state_mut().er.rename.as_mut().expect("rename window").1 = "Z".into();
            h.state_mut().er_commit_rename(&ctx);
        };
        rename(&mut h);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("%% rule name_set invariant on Z.name: #draft Every `Z` has a name."), "{text}");
        assert!(h.state().scene.as_ref().unwrap().findings.is_empty());
        h.state_mut().apply(&ctx, Action::Undo, 0.0);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), RULES);
        // A rule line changed in another editor after the rename: the undo is refused as a whole.
        rename(&mut h);
        let edited = std::fs::read_to_string(&p).unwrap().replace("has a name.", "has a real name.");
        std::fs::write(&p, &edited).unwrap();
        h.state_mut().apply(&ctx, Action::Undo, 0.0);
        assert!(h.state().status.contains("changed"), "{}", h.state().status);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), edited);
    }

    #[test]
    fn deleting_what_rules_name_says_so_and_reports_them() {
        let (_d, p, mut h) = er_file(RULES);
        let ctx = h.ctx.clone();
        let found = |h: &Harness<'static, ErApp>| -> Vec<&'static str> {
            h.state().scene.as_ref().unwrap().findings.iter().map(|f| f.code.name()).collect()
        };
        let a = idx(&h, "A");
        h.state_mut().apply(&ctx, Action::DeleteField(a, 1), 0.0);
        assert!(h.state().status.ends_with("removed field name · 1 rule still names it"), "{}", h.state().status);
        assert_eq!(found(&h), ["unknown-field", "unknown-field"], "the rule and the lifecycle of the field");
        assert!(std::fs::read_to_string(&p).unwrap().contains("%% rule name_set invariant on A.name:"));
        h.state_mut().apply(&ctx, Action::Undo, 0.0);
        assert!(found(&h).is_empty());
        let a = idx(&h, "A");
        h.state_mut().apply(&ctx, Action::DeleteEntity(a), 0.0);
        h.run_steps(2);
        assert_eq!(shown(&h, "1 rule names it. Rules stay in the file and are reported as issues until they are changed there."), 1);
        h.state_mut().er_commit_delete(&ctx);
        assert_eq!(found(&h), ["unknown-entity", "unknown-tag", "unknown-entity"]);
        assert!(std::fs::read_to_string(&p).unwrap().contains("%% rule name_set invariant on A.name:"));
    }
}
