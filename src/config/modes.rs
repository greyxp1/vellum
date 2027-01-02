//! Drawing settings that a mode's table can change.

use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use toml::Spanned;
use toml::de::{DeTable, DeValue, Deserializer};

use super::{DrawingSettings, FileConfig, Settings, ToolDefinition};
use crate::tool::Primitive;

/// The mode tables, indexed by canvas.
const MODES: [&str; 3] = ["desktop", "whiteboard", "image"];

/// The top-level settings that mode tables accept.
const DRAWING_SETTINGS: [&str; 15] = [
    "color",
    "cursor",
    "default_tool",
    "filled",
    "font",
    "opacity",
    "palette",
    "roundness",
    "shadow",
    "size",
    "size_range",
    "steps",
    "stops",
    "tool_wheel",
    "tools",
];

/// Top-level-only settings that cannot be set inside a mode table.
const TOP_LEVEL_ONLY: [&str; 11] = [
    "annotations_visible",
    "clear_on_cancel",
    "draw_on",
    "feedback_ms",
    "freeze_on_activate",
    "keybinds",
    "per_workspace_annotations",
    "presentation",
    "remember_last_tool",
    "remember_tool_settings",
    "text_keybinds",
];

impl Settings {
    pub(super) fn parse(source: &str, directory: &Path) -> Result<Self, String> {
        let read = |table| {
            FileConfig::deserialize(Deserializer::from(Spanned::new(0..source.len(), table)))
                .map_err(|mut error| {
                    error.set_input(Some(source));
                    error.to_string()
                })
        };
        let mut root = DeTable::parse(source)
            .map_err(|error| error.to_string())?
            .into_inner();
        let layers = MODES.map(|mode| take_layer(&mut root, mode));
        let mut file = read(root.clone())?;
        let base = Arc::new(DrawingSettings::resolve(&mut file, directory, None)?);
        let mut modes = [(); MODES.len()].map(|()| base.clone());
        for ((mode, layer), settings) in MODES.into_iter().zip(layers).zip(&mut modes) {
            let layer = layer?;
            if layer.is_empty() {
                continue;
            }
            check_mode_keys(&layer, mode)?;
            check_tools(&layer, &base, mode)?;
            let mut merged = root.clone();
            merge(&mut merged, layer.clone());
            let mut file = read(merged)?;
            let mut resolved = DrawingSettings::resolve(&mut file, directory, Some(&layer))
                .map_err(|error| format!("{mode}: {error}"))?;
            resolved.mark_separate(&base, &root, &layer);
            *settings = Arc::new(resolved);
        }
        Self::resolve(file, modes)
    }
}

/// Removes a mode's table, leaving the whiteboard's background color in place.
fn take_layer<'a>(root: &mut DeTable<'a>, mode: &str) -> Result<DeTable<'a>, String> {
    let Some((key, value)) = root.remove_entry(mode) else {
        return Ok(DeTable::new());
    };
    let span = value.span();
    let DeValue::Table(mut layer) = value.into_inner() else {
        return Err(format!("{mode} must be a table"));
    };
    if mode == "whiteboard"
        && let Some((name, background)) = layer.remove_entry("background")
    {
        let mut table = DeTable::new();
        table.insert(name, background);
        root.insert(key, Spanned::new(span, DeValue::Table(table)));
    }
    Ok(layer)
}

fn check_mode_keys(layer: &DeTable, mode: &str) -> Result<(), String> {
    for key in layer.keys() {
        let name = key.get_ref().as_ref();
        if DRAWING_SETTINGS.contains(&name) {
            continue;
        }
        if name == "background" {
            return Err(format!(
                "background can only be set in [whiteboard], not [{mode}]"
            ));
        }
        if TOP_LEVEL_ONLY.contains(&name) {
            return Err(format!(
                "{name} cannot be set in [{mode}]. It only works at the top level"
            ));
        }
        let mut valid: Vec<&str> = DRAWING_SETTINGS.to_vec();
        if mode == "whiteboard" {
            valid.insert(0, "background");
        }
        return Err(format!(
            "unknown setting {name:?} in [{mode}]. Expected one of: {}",
            valid.join(", ")
        ));
    }
    Ok(())
}

/// Checks that a mode only changes existing tools, so tool IDs are the same in every mode.
fn check_tools(layer: &DeTable, base: &DrawingSettings, mode: &str) -> Result<(), String> {
    let Some(DeValue::Table(tools)) = layer.get("tools").map(Spanned::get_ref) else {
        return Ok(());
    };
    for (id, config) in tools {
        let id = id.get_ref();
        if ToolDefinition::find(&base.tools, id).is_none() {
            return Err(format!("{mode}.tools.{id} needs a [tools.{id}] table"));
        }
        let DeValue::Table(config) = config.get_ref() else {
            continue;
        };
        if config.contains_key("type") {
            return Err(format!("{mode}.tools.{id}.type cannot be changed"));
        }
    }
    Ok(())
}

fn in_tool(table: &DeTable, id: &str, key: &str) -> bool {
    table
        .get("tools")
        .and_then(|tools| tools.get_ref().get(id))
        .is_some_and(|config| config.get_ref().get(key).is_some())
}

fn as_font_table<'a>(value: &mut Spanned<DeValue<'a>>) -> bool {
    let span = value.span();
    match value.get_mut() {
        DeValue::Table(_) => true,
        DeValue::String(family) => {
            let family = std::mem::take(family);
            let mut table = DeTable::new();
            table.insert(
                Spanned::new(span.clone(), "family".into()),
                Spanned::new(span.clone(), DeValue::String(family)),
            );
            *value = Spanned::new(span, DeValue::Table(table));
            true
        }
        _ => false,
    }
}

fn merge<'a>(base: &mut DeTable<'a>, layer: DeTable<'a>) {
    for (key, mut value) in layer {
        if let Some(existing) = base.get_mut(key.get_ref().as_ref()) {
            let both_tables = existing.get_ref().is_table() && value.get_ref().is_table();
            let both_fonts =
                key.get_ref() == "font" && as_font_table(existing) && as_font_table(&mut value);
            if both_tables || both_fonts {
                if let (DeValue::Table(base), DeValue::Table(layer)) =
                    (existing.get_mut(), value.into_inner())
                {
                    merge(base, layer);
                }
                continue;
            }
        }
        base.insert(key, value);
    }
}

impl DrawingSettings {
    /// Marks what this mode sets, even to the shared value, so adjustments to it stay in the mode.
    fn mark_separate(&mut self, base: &Self, root: &DeTable, layer: &DeTable) {
        self.separate_tool = layer.contains_key("default_tool");
        self.separate_color =
            layer.contains_key("color") || self.default_color != base.default_color;
        for (tool, base) in self.tools.iter_mut().zip(&base.tools) {
            let sets = |key: &str, global: Option<&str>| {
                in_tool(layer, &tool.id, key)
                    || !in_tool(root, &tool.id, key)
                        && global.is_some_and(|global| layer.contains_key(global))
            };
            let primitive = tool.primitive;
            let sized = !matches!(primitive, Primitive::Text | Primitive::Eraser);
            let fills = primitive.supports_fill();
            let set = [
                sets("size", sized.then_some("size")) || tool.size_range != base.size_range,
                sets("color", None),
                sets("opacity", primitive.supports_opacity().then_some("opacity")),
                sets(
                    "roundness",
                    primitive.supports_roundness().then_some("roundness"),
                ),
                sets("filled", fills.then_some("filled")),
                sets("shadow", primitive.supports_shadow().then_some("shadow")),
            ];
            let equal = tool.properties.equal_fields(&base.properties);
            tool.separate = std::array::from_fn(|field| set[field] || !equal[field]);
        }
    }
}
