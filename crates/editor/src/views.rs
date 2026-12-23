//! Several views of one text: each keeps its own carets, selections and folds, and every edit (undo and redo too) is carried into the
//! views that are not the one being used.
//!
//! The editor always works on one view, the current one; [`Editor::switch_view`] puts it away and takes another out. A view that is
//! new begins as a copy of the current one. The shell uses this to show a document in two panes.

use std::ops::Range;

use xmlcraft_text::{Change, Edit, Selection, Shift, Side};

use crate::Editor;
use crate::caret::{Caret, normalize};
use crate::folds::Fold;
use crate::structure::Expansion;

/// The most views a text has at once.
pub const MAX_VIEWS: usize = 4;

/// A view that is not the current one.
#[derive(Clone, Debug)]
pub(crate) struct Parked {
    key: u32,
    carets: Vec<Caret>,
    primary: usize,
    folds: Vec<Fold>,
    expansions: Vec<Expansion>,
    linked: Option<[Range<usize>; 2]>,
    reveal: bool,
}

impl Editor {
    /// Which view is the current one.
    pub fn view(&self) -> u32 {
        self.view
    }

    /// The views the text has, the current one among them, in order of their keys.
    pub fn views(&self) -> Vec<u32> {
        let mut keys: Vec<u32> = self.parked.iter().map(|p| p.key).chain([self.view]).collect();
        keys.sort_unstable();
        keys
    }

    /// The selections of view `key` (the primary one last), if the text has it.
    pub fn view_selections(&self, key: u32) -> Option<Vec<Selection>> {
        if key == self.view {
            return Some(self.selections());
        }
        let parked = self.parked.iter().find(|p| p.key == key)?;
        let mut out: Vec<Selection> = parked.carets.iter().enumerate().filter(|(i, _)| *i != parked.primary).map(|(_, c)| c.sel).collect();
        out.extend(parked.carets.get(parked.primary).map(|c| c.sel));
        Some(out)
    }

    /// The folds of view `key`, if the text has it.
    pub fn view_folds(&self, key: u32) -> Option<&[Fold]> {
        if key == self.view {
            return Some(&self.folds);
        }
        self.parked.iter().find(|p| p.key == key).map(|p| p.folds.as_slice())
    }

    /// Make view `key` the current one. A view the text does not have is made, a copy of the current one; `false` (and nothing changes)
    /// when there are [`MAX_VIEWS`] already. Undo steps are not broken here: whoever moves a person's typing from one view to the
    /// other calls [`Editor::break_undo_group`].
    pub fn switch_view(&mut self, key: u32) -> bool {
        if key == self.view {
            return true;
        }
        let found = self.parked.iter().position(|p| p.key == key);
        if found.is_none() && self.parked.len().saturating_add(1) >= MAX_VIEWS {
            return false;
        }
        let current = Parked {
            key: self.view,
            carets: self.carets.clone(),
            primary: self.primary,
            folds: self.folds.clone(),
            expansions: self.expansions.clone(),
            linked: self.linked.clone(),
            reveal: self.reveal,
        };
        match found {
            Some(at) => {
                // (The position was just found.)
                let taken = std::mem::replace(&mut self.parked[at], current);
                self.carets = taken.carets;
                self.primary = taken.primary;
                self.folds = taken.folds;
                self.expansions = taken.expansions;
                self.linked = taken.linked;
                self.reveal = taken.reveal;
                self.rebuild_fold_map();
            }
            None => self.parked.push(current),
        }
        self.view = key;
        true
    }

    /// Forget every view but `key` (made current first), which becomes view 0: the text has one view again.
    pub fn keep_only_view(&mut self, key: u32) {
        self.switch_view(key);
        self.parked.clear();
        self.view = 0;
    }

    /// Carry the views that are put away through `edits`, made one after the other (each in the places of the text just before it).
    pub(crate) fn follow_parked(&mut self, edits: &[Edit]) {
        if self.parked.is_empty() {
            return;
        }
        let changes: Vec<Change> =
            edits.iter().map(|e| Change { start: e.range.start, old: e.range.end.saturating_sub(e.range.start), new: e.text.len() }).collect();
        let mut shift = Shift::default();
        shift.then_in_order(&changes);
        let mut parked = std::mem::take(&mut self.parked);
        // (The folds are moved as the current view's are, by making each view's folds the current ones for a moment.)
        let folds = std::mem::take(&mut self.folds);
        for view in &mut parked {
            let carets = std::mem::take(&mut view.carets)
                .into_iter()
                .map(|c| {
                    let sel = self.sanitized(Selection { anchor: shift.map(c.sel.anchor, Side::After), head: shift.map(c.sel.head, Side::After) });
                    Caret { sel, goal: c.goal }
                })
                .collect();
            let (carets, primary) = normalize(carets, view.primary);
            view.carets = if carets.is_empty() { vec![Caret::at(0)] } else { carets };
            view.primary = primary;
            self.folds = std::mem::take(&mut view.folds);
            self.remap_folds(edits);
            view.folds = std::mem::take(&mut self.folds);
            // A way back of a grown selection, and linked tag names, are about the text as it was.
            view.expansions.clear();
            view.linked = None;
        }
        self.folds = folds;
        self.parked = parked;
        self.rebuild_fold_map();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_view_keeps_its_carets_and_folds_and_follows_the_edits_of_the_others() {
        let mut editor = Editor::new("<a>\n <b/>\n <c/>\n</a>\n");
        editor.place_caret(5, false);
        assert!(editor.switch_view(1));
        assert_eq!(editor.view(), 1);
        assert_eq!(editor.selections(), vec![Selection::caret(5)], "a new view starts as a copy");
        editor.fold_lines(0, 3);
        editor.place_caret(2, false);
        assert!(editor.switch_view(0));
        assert_eq!(editor.selections(), vec![Selection::caret(5)]);
        assert!(editor.folds().is_empty(), "folds are per view");
        assert_eq!(editor.view_folds(1).map(<[Fold]>::len), Some(1));
        // Typing in view 0 moves view 1's caret and keeps (or opens) its fold.
        editor.place_caret(0, false);
        editor.paste("<!--x-->\n");
        assert_eq!(editor.view_selections(1), Some(vec![Selection::caret(11)]));
        assert!(editor.switch_view(1));
        assert_eq!(editor.selections(), vec![Selection::caret(11)]);
        assert_eq!(editor.folds().len(), 1, "the fold moved down with its lines");
        assert!(editor.undo());
        assert!(editor.switch_view(0));
        assert_eq!(editor.selections(), vec![Selection::caret(0)], "undo restored view 1's selection there, and carried view 0's back");
        assert_eq!(editor.views(), vec![0, 1]);
        assert!(editor.switch_view(1));
        let shown = editor.selections();
        editor.keep_only_view(1);
        assert_eq!((editor.view(), editor.views()), (0, vec![0]));
        assert_eq!(editor.selections(), shown, "what view 1 had is what is left");
    }

    #[test]
    fn there_are_only_so_many_views_and_loading_a_text_keeps_one() {
        let mut editor = Editor::new("abc");
        for key in 1..MAX_VIEWS as u32 {
            assert!(editor.switch_view(key));
        }
        assert!(!editor.switch_view(99));
        assert_eq!(editor.view(), MAX_VIEWS as u32 - 1);
        editor.load("xyz");
        assert_eq!(editor.views(), vec![MAX_VIEWS as u32 - 1]);
    }
}
