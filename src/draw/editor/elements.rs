use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::properties::Adjustment;
use super::{Change, Editor, Interaction};
use crate::draw::Canvas;
use crate::draw::scene::{Bounds, Element, ElementId, ElementKind, Point, Style};
use crate::draw::text_edit::TextEdit;
use crate::render::Geometry;

/// Direct hits on overlapping annotations win before the wider reach that eases grabbing thin ones.
const HIT_SLOP: f32 = 3.0;
const GRAB_SLOP: f32 = 12.0;

impl Editor {
    fn protected_from_fading(&self, id: ElementId) -> bool {
        self.selected.contains(&id) || self.text_edit().is_some_and(|edit| edit.id == Some(id))
    }

    pub(in crate::draw) fn annotation_remaining(&self, element: &Element, now: Instant) -> f32 {
        element.remaining(
            now,
            self.presentation_settings,
            self.protected_from_fading(element.id),
        )
    }

    pub(in crate::draw) fn next_fade(&self, now: Instant) -> Option<Instant> {
        std::iter::once(&self.document)
            .chain(&self.parked)
            .flat_map(|document| &document.elements)
            .filter(|element| !self.protected_from_fading(element.id))
            .filter_map(|element| element.fade_started_at)
            .map(|started| {
                let start = started + self.presentation_settings.hold;
                if start > now {
                    start
                } else {
                    now + Duration::from_millis(16)
                }
            })
            .min()
    }

    pub(in crate::draw) fn expire_annotations(&mut self, now: Instant) {
        let mut expired: Vec<_> = std::iter::once(&self.document)
            .chain(&self.parked)
            .flat_map(|document| &document.elements)
            .filter(|element| self.annotation_remaining(element, now) <= 0.0)
            .map(|element| element.id)
            .collect();
        if expired.is_empty() {
            return;
        }
        expired.sort_unstable();
        for document in std::iter::once(&mut self.document).chain(&mut self.parked) {
            let previous_len = document.elements.len();
            document
                .elements
                .retain(|element| expired.binary_search(&element.id).is_err());
            if document.elements.len() != previous_len {
                document.history.take(&expired);
                if document.elements.is_empty() {
                    document.elements = Vec::new();
                }
            }
        }
    }

    /// Returns None for a miss, or Some(changed) when the text edit handles the click.
    pub(in crate::draw) fn text_click_at(&mut self, point: Point, clicks: u8) -> Option<bool> {
        if let Some(edit) = self.text_edit_mut() {
            return edit
                .contains(point)
                .then(|| edit.click(point, clicks, false));
        }
        if self.primitive() != crate::tool::Primitive::Select {
            return None;
        }
        let [id] = self.selected.as_slice() else {
            return None;
        };
        let id = *id;
        let element = self.element(id)?;
        if matches!(element.kind, ElementKind::Text { .. })
            && element.hit_test(point, HIT_SLOP, 1.0, self.presentation_settings)
        {
            let changed = self.begin_text_edit(id);
            if let Some(edit) = self.text_edit_mut() {
                edit.click(point, clicks, false);
            }
            return Some(changed);
        }
        None
    }

    pub(in crate::draw) fn hit_test(&self, point: Point) -> Option<ElementId> {
        let now = Instant::now();
        [HIT_SLOP, GRAB_SLOP].into_iter().find_map(|slop| {
            self.document
                .elements
                .iter()
                .rev()
                .find(|element| {
                    element.hit_test(
                        point,
                        slop,
                        self.annotation_remaining(element, now),
                        self.presentation_settings,
                    )
                })
                .map(|element| element.id)
        })
    }

    /// `selected` plus every visible annotation overlapping `area`.
    pub(super) fn marquee_selection(
        &self,
        mut selected: Vec<ElementId>,
        area: Bounds,
    ) -> Vec<ElementId> {
        let now = Instant::now();
        let selected_ids: HashSet<_> = selected.iter().copied().collect();
        for element in &self.document.elements {
            if !selected_ids.contains(&element.id)
                && element.intersects(
                    area,
                    self.annotation_remaining(element, now),
                    self.presentation_settings,
                )
            {
                selected.push(element.id);
            }
        }
        selected
    }

    pub(super) fn step_history(&mut self, redo: bool) -> bool {
        let cancelled = self.cancel_interaction();
        if !self
            .document
            .history
            .step(redo, &mut self.document.elements)
        {
            return cancelled;
        }
        self.selected.clear();
        true
    }

    pub(super) fn select_all(&mut self) -> bool {
        let cancelled = self.cancel_interaction();
        if self.document.elements.is_empty() {
            return cancelled;
        }
        let changed = cancelled | self.switch_tool_id(self.builtin(crate::tool::Primitive::Select));
        let selected = self
            .document
            .elements
            .iter()
            .map(|element| element.id)
            .collect();
        if self.selected == selected {
            return changed;
        }
        self.selected = selected;
        true
    }

    pub(super) fn clear(&mut self) -> bool {
        let cancelled = self.cancel_interaction();
        let cleared = self.document.clear();
        self.selected.clear();
        cancelled | cleared
    }

    pub(super) fn delete_selection(&mut self) -> bool {
        let mut selected = std::mem::take(&mut self.selected);
        if selected.is_empty() {
            return false;
        }
        let cancelled = self.cancel_interaction();
        if selected.len() == self.document.elements.len() {
            return self.document.clear();
        }
        selected.sort_unstable();
        cancelled
            | self.remove_elements(
                ..,
                |element| selected.binary_search(&element.id).is_ok(),
                false,
            )
    }

    /// Moves the selection past the nearest overlapping annotation, or past every annotation with
    /// `all`, keeping the relative order of selected annotations.
    pub(super) fn reorder(&mut self, forward: bool, all: bool) -> bool {
        let elements = &self.document.elements;
        if self.selected.is_empty() || elements.len() < 2 {
            return false;
        }
        let now = Instant::now();
        let ids = super::sorted(self.selected.iter().copied());
        let selected: Vec<_> = elements
            .iter()
            .map(|element| ids.binary_search(&element.id).is_ok())
            .collect();
        let visible: Vec<_> = elements
            .iter()
            .map(|element| {
                let remaining = self.annotation_remaining(element, now);
                let overhang = element.kind.ink_overhang(element.style);
                (remaining > 0.0).then(|| (element.bounds.expanded(overhang), remaining))
            })
            .collect();
        let shape = |index: usize, remaining| {
            elements[index].overlap_geometry(remaining, self.presentation_settings)
        };
        let overlaps = |target: usize, others: &[usize]| {
            let Some((bounds, remaining)) = visible[target] else {
                return false;
            };
            let target_shape = std::cell::OnceCell::new();
            others.iter().any(|&index| {
                selected[index]
                    && visible[index].is_some_and(|(other, other_remaining)| {
                        other.intersects(bounds)
                            && target_shape
                                .get_or_init(|| shape(target, remaining))
                                .intersects_geometry(&shape(index, other_remaining))
                    })
            })
        };
        // Indices in the direction of movement.
        let mut span: Vec<_> = (0..elements.len()).collect();
        if !forward {
            span.reverse();
        }
        // Selected annotations before the target move just past it.
        let target = if all {
            Some(span.len() - 1)
        } else {
            (0..span.len()).find(|&at| !selected[span[at]] && overlaps(span[at], &span[..at]))
        };
        let Some(target) = target else {
            return false;
        };
        let (near, far) = span.split_at(target + 1);
        if near.iter().is_sorted_by_key(|&index| selected[index]) {
            return false;
        }
        let moved = near.iter().filter(|&&index| selected[index]);
        // Orders beyond all others stay unique when only the part on visible workspaces is undone.
        let changes = moved.chain(far).map(|&index| {
            let next = if forward {
                self.next_id += 1;
                self.next_id as i64 - 1
            } else {
                self.lowest_order -= 1;
                self.lowest_order
            };
            let element = &mut self.document.elements[index];
            Change::Reorder(element.id, std::mem::replace(&mut element.order, next))
        });
        self.document.history.record(changes, false);
        self.document
            .elements
            .sort_unstable_by_key(|element| element.order);
        true
    }

    fn remove_elements(
        &mut self,
        range: impl std::ops::RangeBounds<usize>,
        mut remove: impl FnMut(&Element) -> bool,
        merge: bool,
    ) -> bool {
        let removed: Vec<_> = self
            .document
            .elements
            .extract_if(range, |element| remove(element))
            .collect();
        if removed.is_empty() {
            return false;
        }
        let ids = super::sorted(removed.iter().map(|element| element.id));
        self.selected.retain(|id| ids.binary_search(id).is_err());
        self.document
            .history
            .record(removed.into_iter().map(Change::Remove), merge);
        true
    }

    pub(super) fn insert(
        &mut self,
        preset: std::sync::Arc<str>,
        kind: ElementKind,
        style: Style,
        geometry: Option<Geometry>,
    ) {
        let id = self.add_element(preset, kind, style, geometry);
        self.document.history.record([Change::Insert(id)], false);
    }

    /// Adds an annotation on top without recording it in the history.
    fn add_element(
        &mut self,
        preset: std::sync::Arc<str>,
        kind: ElementKind,
        style: Style,
        geometry: Option<Geometry>,
    ) -> ElementId {
        let mut element = Element::new(self.next_id, preset, kind, style, geometry);
        element.fade_started_at = self.annotations_fade().then(Instant::now);
        element.workspace = self.workspace.filter(|_| self.per_workspace);
        self.next_id += 1;
        let id = element.id;
        self.document.elements.push(element);
        id
    }

    /// Switches the selected annotations, or new ones without a selection, between all workspaces
    /// and the current one.
    pub(super) fn toggle_global(&mut self) -> Adjustment {
        if self.canvas != Canvas::Desktop {
            return Adjustment::default();
        }
        let local = if self.selected.is_empty() {
            self.per_workspace = !self.per_workspace;
            self.per_workspace
        } else {
            self.document
                .elements_in(&self.selected)
                .all(|element| element.workspace.is_none())
        };
        let workspace = self.workspace.filter(|_| local);
        for element in &mut self.document.elements {
            if self.selected.contains(&element.id) {
                element.workspace = workspace;
            }
        }
        let scope = match (workspace, self.selected.is_empty()) {
            (None, true) => "New: all workspaces",
            (Some(_), true) => "New: this workspace",
            (None, false) => "All workspaces",
            (Some(_), false) => "This workspace",
        };
        Adjustment {
            changed: true,
            feedback: Some(scope.into()),
            ..Default::default()
        }
    }

    /// Copies the selected annotations, keeping the previous copy when nothing is selected.
    pub(super) fn copy_selection(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        self.copied = self.document.elements_in(&self.selected).cloned().collect();
    }

    /// Pastes the copied annotations centered on `at` and selects them.
    pub(super) fn paste(&mut self, at: Point) -> bool {
        let Some(bounds) = self
            .copied
            .iter()
            .map(|copied| copied.bounds)
            .reduce(Bounds::union)
        else {
            return false;
        };
        self.cancel_interaction();
        self.switch_tool_id(self.builtin(crate::tool::Primitive::Select));
        // Whole pixels keep straight edges sharp.
        let offset = at - bounds.min.midpoint(bounds.max);
        let offset = Point::new(offset.x.round(), offset.y.round());
        let copied = std::mem::take(&mut self.copied);
        self.selected = copied
            .iter()
            .map(|copied| {
                let kind = copied.kind.translated(offset);
                self.add_element(copied.preset.clone(), kind, copied.style, None)
            })
            .collect();
        self.copied = copied;
        self.document
            .history
            .record(self.selected.iter().copied().map(Change::Insert), false);
        true
    }

    pub(super) fn erase_between(&mut self, start: Point, end: Point, size: f32) -> bool {
        let radius = size * 0.5;
        let now = Instant::now();
        let settings = self.presentation_settings;
        let selected = self.selected.clone();
        self.remove_elements(
            ..,
            |element| {
                let remaining = element.remaining(now, settings, selected.contains(&element.id));
                element.erase_hit_test(start, end, radius, remaining, settings)
            },
            true,
        )
    }

    pub(super) fn commit_text(&mut self) -> bool {
        let Some(Interaction::EditingText(preset, edit)) = self
            .interaction
            .take_if(|interaction| matches!(interaction, Interaction::EditingText(..)))
        else {
            return false;
        };
        let content = edit.finish();
        if content.is_empty() {
            return edit.id.is_none_or(|id| {
                self.document
                    .element_index(id)
                    .is_some_and(|index| self.remove_elements(index..=index, |_| true, false))
            });
        }
        let layout = edit.layout().clone();
        let TextEdit {
            id,
            origin,
            style,
            scale,
            rotation,
            font,
            ..
        } = edit;
        let text = crate::text::Text::from_layout(content, font, style.size, layout);
        let kind = ElementKind::Text {
            origin,
            text,
            scale,
            rotation,
        };
        let Some(id) = id else {
            self.insert(preset, kind, style, None);
            return true;
        };
        let mut next = Some((kind, style));
        self.document.update(false, [id], |element| {
            next.take()
                .filter(|(kind, style)| element.kind != *kind || element.style != *style)
        });
        true
    }

    fn begin_text_edit(&mut self, id: ElementId) -> bool {
        let Some(element) = self.element(id) else {
            return false;
        };
        let ElementKind::Text {
            origin,
            text,
            scale,
            rotation,
        } = &element.kind
        else {
            return false;
        };
        let preset = element.preset.clone();
        let rotation = *rotation;
        let mut edit = self.make_text_edit(
            Some(id),
            *origin,
            text.content.to_string(),
            element.style,
            *scale,
            text.font.clone(),
        );
        edit.rotation = rotation;
        // Multi-click editing skips cancel_interaction, which normally ends merged undo steps.
        self.document.history.seal();
        self.interaction = Some(Interaction::EditingText(preset, edit));
        true
    }

    pub(super) fn element(&self, id: ElementId) -> Option<&Element> {
        let index = self.document.element_index(id)?;
        Some(&self.document.elements[index])
    }
}
