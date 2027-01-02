mod elements;
mod interaction;
mod preview;
mod properties;
mod toolbox;

use self::interaction::Interaction;
pub(super) use self::preview::LiveElement;
use self::toolbox::Toolbox;
use super::Modifiers;
use super::history::{Change, History};
use super::picker::{Choice, Picker};
use super::scene::{Element, ElementId, ElementKind, Point, Style};
use super::selection;
use super::text_edit::{TextEdit, TextInputBatch};
use crate::config::{BindingAction, Property, ToolDefinition};
use crate::tool::{Primitive, ToolId};
use crate::{Rgba, WorkspaceId};
use std::sync::Arc;

const HIDDEN: usize = 3;

#[derive(Default)]
struct Document {
    elements: Vec<Element>,
    history: History,
}

impl Document {
    fn element_index(&self, id: ElementId) -> Option<usize> {
        self.elements.iter().position(|element| element.id == id)
    }

    /// The elements with `ids` in stacking order, found in one pass since it differs from ID order.
    fn elements_in(&self, ids: &[ElementId]) -> impl Iterator<Item = &Element> {
        let ids = sorted(ids.iter().copied());
        self.elements
            .iter()
            .filter(move |element| ids.binary_search(&element.id).is_ok())
    }

    fn clear(&mut self) -> bool {
        if self.elements.is_empty() {
            return false;
        }
        let elements = std::mem::take(&mut self.elements);
        self.history
            .record(elements.into_iter().map(Change::Remove), false);
        true
    }

    /// Moves the elements of matching workspaces and their history into a new document.
    fn take(&mut self, matches: impl Fn(WorkspaceId) -> bool) -> Self {
        let taken = |element: &Element| element.workspace.is_some_and(&matches);
        let ids = sorted(
            self.elements
                .iter()
                .chain(self.history.removed())
                .filter(|element| taken(element))
                .map(|element| element.id),
        );
        Self {
            elements: self
                .elements
                .extract_if(.., |element| taken(element))
                .collect(),
            history: self.history.take(&ids),
        }
    }

    fn merge(&mut self, other: Self) {
        self.elements.extend(other.elements);
        self.elements.sort_unstable_by_key(|element| element.order);
        self.history.merge(other.history);
    }

    fn translate(&mut self, offset: Point) {
        for element in &mut self.elements {
            element.translate(offset);
        }
        self.history.translate(offset);
    }

    /// Replaces the changed elements and records their previous states as one undo step.
    fn update(
        &mut self,
        merge: bool,
        ids: impl IntoIterator<Item = ElementId>,
        mut change: impl FnMut(&Element) -> Option<(ElementKind, Style)>,
    ) -> bool {
        let ids = sorted(ids);
        let mut updates = Vec::new();
        for element in &mut self.elements {
            if ids.binary_search(&element.id).is_err() {
                continue;
            }
            if let Some((kind, style)) = change(element) {
                let (kind, style) = element.replace(kind, style);
                updates.push(Change::Update(element.id, kind, style));
            }
        }
        let changed = !updates.is_empty();
        if changed {
            self.history.record(updates, merge);
        }
        changed
    }
}

#[derive(Clone, Copy, PartialEq)]
enum AdjustmentTarget {
    Property(Property),
    Rotation,
}

pub(crate) enum Action {
    /// A configured shortcut and whether Shift extends a text selection.
    Shortcut(BindingAction, bool),
    InsertText(String),
    PasteText(String),
    ApplyTextInput(TextInputBatch),
}

#[derive(Default)]
pub(crate) struct EditorEffect {
    pub changed: bool,
    pub deactivate: bool,
    pub feedback: Option<String>,
}

pub(crate) struct Editor {
    toolbox: Toolbox,
    // The tools of inactive canvases, indexed by canvas.
    parked_toolboxes: [Toolbox; 3],
    document: Document,
    // The documents of inactive canvases, indexed by canvas, then the desktop annotations of
    // inactive workspaces.
    parked: [Document; HIDDEN + 1],
    // The workspace with input, if the compositor reports it.
    workspace: Option<WorkspaceId>,
    // New annotations belong to `workspace` instead of all workspaces.
    pub(in crate::draw) per_workspace: bool,
    pub(in crate::draw) canvas: super::Canvas,
    pub(crate) presentation: bool,
    pub(in crate::draw) presentation_settings: crate::config::PresentationSettings,
    selected: Vec<ElementId>,
    copied: Vec<Element>,
    interaction: Option<Interaction>,
    // Also the next stacking order above all elements.
    next_id: ElementId,
    lowest_order: i64,
    next_text_session: u64,
    picker: Option<Picker>,
    remember_last_tool: bool,
    remember_tool_properties: bool,
    // Consecutive wheel adjustments of one target merge into one undo step.
    adjusted: Option<AdjustmentTarget>,
}

impl Editor {
    pub(in crate::draw) fn switch_canvas(&mut self, canvas: super::Canvas) {
        if self.canvas != canvas {
            std::mem::swap(&mut self.document, &mut self.parked[self.canvas as usize]);
            std::mem::swap(&mut self.document, &mut self.parked[canvas as usize]);
            self.share_adjustments();
            std::mem::swap(
                &mut self.toolbox,
                &mut self.parked_toolboxes[self.canvas as usize],
            );
            std::mem::swap(
                &mut self.toolbox,
                &mut self.parked_toolboxes[canvas as usize],
            );
            self.canvas = canvas;
            // The wheel may differ between modes.
            if let Some(picker) = &mut self.picker {
                picker.hovered = None;
            }
            // Each edited image starts with an empty canvas.
            self.parked[super::Canvas::Image as usize] = Document::default();
        }
    }

    fn share_adjustments(&mut self) {
        for toolbox in &mut self.parked_toolboxes {
            self.toolbox.share_with(toolbox);
        }
    }

    pub(in crate::draw) fn canvas_elements(&self, canvas: super::Canvas) -> &[Element] {
        if self.canvas == canvas {
            &self.document.elements
        } else {
            &self.parked[canvas as usize].elements
        }
    }

    /// Moves the desktop annotations of `moved` workspaces, drops those of removed ones and hides
    /// those of inactive ones.
    pub(in crate::draw) fn update_workspaces(
        &mut self,
        moved: &[(WorkspaceId, Point)],
        existing: &[WorkspaceId],
        active: &[WorkspaceId],
    ) {
        let hidden = std::mem::take(&mut self.parked[HIDDEN]);
        let desktop = if self.canvas == super::Canvas::Desktop {
            &mut self.document
        } else {
            &mut self.parked[super::Canvas::Desktop as usize]
        };
        desktop.merge(hidden);
        for &(workspace, offset) in moved {
            let mut document = desktop.take(|id| id == workspace);
            document.translate(offset);
            desktop.merge(document);
        }
        desktop.take(|id| !existing.contains(&id));
        self.parked[HIDDEN] = desktop.take(|id| !active.contains(&id));
    }

    /// Drops the hidden desktop annotations of removed workspaces.
    pub(in crate::draw) fn prune_workspaces(&mut self, existing: &[WorkspaceId]) {
        self.parked[HIDDEN].take(|id| !existing.contains(&id));
    }

    /// Selects the workspace with input, committing text placed on the previous one.
    pub(in crate::draw) fn set_workspace(&mut self, workspace: Option<WorkspaceId>) -> bool {
        let committed = self.workspace != workspace && self.commit_text();
        self.workspace = workspace;
        committed
    }

    /// Image annotations stay until saved, even in presentation mode.
    fn annotations_fade(&self) -> bool {
        self.presentation && self.canvas != super::Canvas::Image
    }

    pub(in crate::draw) fn clear_whiteboard(&mut self) -> bool {
        if self.canvas == super::Canvas::Whiteboard {
            self.clear()
        } else {
            self.parked[super::Canvas::Whiteboard as usize].clear()
        }
    }

    pub(in crate::draw) fn new(settings: &crate::config::Settings) -> Self {
        Self {
            toolbox: Toolbox::new(&settings.modes[super::Canvas::Desktop as usize]),
            parked_toolboxes: settings.modes.each_ref().map(Toolbox::new),
            document: Document::default(),
            parked: Default::default(),
            workspace: None,
            per_workspace: settings.per_workspace_annotations,
            canvas: super::Canvas::Desktop,
            presentation: false,
            presentation_settings: settings.presentation,
            selected: Vec::new(),
            copied: Vec::new(),
            interaction: None,
            next_id: 1,
            lowest_order: 1,
            next_text_session: 1,
            picker: None,
            remember_last_tool: settings.remember_last_tool,
            remember_tool_properties: settings.remember_tool_properties,
            adjusted: None,
        }
    }

    pub(in crate::draw) fn reload(&mut self, settings: &crate::config::Settings) {
        let modes = &settings.modes;
        let next = &modes[self.canvas as usize];
        let active = &next.tools[self.toolbox.reloaded_tool(next).0];
        let tool_changed =
            active.id.as_ref() != self.tool_name() || active.primitive != self.primitive();
        if tool_changed || self.interaction.is_some() {
            self.finish_interaction();
        }
        if tool_changed {
            self.selected.clear();
        }
        // The new settings may separate what the current ones share.
        self.share_adjustments();
        self.toolbox.reload(next);
        for (toolbox, next) in self.parked_toolboxes.iter_mut().zip(modes) {
            toolbox.reload(next);
        }
        self.presentation_settings = settings.presentation;
        self.remember_last_tool = settings.remember_last_tool;
        self.remember_tool_properties = settings.remember_tool_properties;
        self.picker = None;
    }

    pub(in crate::draw) fn deactivate(&mut self, preserve_picker: bool) -> bool {
        let changed = self.finish_interaction();
        let clear_preview = !std::mem::take(&mut self.selected).is_empty()
            | (!preserve_picker && self.picker.take().is_some());
        changed | clear_preview
    }

    pub(in crate::draw) fn reset_tools(&mut self) -> bool {
        if self.remember_last_tool && self.remember_tool_properties {
            return false;
        }
        for toolbox in std::iter::once(&mut self.toolbox).chain(&mut self.parked_toolboxes) {
            let defaults = Toolbox::new(&toolbox.settings);
            if !self.remember_last_tool {
                toolbox.tool = defaults.tool;
                toolbox.last_non_eraser_tool = defaults.last_non_eraser_tool;
            }
            if !self.remember_tool_properties {
                toolbox.color = defaults.color;
                toolbox.properties = defaults.properties;
            }
        }
        self.adjusted = None;
        true
    }

    pub(crate) fn is_editing_text(&self) -> bool {
        matches!(self.interaction, Some(Interaction::EditingText(..)))
    }

    pub(in crate::draw) fn is_erasing(&self) -> bool {
        matches!(self.interaction, Some(Interaction::Erasing { .. }))
    }

    pub(crate) fn is_drawing_pen(&self) -> bool {
        matches!(self.interaction, Some(Interaction::Freehand(..)))
    }

    pub(super) fn text_edit(&self) -> Option<&TextEdit> {
        match &self.interaction {
            Some(Interaction::EditingText(_, edit)) => Some(edit),
            _ => None,
        }
    }

    fn text_edit_mut(&mut self) -> Option<&mut TextEdit> {
        match &mut self.interaction {
            Some(Interaction::EditingText(_, edit)) => Some(edit),
            _ => None,
        }
    }

    pub(in crate::draw) fn current_color(&self) -> Rgba {
        if let Some(edit) = self.text_edit() {
            edit.style.color
        } else if let Some(element) = self.selected.last().and_then(|id| self.element(*id)) {
            element.style.color
        } else {
            self.tool_style(self.color_tool()).color
        }
    }

    pub(crate) fn picker_active(&self) -> bool {
        self.picker.is_some()
    }

    pub(in crate::draw) fn handle_action(
        &mut self,
        action: Action,
        at: Option<Point>,
    ) -> EditorEffect {
        use BindingAction::*;
        let mut effect = EditorEffect::default();
        if let Action::ApplyTextInput(batch) = action {
            let submit = batch.submit;
            if let Some(edit) = self.text_edit_mut() {
                effect.changed = edit.apply_text_input(batch);
                if submit {
                    effect.changed |= self.commit_text();
                }
            }
            return effect;
        }
        let closed_picker = self.picker.take().is_some();
        if closed_picker && matches!(action, Action::Shortcut(Cancel, _)) {
            effect.changed = true;
            return effect;
        }
        if let Some(changed) = self.text_edit_mut().and_then(|edit| edit.apply(&action)) {
            effect.changed = changed;
        } else if let Action::Shortcut(binding, _) = action {
            match binding {
                Undo => effect.changed = self.step_history(false),
                Redo => effect.changed = self.step_history(true),
                SelectAll => effect.changed = self.select_all(),
                Copy => self.copy_selection(),
                Cut => {
                    self.copy_selection();
                    effect.changed = self.delete_selection();
                }
                Paste => effect.changed = at.is_some_and(|at| self.paste(at)),
                ToggleEraser => effect.changed = self.toggle_eraser(),
                ToggleFill | CycleShadow | ToggleGlobal => {
                    let adjustment = match binding {
                        ToggleFill => self.toggle_fill(),
                        CycleShadow => self.cycle_shadow(),
                        _ => self.toggle_global(),
                    };
                    effect.changed = adjustment.changed;
                    effect.feedback = adjustment.feedback;
                }
                Delete => effect.changed = self.delete_selection(),
                Clear => effect.changed = self.clear(),
                Cancel => {
                    let cancelled = self.cancel_interaction();
                    if cancelled || !std::mem::take(&mut self.selected).is_empty() {
                        effect.changed = true;
                    } else {
                        effect.deactivate = true;
                    }
                }
                CommitText => effect.changed = self.commit_text(),
                BringForward => effect.changed = self.reorder(true, false),
                SendBackward => effect.changed = self.reorder(false, false),
                BringToFront => effect.changed = self.reorder(true, true),
                SendToBack => effect.changed = self.reorder(false, true),
                // Text commands need an active edit.
                _ => {}
            }
        }
        effect.changed |= closed_picker;
        effect
    }

    pub(in crate::draw) fn open_picker(&mut self, center: Point) {
        self.picker = Some(Picker {
            center,
            hovered: None,
        });
    }

    pub(in crate::draw) fn picker_motion(&mut self, point: Point) -> bool {
        let Some(picker) = &mut self.picker else {
            return false;
        };
        let choice = picker.choice(
            point,
            self.toolbox.settings.palette.len(),
            self.toolbox.settings.tool_wheel.len(),
        );
        let changed = picker.hovered != choice;
        picker.hovered = choice;
        changed
    }

    pub(in crate::draw) fn picker_release(&mut self, point: Point, latch_center: bool) -> bool {
        let Some(picker) = self.picker else {
            return false;
        };
        let choice = picker.choice(
            point,
            self.toolbox.settings.palette.len(),
            self.toolbox.settings.tool_wheel.len(),
        );
        if choice.is_none() && latch_center {
            return false;
        }
        self.picker = None;
        match choice {
            Some(Choice::Color(index)) => {
                self.apply_color(self.toolbox.settings.palette[index]);
            }
            Some(Choice::Tool(index)) => {
                let id = self.toolbox.settings.tool_wheel[index];
                self.switch_tool_id(id);
            }
            None => {}
        }
        true
    }

    pub(in crate::draw) fn dismiss_picker(&mut self) -> bool {
        self.picker.take().is_some()
    }

    fn toggle_eraser(&mut self) -> bool {
        let next = self.effective_tool(super::ToolOverride::InvertEraser);
        self.switch_tool_id(next)
    }

    fn color_tool(&self) -> ToolId {
        if self.primitive() == Primitive::Eraser {
            self.toolbox
                .last_non_eraser_tool
                .unwrap_or_else(|| self.builtin(Primitive::Pen))
        } else {
            self.toolbox.tool
        }
    }

    pub(super) fn clear_preedit(&mut self) -> bool {
        self.text_edit_mut().is_some_and(TextEdit::clear_preedit)
    }

    fn make_text_edit(
        &mut self,
        id: Option<ElementId>,
        origin: Point,
        content: String,
        style: Style,
        scale: [f32; 2],
        font: std::sync::Arc<crate::text::TextFont>,
    ) -> TextEdit {
        let session = self.next_text_session;
        self.next_text_session = self.next_text_session.wrapping_add(1).max(1);
        TextEdit::new(session, id, origin, content, style, scale, font)
    }

    fn builtin(&self, primitive: Primitive) -> ToolId {
        ToolDefinition::builtin(&self.toolbox.settings.tools, primitive)
    }

    fn tool_style(&self, id: ToolId) -> Style {
        self.toolbox.properties[id.0].style(self.toolbox.color)
    }

    fn primitive(&self) -> Primitive {
        self.toolbox.settings.tools[self.toolbox.tool.0].primitive
    }

    fn effective_tool(&self, tool_override: super::ToolOverride) -> ToolId {
        match tool_override {
            super::ToolOverride::None => self.toolbox.tool,
            super::ToolOverride::InvertEraser if self.primitive() == Primitive::Eraser => self
                .toolbox
                .last_non_eraser_tool
                .unwrap_or_else(|| self.builtin(Primitive::Pen)),
            super::ToolOverride::Eraser | super::ToolOverride::InvertEraser => {
                self.builtin(Primitive::Eraser)
            }
        }
    }

    pub(in crate::draw) fn annotation_shadow(&self) -> super::Shadow {
        self.toolbox.settings.annotation_shadow
    }

    pub(crate) fn tool_name(&self) -> &str {
        &self.toolbox.settings.tools[self.toolbox.tool.0].id
    }

    pub(in crate::draw) fn resolve_tool(&self, id: &str) -> Result<ToolId, String> {
        ToolDefinition::find(&self.toolbox.settings.tools, id)
            .ok_or_else(|| format!("unknown tool {id:?}"))
    }

    pub(in crate::draw) fn switch_named_tool(&mut self, id: &str) -> Result<bool, String> {
        let id = self.resolve_tool(id)?;
        Ok(self.switch_tool_id(id))
    }

    fn switch_tool_id(&mut self, id: ToolId) -> bool {
        if self.toolbox.tool == id {
            return false;
        }
        self.picker = None;
        self.finish_interaction();
        self.selected.clear();
        self.toolbox.select(id);
        true
    }

    fn tool_font(&self, id: ToolId) -> Arc<crate::text::TextFont> {
        self.toolbox.settings.tools[id.0]
            .font
            .as_ref()
            .expect("text tools have fonts")
            .clone()
    }

    pub(in crate::draw) fn text_font(&self) -> Arc<crate::text::TextFont> {
        self.tool_font(self.builtin(Primitive::Text))
    }
}

fn drawing_kind(
    tool: Primitive,
    start: Point,
    current: Point,
    modifiers: Modifiers,
) -> ElementKind {
    match tool {
        Primitive::Line | Primitive::Arrow => ElementKind::Segment {
            points: [
                start,
                selection::constrained_endpoint(start, current, modifiers.shift),
            ],
            arrow: tool == Primitive::Arrow,
        },
        Primitive::Triangle => ElementKind::Triangle {
            vertices: selection::triangle_from_drag(start, current, modifiers),
        },
        Primitive::Rectangle | Primitive::Ellipse => {
            let (min, max) =
                selection::constrained_box(start, current, modifiers.shift, modifiers.alt);
            ElementKind::boxed(tool == Primitive::Ellipse, min, max)
        }
        Primitive::Pen | Primitive::Text | Primitive::Eraser | Primitive::Select => unreachable!(),
    }
}

/// IDs sorted for membership tests by binary search.
fn sorted(ids: impl IntoIterator<Item = ElementId>) -> Vec<ElementId> {
    let mut ids: Vec<_> = ids.into_iter().collect();
    ids.sort_unstable();
    ids
}
