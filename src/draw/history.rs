use std::mem::{Discriminant, discriminant};

use super::scene::{Element, ElementId, ElementKind, Point, Style};

/// The number of undo steps to keep.
const LIMIT: usize = 256;

/// A change to one element with the state to restore when it is undone.
pub(super) enum Change {
    Insert(ElementId),
    Remove(Element),
    Update(ElementId, ElementKind, Style),
    /// Previous stacking order.
    Reorder(ElementId, i64),
}

impl Change {
    fn id(&self) -> ElementId {
        match self {
            Self::Insert(id) | Self::Update(id, ..) | Self::Reorder(id, _) => *id,
            Self::Remove(element) => element.id,
        }
    }

    /// Undoes the change and returns its inverse, leaving `elements` to be sorted.
    fn undo(self, elements: &mut Vec<Element>) -> Self {
        let id = self.id();
        if let Self::Remove(mut element) = self {
            element.restart_fade();
            elements.push(element);
            return Self::Insert(id);
        }
        let index = elements.iter().rposition(|element| element.id == id);
        let index = index.expect("history elements exist");
        let element = &mut elements[index];
        match self {
            Self::Insert(_) | Self::Remove(_) => Self::Remove(elements.swap_remove(index)),
            Self::Update(_, kind, style) => {
                let (kind, style) = element.replace(kind, style);
                Self::Update(id, kind, style)
            }
            Self::Reorder(_, order) => {
                Self::Reorder(id, std::mem::replace(&mut element.order, order))
            }
        }
    }
}

/// Changes with the same step number are undone together. Hiding a workspace takes its changes out
/// of their steps.
#[derive(Default)]
pub(super) struct History {
    undo: Vec<(u64, Change)>,
    redo: Vec<(u64, Change)>,
    step: u64,
    /// The kind of change that the next merged ones can add to.
    merging: Option<Discriminant<Change>>,
}

impl History {
    /// Moves the changes to the elements with the sorted `ids` into a new history.
    pub(super) fn take(&mut self, ids: &[ElementId]) -> Self {
        self.merging = None;
        let taken = |(_, change): &mut (_, Change)| ids.binary_search(&change.id()).is_ok();
        Self {
            undo: self.undo.extract_if(.., taken).collect(),
            redo: self.redo.extract_if(.., taken).collect(),
            ..Self::default()
        }
    }

    /// Returns the changes of a history split off by `take`. Only new changes enforce the limit, so
    /// that switching workspaces never drops undo steps.
    pub(super) fn merge(&mut self, other: Self) {
        self.undo.extend(other.undo);
        self.undo.sort_by_key(|(step, _)| *step);
        self.redo.extend(other.redo);
        self.redo.sort_by_key(|(step, _)| std::cmp::Reverse(*step));
    }

    /// The elements that undo or redo would bring back.
    pub(super) fn removed(&self) -> impl Iterator<Item = &Element> {
        let changes = self.undo.iter().chain(&self.redo);
        changes.filter_map(|(_, change)| match change {
            Change::Remove(element) => Some(element),
            _ => None,
        })
    }

    pub(super) fn translate(&mut self, offset: Point) {
        for (_, change) in self.undo.iter_mut().chain(&mut self.redo) {
            match change {
                Change::Remove(element) => element.translate(offset),
                Change::Update(_, kind, _) => *kind = kind.translated(offset),
                Change::Insert(_) | Change::Reorder(..) => {}
            }
        }
    }

    /// Records one step, or adds to the previous one when both merge the same kind of change.
    pub(super) fn record(&mut self, changes: impl IntoIterator<Item = Change>, merge: bool) {
        let mut changes = changes.into_iter().peekable();
        let kind = changes.peek().filter(|_| merge).map(discriminant);
        let merging = std::mem::replace(&mut self.merging, kind) == kind && merge;
        if !merging {
            self.step += 1;
        }
        for change in changes {
            // Keep each element's state from before its first merged update.
            let updated = |(_, other): &(_, Change)| matches!(other, Change::Update(id, ..) if *id == change.id());
            let mut current = self
                .undo
                .iter()
                .rev()
                .take_while(|(step, _)| *step == self.step);
            if !merging || !current.any(updated) {
                self.undo.push((self.step, change));
            }
        }
        let mut steps = self.undo.chunk_by(|(a, _), (b, _)| a == b);
        let oldest = steps.next().map_or(0, <[_]>::len);
        if steps.count() >= LIMIT {
            self.undo.drain(..oldest);
        }
        self.redo.clear();
    }

    /// Makes the next merged change start a new undo step.
    pub(super) fn seal(&mut self) {
        self.merging = None;
    }

    /// Applies the newest undo or redo step and stores its inverse on the other stack.
    pub(super) fn step(&mut self, redo: bool, elements: &mut Vec<Element>) -> bool {
        self.merging = None;
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let Some(&(step, _)) = from.last() else {
            return false;
        };
        while let Some((_, change)) = from.pop_if(|(other, _)| *other == step) {
            to.push((step, change.undo(elements)));
        }
        elements.sort_unstable_by_key(|element| element.order);
        true
    }
}
