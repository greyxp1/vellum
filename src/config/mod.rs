mod font;
mod icon;
mod keybinds;
mod modes;
mod size;
mod watch;

pub(crate) use icon::{SvgCommand, SvgIcon, ToolIcon};
pub(crate) use watch::Config;

use font::FontConfig;
pub(crate) use keybinds::{BindingAction, Gesture, Input, Keybinds, MouseButton};
pub(crate) use size::SizeRange;
use size::SizeRangeConfig;

use crate::Rgba;
pub(crate) use crate::cli::MIN_OPACITY;
use crate::draw::{Shadow, Style};
use crate::tool::{Primitive, ToolId};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const CONFIG_FILE: &str = "vellum/config.toml";
const DEFAULT_TEXT_SIZE_STEP: f32 = 0.5;
const MAX_WHEEL_TOOLS: usize = 16;
const DEFAULT_PALETTE: [&str; 8] = [
    "#E84046", "#EF8F4F", "#EED14D", "#4DD54F", "#0483FA", "#7C58EA", "#EBEBEB", "#141414",
];

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FileConfig {
    keybinds: keybinds::KeybindConfig,
    text_keybinds: keybinds::KeybindConfig,
    draw_on: DrawOn,
    default_tool: Option<String>,
    remember_last_tool: Option<bool>,
    remember_tool_settings: Option<bool>,
    size: Option<f32>,
    size_range: SizeRangeConfig,
    steps: PerProperty<Option<f32>>,
    stops: PerProperty<Option<Vec<f32>>>,
    color: Option<String>,
    opacity: Option<f32>,
    roundness: Option<f32>,
    palette: Option<Vec<String>>,
    font: FontConfig,
    feedback_ms: Option<u64>,
    clear_on_cancel: bool,
    freeze_on_activate: bool,
    annotations_visible: Option<bool>,
    per_workspace_annotations: bool,
    #[allow(dead_code)]
    desktop: Option<()>,
    whiteboard: WhiteboardConfig,
    #[allow(dead_code)]
    image: Option<()>,
    filled: bool,
    shadow: Shadow,
    presentation: PresentationConfig,
    cursor: Option<bool>,
    tools: BTreeMap<String, ToolConfig>,
    tool_wheel: Option<Vec<String>>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WhiteboardConfig {
    background: Option<String>,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PresentationConfig {
    remember: Option<bool>,
    hold_ms: Option<u64>,
    fade_ms: Option<u64>,
    pen_effect: PenEffect,
    erase_ms: Option<EraseDuration>,
    erase_pace: ErasePace,
}

#[derive(Debug, serde::Deserialize)]
#[serde(
    untagged,
    expecting = "\"drawn\" or an integer duration in milliseconds"
)]
enum EraseDuration {
    Fixed(u64),
    Drawn(DrawnDuration),
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum DrawnDuration {
    Drawn,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ErasePace {
    Constant,
    #[default]
    Recorded,
}

#[derive(Clone, Copy)]
pub(crate) struct PresentationSettings {
    pub remember: bool,
    pub hold: Duration,
    pub fade_duration: Duration,
    pub pen_effect: PenEffect,
    pub erase_duration: Option<Duration>,
    pub erase_pace: ErasePace,
}

fn duration(name: &str, ms: u64, min: u64) -> Result<Duration, String> {
    if (min..=60_000).contains(&ms) {
        Ok(Duration::from_millis(ms))
    } else if min == 0 {
        Err(format!("{name} must not exceed 60000"))
    } else {
        Err(format!("{name} must be between {min} and 60000"))
    }
}

impl PresentationConfig {
    fn resolve(self) -> Result<PresentationSettings, String> {
        let name = |field| format!("presentation.{field}");
        Ok(PresentationSettings {
            remember: self.remember.unwrap_or(true),
            hold: duration(&name("hold_ms"), self.hold_ms.unwrap_or(3000), 0)?,
            fade_duration: duration(&name("fade_ms"), self.fade_ms.unwrap_or(1000), 1)?,
            pen_effect: self.pen_effect,
            erase_duration: match self.erase_ms {
                Some(EraseDuration::Fixed(ms)) => Some(duration(&name("erase_ms"), ms, 1)?),
                Some(EraseDuration::Drawn(_)) | None => None,
            },
            erase_pace: self.erase_pace,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PenEffect {
    #[default]
    Fade,
    Erase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DrawOn {
    #[default]
    All,
    Current,
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolConfig {
    r#type: Option<Primitive>,
    icon: Option<icon::IconConfig>,
    size: Option<f32>,
    size_range: Option<SizeRangeConfig>,
    #[serde(default)]
    steps: PerProperty<Option<f32>>,
    #[serde(default)]
    stops: PerProperty<Option<Vec<f32>>>,
    color: Option<String>,
    opacity: Option<f32>,
    roundness: Option<f32>,
    filled: Option<bool>,
    shadow: Option<Shadow>,
    font: Option<FontConfig>,
    cursor: Option<bool>,
}

impl ToolConfig {
    fn value(&self, property: Property) -> Option<f32> {
        match property {
            Property::Size => self.size,
            Property::Opacity => self.opacity,
            Property::Roundness => self.roundness,
        }
    }
}

pub(crate) struct ToolDefinition {
    pub id: Arc<str>,
    pub primitive: Primitive,
    pub icon: ToolIcon,
    pub properties: ToolProperties,
    pub size_range: SizeRange,
    pub steps: PerProperty<f32>,
    pub stops: PerProperty<Arc<[f32]>>,
    pub font: Option<Arc<crate::text::TextFont>>,
    pub cursor: bool,
    /// The properties that a mode adjusts separately from other modes.
    pub separate: ToolFields,
}

impl ToolDefinition {
    pub(crate) fn find(tools: &[Self], name: &str) -> Option<ToolId> {
        // Settings resolves the BTreeMap in name order.
        tools
            .binary_search_by(|tool| tool.id.as_ref().cmp(name))
            .ok()
            .map(ToolId)
    }

    pub(crate) fn preset(tools: &[Self], name: &str, primitive: Primitive) -> ToolId {
        Self::find(tools, name)
            .filter(|id| tools[id.0].primitive == primitive)
            .unwrap_or_else(|| Self::builtin(tools, primitive))
    }

    pub(crate) fn builtin(tools: &[Self], primitive: Primitive) -> ToolId {
        Self::find(tools, primitive.name()).expect("built-in tools are always registered")
    }
}

/// A flag for each field of `ToolProperties`, in order.
pub(crate) type ToolFields = [bool; 6];

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ToolProperties {
    pub size: f32,
    /// Replaces the shared color.
    pub color: Option<[f32; 3]>,
    pub opacity: f32,
    pub roundness: f32,
    pub filled: bool,
    pub shadow: Shadow,
}

impl ToolProperties {
    pub(crate) fn style(self, shared_color: [f32; 3]) -> Style {
        let [r, g, b] = self.color.unwrap_or(shared_color);
        Style {
            size: self.size,
            color: [r, g, b, self.opacity],
            roundness: self.roundness,
            filled: self.filled,
            shadow: self.shadow,
        }
    }

    pub(crate) fn equal_fields(&self, other: &Self) -> ToolFields {
        [
            self.size == other.size,
            self.color == other.color,
            self.opacity == other.opacity,
            self.roundness == other.roundness,
            self.filled == other.filled,
            self.shadow == other.shadow,
        ]
    }

    pub(crate) fn copy_fields(&mut self, from: &Self, fields: ToolFields) {
        let pick = |field: usize, own: Self| if fields[field] { *from } else { own };
        *self = Self {
            size: pick(0, *self).size,
            color: pick(1, *self).color,
            opacity: pick(2, *self).opacity,
            roundness: pick(3, *self).roundness,
            filled: pick(4, *self).filled,
            shadow: pick(5, *self).shadow,
        };
    }
}

/// A numeric tool property with a value, step size and stops.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Property {
    Size,
    Opacity,
    Roundness,
}

impl Property {
    const ALL: [Self; 3] = [Self::Size, Self::Opacity, Self::Roundness];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Opacity => "opacity",
            Self::Roundness => "roundness",
        }
    }

    pub(crate) fn supported(self, primitive: Primitive) -> bool {
        match self {
            Self::Size => primitive != Primitive::Select,
            Self::Opacity => primitive.supports_opacity(),
            Self::Roundness => primitive.supports_roundness(),
        }
    }

    pub(crate) fn bounds(self, size_range: SizeRange) -> (f32, f32) {
        match self {
            Self::Size => (size_range.min, size_range.max),
            Self::Opacity => (MIN_OPACITY, 1.0),
            Self::Roundness => (0.0, 1.0),
        }
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct PerProperty<T> {
    size: T,
    opacity: T,
    roundness: T,
}

impl<T> PerProperty<T> {
    fn try_new(mut resolve: impl FnMut(Property) -> Result<T, String>) -> Result<Self, String> {
        Ok(Self {
            size: resolve(Property::Size)?,
            opacity: resolve(Property::Opacity)?,
            roundness: resolve(Property::Roundness)?,
        })
    }

    pub(crate) fn get(&self, property: Property) -> &T {
        match property {
            Property::Size => &self.size,
            Property::Opacity => &self.opacity,
            Property::Roundness => &self.roundness,
        }
    }
}

fn valid_step(name: &str, value: f32) -> Result<f32, String> {
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("{name} must be greater than 0"));
    }
    Ok(value)
}

fn valid_stops(name: &str, values: &[f32], (min, max): (f32, f32)) -> Result<Arc<[f32]>, String> {
    if values
        .iter()
        .any(|value| !value.is_finite() || !(min..=max).contains(value))
    {
        return Err(format!("{name} values must be between {min} and {max}"));
    }
    let mut values = values.to_vec();
    values.sort_by(f32::total_cmp);
    values.dedup();
    Ok(Arc::from(values))
}

pub(super) struct Settings {
    pub(super) keybinds: Keybinds,
    pub(super) text_keybinds: Keybinds,
    pub(super) draw_on: DrawOn,
    /// The drawing settings of each mode, indexed by canvas.
    pub(super) modes: [Arc<DrawingSettings>; 3],
    pub(super) remember_last_tool: bool,
    pub(super) remember_tool_properties: bool,
    pub(super) feedback_duration: Duration,
    pub(super) presentation: PresentationSettings,
    pub(super) clear_on_cancel: bool,
    pub(super) freeze_on_activate: bool,
    pub(super) annotations_visible: bool,
    pub(super) per_workspace_annotations: bool,
    pub(super) whiteboard_color: Rgba,
}

/// Settings that can differ between modes.
pub(crate) struct DrawingSettings {
    pub tools: Vec<ToolDefinition>,
    pub default_tool: ToolId,
    pub tool_wheel: Vec<ToolId>,
    pub default_color: [f32; 3],
    pub palette: Vec<Rgba>,
    pub annotation_shadow: Shadow,
    /// Whether a mode keeps its own selected tool and shared color.
    pub separate_tool: bool,
    pub separate_color: bool,
}

impl DrawingSettings {
    fn resolve(
        file: &mut FileConfig,
        directory: &Path,
        mode_layer: Option<&toml::de::DeTable>,
    ) -> Result<Self, String> {
        let global_range = file
            .size_range
            .resolve(SizeRange::DEFAULT)
            .validate("size_range")?;
        let size = file.size.unwrap_or_else(|| global_range.clamp(5.0));
        if !global_range.contains(size) {
            return Err(format!(
                "size must be between {} and {} (adjust size_range to change the limit)",
                global_range.min, global_range.max
            ));
        }
        if let Some(opacity) = file.opacity
            && (!opacity.is_finite() || !(MIN_OPACITY..=1.0).contains(&opacity))
        {
            return Err(format!("opacity must be between {MIN_OPACITY} and 1"));
        }
        if let Some(roundness) = file.roundness
            && (!roundness.is_finite() || !(0.0..=1.0).contains(&roundness))
        {
            return Err("roundness must be between 0 and 1".into());
        }
        let palette = file
            .palette
            .take()
            .unwrap_or_else(|| DEFAULT_PALETTE.iter().map(ToString::to_string).collect());
        if !(2..=12).contains(&palette.len()) {
            return Err("palette must contain between 2 and 12 colors".into());
        }
        let palette = palette
            .iter()
            .map(|value| {
                crate::cli::visible_color(value)
                    .map(crate::color_to_srgb)
                    .map_err(|error| format!("palette: {value:?}: {error}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let default_color = file
            .color
            .as_deref()
            .map(crate::cli::visible_color)
            .transpose()
            .map_err(|error| format!("color: {error}"))?
            .map(crate::color_to_srgb)
            .unwrap_or(palette[0]);
        let default_font = Arc::new(file.font.resolve("font")?);
        let mut configs = std::mem::take(&mut file.tools);
        for primitive in Primitive::ALL {
            let config = configs.entry(primitive.name().into()).or_default();
            match config.r#type {
                None => config.r#type = Some(primitive),
                Some(configured) if configured != primitive => {
                    let name = primitive.name();
                    return Err(format!("tools.{name}.type must be {name:?}"));
                }
                Some(_) => {}
            }
        }
        let strict_global_size_stops = mode_layer.is_none_or(|layer| {
            layer
                .get("stops")
                .and_then(|stops| stops.get_ref().get("size"))
                .is_some()
        });
        let global_stops = PerProperty::try_new(|property| {
            let values = file.stops.get(property).as_deref().unwrap_or_default();
            let name = format!("stops.{}", property.name());
            if property == Property::Size && !strict_global_size_stops {
                let bounds = property.bounds(global_range);
                let filtered: Vec<f32> = values
                    .iter()
                    .copied()
                    .filter(|value| (bounds.0..=bounds.1).contains(value))
                    .collect();
                valid_stops(&name, &filtered, bounds)
            } else {
                valid_stops(&name, values, property.bounds(global_range))
            }
        })?;
        for property in Property::ALL {
            if let Some(step) = file.steps.get(property) {
                valid_step(&format!("steps.{}", property.name()), *step)?;
            }
        }
        let mut tools = Vec::with_capacity(configs.len());
        for (id, config) in configs {
            crate::cli::tool_name(&id).map_err(|error| format!("tools.{id}: {error}"))?;
            let prefix = format!("tools.{id}");
            let Some(primitive) = config.r#type else {
                return Err(format!(
                    "unknown tool {id:?}. Set {prefix}.type to create a custom tool (pen, line, arrow, triangle, rectangle, ellipse, text, eraser, select)"
                ));
            };
            let unsupported = |field: &str| {
                let tool = primitive.name();
                Err(format!("{prefix}.{field} is not supported by {tool}"))
            };
            for property in Property::ALL
                .into_iter()
                .filter(|p| !p.supported(primitive))
            {
                let name = property.name();
                if config.value(property).is_some() {
                    return unsupported(name);
                } else if property == Property::Size && config.size_range.is_some() {
                    return unsupported("size_range");
                } else if config.steps.get(property).is_some() {
                    return unsupported(&format!("steps.{name}"));
                } else if config.stops.get(property).is_some() {
                    return unsupported(&format!("stops.{name}"));
                }
            }
            for (field, configured, supported) in [
                (
                    "color",
                    config.color.is_some(),
                    primitive.supports_opacity(),
                ),
                ("filled", config.filled.is_some(), primitive.supports_fill()),
                (
                    "shadow",
                    config.shadow.is_some(),
                    primitive.supports_shadow(),
                ),
                ("font", config.font.is_some(), primitive == Primitive::Text),
            ] {
                if configured && !supported {
                    return unsupported(field);
                }
            }
            let color = config
                .color
                .as_deref()
                .map(crate::cli::visible_color)
                .transpose()
                .map_err(|error| format!("{prefix}.color: {error}"))?
                .map(crate::color_to_srgb);
            let uses_general_size = !matches!(primitive, Primitive::Text | Primitive::Eraser);
            let fallback_range = match primitive {
                Primitive::Text => SizeRange::TEXT,
                Primitive::Eraser => SizeRange::DEFAULT,
                _ => global_range,
            };
            let range = config
                .size_range
                .as_ref()
                .map_or(fallback_range, |value| value.resolve(fallback_range))
                .validate(&format!("{prefix}.size_range"))?;
            let values = PerProperty::try_new(|property| {
                let value = config.value(property).unwrap_or_else(|| match property {
                    Property::Size => range.clamp(match primitive {
                        Primitive::Text => 16.0,
                        Primitive::Eraser => 10.0,
                        Primitive::Rectangle => file.size.unwrap_or(3.0),
                        _ => size,
                    }),
                    Property::Opacity => {
                        if primitive.supports_opacity() {
                            file.opacity
                                .unwrap_or_else(|| color.unwrap_or(default_color)[3])
                        } else {
                            1.0
                        }
                    }
                    Property::Roundness => {
                        if primitive.supports_roundness() {
                            file.roundness.unwrap_or(match primitive {
                                Primitive::Pen => 1.0,
                                Primitive::Line => 0.5,
                                Primitive::Arrow => 0.25,
                                Primitive::Text => 0.1,
                                _ => 0.0,
                            })
                        } else {
                            0.0
                        }
                    }
                });
                let (min, max) = property.bounds(range);
                if value.is_finite() && (min..=max).contains(&value) {
                    Ok(value)
                } else if property == Property::Size {
                    Err(format!(
                        "{prefix}.size must be between {min} and {max} (adjust size_range to change the limit)"
                    ))
                } else {
                    Err(format!(
                        "{prefix}.{} must be between {min} and {max}",
                        property.name()
                    ))
                }
            })?;
            let steps = PerProperty::try_new(|property| {
                let default = match property {
                    Property::Size if primitive == Primitive::Text => DEFAULT_TEXT_SIZE_STEP,
                    Property::Size => 1.0,
                    Property::Opacity | Property::Roundness => 0.01,
                };
                let inherited = (property != Property::Size || uses_general_size)
                    .then(|| *file.steps.get(property))
                    .flatten();
                let step = config.steps.get(property).or(inherited);
                let name = format!("{prefix}.steps.{}", property.name());
                valid_step(&name, step.unwrap_or(default))
            })?;
            let strict_tool_size_stops = mode_layer.is_none_or(|layer| {
                layer
                    .get("tools")
                    .and_then(|tools| tools.get_ref().get(&id))
                    .and_then(|tool| tool.get_ref().get("stops"))
                    .and_then(|stops| stops.get_ref().get("size"))
                    .is_some()
            });
            let stops = PerProperty::try_new(|property| {
                let bounds = property.bounds(range);
                match config.stops.get(property) {
                    Some(values) if property == Property::Size && !strict_tool_size_stops => {
                        let filtered: Vec<f32> = values
                            .iter()
                            .copied()
                            .filter(|value| (bounds.0..=bounds.1).contains(value))
                            .collect();
                        valid_stops(
                            &format!("{prefix}.stops.{}", property.name()),
                            &filtered,
                            bounds,
                        )
                    }
                    Some(values) => valid_stops(
                        &format!("{prefix}.stops.{}", property.name()),
                        values,
                        bounds,
                    ),
                    None if property == Property::Size && !uses_general_size => Ok(Arc::from([])),
                    // Inherited size stops outside this tool's range are dropped.
                    None => Ok(global_stops
                        .get(property)
                        .iter()
                        .copied()
                        .filter(|value| (bounds.0..=bounds.1).contains(value))
                        .collect()),
                }
            })?;
            let font = (primitive == Primitive::Text)
                .then(|| match &config.font {
                    Some(own) => own
                        .overlay(&file.font)
                        .resolve(&format!("{prefix}.font"))
                        .map(Arc::new),
                    None => Ok(default_font.clone()),
                })
                .transpose()?;
            let icon = match config.icon {
                Some(icon) => icon
                    .resolve(directory)
                    .map_err(|error| format!("{prefix}.icon: {error}"))?,
                None => ToolIcon::Named(primitive.into()),
            };
            tools.push(ToolDefinition {
                id: id.into(),
                primitive,
                icon,
                properties: ToolProperties {
                    size: values.size,
                    color: color.map(|[r, g, b, _]| [r, g, b]),
                    opacity: values.opacity,
                    roundness: values.roundness,
                    filled: config
                        .filled
                        .unwrap_or(file.filled && primitive.supports_fill()),
                    shadow: config.shadow.unwrap_or(file.shadow),
                },
                size_range: range,
                steps,
                stops,
                font,
                separate: ToolFields::default(),
                cursor: config.cursor.or(file.cursor).unwrap_or(!matches!(
                    primitive,
                    Primitive::Pen | Primitive::Arrow | Primitive::Eraser
                )),
            });
        }
        let resolve_id = |id: &str| {
            ToolDefinition::find(&tools, id).ok_or_else(|| format!("unknown tool {id:?}"))
        };
        let default = file.default_tool.as_deref().unwrap_or("pen");
        let default_tool = resolve_id(default).map_err(|error| format!("default_tool: {error}"))?;
        let wheel = file.tool_wheel.take().unwrap_or_else(|| {
            [
                "pen",
                "line",
                "arrow",
                "triangle",
                "rectangle",
                "ellipse",
                "select",
                "text",
            ]
            .into_iter()
            .map(String::from)
            .collect()
        });
        if !(1..=MAX_WHEEL_TOOLS).contains(&wheel.len()) {
            return Err(format!(
                "tool_wheel must contain between 1 and {MAX_WHEEL_TOOLS} tools"
            ));
        }
        let mut tool_wheel = Vec::with_capacity(wheel.len());
        for name in wheel {
            let id = resolve_id(&name).map_err(|error| format!("tool_wheel: {error}"))?;
            if tool_wheel.contains(&id) {
                return Err(format!("tool_wheel contains duplicate tool {name:?}"));
            }
            tool_wheel.push(id);
        }
        let [r, g, b, _] = default_color;
        Ok(Self {
            tools,
            default_tool,
            tool_wheel,
            default_color: [r, g, b],
            palette,
            annotation_shadow: file.shadow,
            separate_tool: false,
            separate_color: false,
        })
    }
}

impl Settings {
    fn resolve(file: FileConfig, modes: [Arc<DrawingSettings>; 3]) -> Result<Self, String> {
        Ok(Self {
            keybinds: Keybinds::resolve(file.keybinds, false)?,
            text_keybinds: Keybinds::resolve(file.text_keybinds, true)?,
            draw_on: file.draw_on,
            modes,
            remember_last_tool: file.remember_last_tool.unwrap_or(true),
            remember_tool_properties: file.remember_tool_settings.unwrap_or(true),
            feedback_duration: duration("feedback_ms", file.feedback_ms.unwrap_or(500), 0)?,
            presentation: file.presentation.resolve()?,
            clear_on_cancel: file.clear_on_cancel,
            freeze_on_activate: file.freeze_on_activate,
            annotations_visible: file.annotations_visible.unwrap_or(true),
            per_workspace_annotations: file.per_workspace_annotations,
            whiteboard_color: crate::color_to_srgb(
                crate::cli::opaque_color(
                    file.whiteboard.background.as_deref().unwrap_or("#EBEBEB"),
                )
                .map_err(|error| format!("whiteboard.background: {error}"))?,
            ),
        })
    }
}

fn default_config_paths() -> Vec<PathBuf> {
    let user = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(".config"))
        });
    let mut paths: Vec<_> = user
        .into_iter()
        .map(|path| path.join(CONFIG_FILE))
        .collect();

    match std::env::var_os("XDG_CONFIG_DIRS").filter(|value| !value.is_empty()) {
        Some(dirs) => paths.extend(
            std::env::split_paths(&dirs)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(CONFIG_FILE)),
        ),
        None => paths.push(PathBuf::from("/etc/xdg").join(CONFIG_FILE)),
    }
    paths
}
