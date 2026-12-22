#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! Comparison and merging for XmlCraft.

mod aligned;
mod compare;
mod lines;
mod merge;
mod node;
mod seq;
mod tree_merge;

pub use aligned::{Aligned, AlignedHunk, MAX_LINES, MAX_WORD_PAIRS, Row, Side, side_by_side, take};
pub use compare::{Change, ChangeKind, Family, compare_documents, compare_mixed, compare_trees};
pub use lines::{Hunk, HunkKind, LineDiff, LineOptions, Whitespace, diff_lines, diff_words, split_lines};
pub use merge::{Choice, Conflict, MAX_MARKED, MarkedConflict, Merge3, Region, conflicts_in, merge3};
pub use node::{DiffError, Node, NodeKind, TreeOptions};
pub use seq::{DEFAULT_BUDGET, matches as common_subsequence};
pub use tree_merge::{MAX_CONFLICTS, Take, TreeConflict, TreeMerge, merge_trees};
