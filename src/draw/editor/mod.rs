mod elements;
mod interaction;
mod preview;
mod properties;

use self::interaction::Interaction;
pub(super) use self::preview::LiveElement;
use super::Modifiers;
use super::history::{Change, History};
use super::picker::{Choice, Picker};
use super::scene::{Element, ElementId, ElementKind, Point, Style};
use super::selection;
use super::text_edit::{TextEdit, TextInputBatch};
use crate::config::{BindingAction, Property, ToolDefinition, ToolProperties};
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
    tool: ToolId,
    tools: Arc<[ToolDefinition]>,
    tool_properties: Vec<ToolProperties>,
    color: [f32; 3],
    default_color: [f32; 3],
    tool_wheel: Vec<ToolId>,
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
    default_tool: ToolId,
    last_non_eraser_tool: Option<ToolId>,
    remember_last_tool: bool,
    remember_tool_properties: bool,
    palette: Vec<Rgba>,
    // Consecutive wheel adjustments of one target merge into one undo step.
    adjusted: Option<AdjustmentTarget>,
}

impl Editor {
    pub(in crate::draw) fn switch_canvas(&mut self, canvas: super::Canvas) {
        if self.canvas != canvas {
            std::mem::swap(&mut self.document, &mut self.parked[self.canvas as usize]);
            std::mem::swap(&mut self.document, &mut self.parked[canvas as usize]);
            self.canvas = canvas;
            // Each edited image starts with an empty canvas.
            self.parked[super::Canvas::Image as usize] = Document::default();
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
        let tool = settings.default_tool;
        let last_non_eraser_tool =
            (settings.tools[tool.0].primitive != Primitive::Eraser).then_some(tool);
        let [r, g, b, _] = settings.default_color;
        Self {
            tool,
            tools: settings.tools.clone(),
            tool_properties: settings.tools.iter().map(|tool| tool.properties).collect(),
            color: [r, g, b],
            default_color: [r, g, b],
            tool_wheel: settings.tool_wheel.clone(),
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
            default_tool: tool,
            last_non_eraser_tool,
            remember_last_tool: settings.remember_last_tool,
            remember_tool_properties: settings.remember_tool_properties,
            palette: settings.palette.clone(),
            adjusted: None,
        }
    }

    pub(in crate::draw) fn reload(&mut self, settings: &crate::config::Settings) {
        let next = &settings.tools;
        let default_changed =
            self.tools[self.default_tool.0].id != next[settings.default_tool.0].id;
        let active = if default_changed {
            settings.default_tool
        } else {
            ToolDefinition::find(next, self.tool_name()).unwrap_or(settings.default_tool)
        };
        let tool_changed = next[active.0].id.as_ref() != self.tool_name()
            || next[active.0].primitive != self.primitive();
        if tool_changed || self.interaction.is_some() {
            self.finish_interaction();
        }
        if tool_changed {
            self.selected.clear();
        }
        self.last_non_eraser_tool = self
            .last_non_eraser_tool
            .map(|id| self.tools[id.0].id.as_ref())
            .and_then(|name| ToolDefinition::find(next, name))
            .filter(|id| next[id.0].primitive != Primitive::Eraser);
        self.tool_properties = next
            .iter()
            .map(|tool| {
                let mut properties = tool.properties;
                if let Some(id) = ToolDefinition::find(&self.tools, &tool.id)
                    && self.tools[id.0].primitive == tool.primitive
                {
                    let defaults = self.tools[id.0].properties;
                    let old = self.tool_properties[id.0];
                    if defaults.size == properties.size {
                        properties.size = tool.size_range.clamp(old.size);
                    }
                    if defaults.color == properties.color {
                        properties.color = old.color;
                    }
                    if defaults.opacity == properties.opacity {
                        properties.opacity = old.opacity;
                    }
                    if defaults.roundness == properties.roundness {
                        properties.roundness = old.roundness;
                    }
                    if defaults.filled == properties.filled {
                        properties.filled = old.filled;
                    }
                    if defaults.shadow == properties.shadow {
                        properties.shadow = old.shadow;
                    }
                }
                properties
            })
            .collect();
        self.tools = next.clone();
        self.tool = active;
        self.default_tool = settings.default_tool;
        let [r, g, b, _] = settings.default_color;
        if self.default_color != [r, g, b] {
            self.default_color = [r, g, b];
            self.color = self.default_color;
        }
        if self.primitive() != Primitive::Eraser {
            self.last_non_eraser_tool = Some(self.tool);
        }
        self.tool_wheel = settings.tool_wheel.clone();
        self.presentation_settings = settings.presentation;
        self.remember_last_tool = settings.remember_last_tool;
        self.remember_tool_properties = settings.remember_tool_properties;
        self.palette = settings.palette.clone();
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
        if !self.remember_last_tool {
            self.tool = self.default_tool;
            self.last_non_eraser_tool = None;
        }
        if !self.remember_tool_properties {
            self.color = self.default_color;
            for (properties, tool) in self.tool_properties.iter_mut().zip(self.tools.iter()) {
                *properties = tool.properties;
            }
        }
        if self.primitive() != Primitive::Eraser {
            self.last_non_eraser_tool = Some(self.tool);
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
        let choice = picker.choice(point, self.palette.len(), self.tool_wheel.len());
        let changed = picker.hovered != choice;
        picker.hovered = choice;
        changed
    }

    pub(in crate::draw) fn picker_release(&mut self, point: Point, latch_center: bool) -> bool {
        let Some(picker) = self.picker else {
            return false;
        };
        let choice = picker.choice(point, self.palette.len(), self.tool_wheel.len());
        if choice.is_none() && latch_center {
            return false;
        }
        self.picker = None;
        match choice {
            Some(Choice::Color(index)) => {
                self.apply_color(self.palette[index]);
            }
            Some(Choice::Tool(index)) => {
                let id = self.tool_wheel[index];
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
            self.last_non_eraser_tool
                .filter(|id| self.tools[id.0].primitive.supports_opacity())
                .unwrap_or_else(|| self.builtin(Primitive::Pen))
        } else {
            self.tool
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
        ToolDefinition::builtin(&self.tools, primitive)
    }

    fn tool_style(&self, id: ToolId) -> Style {
        self.tool_properties[id.0].style(self.color)
    }

    fn primitive(&self) -> Primitive {
        self.tools[self.tool.0].primitive
    }

    fn effective_tool(&self, tool_override: super::ToolOverride) -> ToolId {
        match tool_override {
            super::ToolOverride::None => self.tool,
            super::ToolOverride::InvertEraser if self.primitive() == Primitive::Eraser => self
                .last_non_eraser_tool
                .unwrap_or_else(|| self.builtin(Primitive::Pen)),
            super::ToolOverride::Eraser | super::ToolOverride::InvertEraser => {
                self.builtin(Primitive::Eraser)
            }
        }
    }

    pub(crate) fn tool_name(&self) -> &str {
        &self.tools[self.tool.0].id
    }

    pub(in crate::draw) fn resolve_tool(&self, id: &str) -> Result<ToolId, String> {
        ToolDefinition::find(&self.tools, id).ok_or_else(|| format!("unknown tool {id:?}"))
    }

    pub(in crate::draw) fn switch_named_tool(&mut self, id: &str) -> Result<bool, String> {
        let id = self.resolve_tool(id)?;
        Ok(self.switch_tool_id(id))
    }

    fn switch_tool_id(&mut self, id: ToolId) -> bool {
        if self.tool == id {
            return false;
        }
        self.picker = None;
        self.finish_interaction();
        self.selected.clear();
        self.tool = id;
        if self.primitive() != Primitive::Eraser {
            self.last_non_eraser_tool = Some(id);
        }
        true
    }

    fn tool_font(&self, id: ToolId) -> Arc<crate::text::TextFont> {
        self.tools[id.0]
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
