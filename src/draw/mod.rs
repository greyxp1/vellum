//! Editing actions, transient feedback and per-output damage.

mod decorations;
mod editor;
mod freehand;
mod history;
mod picker;
mod presentation;
mod scene;
mod selection;
mod text_edit;
mod triangle;

use self::decorations::tool_cursor_geometry;
use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::time::{Duration, Instant};

use crate::config::Property;
use crate::{OutputId, WorkspaceId};

pub(crate) use self::editor::Action;
pub(crate) use self::editor::Editor;
use self::editor::EditorEffect;
pub(crate) use self::scene::{ElementId, Point, Shadow, Style};
use self::selection::CursorShape;
use self::text_edit::TextEdit;
pub(crate) use self::text_edit::{Preedit, PreeditSpan, TextInputBatch, TextInputSnapshot};
use crate::tool::Primitive;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::PreeditHint;

// Room for annotation and cursor shadows.
const SHADOW_MARGIN: f64 = 10.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ToolOverride {
    #[default]
    None,
    Eraser,
    InvertEraser,
}

impl ToolOverride {
    pub(crate) fn from_eraser(enabled: bool) -> Self {
        if enabled { Self::Eraser } else { Self::None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ToolCursor {
    pub tool: Primitive,
    pub size: f32,
    pub roundness: f32,
    pub color: crate::Rgba,
}

const CIRCLE_KAPPA: f64 = 0.552_284_749_830_793_6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cursor {
    Hidden,
    Shape(CursorShape),
    Tool(ToolCursor),
}

impl Cursor {
    pub(crate) fn shape(self) -> Option<CursorShape> {
        match self {
            Self::Shape(hint) => Some(hint),
            Self::Hidden | Self::Tool(_) => None,
        }
    }
}

const ERROR_DURATION: Duration = Duration::from_secs(5);
const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);
// Keeps the outline while sweeping across gaps in looped strokes and hollow shapes.
const HOVER_CLEAR_DELAY: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Canvas {
    Desktop,
    Whiteboard,
    Image,
}

pub(crate) struct Presentation {
    pub canvas: Option<Canvas>,
    pub interactive: bool,
    pub background: Option<crate::Rgba>,
    /// The edited image and its scale in logical pixels.
    pub image: Option<(crate::render::Image, [f64; 2])>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

pub(crate) struct PenMotion {
    pub end: Point,
    pub bend: Option<Point>,
}

struct Feedback {
    text: crate::text::Text,
    anchor: Point,
    until: Instant,
}

struct OutputDamage {
    dirty: bool,
    viewport: Option<kurbo::Rect>,
}

pub(crate) struct DrawState {
    editor: Editor,
    outputs: BTreeMap<OutputId, OutputDamage>,
    feedback: Option<Feedback>,
    feedback_duration: Duration,
    caret_visible: bool,
    caret_until: Option<Instant>,
    tool_cursor: Option<(Point, ToolCursor)>,
    hovered: Option<ElementId>,
    hover_clear_at: Option<Instant>,
    fade_frame: Option<Instant>,
    cursor_shadow: bool,
    // Changes with committed annotations so outputs can reuse their last rendering.
    committed_revision: u64,
}

impl DrawState {
    pub(crate) fn select_tool(&mut self, tool: &str) -> Result<bool, String> {
        let was_editing_text = self.editor.is_editing_text();
        let changed = self.editor.switch_named_tool(tool)?;
        self.record(changed && was_editing_text);
        Ok(self.record_overlay(changed))
    }

    pub(crate) fn set_tool_setting(
        &mut self,
        tool: Option<&str>,
        setting: crate::cli::ToolSetting,
    ) -> Result<bool, String> {
        let changed = self.editor.set_tool_setting(tool, setting)?;
        self.record_overlay(changed && self.editor.picker_active());
        Ok(changed)
    }

    pub(crate) fn editor(&self) -> &Editor {
        &self.editor
    }

    pub(crate) fn switch_canvas(&mut self, canvas: Canvas) {
        self.editor.switch_canvas(canvas);
        self.record(true);
    }

    pub(crate) fn update_workspaces(
        &mut self,
        moved: &[(WorkspaceId, Point)],
        existing: &[WorkspaceId],
        active: &[WorkspaceId],
    ) {
        self.editor.update_workspaces(moved, existing, active);
        self.record(true);
    }

    pub(crate) fn prune_workspaces(&mut self, existing: &[WorkspaceId]) {
        self.editor.prune_workspaces(existing);
    }

    pub(crate) fn set_per_workspace(&mut self, enabled: bool) {
        self.editor.per_workspace = enabled;
    }

    pub(crate) fn set_workspace(&mut self, workspace: Option<WorkspaceId>) -> bool {
        let changed = self.editor.set_workspace(workspace);
        self.record(changed)
    }

    pub(crate) fn set_presentation(&mut self, enabled: bool) {
        let changed = self.editor.presentation != enabled;
        self.editor.presentation = enabled;
        self.record(changed);
    }

    pub(crate) fn clear_whiteboard(&mut self) -> bool {
        let changed = self.editor.clear_whiteboard();
        self.record(changed)
    }

    pub(super) fn new(settings: &crate::config::Settings) -> Self {
        let feedback_duration = settings.feedback_duration;
        let editor = Editor::new(settings);
        Self {
            editor,
            outputs: BTreeMap::new(),
            feedback: None,
            feedback_duration,
            caret_visible: true,
            caret_until: None,
            tool_cursor: None,
            hovered: None,
            hover_clear_at: None,
            fade_frame: None,
            cursor_shadow: settings.annotation_shadow != Shadow::None,
            committed_revision: 0,
        }
    }

    pub(crate) fn reload(&mut self, settings: &crate::config::Settings) {
        self.editor.reload(settings);
        self.feedback_duration = settings.feedback_duration;
        self.cursor_shadow = settings.annotation_shadow != Shadow::None;
        self.feedback = None;
        self.tool_cursor = None;
        self.set_hovered(None);
        self.record(true);
    }

    pub(crate) fn deactivate(&mut self, preserve_picker: bool) -> bool {
        let changed = self.editor.deactivate(preserve_picker)
            | self.feedback.take().is_some()
            | self.tool_cursor.take().is_some()
            | self.set_hovered(None);
        self.caret_until = None;
        self.record(changed)
    }

    pub(crate) fn reset_tools(&mut self) {
        let changed = self.editor.reset_tools();
        self.record(changed);
    }

    pub(crate) fn handle_action(&mut self, action: Action, at: Option<Point>) -> EditorEffect {
        let user_input = !matches!(action, Action::ApplyTextInput(_));
        let mut effect = self.editor.handle_action(action, at);
        if let (Some(label), Some(at)) = (effect.feedback.take(), at) {
            self.show_feedback(label, at, self.feedback_duration);
            effect.changed = true;
        }
        effect.changed |= (user_input || effect.changed) && self.show_caret();
        self.record(effect.changed);
        effect
    }

    pub(crate) fn pointer_down(
        &mut self,
        point: Point,
        modifiers: Modifiers,
        tool_override: ToolOverride,
    ) -> bool {
        let before = self.editor.interaction_bounds();
        let was_editing_text = self.editor.text_edit().is_some();
        let mut changed = self.editor.pointer_down(point, modifiers, tool_override);
        changed |= self.show_caret();
        if !was_editing_text && self.editor.has_preview() {
            self.damage_interaction(changed, before)
        } else {
            self.record(changed)
        }
    }

    pub(crate) fn pointer_motion(&mut self, point: Point, modifiers: Modifiers) -> bool {
        // Erasing edits the document while other gestures only change previews.
        let erasing = self.editor.is_erasing();
        let before = self.editor.interaction_bounds();
        let changed = self.editor.pointer_motion(point, modifiers);
        if changed {
            self.show_caret();
        }
        self.record(changed && erasing);
        self.damage_interaction(changed && !erasing, before);
        changed
    }

    pub(crate) fn pen_motion(&mut self, motion: PenMotion, modifiers: Modifiers) -> bool {
        self.interact(|editor| editor.pen_motion(motion, modifiers))
    }

    pub(crate) fn modifiers_changed(&mut self, modifiers: Modifiers) -> bool {
        self.interact(|editor| editor.modifiers_changed(modifiers))
    }

    pub(crate) fn pointer_up(&mut self, point: Point, modifiers: Modifiers) -> bool {
        let changed = self.editor.pointer_up(point, modifiers);
        if changed {
            self.show_caret();
        }
        self.record(changed)
    }

    pub(crate) fn finish_pointer_interaction(
        &mut self,
        point: Option<Point>,
        modifiers: Modifiers,
    ) -> bool {
        let changed = self.editor.finish_pointer_interaction(point, modifiers);
        if changed {
            self.show_caret();
        }
        self.record(changed)
    }

    pub(crate) fn set_tool_cursor(&mut self, cursor: Option<(Point, ToolCursor)>) -> bool {
        if self.tool_cursor == cursor {
            return false;
        }
        for (point, cursor) in [self.tool_cursor, cursor].into_iter().flatten() {
            self.damage_shadowed(tool_cursor_geometry(point, cursor).bounds());
        }
        self.tool_cursor = cursor;
        true
    }

    /// Outlines the hovered element, holding the current outline briefly over empty canvas
    /// (`Some(None)`) and clearing it immediately for `None`.
    pub(crate) fn set_hovered(&mut self, hovered: Option<Option<ElementId>>) -> bool {
        if hovered == Some(None)
            && self
                .hovered
                .is_some_and(|id| self.editor.hover_outline(id).is_some())
        {
            self.hover_clear_at
                .get_or_insert_with(|| Instant::now() + HOVER_CLEAR_DELAY);
            return false;
        }
        let hovered = hovered.flatten();
        self.hover_clear_at = None;
        if self.hovered == hovered {
            return false;
        }
        for id in [self.hovered, hovered].into_iter().flatten() {
            if let Some(bounds) = self.editor.hover_outline(id).and_then(|o| o.shape.bounds()) {
                self.damage_region(bounds);
            }
        }
        self.hovered = hovered;
        true
    }

    pub(crate) fn open_picker(&mut self, center: Point) {
        self.interact(|editor| {
            editor.open_picker(center);
            true
        });
    }

    pub(crate) fn picker_motion(&mut self, point: Point) -> bool {
        self.interact(|editor| editor.picker_motion(point))
    }

    pub(crate) fn picker_release(&mut self, point: Point, latch_center: bool) -> bool {
        let changed = self.editor.picker_release(point, latch_center);
        self.record(changed)
    }

    pub(crate) fn dismiss_picker(&mut self) -> bool {
        self.interact(Editor::dismiss_picker)
    }

    pub(crate) fn text_click_at(&mut self, point: Point, clicks: u8) -> Option<bool> {
        let mut changed = self.editor.text_click_at(point, clicks)?;
        changed |= self.show_caret();
        Some(self.record(changed))
    }

    pub(crate) fn adjust(&mut self, steps: f32, at: Point, modifiers: Modifiers) -> bool {
        let adjustment = if modifiers.alt {
            let step = if modifiers.shift {
                selection::ROTATION_SNAP
            } else {
                PI / 36.0
            };
            self.editor.rotate_selected(steps, step, modifiers.shift)
        } else if modifiers.shift {
            self.editor.adjust(Property::Roundness, steps)
        } else if modifiers.ctrl {
            self.editor.adjust(Property::Opacity, steps)
        } else {
            self.editor.adjust(Property::Size, steps)
        };
        self.record(adjustment.changed);
        if let Some(text) = adjustment.feedback {
            self.show_feedback(text, at, self.feedback_duration);
            self.record_overlay(true);
        }
        adjustment.hit_stop
    }

    pub(crate) fn has_image_annotations(&self) -> bool {
        self.editor.is_editing_text() || !self.editor.canvas_elements(Canvas::Image).is_empty()
    }

    pub(crate) fn show_error(&mut self, label: String, at: Point) {
        self.show_feedback(label, at, ERROR_DURATION);
        self.record_overlay(true);
    }

    fn show_feedback(&mut self, label: String, anchor: Point, duration: Duration) {
        self.feedback = Some(Feedback {
            text: crate::text::Text::new(label, self.editor.text_font(), 18.0),
            anchor,
            until: Instant::now() + duration,
        });
    }

    pub(crate) fn add_output(&mut self, output: OutputId) {
        self.outputs.insert(
            output,
            OutputDamage {
                dirty: true,
                viewport: None,
            },
        );
    }

    pub(crate) fn remove_output(&mut self, output: OutputId) {
        self.outputs.remove(&output);
    }

    pub(crate) fn text_input_snapshot(&self) -> Option<TextInputSnapshot<'_>> {
        self.editor.text_edit().map(|edit| edit.snapshot(None))
    }

    pub(crate) fn clipboard_text(&self) -> Option<String> {
        self.editor.text_edit().and_then(TextEdit::selected_text)
    }

    pub(crate) fn clear_preedit(&mut self) -> bool {
        if self.editor.clear_preedit() {
            self.show_caret();
            self.record(true)
        } else {
            false
        }
    }

    pub(crate) fn needs_render(&self, output: OutputId) -> bool {
        self.outputs.get(&output).is_some_and(|output| output.dirty)
    }

    pub(crate) fn damaged_outputs(&self) -> impl Iterator<Item = OutputId> + '_ {
        self.outputs
            .iter()
            .filter(|(_, damage)| damage.dirty)
            .map(|(&output, _)| output)
    }

    pub(crate) fn damage(&mut self, output: OutputId) {
        if let Some(output) = self.outputs.get_mut(&output) {
            output.dirty = true;
            // Presentation changes such as visibility or canvas selection bypass `record`.
            self.committed_revision += 1;
        }
    }

    fn damage_region(&mut self, bounds: kurbo::Rect) {
        let bounds = bounds.inflate(1.0, 1.0);
        for output in self.outputs.values_mut() {
            if output
                .viewport
                .is_none_or(|viewport| viewport.intersect(bounds).area() > 0.0)
            {
                output.dirty = true;
            }
        }
    }

    fn interact(&mut self, change: impl FnOnce(&mut Editor) -> bool) -> bool {
        let before = self.editor.interaction_bounds();
        let changed = change(&mut self.editor);
        self.damage_interaction(changed, before)
    }

    // Damages the outputs under a live gesture or picker before and after an uncommitted change.
    fn damage_interaction(&mut self, changed: bool, before: Option<kurbo::Rect>) -> bool {
        if !changed {
            return false;
        }
        let after = self.editor.interaction_bounds();
        if before.is_none() && after.is_none() {
            return self.record(true);
        }
        for bounds in [before, after] {
            self.damage_shadowed(bounds);
        }
        true
    }

    fn damage_shadowed(&mut self, bounds: Option<kurbo::Rect>) {
        if let Some(bounds) = bounds {
            self.damage_region(bounds.inflate(SHADOW_MARGIN, SHADOW_MARGIN));
        }
    }

    fn record(&mut self, changed: bool) -> bool {
        if changed {
            self.committed_revision += 1;
            self.fade_frame = self
                .editor
                .next_fade(Instant::now())
                .map(|next| self.fade_frame.map_or(next, |current| current.min(next)));
        }
        self.record_overlay(changed)
    }

    fn record_overlay(&mut self, changed: bool) -> bool {
        if changed {
            for output in self.outputs.values_mut() {
                output.dirty = true;
            }
        }
        changed
    }

    pub(crate) fn next_wakeup(&self) -> Option<Instant> {
        [
            self.feedback.as_ref().map(|feedback| feedback.until),
            self.caret_until,
            self.hover_clear_at,
            self.fade_frame,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn handle_timeouts(&mut self, now: Instant) -> bool {
        let fading = self.fade_frame.is_some_and(|until| now >= until);
        if fading {
            self.fade_frame = None;
            self.editor.expire_annotations(now);
        }
        let feedback_expired = self
            .feedback
            .take_if(|feedback| now >= feedback.until)
            .is_some();
        let hover_expired =
            self.hover_clear_at.is_some_and(|until| now >= until) && self.set_hovered(None);
        let mut changed = fading || feedback_expired || hover_expired;
        if self.caret_until.is_some_and(|until| now >= until) {
            if let Some(edit) = self.editor.text_edit() {
                if let Some(bounds) = edit.caret().and_then(|caret| caret.bounds()) {
                    self.damage_region(bounds);
                }
                self.caret_visible = !self.caret_visible;
                self.caret_until = Some(now + CARET_BLINK_INTERVAL);
                changed = true;
            } else {
                self.caret_until = None;
            }
        }
        self.record(fading);
        self.record_overlay(feedback_expired);
        changed
    }

    fn show_caret(&mut self) -> bool {
        if !self
            .editor
            .text_edit()
            .is_some_and(|edit| edit.caret().is_some())
        {
            self.caret_until = None;
            return false;
        }
        let changed = !self.caret_visible;
        self.caret_visible = true;
        self.caret_until = Some(Instant::now() + CARET_BLINK_INTERVAL);
        changed
    }
}
