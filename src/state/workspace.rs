//! Tracks active workspaces to show each one's annotations.

use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
    ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
};

use super::output::Output;
use super::{Mode, State};
use crate::draw::Point;
use crate::{OutputId, WorkspaceId};

#[derive(Default)]
pub(super) struct Workspaces {
    groups: Vec<Group>,
    workspaces: Vec<Workspace>,
    /// The workspaces whose annotations are shown.
    active: Vec<WorkspaceId>,
    removed: bool,
    next_id: WorkspaceId,
}

struct Group {
    handle: ExtWorkspaceGroupHandleV1,
    outputs: Vec<OutputId>,
}

struct Workspace {
    /// Unlike protocol IDs, never reused.
    id: WorkspaceId,
    handle: ExtWorkspaceHandleV1,
    group: Option<ExtWorkspaceGroupHandleV1>,
    active: bool,
    /// The origin of the workspace's output, which its annotations follow.
    origin: Option<Point>,
}

impl Workspace {
    fn outputs<'a>(&self, groups: &'a [Group]) -> &'a [OutputId] {
        groups
            .iter()
            .find(|group| self.group.as_ref() == Some(&group.handle))
            .map_or(&[], |group| &group.outputs)
    }
}

impl Workspaces {
    fn workspace_mut(&mut self, handle: &ExtWorkspaceHandleV1) -> Option<&mut Workspace> {
        self.workspaces
            .iter_mut()
            .find(|workspace| workspace.handle == *handle)
    }
}

impl State {
    /// Selects the active workspace of the output with input for new annotations.
    pub(super) fn select_workspace(&mut self) {
        let tracked = &self.workspaces;
        let output = self.input_output.or(self.keyboard_output);
        let workspace = output
            .filter(|_| self.mode == Mode::Desktop)
            .and_then(|output| {
                tracked.workspaces.iter().find(|workspace| {
                    workspace.active && workspace.outputs(&tracked.groups).contains(&output)
                })
            })
            .map(|workspace| workspace.id);
        self.render_requested |= self.draw.set_workspace(workspace);
    }

    /// Applies workspace switches, moves between outputs and removals to the annotations.
    pub(super) fn update_workspaces(&mut self) {
        let tracked = &mut self.workspaces;
        let mut moved = Vec::new();
        for workspace in &mut tracked.workspaces {
            // Annotations on a workspace spanning several outputs have no single origin to follow.
            if let [output] = workspace.outputs(&tracked.groups)
                && let Some(&Output { origin, .. }) = self.wayland.outputs.get(output)
                && let Some(previous) = workspace.origin.replace(origin)
                && previous != origin
            {
                moved.push((workspace.id, origin - previous));
            }
        }
        let active: Vec<_> = tracked
            .workspaces
            .iter()
            .filter(|workspace| workspace.active)
            .map(|workspace| workspace.id)
            .collect();
        let removed = std::mem::take(&mut tracked.removed);
        let active_changed = active != tracked.active;
        if !active_changed && moved.is_empty() && !removed {
            return;
        }
        let ids = tracked.workspaces.iter().map(|workspace| workspace.id);
        let existing: Vec<_> = ids.collect();
        if !active_changed && moved.is_empty() {
            self.draw.prune_workspaces(&existing);
            return;
        }
        if self.mode == Mode::Desktop {
            // The unfinished annotation belongs to the workspace it was started on.
            self.finish_gesture();
            self.end_interaction(true);
        }
        self.draw.update_workspaces(&moved, &existing, &active);
        self.workspaces.active = active;
        // A frozen screen shows the previous workspace. Thawing renders immediately.
        self.invalidate_freeze();
        self.refresh_cursor();
        // Ending a gesture releases the input it held on other outputs.
        self.update_output_input();
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _manager: &ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        use ext_workspace_manager_v1::Event;
        match event {
            Event::WorkspaceGroup { workspace_group } => state.workspaces.groups.push(Group {
                handle: workspace_group,
                outputs: Vec::new(),
            }),
            Event::Workspace { workspace } => {
                state.workspaces.next_id += 1;
                state.workspaces.workspaces.push(Workspace {
                    id: state.workspaces.next_id,
                    handle: workspace,
                    group: None,
                    active: false,
                    origin: None,
                });
            }
            Event::Done => state.update_workspaces(),
            _ => {}
        }
    }

    event_created_child!(State, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        use ext_workspace_group_handle_v1::Event;
        let workspaces = &mut state.workspaces;
        let Some(index) = workspaces
            .groups
            .iter()
            .position(|group| group.handle == *handle)
        else {
            return;
        };
        let outputs = &mut workspaces.groups[index].outputs;
        match event {
            Event::OutputEnter { output } => outputs.extend(output.data::<OutputId>()),
            Event::OutputLeave { output } => {
                outputs.retain(|id| Some(id) != output.data::<OutputId>());
            }
            Event::WorkspaceEnter { workspace } => {
                if let Some(workspace) = workspaces.workspace_mut(&workspace) {
                    workspace.group = Some(handle.clone());
                }
            }
            Event::WorkspaceLeave { workspace } => {
                if let Some(workspace) = workspaces.workspace_mut(&workspace) {
                    workspace.group.take_if(|group| *group == *handle);
                }
            }
            Event::Removed => {
                workspaces.groups.remove(index);
                handle.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qhandle: &QueueHandle<Self>,
    ) {
        use ext_workspace_handle_v1::Event;
        let tracked = &mut state.workspaces;
        match event {
            Event::State {
                state: WEnum::Value(state),
            } => {
                if let Some(workspace) = tracked.workspace_mut(handle) {
                    workspace.active = state.contains(ext_workspace_handle_v1::State::Active);
                }
            }
            Event::Removed => {
                let previous_len = tracked.workspaces.len();
                tracked
                    .workspaces
                    .retain(|workspace| workspace.handle != *handle);
                tracked.removed |= tracked.workspaces.len() != previous_len;
                handle.destroy();
            }
            _ => {}
        }
    }
}
