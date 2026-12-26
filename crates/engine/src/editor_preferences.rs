//! What new documents are written with and what the editor does as you type. A file's own line endings and indentation win over these.

use xmlcraft_text::eol::Eol;

/// The widest a tab is shown and the deepest one level of indentation is.
pub const MAX_WIDTH: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorPreferences {
    /// Display width of a tab character, 1 to [`MAX_WIDTH`].
    pub tab_width: usize,
    /// How many columns one level of indentation is, 1 to [`MAX_WIDTH`], where a document's text does not say.
    pub indent_size: usize,
    /// Indent with tab characters, where a document's text does not say.
    pub use_tabs: bool,
    /// What new documents (and files without any line break) end their lines with.
    pub new_line_ending: Eol,
    /// Typing a quote or a bracket writes the pair ([`xmlcraft_editor::Editor::type_input`]).
    pub auto_pair: bool,
    /// Typing `>` that ends a start tag writes the end tag.
    pub auto_close: bool,
}

impl Default for EditorPreferences {
    fn default() -> Self {
        Self { tab_width: 4, indent_size: 2, use_tabs: false, new_line_ending: Eol::Lf, auto_pair: true, auto_close: true }
    }
}

impl EditorPreferences {
    /// The same, with the widths in range.
    pub fn sanitized(mut self) -> Self {
        self.tab_width = self.tab_width.clamp(1, MAX_WIDTH);
        self.indent_size = self.indent_size.clamp(1, MAX_WIDTH);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;

    fn chosen() -> EditorPreferences {
        EditorPreferences { tab_width: 8, indent_size: 4, use_tabs: true, new_line_ending: Eol::CrLf, auto_pair: false, auto_close: false }
    }

    #[test]
    fn new_documents_and_files_that_say_nothing_follow_the_preferences() {
        let mut session = Session::new();
        session.set_editor_preferences(chosen());
        let index = session.new_document();
        let settings = session.document(index).expect("made").editor().settings().clone();
        assert_eq!((settings.eol, settings.use_tabs, settings.indent_size, settings.tab_width), (Eol::CrLf, true, 4, 8));
        assert!(!settings.auto_pair && !settings.auto_close);
        let index = session.open(None, b"<a/>", None).expect("opens");
        let settings = session.document(index).expect("open").editor().settings().clone();
        assert_eq!((settings.eol, settings.use_tabs, settings.indent_size), (Eol::CrLf, true, 4));
    }

    #[test]
    fn a_file_keeps_its_own_line_endings_and_indentation() {
        let mut session = Session::new();
        session.set_editor_preferences(chosen());
        let index = session.open(None, b"<a>\n  <b/>\n</a>\n", None).expect("opens");
        let settings = session.document(index).expect("open").editor().settings().clone();
        assert_eq!((settings.eol, settings.use_tabs, settings.indent_size, settings.tab_width), (Eol::Lf, false, 2, 8));
        let index = session.open(None, b"<a>\r\n\t<b/>\r\n</a>", None).expect("opens");
        let settings = session.document(index).expect("open").editor().settings().clone();
        assert_eq!((settings.eol, settings.use_tabs, settings.indent_size), (Eol::CrLf, true, 4), "tabs say no width of their own");
    }

    #[test]
    fn changing_the_preferences_changes_what_typing_does_in_open_documents_and_not_how_their_files_are_written() {
        let mut session = Session::new();
        let index = session.open(None, b"<a>\n  <b/>\n</a>\n", None).expect("opens");
        session.set_editor_preferences(chosen());
        let document = session.document(index).expect("open");
        let settings = document.editor().settings();
        assert_eq!((settings.eol, settings.use_tabs, settings.indent_size), (Eol::Lf, false, 2), "the file's");
        assert_eq!((settings.tab_width, settings.auto_pair, settings.auto_close), (8, false, false), "the person's");
        assert!(!document.is_dirty());
        // Reading the file again keeps them.
        let document = session.document_mut(index).expect("open");
        document.reload(b"<a/>", None).expect("reloads");
        assert!(!document.editor().settings().auto_pair);
    }

    #[test]
    fn widths_out_of_range_are_brought_into_it() {
        let wild = EditorPreferences { tab_width: 0, indent_size: usize::MAX, ..EditorPreferences::default() }.sanitized();
        assert_eq!((wild.tab_width, wild.indent_size), (1, MAX_WIDTH));
    }

    #[test]
    fn a_generated_document_is_written_with_the_chosen_line_ending() {
        let mut session = Session::new();
        session.set_editor_preferences(chosen());
        let index = session.new_generated("a.xml", "<a>\n  <b/>\n</a>\n");
        let document = session.document(index).expect("made");
        assert_eq!(document.to_bytes().expect("encodes"), b"<a>\r\n  <b/>\r\n</a>\r\n");
        assert_eq!(document.name(), "a.xml");
    }
}
