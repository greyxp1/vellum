use super::{Document, Editor, ToolDefinition, drawing_kind};
use crate::draw::scene::{Bounds, Element, ElementId, ElementKind, Point, Style, bounds_for};
use crate::draw::selection::{self, CursorShape, Handle};
use crate::draw::text_edit::TextEdit;
use crate::draw::{Cursor, Modifiers, PenMotion, ToolCursor, ToolOverride, freehand};
use crate::text::text_line_height;
use crate::tool::Primitive;
use std::f32::consts::TAU;
use std::sync::Arc;

const DRAG_THRESHOLD: f32 = 2.0;

#[derive(Debug, Clone, PartialEq)]
pub(in crate::draw) struct ResizeSnapshot {
    pub(in crate::draw) kind: ElementKind,
    pub(in crate::draw) style: Style,
    pub(in crate::draw) bounds: Bounds,
}

impl ResizeSnapshot {
    fn set_style(&mut self, style: Style) {
        self.kind.prepare(style);
        if !matches!(self.kind, ElementKind::Text { .. })
            || style.size != self.style.size
            || style.filled != self.style.filled
            || (style.filled && style.roundness != self.style.roundness)
        {
            self.bounds = bounds_for(&self.kind, style);
        }
        self.style = style;
    }
}

#[derive(Debug)]
pub(super) struct Resize {
    pub(super) id: ElementId,
    pub(super) preset: Arc<str>,
    pub(super) handle: Handle,
    pub(super) current: ResizeSnapshot,
    text_size_range: [f32; 2],
    start: Point,
    point: Point,
    original: ResizeSnapshot,
    /// The resized element's style without font size changes made by resizing text.
    properties: Style,
    equal_side_anchor: Option<usize>,
}

impl Resize {
    /// Recomputes the preview for a pointer position, returning whether it changed.
    fn update(&mut self, point: Point, modifiers: Modifiers) -> bool {
        self.point = point;
        let original = &self.original;
        // Resizing works in the unrotated frame of the element.
        let delta = (point - self.start).rotated(-original.kind.rotation().0, Point::default());
        let resized = if matches!(original.kind, ElementKind::Text { .. }) {
            let mut resized = selection::resize_text(
                &original.kind,
                original.style,
                self.handle,
                delta,
                modifiers,
                self.text_size_range,
            )
            .map_or_else(
                || original.clone(),
                |(kind, style, bounds)| ResizeSnapshot {
                    kind,
                    style,
                    bounds,
                },
            );
            let [min, max] = self.text_size_range;
            let size = resized.style.size + (self.properties.size - original.style.size);
            resized.set_style(Style {
                size: size.clamp(min, max),
                ..self.properties
            });
            resized
        } else {
            let kind = selection::resize(
                &original.kind,
                self.handle,
                delta,
                original.style.roundness,
                modifiers,
                &mut self.equal_side_anchor,
            );
            ResizeSnapshot {
                bounds: bounds_for(&kind, self.properties),
                kind,
                style: self.properties,
            }
        };
        let changed = resized != self.current;
        self.current = resized;
        changed
    }

    /// Applies a style adjustment made during the resize.
    pub(super) fn set_style(&mut self, style: Style) -> bool {
        if style == self.current.style {
            return false;
        }
        // Text resizing also changes font size; retain only the user's adjustment.
        self.properties = Style {
            size: self.properties.size + (style.size - self.current.style.size),
            ..style
        };
        self.current.set_style(style);
        true
    }
}

/// Turns annotations as a rigid group once the pointer leaves the drag threshold.
#[derive(Debug)]
pub(super) struct Rotation {
    pub(super) ids: Vec<ElementId>,
    center: Point,
    /// The rotation of a single annotation, which snapping keeps on whole steps.
    base: f32,
    start: Point,
    point: Point,
    /// Turned kinds and bounds sorted by ID, empty until the pointer leaves the drag threshold.
    turned: Vec<(ElementId, ElementKind, Bounds)>,
}

impl Rotation {
    /// Recomputes the preview for a pointer position, returning whether it changed.
    fn update(&mut self, document: &Document, point: Point, snap: bool) -> bool {
        if !self.dragged() && self.start.distance_squared(point) < DRAG_THRESHOLD.powi(2) {
            return false;
        }
        self.point = point;
        let turn = selection::drag_turn(self.base, self.center, self.start, point, snap);
        let mut turned: Vec<_> = document
            .elements_in(&self.ids)
            .map(|element| {
                let rotation = (element.kind.rotation().0 + turn).rem_euclid(TAU);
                let kind = element.kind.with_rotation(rotation, self.center);
                let bounds = bounds_for(&kind, element.style);
                (element.id, kind, bounds)
            })
            .collect();
        turned.sort_unstable_by_key(|(id, ..)| *id);
        let changed = turned != self.turned;
        self.turned = turned;
        changed
    }

    pub(super) fn dragged(&self) -> bool {
        !self.turned.is_empty()
    }

    pub(super) fn turned(&self, id: ElementId) -> Option<(&ElementKind, Bounds)> {
        let index = self.turned.binary_search_by_key(&id, |(id, ..)| *id).ok()?;
        let (_, kind, bounds) = &self.turned[index];
        Some((kind, *bounds))
    }
}

#[derive(Debug)]
pub(super) enum Interaction {
    Freehand(crate::tool::ToolId, freehand::LiveStroke),
    Drawing {
        preset: crate::tool::ToolId,
        tool: Primitive,
        style: Style,
        start: Point,
        current: Point,
        modifiers: Modifiers,
    },
    Moving {
        ids: Vec<ElementId>,
        start: Point,
        current: Point,
    },
    Resizing(Resize),
    Rotating(Rotation),
    /// Selects `initial` plus the annotations overlapping the dragged box.
    Marquee {
        start: Point,
        current: Point,
        initial: Vec<ElementId>,
    },
    EditingText(Arc<str>, TextEdit),
    Erasing {
        tool: crate::tool::ToolId,
        previous: Point,
        size: f32,
    },
}

impl Editor {
    pub(in crate::draw) fn modifiers_changed(&mut self, modifiers: Modifiers) -> bool {
        match &mut self.interaction {
            Some(Interaction::Drawing {
                modifiers: current, ..
            }) if *current != modifiers => {
                *current = modifiers;
                true
            }
            Some(Interaction::Resizing(resize)) => resize.update(resize.point, modifiers),
            Some(Interaction::Rotating(rotation)) => {
                rotation.update(&self.document, rotation.point, modifiers.shift)
            }
            _ => false,
        }
    }

    /// The handle of the sole selected element under `point`, which takes priority over
    /// elements below it unless Ctrl is held.
    pub(super) fn grabbed_handle(
        &self,
        point: Point,
        modifiers: Modifiers,
    ) -> Option<(&Element, Handle)> {
        let ([id], false) = (&self.selected[..], modifiers.ctrl) else {
            return None;
        };
        let element = self.element(*id)?;
        Some((element, selection::hit_handle(element, point)?))
    }

    pub(in crate::draw) fn pointer_down(
        &mut self,
        point: Point,
        modifiers: Modifiers,
        tool_override: ToolOverride,
    ) -> bool {
        if tool_override == ToolOverride::None
            && let Some(edit) = self.text_edit_mut()
            && edit.contains(point)
        {
            return edit.click(point, 1, modifiers.shift);
        }
        let previous = self.finish_interaction();
        let effective_id = self.effective_tool(tool_override);
        let effective_tool = self.toolbox.settings.tools[effective_id.0].primitive;
        let effective_style = self.tool_style(effective_id);
        match effective_tool {
            Primitive::Eraser => {
                let size = effective_style.size;
                self.interaction = Some(Interaction::Erasing {
                    tool: effective_id,
                    previous: point,
                    size,
                });
                previous | self.erase_between(point, point, size)
            }
            Primitive::Pen => {
                self.interaction = Some(Interaction::Freehand(
                    effective_id,
                    freehand::LiveStroke::new(point, effective_style, self.annotations_fade()),
                ));
                true
            }
            Primitive::Line
            | Primitive::Arrow
            | Primitive::Triangle
            | Primitive::Rectangle
            | Primitive::Ellipse => {
                self.interaction = Some(Interaction::Drawing {
                    preset: effective_id,
                    tool: effective_tool,
                    style: effective_style,
                    start: point,
                    current: point,
                    modifiers,
                });
                true
            }
            Primitive::Text => {
                let origin = Point::new(
                    point.x,
                    point.y - text_line_height(effective_style.size) * 0.5,
                );
                let edit = self.make_text_edit(
                    None,
                    origin,
                    String::new(),
                    effective_style,
                    [1.0; 2],
                    self.tool_font(effective_id),
                );
                self.interaction = Some(Interaction::EditingText(
                    self.toolbox.settings.tools[effective_id.0].id.clone(),
                    edit,
                ));
                true
            }
            Primitive::Select => {
                if let Some((element, handle)) = self.grabbed_handle(point, modifiers) {
                    let id = element.id;
                    let tool = ToolDefinition::preset(
                        &self.toolbox.settings.tools,
                        &element.preset,
                        Primitive::Text,
                    );
                    let range = self.toolbox.settings.tools[tool.0].size_range;
                    let original = ResizeSnapshot {
                        kind: element.kind.clone(),
                        style: element.style,
                        bounds: element.bounds,
                    };
                    self.interaction = Some(Interaction::Resizing(Resize {
                        id,
                        preset: element.preset.clone(),
                        handle,
                        current: original.clone(),
                        text_size_range: [range.min, range.max],
                        start: point,
                        point,
                        properties: original.style,
                        original,
                        equal_side_anchor: None,
                    }));
                    return true;
                }
                let Some(id) = self.hit_test(point) else {
                    // Ctrl adds to the selection, which a plain press replaces.
                    let changed = !modifiers.ctrl && !self.selected.is_empty();
                    if !modifiers.ctrl {
                        self.selected.clear();
                    }
                    self.interaction = Some(Interaction::Marquee {
                        start: point,
                        current: point,
                        initial: self.selected.clone(),
                    });
                    return previous | changed;
                };
                if modifiers.ctrl {
                    if let Some(index) = self.selected.iter().position(|selected| *selected == id) {
                        self.selected.remove(index);
                    } else {
                        self.selected.push(id);
                    }
                    return true;
                }
                if !self.selected.contains(&id) {
                    self.selected.clear();
                    self.selected.push(id);
                }
                let mut ids = self.selected.clone();
                ids.sort_unstable();
                // Alt-dragging turns the annotation, or the selection it belongs to.
                self.interaction = Some(if modifiers.alt {
                    let Some((center, single)) = self.rotation_pivot(&ids) else {
                        return true;
                    };
                    Interaction::Rotating(Rotation {
                        base: single.map_or(0.0, |element| element.kind.rotation().0),
                        ids,
                        center,
                        start: point,
                        point,
                        turned: Vec::new(),
                    })
                } else {
                    Interaction::Moving {
                        ids,
                        start: point,
                        current: point,
                    }
                });
                true
            }
        }
    }

    pub(in crate::draw) fn pointer_motion(&mut self, point: Point, modifiers: Modifiers) -> bool {
        match &mut self.interaction {
            Some(Interaction::EditingText(_, edit)) => edit.drag(point),
            Some(Interaction::Drawing {
                current,
                modifiers: current_modifiers,
                ..
            }) => {
                *current = point;
                *current_modifiers = modifiers;
                true
            }
            Some(Interaction::Moving { start, current, .. }) => {
                // A click keeps its chrome and position until the pointer leaves the threshold.
                if current == start && start.distance_squared(point) < DRAG_THRESHOLD.powi(2) {
                    return false;
                }
                *current = point;
                true
            }
            Some(Interaction::Resizing(resize)) => resize.update(point, modifiers),
            Some(Interaction::Rotating(rotation)) => {
                rotation.update(&self.document, point, modifiers.shift)
            }
            Some(Interaction::Marquee {
                start,
                current,
                initial,
            }) => {
                *current = point;
                let (area, initial) = (Bounds::from_points([*start, point]), initial.clone());
                self.selected = self.marquee_selection(initial, area);
                true
            }
            Some(Interaction::Erasing { previous, size, .. }) => {
                let start = std::mem::replace(previous, point);
                let size = *size;
                self.erase_between(start, point, size)
            }
            Some(Interaction::Freehand(..)) | None => false,
        }
    }

    pub(in crate::draw) fn pen_motion(&mut self, motion: PenMotion, modifiers: Modifiers) -> bool {
        let Some(Interaction::Freehand(_, stroke)) = &mut self.interaction else {
            return false;
        };
        stroke.push_motion(motion, modifiers.shift)
    }

    pub(crate) fn pen_release_tip(&self, point: Point, modifiers: Modifiers) -> Option<Point> {
        let Some(Interaction::Freehand(_, stroke)) = &self.interaction else {
            return None;
        };
        Some(stroke.release_tip(point, modifiers.shift))
    }

    pub(in crate::draw) fn pointer_up(&mut self, point: Point, modifiers: Modifiers) -> bool {
        if let Some(edit) = self.text_edit_mut() {
            return edit.end_drag(Some(point));
        }
        match self.interaction.take() {
            Some(Interaction::Freehand(preset, stroke)) => {
                let (kind, style, geometry) = stroke.finish(point, modifiers.shift);
                let preset = self.toolbox.settings.tools[preset.0].id.clone();
                self.insert(preset, kind, style, Some(geometry));
                true
            }
            Some(Interaction::Drawing {
                preset,
                tool,
                style,
                start,
                ..
            }) => {
                // Without a drag, only rectangles and filled ellipses leave a visible dot.
                if point != start
                    || tool == Primitive::Rectangle
                    || (tool == Primitive::Ellipse && style.filled)
                {
                    let kind = drawing_kind(tool, start, point, modifiers);
                    self.insert(
                        self.toolbox.settings.tools[preset.0].id.clone(),
                        kind,
                        style,
                        None,
                    );
                }
                true
            }
            Some(Interaction::Moving {
                ids,
                start,
                current,
            }) => {
                // A release within the drag threshold leaves the selection in place.
                if current != start && point != start {
                    self.document.update(false, ids, |element| {
                        Some((element.kind.translated(point - start), element.style))
                    });
                }
                true
            }
            Some(Interaction::Resizing(mut resize)) => {
                resize.update(point, modifiers);
                if resize.current != resize.original {
                    let mut next = Some((resize.current.kind, resize.current.style));
                    self.document.update(false, [resize.id], |_| next.take());
                }
                true
            }
            Some(Interaction::Rotating(mut rotation)) => {
                rotation.update(&self.document, point, modifiers.shift);
                self.document
                    .update(false, rotation.ids.iter().copied(), |element| {
                        Some((rotation.turned(element.id)?.0.clone(), element.style))
                    });
                true
            }
            Some(Interaction::Erasing { previous, size, .. }) => {
                self.erase_between(previous, point, size)
            }
            Some(Interaction::Marquee { .. }) => true,
            interaction => {
                self.interaction = interaction;
                false
            }
        }
    }

    /// The cursor at `point` and, when hovering applies, the topmost unselected element the idle
    /// select tool would pick there. Hovering does not apply during interactions or over handles.
    pub(crate) fn pointer_feedback(
        &self,
        point: Point,
        modifiers: Modifiers,
        tool_override: ToolOverride,
    ) -> (Cursor, Option<Option<ElementId>>) {
        let effective_id = self.effective_tool(tool_override);
        let (cursor, hovered) = self.default_cursor(point, modifiers, tool_override);
        let cursor_tool = match &self.interaction {
            Some(
                Interaction::Freehand(tool, _)
                | Interaction::Drawing { preset: tool, .. }
                | Interaction::Erasing { tool, .. },
            ) => *tool,
            _ => effective_id,
        };
        let visible = self.toolbox.settings.tools[cursor_tool.0].cursor;
        if !visible
            && matches!(
                self.interaction,
                Some(Interaction::Freehand(..) | Interaction::Drawing { .. })
            )
        {
            return (Cursor::Hidden, hovered);
        }
        let cursor = match cursor {
            Cursor::Hidden | Cursor::Tool(_) if visible => Cursor::Shape(CursorShape::Crosshair),
            _ => cursor,
        };
        (cursor, hovered)
    }

    fn default_cursor(
        &self,
        point: Point,
        modifiers: Modifiers,
        tool_override: ToolOverride,
    ) -> (Cursor, Option<Option<ElementId>>) {
        if let Some(Interaction::Erasing { tool, .. }) = &self.interaction {
            return (self.tool_cursor(*tool), None);
        }
        let effective_id = self.effective_tool(tool_override);
        let effective_tool = self.toolbox.settings.tools[effective_id.0].primitive;
        if tool_override != ToolOverride::None && effective_tool == Primitive::Eraser {
            return (self.tool_cursor(effective_id), None);
        }
        let hint = match &self.interaction {
            Some(Interaction::Resizing(resize)) => {
                selection::cursor(resize.handle, &resize.original.kind)
            }
            Some(Interaction::Freehand(..)) => return (Cursor::Hidden, None),
            Some(Interaction::Drawing { .. } | Interaction::Marquee { .. }) => {
                CursorShape::Crosshair
            }
            Some(Interaction::Moving { .. } | Interaction::Rotating(_)) => CursorShape::Grabbing,
            Some(Interaction::EditingText(..)) => CursorShape::Text,
            _ if self.picker.is_some() => CursorShape::Crosshair,
            _ => match effective_tool {
                Primitive::Text => CursorShape::Text,
                Primitive::Line
                | Primitive::Arrow
                | Primitive::Triangle
                | Primitive::Rectangle
                | Primitive::Ellipse => CursorShape::Crosshair,
                Primitive::Pen | Primitive::Eraser => {
                    return (self.tool_cursor(effective_id), None);
                }
                Primitive::Select => {
                    if let Some((element, handle)) = self.grabbed_handle(point, modifiers) {
                        return (
                            Cursor::Shape(selection::cursor(handle, &element.kind)),
                            None,
                        );
                    }
                    let hit = self.hit_test(point);
                    let hint = if hit.is_some() {
                        CursorShape::Grab
                    } else {
                        CursorShape::Crosshair
                    };
                    let hovered = hit.filter(|id| !self.selected.contains(id));
                    return (Cursor::Shape(hint), Some(hovered));
                }
            },
        };
        (Cursor::Shape(hint), None)
    }

    fn tool_cursor(&self, id: crate::tool::ToolId) -> Cursor {
        let tool = self.toolbox.settings.tools[id.0].primitive;
        let mut style = self.tool_style(id);
        if tool == Primitive::Eraser
            && let Some(Interaction::Erasing { size, .. }) = &self.interaction
        {
            style.size = *size;
        }
        Cursor::Tool(ToolCursor {
            tool,
            size: style.size,
            roundness: style.roundness,
            color: style.color,
        })
    }

    pub(super) fn cancel_interaction(&mut self) -> bool {
        // Every interaction or selection change ends a merged undo step.
        self.document.history.seal();
        self.interaction.take().is_some()
    }

    pub(in crate::draw) fn finish_pointer_interaction(
        &mut self,
        point: Option<Point>,
        modifiers: Modifiers,
    ) -> bool {
        if let Some(edit) = self.text_edit_mut() {
            return edit.end_drag(point);
        }
        if self.interaction.is_none() {
            return false;
        }
        match point {
            Some(point) => self.pointer_up(point, modifiers),
            None => self.cancel_interaction(),
        }
    }

    pub(super) fn finish_interaction(&mut self) -> bool {
        if self.is_editing_text() {
            self.commit_text()
        } else {
            self.cancel_interaction()
        }
    }
}
