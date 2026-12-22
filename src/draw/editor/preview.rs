use super::{Editor, Interaction, drawing_kind};
use crate::draw::picker::{picker_bounds, picker_geometry};
use crate::draw::scene::{
    Bounds, Element, ElementId, ElementKind, Point, Shadow, Style, bounds_for, element_text_spec,
    geometry, text_overhang,
};
use crate::draw::selection::{self, MARQUEE_WIDTH, OUTLINE_EXTENT};
use crate::render::{Contour, Geometry};
use crate::tool::Primitive;
use std::time::Instant;

/// An element as it currently appears while a gesture moves or resizes it.
pub(in crate::draw) struct LiveElement<'a> {
    pub(in crate::draw) kind: &'a ElementKind,
    pub(in crate::draw) style: Style,
    pub(in crate::draw) bounds: Bounds,
    pub(in crate::draw) offset: Point,
    /// Resized elements need fresh geometry instead of their cached one.
    pub(in crate::draw) resized: bool,
    pub(in crate::draw) moved: bool,
}

/// The color a contour traces, which is the contrasting background of filled text.
fn traced_color(element: &Element) -> crate::Rgba {
    let style = element.style;
    if style.filled && matches!(element.kind, ElementKind::Text { .. }) {
        crate::render::contrasting_color(style.color)
    } else {
        style.color
    }
}

fn outline_bounds(bounds: Bounds, kind: &ElementKind, style: Style) -> Bounds {
    bounds.expanded(kind.ink_overhang(style).max(OUTLINE_EXTENT))
}

impl Editor {
    pub(in crate::draw) fn has_preview(&self) -> bool {
        matches!(
            self.interaction,
            Some(Interaction::Freehand(..) | Interaction::Drawing { .. })
        )
    }

    /// The kind and style of the shape being drawn.
    fn drawing(&self) -> Option<(ElementKind, Style)> {
        let Some(Interaction::Drawing {
            tool,
            style,
            start,
            current,
            modifiers,
            ..
        }) = &self.interaction
        else {
            return None;
        };
        Some((drawing_kind(*tool, *start, *current, *modifiers), *style))
    }

    /// Appends the shape being drawn and returns its shadow.
    pub(in crate::draw) fn append_preview_geometry(&self, output: &mut Vec<Geometry>) -> Shadow {
        if let Some(Interaction::Freehand(_, stroke)) = &self.interaction {
            output.push(stroke.tail_geometry());
            stroke.style().shadow
        } else if let Some((kind, style)) = self.drawing() {
            output.push(geometry(&kind, style));
            style.shadow
        } else {
            Shadow::None
        }
    }

    pub(in crate::draw) fn interaction_bounds(&self) -> Option<kurbo::Rect> {
        let interaction = match &self.interaction {
            Some(Interaction::Freehand(_, stroke)) => Some(stroke.bounds()),
            Some(Interaction::Drawing { .. }) => {
                self.drawing().map(|(kind, style)| bounds_for(&kind, style))
            }
            Some(Interaction::Moving {
                ids,
                start,
                current,
            }) => self
                .document
                .elements_in(ids)
                .map(|e| outline_bounds(e.bounds.translated(*current - *start), &e.kind, e.style))
                .reduce(Bounds::union),
            Some(Interaction::Resizing(resize)) => {
                let current = &resize.current;
                Some(outline_bounds(current.bounds, &current.kind, current.style))
            }
            Some(Interaction::Rotating(rotation)) => self
                .document
                .elements_in(&rotation.ids)
                .map(|e| {
                    let (kind, bounds) = rotation.turned(e.id).unwrap_or((&e.kind, e.bounds));
                    outline_bounds(bounds, kind, e.style)
                })
                .reduce(Bounds::union),
            // Contours of annotations entering or leaving the selection extend past the box.
            Some(Interaction::Marquee { start, current, .. }) => self
                .document
                .elements_in(&self.selected)
                .map(|e| outline_bounds(e.bounds, &e.kind, e.style))
                .fold(
                    Bounds::from_points([*start, *current]).expanded(MARQUEE_WIDTH),
                    Bounds::union,
                )
                .into(),
            Some(Interaction::EditingText(_, edit)) => Some(
                edit.bounds()
                    .expanded(text_overhang(edit.style, edit.scale).max(OUTLINE_EXTENT)),
            ),
            Some(Interaction::Erasing { .. }) | None => None,
        }
        .map(kurbo::Rect::from);
        let picker = self.picker.map(|p| picker_bounds(p.center));
        match (interaction, picker) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (bounds, None) | (None, bounds) => bounds,
        }
    }

    /// Outlines a hovered element unless it was selected, removed or expired since hovering.
    pub(in crate::draw) fn hover_outline(&self, id: ElementId) -> Option<Contour> {
        if self.selected.contains(&id) {
            return None;
        }
        self.contour(self.element(id)?)
    }

    /// Traces an unexpired element, following the box of text since a filled background paints
    /// it in the contrasting color.
    fn contour(&self, element: &Element) -> Option<Contour> {
        let remaining = self.annotation_remaining(element, Instant::now());
        if remaining <= 0.0 {
            return None;
        }
        let Some(spec) = element_text_spec(&element.kind, element.style) else {
            let (ink, opacity) =
                element.presentation_geometry(remaining, self.presentation_settings);
            let color = element.style.color;
            let cover = color[3] >= 1.0 && opacity >= 1.0;
            return Some(selection::contour(ink.into_owned(), color, cover));
        };
        let path = spec.box_path();
        let color = traced_color(element);
        let ink = Geometry::new(path, peniko::Fill::NonZero, color);
        Some(selection::contour(ink, color, false))
    }

    pub(in crate::draw) fn append_selection_geometry(
        &self,
        show_chrome: bool,
        contours: &mut Vec<(ElementId, Contour)>,
        output: &mut Vec<Geometry>,
    ) {
        if !show_chrome
            || self.primitive() != Primitive::Select
            || match &self.interaction {
                Some(Interaction::Moving { start, current, .. }) => start != current,
                Some(Interaction::Rotating(rotation)) => rotation.dragged(),
                Some(Interaction::Resizing(_) | Interaction::EditingText(..)) => true,
                _ => false,
            }
        {
            return;
        }
        let elements = self.document.elements_in(&self.selected);
        contours.extend(elements.filter_map(|element| Some((element.id, self.contour(element)?))));
        if let Some(Interaction::Marquee { start, current, .. }) = &self.interaction
            && start != current
        {
            output.push(selection::marquee(*start, *current));
        }
        // An eraser override can be active while the select tool is.
        if let ([id], None | Some(Interaction::Moving { .. } | Interaction::Rotating(_))) =
            (&self.selected[..], &self.interaction)
            && let Some(element) = self.element(*id)
        {
            selection::append_handles(element, traced_color(element), output);
        }
    }

    pub(in crate::draw) fn picker_geometry(
        &self,
        viewport: kurbo::Rect,
    ) -> Option<crate::render::LocalGeometry<'_>> {
        let picker = self.picker?;
        let active = self
            .tool_wheel
            .iter()
            .position(|id| *id == self.tool)
            .or_else(|| {
                self.tool_wheel
                    .iter()
                    .position(|id| *id == self.color_tool())
            });
        let tools: Vec<_> = self
            .tool_wheel
            .iter()
            .map(|id| {
                let tool = &self.tools[id.0];
                (
                    &tool.icon,
                    tool.primitive.supports_fill() && self.tool_properties[id.0].filled,
                )
            })
            .collect();
        picker_geometry(
            picker,
            active,
            self.current_color(),
            &tools,
            &self.palette,
            viewport,
            self.annotations_fade(),
        )
    }

    pub(in crate::draw) fn live_element<'a>(&'a self, element: &'a Element) -> LiveElement<'a> {
        match &self.interaction {
            Some(Interaction::Resizing(resize)) if resize.id == element.id => LiveElement {
                kind: &resize.current.kind,
                style: resize.current.style,
                bounds: resize.current.bounds,
                resized: true,
                ..element.into()
            },
            Some(Interaction::Rotating(rotation))
                if let Some((kind, bounds)) = rotation.turned(element.id) =>
            {
                LiveElement {
                    kind,
                    bounds,
                    resized: true,
                    ..element.into()
                }
            }
            Some(Interaction::Moving {
                ids,
                start,
                current,
            }) if ids.binary_search(&element.id).is_ok() => LiveElement {
                bounds: element.bounds.translated(*current - *start),
                offset: *current - *start,
                moved: true,
                ..element.into()
            },
            _ => element.into(),
        }
    }
}

impl<'a> From<&'a Element> for LiveElement<'a> {
    fn from(element: &'a Element) -> Self {
        Self {
            kind: &element.kind,
            style: element.style,
            bounds: element.bounds,
            offset: Point::default(),
            resized: false,
            moved: false,
        }
    }
}
