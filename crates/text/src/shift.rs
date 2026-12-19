//! Where the places of an older text are now.
//!
//! What is worked out about a text (problems, folds, outline ranges) takes time, and typing does not wait for it. Until the newer
//! answer is here, a [`Shift`] moves the places of the older one through the changes made since. It holds only the stretches that were
//! replaced, so following a change and moving a place cost what has changed, not what the text holds.

use std::ops::Range;

/// `old` bytes at `start` were replaced by `new` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub start: usize,
    pub old: usize,
    pub new: usize,
}

/// Which side of text inserted exactly at a place the place stays on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// After it: what a range starts with stays with the range.
    After,
    /// Before it: what a range ends with does not grow by what is typed behind it.
    Before,
}

/// A stretch of the older text and what stands there now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    old_start: usize,
    old_end: usize,
    new_start: usize,
    new_end: usize,
}

/// The changes between an older text and the current one, composed. The default is no change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shift {
    /// Ascending, with at least one unchanged byte between any two.
    regions: Vec<Region>,
    /// The changes are not known any more.
    lost: bool,
}

fn moved(at: usize, by: isize) -> usize {
    at.saturating_add_signed(by)
}

fn difference(a: usize, b: usize) -> isize {
    (a as isize).saturating_sub(b as isize)
}

impl Shift {
    /// The changes are not known (the text was replaced, or too much happened): ranges cannot be moved, so they are not to be shown.
    pub fn lost() -> Self {
        Self { regions: Vec::new(), lost: true }
    }

    pub fn is_lost(&self) -> bool {
        self.lost
    }

    /// Nothing has changed.
    pub fn is_identity(&self) -> bool {
        !self.lost && self.regions.is_empty()
    }

    /// Follow one batch of changes made together: ascending, not overlapping, each in the places of the text as it was before all of
    /// them.
    pub fn then(&mut self, batch: &[Change]) {
        if self.lost || batch.is_empty() {
            return;
        }
        let mut out = Vec::with_capacity(self.regions.len().saturating_add(batch.len()));
        let (mut r, mut c) = (0usize, 0usize);
        // How far the places of the text between the two versions (the one `batch` speaks of) are from those of the older text, and
        // how far those of the newest are from them.
        let (mut behind, mut ahead) = (0isize, 0isize);
        loop {
            let low = match (self.regions.get(r), batch.get(c)) {
                (None, None) => break,
                (Some(region), None) => region.new_start,
                (None, Some(change)) => change.start,
                (Some(region), Some(change)) => region.new_start.min(change.start),
            };
            let (old_start, new_start) = (moved(low, behind.saturating_neg()), moved(low, ahead));
            let mut high = low;
            // Everything that overlaps or touches is one region.
            loop {
                if let Some(region) = self.regions.get(r).filter(|region| region.new_start <= high) {
                    high = high.max(region.new_end);
                    behind = difference(region.new_end, region.old_end);
                    r += 1;
                } else if let Some(change) = batch.get(c).filter(|change| change.start <= high) {
                    high = high.max(change.start.saturating_add(change.old));
                    ahead = ahead.saturating_add(difference(change.new, change.old));
                    c += 1;
                } else {
                    break;
                }
            }
            let (old_end, new_end) = (moved(high, behind.saturating_neg()), moved(high, ahead));
            if old_start != old_end || new_start != new_end {
                out.push(Region { old_start, old_end, new_start, new_end });
            }
        }
        self.regions = out;
    }

    /// Follow changes made one after the other, each in the places of the text just before it.
    pub fn then_in_order(&mut self, changes: &[Change]) {
        // Runs that go forwards or backwards through the text are one batch each (what many carets or an undo of them make), so that
        // they cost one pass and not one each.
        let mut rest = changes;
        while let Some(&first) = rest.first() {
            let forwards = |a: &Change, b: &Change| b.start >= a.start.saturating_add(a.new);
            let backwards = |a: &Change, b: &Change| b.start.saturating_add(b.old) <= a.start;
            let ascending = rest.get(1).is_some_and(|next| forwards(&first, next));
            let mut length = 1;
            while let (Some(a), Some(b)) = (rest.get(length - 1), rest.get(length))
                && if ascending { forwards(a, b) } else { backwards(a, b) }
            {
                length += 1;
            }
            let (run, tail) = rest.split_at(length.min(rest.len()));
            let mut batch = run.to_vec();
            if ascending {
                let mut grown = 0isize;
                for change in &mut batch {
                    let grows = difference(change.new, change.old);
                    change.start = moved(change.start, grown.saturating_neg());
                    grown = grown.saturating_add(grows);
                }
            } else {
                batch.reverse();
            }
            self.then(&batch);
            rest = tail;
        }
    }

    /// Where a place of the older text is now. A place inside replaced text keeps its distance from the start of it, as far as the new
    /// text goes (so that a deletion taken back puts it where it was). Unchanged when the changes are [lost](Self::lost).
    pub fn map(&self, at: usize, side: Side) -> usize {
        let index = self.regions.partition_point(|region| region.old_start <= at);
        let Some(region) = index.checked_sub(1).and_then(|i| self.regions.get(i)) else { return at };
        if at > region.old_end {
            moved(at, difference(region.new_end, region.old_end))
        } else if region.old_start == region.old_end {
            match side {
                Side::After => region.new_end,
                Side::Before => region.new_start,
            }
        } else if at == region.old_end {
            region.new_end
        } else {
            region.new_start.saturating_add((at - region.old_start).min(region.new_end.saturating_sub(region.new_start)))
        }
    }

    /// Where a range of the older text is now: it grows with what is typed inside it, not with what is typed around it. A range without
    /// width is a point, and stays one.
    pub fn map_range(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.map(range.start, Side::After);
        if range.is_empty() {
            return start..start;
        }
        start..self.map(range.end, Side::Before).max(start)
    }

    /// [`Self::map_range`] for something that is shown on the text: `None` when all of its text is gone, or the changes are not known.
    pub fn map_span(&self, range: &Range<usize>) -> Option<Range<usize>> {
        if self.lost {
            return None;
        }
        let mapped = self.map_range(range);
        (range.is_empty() || !mapped.is_empty()).then_some(mapped)
    }

    /// Where a place of the current text was in the older one (in new text: where that text was put).
    pub fn map_back(&self, at: usize) -> usize {
        let index = self.regions.partition_point(|region| region.new_start <= at);
        let Some(region) = index.checked_sub(1).and_then(|i| self.regions.get(i)) else { return at };
        if at > region.new_end {
            moved(at, difference(region.old_end, region.new_end))
        } else if at == region.new_end {
            region.old_end
        } else {
            region.old_start.saturating_add((at - region.new_start).min(region.old_end.saturating_sub(region.old_start)))
        }
    }

    /// A range of the older text that holds everything whose place now is in `range` of the current one (and perhaps more): what to
    /// look through for what is to be shown on a line.
    pub fn old_around(&self, range: &Range<usize>) -> Range<usize> {
        let touching = |at: usize| {
            let index = self.regions.partition_point(|region| region.new_start <= at);
            index.checked_sub(1).and_then(|i| self.regions.get(i)).filter(|region| at <= region.new_end)
        };
        let start = touching(range.start).map_or_else(|| self.map_back(range.start), |region| region.old_start);
        let end = touching(range.end).map_or_else(|| self.map_back(range.end), |region| region.old_end);
        start..end.max(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn after(changes: &[(usize, usize, usize)]) -> Shift {
        let mut shift = Shift::default();
        for &(start, old, new) in changes {
            shift.then(&[Change { start, old, new }]);
        }
        shift
    }

    #[test]
    fn typing_above_a_range_moves_it_and_typing_around_it_does_not_stretch_it() {
        assert_eq!(after(&[(0, 0, 3)]).map_range(&(10..15)), 13..18);
        assert_eq!(after(&[(10, 0, 3)]).map_range(&(10..15)), 13..18, "typed just before it");
        assert_eq!(after(&[(15, 0, 3)]).map_range(&(10..15)), 10..15, "typed just behind it");
        assert_eq!(after(&[(12, 0, 3)]).map_range(&(10..15)), 10..18, "typed inside it");
        assert_eq!(after(&[(20, 4, 0)]).map_range(&(10..15)), 10..15);
        assert_eq!(after(&[(2, 4, 0)]).map_range(&(10..15)), 6..11);
    }

    #[test]
    fn deleted_text_takes_what_was_shown_on_it_and_a_cut_range_keeps_the_rest() {
        assert_eq!(after(&[(8, 12, 0)]).map_span(&(10..15)), None);
        assert_eq!(after(&[(10, 5, 0)]).map_span(&(10..15)), None);
        assert_eq!(after(&[(8, 4, 0)]).map_span(&(10..15)), Some(8..11));
        assert_eq!(after(&[(13, 5, 0)]).map_span(&(10..15)), Some(10..13));
        assert_eq!(after(&[(10, 5, 7)]).map_span(&(10..15)), Some(10..17), "typed over it");
        assert_eq!(after(&[(8, 12, 0)]).map_span(&(10..10)), Some(8..8), "a point goes where the deletion was");
        assert_eq!(Shift::lost().map_span(&(1..2)), None);
    }

    #[test]
    fn a_deletion_taken_back_puts_everything_where_it_was() {
        let shift = after(&[(8, 12, 0), (8, 0, 12)]);
        assert_eq!(shift.map_range(&(10..15)), 10..15);
        assert_eq!(after(&[(4, 0, 3), (4, 3, 0)]), Shift::default(), "and typing taken back leaves no trace");
    }

    #[test]
    fn places_go_back_to_where_they_were() {
        let shift = after(&[(4, 2, 5), (20, 0, 1)]);
        assert_eq!(shift.map_back(2), 2);
        assert_eq!(shift.map_back(12), 9);
        assert_eq!(shift.map_back(5), 5, "inside what replaced two bytes, at most two on");
        assert_eq!(shift.map_back(8), 6);
        assert_eq!(shift.old_around(&(5..12)), 4..9);
    }

    /// A text as the list of the bytes of the older one that are in it (`None` for a byte typed since).
    fn apply(text: &mut Vec<Option<usize>>, start: usize, old: usize, new: usize) -> Change {
        let start = start.min(text.len());
        let old = old.min(text.len() - start);
        text.splice(start..start + old, std::iter::repeat_n(None, new));
        Change { start, old, new }
    }

    proptest! {
        #[test]
        fn what_was_never_replaced_is_followed_exactly(changes in proptest::collection::vec((0usize..60, 0usize..6, 0usize..6), 0..30)) {
            const LEN: usize = 40;
            let mut text: Vec<Option<usize>> = (0..LEN).map(Some).collect();
            let mut shift = Shift::default();
            let mut in_order = Vec::new();
            for (start, old, new) in changes {
                let change = apply(&mut text, start, old, new);
                in_order.push(change);
                shift.then(&[change]);
            }
            // However they are handed over, the same comes out for what survived.
            let mut together = Shift::default();
            together.then_in_order(&in_order);
            for (now, byte) in text.iter().enumerate() {
                let Some(before) = byte else { continue };
                for shift in [&shift, &together] {
                    prop_assert_eq!(shift.map_range(&(*before..before + 1)), now..now + 1);
                    prop_assert_eq!(shift.map_back(now), *before);
                    let around = shift.old_around(&(now..now + 1));
                    prop_assert!(around.start <= *before && *before < around.end);
                }
            }
            // Places never pass each other, and stay inside the text.
            let mut last = 0;
            for at in 0..=LEN {
                let to = shift.map(at, Side::Before);
                prop_assert!(to >= last && to <= text.len());
                last = to;
            }
        }
    }
}
