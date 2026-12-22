//! XmlCraft patch: sorting by a comparison that need not be a total order.
//!
//! XPath's is not: `xs:float`, `xs:decimal` and `xs:double` compare by promoting one to the other's type, which is not transitive,
//! and incomparable pairs are taken as equal. The standard library's sorts may panic when they notice; this one takes any answers and
//! gives some order, the same one for the same input.

use std::cmp::Ordering;

/// A stable merge sort of `items`.
pub(crate) fn merge_sort_by<T: Clone>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    let len = items.len();
    let mut merged: Vec<T> = items.to_vec();
    let mut width = 1usize;
    while width < len {
        let mut start = 0usize;
        while start < len {
            let middle = start.saturating_add(width).min(len);
            let end = middle.saturating_add(width).min(len);
            let (mut left, mut right) = (start, middle);
            for slot in merged.iter_mut().take(end).skip(start) {
                // (The left one goes first unless the right one is less: equal ones keep their order.)
                let take_right = right < end
                    && (left >= middle
                        || matches!((items.get(right), items.get(left)), (Some(r), Some(l)) if compare(r, l) == Ordering::Less));
                let from = if take_right { &mut right } else { &mut left };
                if let Some(item) = items.get(*from) {
                    slot.clone_from(item);
                }
                *from = from.saturating_add(1);
            }
            start = end;
        }
        items.clone_from_slice(&merged);
        width = width.saturating_mul(2);
    }
}
