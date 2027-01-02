//! The selected tool and adjusted properties of one mode.

use std::sync::Arc;

use crate::config::{DrawingSettings, ToolDefinition, ToolProperties};
use crate::tool::{Primitive, ToolId};

pub(super) struct Toolbox {
    pub settings: Arc<DrawingSettings>,
    pub tool: ToolId,
    pub last_non_eraser_tool: Option<ToolId>,
    pub properties: Vec<ToolProperties>,
    pub color: [f32; 3],
}

impl Toolbox {
    pub fn new(settings: &Arc<DrawingSettings>) -> Self {
        let mut toolbox = Self {
            settings: settings.clone(),
            tool: settings.default_tool,
            last_non_eraser_tool: None,
            properties: settings.tools.iter().map(|tool| tool.properties).collect(),
            color: settings.default_color,
        };
        toolbox.select(settings.default_tool);
        toolbox
    }

    pub fn select(&mut self, tool: ToolId) {
        self.tool = tool;
        if self.settings.tools[tool.0].primitive != Primitive::Eraser {
            self.last_non_eraser_tool = Some(tool);
        }
    }

    /// Copies adjustments to a mode, except for what either mode sets itself.
    pub fn share_with(&self, other: &mut Self) {
        if !self.settings.separate_tool && !other.settings.separate_tool {
            other.tool = self.tool;
            other.last_non_eraser_tool = self.last_non_eraser_tool;
        }
        if !self.settings.separate_color && !other.settings.separate_color {
            other.color = self.color;
        }
        for (index, properties) in other.properties.iter_mut().enumerate() {
            let [ours, theirs] =
                [&self.settings, &other.settings].map(|settings| settings.tools[index].separate);
            let shared = std::array::from_fn(|field| !ours[field] && !theirs[field]);
            properties.copy_fields(&self.properties[index], shared);
        }
    }

    /// The tool to select once `next` applies.
    pub fn reloaded_tool(&self, next: &DrawingSettings) -> ToolId {
        let find = |id: ToolId| ToolDefinition::find(&next.tools, &self.settings.tools[id.0].id);
        find(self.tool)
            .filter(|_| find(self.settings.default_tool) == Some(next.default_tool))
            .unwrap_or(next.default_tool)
    }

    /// Applies new settings, keeping adjustments whose configured value did not change.
    pub fn reload(&mut self, next: &Arc<DrawingSettings>) {
        let mut fresh = Self::new(next);
        for (properties, tool) in fresh.properties.iter_mut().zip(&next.tools) {
            if let Some(id) = ToolDefinition::find(&self.settings.tools, &tool.id)
                && self.settings.tools[id.0].primitive == tool.primitive
            {
                let unchanged = self.settings.tools[id.0]
                    .properties
                    .equal_fields(properties);
                properties.copy_fields(&self.properties[id.0], unchanged);
                properties.size = tool.size_range.clamp(properties.size);
            }
        }
        if self.settings.default_color == next.default_color {
            fresh.color = self.color;
        }
        fresh.last_non_eraser_tool = self
            .last_non_eraser_tool
            .and_then(|id| ToolDefinition::find(&next.tools, &self.settings.tools[id.0].id))
            .filter(|id| next.tools[id.0].primitive != Primitive::Eraser);
        fresh.select(self.reloaded_tool(next));
        *self = fresh;
    }
}
