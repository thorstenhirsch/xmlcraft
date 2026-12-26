#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! xmlcraft-code-editor: the text editor widget for egui.
//!
//! - **Layer:** L7. It draws an [`xmlcraft_editor::Editor`] and turns keys, the mouse, the clipboard and input methods into calls on it.
//!   It knows no theme: the host passes [`EditorColors`].
//! - **Virtualised:** only the lines on screen are laid out, and a line longer than a few thousand characters is laid out in a window
//!   around what is visible, so a document of any length scrolls at the same speed.
//! - **Soft wrap** ([`CodeEditor::soft_wrap`]): a line wider than the view is drawn on several rows, cut at word boundaries where it
//!   can be (`xmlcraft_editor::wrap`), with continuation rows indented like the line (when that indent is at most half the width) and
//!   a wrap mark in the gutter. The text itself is unchanged. Up, Down, Page Up and Page Down go by rows, Home and End to the ends of the row first and of the line next. How many rows
//!   each line takes is counted a few megabytes per frame, and after an edit only for the lines it changed.
//! - **Whitespace and guides** ([`CodeEditor::show_whitespace`], [`CodeEditor::indent_guides`]): marks for spaces, tabs, other Unicode
//!   spaces and line endings, and a line down each indentation level, the block of the caret's stronger. Drawn for the rows on screen
//!   (`xmlcraft_editor::whitespace` works them out), right-to-left and wide text included: the marks sit where the glyphs are.
//! - [`ViewState`] holds what the view keeps between frames (layouts, the composition being typed, scroll requests); the host keeps one
//!   next to each [`xmlcraft_editor::Editor`].

mod a11y;
mod colors;
mod guides;
mod keys;
mod layout;
mod view;
mod wrapping;

pub use colors::EditorColors;
pub use keys::{Command, command_for};
pub use layout::{FoldRegion, Highlight, LineLayout, LineStyler, MAX_WINDOW, Mark, StyleSpan};
pub use view::{CodeEditor, CodeEditorOutput, Geometry, ViewState};
