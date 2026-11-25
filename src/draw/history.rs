use super::scene::{Element, ElementId, ElementKind, Style};

const LIMIT: usize = 256;

pub(super) enum Entry {
    Insert(Vec<ElementId>),
    Remove(Vec<Element>),
    Update(Vec<(ElementId, ElementKind, Style)>),
    Clear(Vec<Element>),
    /// Previous stacking orders of the reordered elements.
    Reorder(Vec<(ElementId, ElementId)>),
}

#[derive(Default)]
pub(super) struct History {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    merging: bool,
}

impl History {
    pub(super) fn forget(&mut self, expired: &[ElementId]) {
        for entries in [&mut self.undo, &mut self.redo] {
            entries.retain_mut(|entry| match entry {
                Entry::Insert(ids) => {
                    ids.retain(|id| expired.binary_search(id).is_err());
                    !ids.is_empty()
                }
                Entry::Update(updates) => {
                    updates.retain(|(id, ..)| expired.binary_search(id).is_err());
                    !updates.is_empty()
                }
                Entry::Reorder(orders) => {
                    orders.retain(|(id, _)| expired.binary_search(id).is_err());
                    !orders.is_empty()
                }
                Entry::Remove(elements) | Entry::Clear(elements) => {
                    elements.retain(|element| expired.binary_search(&element.id).is_err());
                    // An empty clear snapshot still clears the current canvas on redo.
                    !elements.is_empty() || matches!(entry, Entry::Clear(_))
                }
            });
        }
        self.merging = false;
    }

    /// Records a change, folding consecutive merged entries of the same change into one undo step.
    pub(super) fn record(&mut self, entry: Entry, merge: bool) {
        let merging = std::mem::replace(&mut self.merging, merge) && merge;
        match (self.undo.last_mut(), entry) {
            (Some(Entry::Remove(previous)), Entry::Remove(mut removed)) if merging => {
                previous.append(&mut removed);
            }
            (Some(Entry::Update(previous)), Entry::Update(updates)) if merging => {
                // Keep each element's state from before its first merged change.
                previous.extend(updates);
                previous.sort_by_key(|(id, ..)| *id);
                previous.dedup_by_key(|(id, ..)| *id);
            }
            (_, entry) => {
                if self.undo.len() == LIMIT {
                    self.undo.remove(0);
                }
                self.undo.push(entry);
                self.redo.clear();
            }
        }
    }

    /// Makes the next merged entry start a new undo step.
    pub(super) fn seal(&mut self) {
        self.merging = false;
    }

    /// Applies the newest undo or redo entry and stores its inverse on the other stack.
    pub(super) fn step(&mut self, redo: bool, elements: &mut Vec<Element>) -> bool {
        self.merging = false;
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let Some(entry) = from.pop() else {
            return false;
        };
        to.push(apply(entry, elements));
        true
    }
}

/// Applies `entry` and returns its inverse.
pub(super) fn apply(entry: Entry, elements: &mut Vec<Element>) -> Entry {
    match entry {
        Entry::Insert(inserted) if elements.last().is_some_and(|last| inserted == [last.id]) => {
            Entry::Remove(vec![elements.pop().unwrap()])
        }
        Entry::Insert(mut inserted) => {
            inserted.sort_unstable();
            Entry::Remove(
                elements
                    .extract_if(.., |element| inserted.binary_search(&element.id).is_ok())
                    .collect(),
            )
        }
        Entry::Remove(mut removed) => {
            for element in &mut removed {
                element.restart_fade();
            }
            let inserted: Vec<_> = removed.iter().map(|element| element.id).collect();
            let first = removed.iter().map(|element| element.order).min().unwrap();
            let start = elements.partition_point(|element| element.order < first);
            elements.extend(removed);
            // Orders preserve stacking across eraser motions and canvas switches.
            elements[start..].sort_unstable_by_key(|element| element.order);
            Entry::Insert(inserted)
        }
        Entry::Update(updates) => Entry::Update(
            paired(elements, updates, |(id, ..)| *id)
                .map(|((id, kind, style), element)| {
                    let (kind, style) = element.replace(kind, style);
                    (id, kind, style)
                })
                .collect(),
        ),
        Entry::Reorder(orders) => {
            let orders = paired(elements, orders, |(id, _)| *id)
                .map(|((id, order), element)| (id, std::mem::replace(&mut element.order, order)))
                .collect();
            elements.sort_unstable_by_key(|element| element.order);
            Entry::Reorder(orders)
        }
        Entry::Clear(mut previous) => {
            std::mem::swap(elements, &mut previous);
            for element in elements {
                element.restart_fade();
            }
            Entry::Clear(previous)
        }
    }
}

/// Pairs each entry with the element of its ID in one pass, since stacking order differs from
/// ID order once annotations are reordered.
fn paired<T>(
    elements: &mut [Element],
    mut entries: Vec<T>,
    id: impl Fn(&T) -> ElementId,
) -> impl Iterator<Item = (T, &mut Element)> {
    entries.sort_unstable_by_key(&id);
    let mut targets: Vec<_> = elements
        .iter_mut()
        .filter(|element| entries.binary_search_by_key(&element.id, &id).is_ok())
        .collect();
    assert_eq!(targets.len(), entries.len(), "history elements exist");
    targets.sort_unstable_by_key(|element| element.id);
    entries.into_iter().zip(targets)
}
