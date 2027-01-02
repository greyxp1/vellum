//! Overlay lifecycle and application state.

mod clipboard;
mod freeze;
mod image;
mod input;
mod output;
mod render;
mod status;
mod wayland;
mod workspace;

use wayland_client::QueueHandle;

use crate::OutputId;
use crate::cli::{Visibility, WhiteboardCommand};
use crate::config::{BindingAction, DrawOn};
use crate::draw::{self, Action, Canvas, Presentation};
use crate::render::GpuContext;
use input::PendingPenMotion;
use wayland::WaylandState;

const IMAGE_BACKGROUND: crate::Rgba = [0.1, 0.1, 0.1, 1.0];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Inactive,
    Desktop,
    Whiteboard,
    Image,
}

impl Mode {
    fn canvas(self) -> Canvas {
        match self {
            Self::Whiteboard => Canvas::Whiteboard,
            Self::Image => Canvas::Image,
            Self::Inactive | Self::Desktop => Canvas::Desktop,
        }
    }
}

impl Visibility {
    fn apply(self, visible: bool) -> bool {
        match self {
            Self::Show => true,
            Self::Hide => false,
            Self::Toggle => !visible,
        }
    }
}

pub(crate) struct State {
    pub fatal_error: Option<String>,
    mode: Mode,
    annotations_visible: bool,
    whiteboard_color: crate::Rgba,
    draw_on: DrawOn,
    selected_output: Option<OutputId>,
    input_output: Option<OutputId>,
    keyboard_output: Option<OutputId>,
    clear_on_cancel: bool,
    remember_presentation: bool,
    freeze: freeze::Freeze,
    image: Option<image::EditedImage>,
    pending_pen_motion: PendingPenMotion,
    render_requested: bool,
    workspaces: workspace::Workspaces,

    wayland: WaylandState,
    draw: draw::DrawState,
    keyboard: input::KeyboardState,
    text_input: input::TextInputState,
    pointer: input::PointerState,
    tablet: input::TabletState,
    clipboard: clipboard::Clipboard,

    gpu: Option<GpuContext>,
    qhandle: QueueHandle<State>,
}

impl State {
    pub(crate) fn can_reload(&self) -> bool {
        !self.pointer.input_grab_active()
            && !self.tablet.input_grab_active()
            && !self.draw.editor().is_editing_text()
            && !self.freeze.capturing()
    }

    pub(crate) fn reload(
        &mut self,
        settings: &crate::config::Settings,
        previous: &crate::config::Settings,
    ) {
        if self.draw_on != settings.draw_on {
            self.stop_freeze(false);
            self.draw_on = settings.draw_on;
            self.selected_output = if self.draws_on_one_output() {
                self.input_output.or(self.keyboard_output)
            } else {
                None
            };
        }
        if settings.annotations_visible != previous.annotations_visible {
            self.annotations_visible = settings.annotations_visible;
        }
        if settings.per_workspace_annotations != previous.per_workspace_annotations {
            self.draw
                .set_per_workspace(settings.per_workspace_annotations);
        }
        if settings.whiteboard_color != previous.whiteboard_color {
            self.whiteboard_color = settings.whiteboard_color;
        }
        self.clear_on_cancel = settings.clear_on_cancel;
        self.remember_presentation = settings.presentation.remember;
        self.freeze.on_activate = settings.freeze_on_activate;
        self.keyboard
            .reload(settings.keybinds.clone(), settings.text_keybinds.clone());
        self.draw.reload(settings);
        self.update_output_input();
        self.damage_presentation();
        self.refresh_cursor();
    }

    pub(crate) fn is_active(&self) -> bool {
        self.mode != Mode::Inactive
    }

    fn draws_on_one_output(&self) -> bool {
        self.draw_on == DrawOn::Current || self.mode == Mode::Image
    }

    pub(crate) fn is_whiteboard(&self) -> bool {
        self.mode == Mode::Whiteboard
    }

    pub(crate) fn set_input_active(&mut self, active: bool) {
        if !active {
            self.set_mode(Mode::Inactive);
        } else if !self.is_active() {
            self.set_mode(Mode::Desktop);
        }
    }

    /// Ends gestures and text edits, keeping an open picker and draining held input unless leaving
    /// drawing mode.
    fn end_interaction(&mut self, staying_active: bool) {
        let preserve_picker = staying_active && self.draw.editor().picker_active();
        self.pending_pen_motion.reset(None);
        self.keyboard.cancel_repeat();
        if !preserve_picker {
            self.cancel_gestures(staying_active);
        }
        self.draw.deactivate(preserve_picker);
        self.sync_text_input();
    }

    fn set_mode(&mut self, mode: Mode) {
        if self.mode == mode {
            return;
        }
        if self.mode == Mode::Image {
            self.finish_gesture();
        }
        let was_active = self.is_active();
        self.stop_freeze(true);
        self.end_interaction(was_active && mode != Mode::Inactive);
        if !self.close_image() {
            return;
        }
        self.draw.switch_canvas(mode.canvas());
        self.mode = mode;
        if !was_active || !self.is_active() {
            self.selected_output = None;
        }
        for output in self.wayland.outputs.values_mut() {
            if let Some(wgpu) = &mut output.wgpu {
                wgpu.release_picker();
            }
        }
        if self.is_active() {
            if self
                .keyboard_output
                .is_none_or(|id| !self.wayland.outputs.contains_key(&id))
            {
                self.keyboard_output = self.wayland.outputs.keys().next().copied();
            }
        } else {
            if !self.remember_presentation {
                self.draw.set_presentation(false);
            }
            self.draw.reset_tools();
            self.pointer.restore_cursor();
            self.tablet.restore_cursors();
        }
        if !was_active {
            if let Err(error) = self.raise_overlays() {
                self.fatal_error = Some(error);
                return;
            }
            self.freeze.defer_input = mode == Mode::Desktop && self.freeze.on_activate;
        }
        self.update_output_input();
        self.damage_presentation();
        self.refresh_cursor();
    }

    pub(crate) fn whiteboard(&mut self, command: WhiteboardCommand) {
        match command {
            WhiteboardCommand::Visibility(_) if self.mode == Mode::Image => {}
            WhiteboardCommand::Visibility(visibility) => {
                if visibility.apply(self.is_whiteboard()) {
                    self.set_mode(Mode::Whiteboard);
                } else if self.is_whiteboard() {
                    self.set_mode(Mode::Desktop);
                }
            }
            WhiteboardCommand::Clear => {
                if self.mode == Mode::Whiteboard {
                    self.clear();
                } else if self.draw.clear_whiteboard() {
                    self.request_render();
                }
            }
            WhiteboardCommand::Background { color } => {
                let color = crate::color_to_srgb(color);
                if self.whiteboard_color != color {
                    self.whiteboard_color = color;
                    if self.is_whiteboard() {
                        self.damage_presentation();
                    }
                }
            }
        }
    }

    pub(crate) fn set_presentation(&mut self, visibility: Visibility) {
        if self.mode == Mode::Image {
            return;
        }
        let enabled = visibility.apply(self.draw.editor().presentation);
        if enabled && !self.is_active() {
            self.set_mode(Mode::Desktop);
        }
        if enabled == self.draw.editor().presentation {
            return;
        }
        self.flush_pen_motion();
        self.end_interaction(true);
        self.draw.set_presentation(enabled);
        self.damage_presentation();
        self.refresh_cursor();
    }

    pub(crate) fn annotations(&mut self, visibility: Visibility) {
        let visible = visibility.apply(self.annotations_visible);
        if self.annotations_visible != visible {
            self.annotations_visible = visible;
            self.damage_presentation();
        }
    }

    fn presentation(&self, output: OutputId) -> Presentation {
        let selected = !self.draws_on_one_output() || self.selected_output == Some(output);
        let board = matches!(self.mode, Mode::Whiteboard | Mode::Image) && selected;
        let desktop_drawing = self.mode == Mode::Desktop;
        Presentation {
            canvas: if board {
                Some(self.mode.canvas())
            } else if desktop_drawing || self.annotations_visible {
                Some(Canvas::Desktop)
            } else {
                None
            },
            interactive: self.is_active() && selected,
            background: board.then_some(if self.mode == Mode::Image {
                IMAGE_BACKGROUND
            } else {
                self.whiteboard_color
            }),
            image: self
                .image
                .as_ref()
                .filter(|_| board)
                .and_then(|image| Some((image.texture.clone(), image.scale?))),
        }
    }

    fn damage_presentation(&mut self) {
        for (&id, output) in &mut self.wayland.outputs {
            output.commit_pending = true;
            self.draw.damage(id);
        }
        self.request_render();
    }

    pub(crate) fn clear(&mut self) {
        self.apply_action(Action::Shortcut(BindingAction::Clear, false));
    }

    pub(crate) fn select_tool(&mut self, tool: String) -> Result<(), String> {
        if tool != self.draw.editor().tool_name()
            && (self.pointer.input_grab_active() || self.tablet.input_grab_active())
        {
            return Err("finish the current gesture before selecting a tool".into());
        }
        if self.draw.select_tool(&tool)? {
            self.refresh_cursor();
            self.request_render();
        }
        Ok(())
    }

    pub(crate) fn set_tool_setting(
        &mut self,
        tool: Option<String>,
        setting: crate::cli::ToolSetting,
    ) -> Result<(), String> {
        if self.draw.set_tool_setting(tool.as_deref(), setting)? {
            self.refresh_cursor();
            self.request_render();
        }
        Ok(())
    }

    pub(crate) fn next_wakeup(&self) -> Option<std::time::Instant> {
        [
            self.draw.next_wakeup(),
            self.keyboard.next_wakeup(),
            self.freeze.next_wakeup(),
            self.image_fallback().map(|(deadline, _)| deadline),
            self.wayland
                .outputs
                .iter()
                .filter(|(id, _)| !self.freeze.hides(**id))
                .filter_map(|(_, output)| output.render_retry)
                .min(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub(crate) fn handle_timeouts(&mut self, now: std::time::Instant) {
        self.handle_freeze(now);
        if let Some((deadline, output)) = self.image_fallback()
            && now >= deadline
        {
            self.focus_output(output);
        }
        if let Some(action) = self.keyboard.repeat_action(
            now,
            self.draw
                .text_input_snapshot()
                .map(|snapshot| snapshot.session),
        ) {
            self.apply_action(action);
        }
        if self.draw.handle_timeouts(now) {
            // Fades and expiring feedback can change what lies under a still pointer.
            self.refresh_cursor();
            self.request_render();
        }
        if self.wayland.outputs.iter().any(|(id, output)| {
            !self.freeze.hides(*id) && output.render_retry.is_some_and(|deadline| now >= deadline)
        }) {
            self.request_render();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        for output in self.wayland.outputs.values_mut() {
            output.frozen_surface.take();
            output.wgpu.take();
        }
        self.gpu.take();
    }
}
