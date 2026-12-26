//! Converting the line endings of a text.

use xmlcraft_text::Edit;
use xmlcraft_text::eol::Eol;

use crate::Editor;

impl Editor {
    /// Write every line break of the text as `eol` (a lone `\r` counts as a line break here, as in the XML specification): one undoable
    /// step that changes only the breaks that are something else. The setting for new breaks follows. Returns how many breaks are
    /// written differently from now on (none when the text has no break that differs; the setting still follows).
    ///
    /// For [`Eol::Cr`] the buffer holds `\n` ([`Eol::in_buffer`]) and the breaks become CR when the text is written out, so converting
    /// between LF and CR changes no character of the buffer; it is an undo step all the same.
    pub fn convert_line_endings(&mut self, eol: Eol) -> usize {
        let before = self.settings().eol;
        let text = self.text();
        let bytes = text.as_bytes();
        let want = eol.in_buffer().as_str();
        let mut edits = Vec::new();
        let (mut written_differently, mut breaks) = (0usize, 0usize);
        let mut i = 0;
        while let Some(&b) = bytes.get(i) {
            let end = match (b, bytes.get(i + 1)) {
                (b'\r', Some(b'\n')) => i + 2,
                (b'\r' | b'\n', _) => i + 1,
                _ => {
                    i += 1;
                    continue;
                }
            };
            breaks += 1;
            let found = text.get(i..end).unwrap_or_default();
            // (What is on disk for this break now, and what will be.)
            let was = if before == Eol::Cr { Eol::Cr.as_str() } else { found };
            written_differently += usize::from(was != eol.as_str());
            if found != want {
                edits.push(Edit::replace(i..end, want));
            }
            i = end;
        }
        let state_before = self.history_state();
        if !edits.is_empty() {
            if !self.apply_edits(&edits) {
                return 0;
            }
        } else if breaks > 0 && (eol == Eol::Cr) != (before == Eol::Cr) {
            self.record_mark();
        }
        let mut settings = self.settings().clone();
        settings.eol = eol;
        self.set_settings(settings);
        let state = self.history_state();
        if state != state_before {
            self.eol_at.insert(state_before, before);
        }
        self.eol_at.insert(state, eol);
        written_differently
    }

    /// Put `text` in place of the whole text, as one undoable step, with new breaks written as `eol` from then on: what was kept of
    /// unsaved work is put back this way. The breaks of `text` are taken as they are (for [`Eol::Cr`] they are `\n`). False when
    /// nothing changes.
    pub fn restore_text(&mut self, text: &str, eol: Eol) -> bool {
        let before = self.settings().eol;
        let state_before = self.history_state();
        if self.text() != text {
            if !self.apply_edits(&[Edit::replace(0..self.buffer().len(), text)]) {
                return false;
            }
        } else if (eol == Eol::Cr) != (before == Eol::Cr) {
            self.record_mark();
        } else {
            return false;
        }
        let mut settings = self.settings().clone();
        settings.eol = eol;
        self.set_settings(settings);
        self.eol_at.insert(state_before, before);
        self.eol_at.insert(self.history_state(), eol);
        true
    }
}

#[cfg(test)]
mod eol_tests {
    use super::*;
    use xmlcraft_text::eol::LineEndings;

    #[test]
    fn only_the_breaks_that_differ_are_changed_in_one_undoable_step() {
        let mut e = Editor::new("<a>\r\n  <b/>\n  <c/>\r<d/>\n</a>");
        assert_eq!(e.convert_line_endings(Eol::Lf), 2, "the CRLF and the lone CR");
        assert_eq!(e.text(), "<a>\n  <b/>\n  <c/>\n<d/>\n</a>");
        assert_eq!(e.settings().eol, Eol::Lf);
        assert!(e.undo());
        assert_eq!(e.text(), "<a>\r\n  <b/>\n  <c/>\r<d/>\n</a>", "one step brings every break back");
        assert_eq!(e.convert_line_endings(Eol::CrLf), 3);
        assert_eq!(LineEndings::count(&e.text()), LineEndings { lf: 0, crlf: 4, cr: 0 });
    }

    #[test]
    fn undoing_a_conversion_brings_back_the_ending_new_lines_are_written_with() {
        let mut e = Editor::new("<a>\n<b/>\n</a>");
        assert_eq!(e.convert_line_endings(Eol::CrLf), 2);
        assert_eq!(e.settings().eol, Eol::CrLf);
        assert!(e.undo());
        assert_eq!(e.settings().eol, Eol::Lf, "the text is LF again, and Enter writes LF");
        assert!(e.redo());
        assert_eq!(e.settings().eol, Eol::CrLf, "and CRLF again after a redo");
        assert!(e.undo());
        e.set_selection(3, 3);
        e.insert_newline();
        assert!(!e.text().contains('\r'), "no CRLF in an LF file: {:?}", e.text());
    }

    #[test]
    fn converting_to_cr_and_back_is_an_undo_step_and_new_lines_stay_line_feeds_in_the_buffer() {
        let mut e = Editor::new("<a>\n<b/>\n</a>");
        let (state, version) = (e.state_id(), e.version());
        assert_eq!(e.convert_line_endings(Eol::Cr), 2);
        assert_eq!(e.settings().eol, Eol::Cr);
        assert_eq!(e.text(), "<a>\n<b/>\n</a>", "the buffer holds line feeds");
        assert!(e.state_id() != state && e.version() > version, "the document has changed all the same");
        // Enter, paste and copy work with the buffer's breaks.
        e.set_selection(3, 3);
        e.insert_newline();
        e.paste("x\r\ny");
        assert!(!e.text().contains('\r'), "{:?}", e.text());
        assert_eq!(e.settings().eol, Eol::Cr);
        while e.text() != "<a>\n<b/>\n</a>" {
            assert!(e.undo());
            assert_eq!(e.settings().eol, Eol::Cr, "undoing edits of a CR document leaves it one");
        }
        assert!(e.undo(), "the conversion itself");
        assert_eq!((e.settings().eol, e.state_id()), (Eol::Lf, state));
        assert!(e.redo());
        assert_eq!(e.settings().eol, Eol::Cr);
    }

    #[test]
    fn converting_crlf_to_cr_changes_the_buffer_to_line_feeds_and_undoes_to_crlf() {
        let mut e = Editor::new("<a>\r\n<b/>\r\n</a>");
        assert_eq!(e.convert_line_endings(Eol::Cr), 2);
        assert_eq!((e.text().as_str(), e.settings().eol), ("<a>\n<b/>\n</a>", Eol::Cr));
        assert!(e.undo());
        assert_eq!((e.text().as_str(), e.settings().eol), ("<a>\r\n<b/>\r\n</a>", Eol::CrLf));
        assert!(e.redo());
        assert_eq!(e.settings().eol, Eol::Cr);
        assert_eq!(e.convert_line_endings(Eol::CrLf), 2);
        assert_eq!(e.text(), "<a>\r\n<b/>\r\n</a>");
    }

    #[test]
    fn a_text_that_has_the_ending_already_or_no_breaks_is_not_touched() {
        let mut e = Editor::new("<a>\n<b/>\n</a>");
        let version = e.version();
        assert_eq!(e.convert_line_endings(Eol::Lf), 0);
        assert_eq!(e.version(), version, "no edit, no new version");
        let mut e = Editor::new("<a/>");
        assert_eq!(e.convert_line_endings(Eol::CrLf), 0);
        assert_eq!(e.settings().eol, Eol::CrLf, "new breaks are written the new way");
        e.set_selection(4, 4);
        e.insert_newline();
        assert!(e.text().contains("\r\n"));
    }

    #[test]
    fn breaks_next_to_multibyte_text_and_at_the_ends_are_found() {
        let mut e = Editor::new("\r\nä\r\n\r\nö\r");
        assert_eq!(e.convert_line_endings(Eol::Lf), 4);
        assert_eq!(e.text(), "\nä\n\nö\n");
    }
}
