//! The colours the editor draws with. The host fills them in from its theme; this crate knows no theme.

use egui::Color32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditorColors {
    /// The text area.
    pub background: Color32,
    pub text: Color32,
    pub caret: Color32,
    pub selection: Color32,
    /// The selection while the editor does not have the keyboard focus.
    pub selection_inactive: Color32,
    /// The wash behind the line the caret is on.
    pub current_line: Color32,
    pub gutter_background: Color32,
    pub gutter_text: Color32,
    pub gutter_text_current: Color32,
    /// The line between the gutter and the text.
    pub gutter_border: Color32,
    /// The text being composed through an input method.
    pub preedit_background: Color32,
    /// The gutter's mark of something that can be folded.
    pub fold_mark: Color32,
    /// The "…" that stands for the hidden lines of a fold, and the text on it.
    pub fold_mark_background: Color32,
    pub fold_mark_text: Color32,
    /// The marks of Show Whitespace: the dots, arrows and line-ending tags.
    pub whitespace: Color32,
    /// The lines of Indentation Guides, and the one of the block the caret is in.
    pub indent_guide: Color32,
    pub indent_guide_active: Color32,
    /// The gutter's mark of a bookmarked line.
    pub bookmark: Color32,
}

impl EditorColors {
    pub fn light() -> Self {
        Self {
            background: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            text: Color32::from_rgb(0x22, 0x22, 0x26),
            caret: Color32::from_rgb(0x1B, 0x63, 0xE0),
            selection: Color32::from_rgba_unmultiplied(0x1B, 0x63, 0xE0, 0x38),
            selection_inactive: Color32::from_rgba_unmultiplied(0x80, 0x80, 0x88, 0x30),
            current_line: Color32::from_rgb(0xF6, 0xF8, 0xFD),
            gutter_background: Color32::from_rgb(0xFA, 0xFA, 0xFB),
            gutter_text: Color32::from_rgb(0x9A, 0x9A, 0xA3),
            gutter_text_current: Color32::from_rgb(0x44, 0x44, 0x4B),
            gutter_border: Color32::from_rgb(0xE8, 0xE8, 0xEB),
            preedit_background: Color32::from_rgb(0xE3, 0xEC, 0xFD),
            fold_mark: Color32::from_rgb(0xA8, 0xA8, 0xB0),
            fold_mark_background: Color32::from_rgb(0xEC, 0xEE, 0xF3),
            fold_mark_text: Color32::from_rgb(0x55, 0x55, 0x5E),
            whitespace: Color32::from_rgb(0xAE, 0xB0, 0xBC),
            indent_guide: Color32::from_rgb(0xE3, 0xE4, 0xEA),
            indent_guide_active: Color32::from_rgb(0xB3, 0xB7, 0xC6),
            bookmark: Color32::from_rgb(0x1B, 0x63, 0xE0),
        }
    }

    pub fn dark() -> Self {
        Self {
            background: Color32::from_rgb(0x1E, 0x1E, 0x22),
            text: Color32::from_rgb(0xEC, 0xEC, 0xEF),
            caret: Color32::from_rgb(0x4B, 0x8B, 0xF5),
            selection: Color32::from_rgba_unmultiplied(0x4B, 0x8B, 0xF5, 0x48),
            selection_inactive: Color32::from_rgba_unmultiplied(0xA0, 0xA0, 0xA8, 0x30),
            current_line: Color32::from_rgb(0x25, 0x25, 0x2B),
            gutter_background: Color32::from_rgb(0x22, 0x22, 0x26),
            gutter_text: Color32::from_rgb(0x70, 0x70, 0x79),
            gutter_text_current: Color32::from_rgb(0xC4, 0xC4, 0xCB),
            gutter_border: Color32::from_rgb(0x33, 0x33, 0x39),
            preedit_background: Color32::from_rgb(0x2E, 0x3A, 0x55),
            fold_mark: Color32::from_rgb(0x70, 0x70, 0x79),
            fold_mark_background: Color32::from_rgb(0x30, 0x32, 0x3A),
            fold_mark_text: Color32::from_rgb(0xB4, 0xB4, 0xBC),
            whitespace: Color32::from_rgb(0x5C, 0x5E, 0x69),
            indent_guide: Color32::from_rgb(0x34, 0x35, 0x3D),
            indent_guide_active: Color32::from_rgb(0x5A, 0x5D, 0x6B),
            bookmark: Color32::from_rgb(0x4B, 0x8B, 0xF5),
        }
    }
}
