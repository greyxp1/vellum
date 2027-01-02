use super::{AdjustmentTarget, Editor, Interaction};
use crate::Rgba;
use crate::cli::ToolSetting;
use crate::config::{Property, ToolDefinition, ToolProperties};
use crate::draw::scene::{Bounds, Element, ElementId, ElementKind, Point, Shadow, Style, tool_for};
use crate::draw::selection;
use crate::tool::{Primitive, ToolId};
use std::f32::consts::TAU;

#[derive(Default)]
pub(in crate::draw) struct Adjustment {
    pub(in crate::draw) changed: bool,
    pub(in crate::draw) feedback: Option<String>,
    pub(in crate::draw) hit_stop: bool,
}

fn fill_label(filled: bool, text: bool) -> String {
    match (text, filled) {
        (false, true) => "Fill solid",
        (false, false) => "Fill outline",
        (true, true) => "Background on",
        (true, false) => "Background off",
    }
    .into()
}

fn stepped_value(value: f32, default: f32, steps: f32, increment: f32, min: f32, max: f32) -> f32 {
    let offset = (value - default) / increment;
    let aligned = if steps.is_sign_positive() {
        (offset + 1e-4).floor()
    } else {
        (offset - 1e-4).ceil()
    };
    (default + (aligned + steps) * increment).clamp(min, max)
}

struct StepAdjustment {
    value: f32,
    hit_stop: bool,
}

fn stepped_with_stops(
    value: f32,
    default: f32,
    steps: f32,
    increment: f32,
    min: f32,
    max: f32,
    stops: &[f32],
) -> StepAdjustment {
    let at_stop = value == default || stops.contains(&value);
    let target = if at_stop {
        (value + steps * increment).clamp(min, max)
    } else {
        stepped_value(value, default, steps, increment, min, max)
    };
    let tolerance = increment * 1e-4;
    let stops = std::iter::once(default).chain(stops.iter().copied());
    let stop = if target > value {
        stops
            .filter(|stop| *stop > value && *stop <= target + tolerance)
            .min_by(f32::total_cmp)
    } else if target < value {
        stops
            .filter(|stop| *stop < value && *stop >= target - tolerance)
            .max_by(f32::total_cmp)
    } else {
        None
    };
    StepAdjustment {
        value: stop.unwrap_or(target),
        hit_stop: stop.is_some(),
    }
}

impl Property {
    fn style_value(self, style: &mut Style) -> &mut f32 {
        match self {
            Self::Size => &mut style.size,
            Self::Opacity => &mut style.color[3],
            Self::Roundness => &mut style.roundness,
        }
    }

    fn tool_value(self, properties: &mut ToolProperties) -> &mut f32 {
        match self {
            Self::Size => &mut properties.size,
            Self::Opacity => &mut properties.opacity,
            Self::Roundness => &mut properties.roundness,
        }
    }

    fn adjust(self, tool: &ToolDefinition, value: f32, steps: f32) -> (StepAdjustment, String) {
        let mut properties = tool.properties;
        let default = *self.tool_value(&mut properties);
        let (min, max) = self.bounds(tool.size_range);
        let (increment, stops) = (*tool.steps.get(self), tool.stops.get(self));
        let adjustment = stepped_with_stops(value, default, steps, increment, min, max, stops);
        let suffix = if adjustment.value == default {
            " (default)"
        } else {
            ""
        };
        let label = match self {
            Self::Size => format!("{} px{suffix}", adjustment.value),
            Self::Opacity | Self::Roundness => format!("{:.0}%{suffix}", adjustment.value * 100.0),
        };
        (adjustment, label)
    }
}

fn recolor(color: &mut Rgba, [r, g, b, alpha]: Rgba) {
    color[..3].copy_from_slice(&[r, g, b]);
    if alpha < 1.0 {
        color[3] = alpha;
    }
}

impl Editor {
    pub(in crate::draw) fn set_tool_setting(
        &mut self,
        target: Option<&str>,
        setting: ToolSetting,
    ) -> Result<bool, String> {
        let id = target
            .map(|name| self.resolve_tool(name))
            .transpose()?
            .unwrap_or_else(|| {
                if matches!(setting, ToolSetting::Color { .. }) {
                    self.color_tool()
                } else {
                    self.toolbox.tool
                }
            });
        let definition = &self.toolbox.settings.tools[id.0];
        let primitive = definition.primitive;
        let numeric = match setting {
            ToolSetting::Size { value } => Some((Property::Size, value)),
            ToolSetting::Opacity { value } => Some((Property::Opacity, value)),
            ToolSetting::Roundness { value } => Some((Property::Roundness, value)),
            _ => None,
        };
        let supported = match setting {
            ToolSetting::Filled { .. } => primitive.supports_fill(),
            ToolSetting::Shadow { .. } => primitive.supports_shadow(),
            _ => numeric.is_none_or(|(property, _)| property.supported(primitive)),
        };
        if !supported {
            return Err(format!("property is not applicable to {}", definition.id));
        }
        let properties = &mut self.toolbox.properties[id.0];
        let before = *properties;
        let before_color = self.toolbox.color;
        if let Some((property, value)) = numeric {
            let (min, max) = property.bounds(definition.size_range);
            if !(min..=max).contains(&value) {
                let (id, name) = (&definition.id, property.name());
                return Err(format!("{id} {name} must be between {min} and {max}"));
            }
            *property.tool_value(properties) = value;
        } else if let ToolSetting::Filled { value } = setting {
            properties.filled = value;
        } else if let ToolSetting::Shadow { value } = setting {
            properties.shadow = value;
        } else if let ToolSetting::Color { value } = setting {
            let [r, g, b, alpha] = crate::color_to_srgb(value);
            *properties.color.as_mut().unwrap_or(&mut self.toolbox.color) = [r, g, b];
            if alpha < 1.0 && primitive.supports_opacity() {
                properties.opacity = alpha;
            }
        }
        Ok(before != *properties || before_color != self.toolbox.color)
    }

    pub(super) fn toggle_fill(&mut self) -> Adjustment {
        if let Some(edit) = self.text_edit_mut() {
            edit.style.filled = !edit.style.filled;
            return Adjustment {
                changed: true,
                feedback: Some(fill_label(edit.style.filled, true)),
                ..Default::default()
            };
        }
        if !self.selected.is_empty() {
            let enable = if let Some(Interaction::Resizing(resize)) = &self.interaction {
                !resize.current.style.filled
            } else {
                self.document
                    .elements_in(&self.selected)
                    .filter(|element| supports_fill(&element.kind))
                    .any(|element| !element.style.filled)
            };
            return self.adjust_selected(false, |kind, _, style| {
                supports_fill(kind).then(|| {
                    style.filled = enable;
                    fill_label(enable, matches!(kind, ElementKind::Text { .. }))
                })
            });
        }
        if !self.primitive().supports_fill() {
            return Adjustment::default();
        }
        let properties = &mut self.toolbox.properties[self.toolbox.tool.0];
        let filled = !properties.filled;
        properties.filled = filled;
        self.update_live_style(self.toolbox.tool, |style| style.filled = filled);
        Adjustment {
            changed: true,
            feedback: Some(fill_label(filled, self.primitive() == Primitive::Text)),
            ..Default::default()
        }
    }

    pub(super) fn cycle_shadow(&mut self) -> Adjustment {
        let label = |shadow: Shadow| format!("Shadow: {}", shadow.name());
        if !self.selected.is_empty() {
            let current = if let Some(Interaction::Resizing(resize)) = &self.interaction {
                Some(resize.current.style.shadow)
            } else {
                self.selected
                    .iter()
                    .find_map(|id| self.element(*id))
                    .map(|element| element.style.shadow)
            };
            let shadow = current.unwrap_or_default().next();
            return self.adjust_selected(false, |_, _, style| {
                style.shadow = shadow;
                Some(label(shadow))
            });
        }
        if !self.primitive().supports_shadow() {
            return Adjustment::default();
        }
        let properties = &mut self.toolbox.properties[self.toolbox.tool.0];
        let shadow = properties.shadow.next();
        properties.shadow = shadow;
        self.update_live_style(self.toolbox.tool, |style| style.shadow = shadow);
        Adjustment {
            changed: true,
            feedback: Some(label(shadow)),
            ..Default::default()
        }
    }

    pub(in crate::draw) fn adjust(&mut self, property: Property, steps: f32) -> Adjustment {
        if steps == 0.0 {
            return Adjustment::default();
        }
        if let Some(Interaction::EditingText(preset, edit)) = &mut self.interaction {
            let id = ToolDefinition::preset(&self.toolbox.settings.tools, preset, Primitive::Text);
            let value = property.style_value(&mut edit.style);
            let (adjustment, label) =
                property.adjust(&self.toolbox.settings.tools[id.0], *value, steps);
            let changed = *value != adjustment.value;
            if changed {
                match property {
                    Property::Size => edit.set_size(adjustment.value),
                    _ => *value = adjustment.value,
                }
            }
            return Adjustment {
                changed,
                feedback: Some(label),
                hit_stop: adjustment.hit_stop,
            };
        }
        if !self.selected.is_empty() {
            let target = AdjustmentTarget::Property(property);
            if self.adjusted.replace(target) != Some(target) {
                self.document.history.seal();
            }
            let settings = self.toolbox.settings.clone();
            let mut hit_stop = false;
            let mut adjustment = self.adjust_selected(true, |kind, preset, style| {
                let primitive = tool_for(kind);
                if !property.supported(primitive) {
                    return None;
                }
                let id = ToolDefinition::preset(&settings.tools, preset, primitive);
                let value = property.style_value(style);
                let (adjustment, label) = property.adjust(&settings.tools[id.0], *value, steps);
                *value = adjustment.value;
                hit_stop |= adjustment.hit_stop;
                Some(label)
            });
            adjustment.hit_stop = hit_stop;
            return adjustment;
        }
        let tool = self.primitive();
        if !property.supported(tool) {
            return Adjustment::default();
        }
        let value = property.tool_value(&mut self.toolbox.properties[self.toolbox.tool.0]);
        let (adjustment, label) = property.adjust(
            &self.toolbox.settings.tools[self.toolbox.tool.0],
            *value,
            steps,
        );
        let changed = *value != adjustment.value;
        if changed {
            *value = adjustment.value;
            self.update_live_style(self.toolbox.tool, |style| {
                *property.style_value(style) = adjustment.value;
            });
        }
        Adjustment {
            changed,
            feedback: Some(label),
            hit_stop: adjustment.hit_stop,
        }
    }

    /// The point `ids` turn around as a rigid group, and the element when there is only one.
    pub(super) fn rotation_pivot(&self, ids: &[ElementId]) -> Option<(Point, Option<&Element>)> {
        if let [id] = ids {
            let element = self.element(*id)?;
            let center = selection::rotation_center(&element.kind, element.bounds);
            return Some((center, Some(element)));
        }
        let bounds = self.document.elements_in(ids).map(|element| element.bounds);
        let bounds = bounds.reduce(Bounds::union)?;
        Some((bounds.min.midpoint(bounds.max), None))
    }

    /// Turns the selection by `steps` of `step` radians, as a rigid group when several are
    /// selected. Snapping keeps a single boxed shape on whole steps.
    pub(in crate::draw) fn rotate_selected(
        &mut self,
        steps: f32,
        step: f32,
        snap: bool,
    ) -> Adjustment {
        if steps == 0.0 || self.selected.is_empty() || self.interaction.is_some() {
            return Adjustment::default();
        }
        if self.adjusted.replace(AdjustmentTarget::Rotation) != Some(AdjustmentTarget::Rotation) {
            self.document.history.seal();
        }
        let Some((center, single)) = self.rotation_pivot(&self.selected) else {
            return Adjustment::default();
        };
        let boxed = single.is_some_and(|element| {
            matches!(
                element.kind,
                ElementKind::Rectangle { .. }
                    | ElementKind::Ellipse { .. }
                    | ElementKind::Text { .. }
            )
        });
        let mut angle = None;
        let changed = self
            .document
            .update(true, self.selected.iter().copied(), |element| {
                let rotation = element.kind.rotation().0 + steps * step;
                let rotation = if boxed && snap {
                    selection::snap_rotation(rotation, step)
                } else {
                    rotation.rem_euclid(TAU)
                };
                angle = Some(rotation);
                Some((element.kind.with_rotation(rotation, center), element.style))
            });
        let feedback = match angle {
            Some(rotation) if boxed => {
                format!(
                    "{}°",
                    (rotation.to_degrees().round() as i32).rem_euclid(360)
                )
            }
            _ => format!("{:+}°", (steps * step).to_degrees().round() as i32),
        };
        Adjustment {
            changed,
            feedback: Some(feedback),
            ..Default::default()
        }
    }

    fn adjust_selected(
        &mut self,
        merge: bool,
        mut adjust: impl FnMut(&ElementKind, &str, &mut Style) -> Option<String>,
    ) -> Adjustment {
        let mut feedback = None;
        let changed = if let Some(Interaction::Resizing(resize)) = &mut self.interaction {
            let mut style = resize.current.style;
            feedback = adjust(&resize.current.kind, &resize.preset, &mut style);
            resize.set_style(style)
        } else {
            self.document
                .update(merge, self.selected.iter().copied(), |element| {
                    let mut style = element.style;
                    if let Some(label) = adjust(&element.kind, &element.preset, &mut style) {
                        feedback = Some(label);
                    }
                    (style != element.style).then(|| (element.kind.clone(), style))
                })
        };
        Adjustment {
            changed,
            feedback,
            ..Default::default()
        }
    }

    pub(super) fn apply_color(&mut self, color: Rgba) {
        let [r, g, b, alpha] = color;
        let id = self.color_tool();
        let properties = &mut self.toolbox.properties[id.0];
        *properties.color.as_mut().unwrap_or(&mut self.toolbox.color) = [r, g, b];
        if alpha < 1.0
            && self.toolbox.settings.tools[id.0]
                .primitive
                .supports_opacity()
        {
            properties.opacity = alpha;
        }
        if let Some(edit) = self.text_edit_mut() {
            recolor(&mut edit.style.color, color);
        } else if !self.selected.is_empty() {
            self.adjust_selected(false, |_, _, style| {
                recolor(&mut style.color, color);
                None
            });
        }
    }

    pub(crate) fn named_tool_style(&self, id: Option<&str>) -> Result<(Primitive, Style), String> {
        let target = id.map(|name| self.resolve_tool(name)).transpose()?;
        let id = target.unwrap_or(self.toolbox.tool);
        let mut style = self.tool_style(id);
        if target.is_none() {
            // The eraser picks colors for the previous tool.
            style.color = self.tool_style(self.color_tool()).color;
        }
        Ok((self.toolbox.settings.tools[id.0].primitive, style))
    }

    fn update_live_style(&mut self, tool: ToolId, update: impl FnOnce(&mut Style)) {
        let mut eraser = self.tool_style(tool);
        match &mut self.interaction {
            Some(Interaction::Freehand(current, stroke)) if *current == tool => {
                stroke.update_style(update);
            }
            Some(Interaction::Drawing {
                preset: current,
                style,
                ..
            }) if *current == tool => update(style),
            Some(Interaction::Erasing {
                tool: current,
                size,
                ..
            }) if *current == tool => {
                eraser.size = *size;
                update(&mut eraser);
                *size = eraser.size;
            }
            _ => {}
        }
    }
}

fn supports_fill(kind: &ElementKind) -> bool {
    tool_for(kind).supports_fill()
}
