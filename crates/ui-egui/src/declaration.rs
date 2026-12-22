//! Going from a validity problem to where the rule it broke is declared: the element, attribute, type or facet of a schema, or the
//! declaration of a DTD. The schema opens in its own tab with the declaration selected; a schema that is no file here (a bundled or a
//! downloaded one) opens as an untitled copy.

use std::path::Path;

use xmlcraft_engine::Document;
use xmlcraft_engine::validation::DeclarationPlace;

use crate::XmlCraftApp;
use crate::i18n::{fmt, tl};

/// The name a schema is opened under when it is no file here.
fn name_of(location: &str) -> &str {
    location.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or("schema.xsd")
}

impl XmlCraftApp {
    /// Where the rule of the problem in front is declared: that of a problem at the caret (the one last gone to, when several are
    /// there), else that of the problem last gone to.
    fn declaration_in_front(&self) -> Option<DeclarationPlace> {
        let caret = self.session.active_document()?.editor().primary().head();
        let selected = self.selected_problem();
        let problems: Vec<_> = crate::problems::collect(self).into_iter().filter_map(|p| Some((p.jump?, p.declaration?))).collect();
        let at_caret = |span: &std::ops::Range<usize>| span.start <= caret && caret <= span.end;
        problems
            .iter()
            .find(|(span, _)| at_caret(span) && Some(span.start) == selected)
            .or_else(|| problems.iter().find(|(span, _)| at_caret(span)))
            .or_else(|| problems.iter().find(|(span, _)| Some(span.start) == selected))
            .map(|(_, declaration)| declaration.clone())
    }

    /// `xml.go_to_declaration`: go to the declaration of the problem at the caret, or of the problem last gone to.
    pub(crate) fn go_to_declaration(&mut self) {
        match self.declaration_in_front() {
            Some(declaration) => self.show_declaration(&declaration),
            None if self.active_validation().is_none() => {
                self.status = tl!("Validate the document first (F8): then a problem leads to its declaration").to_owned()
            }
            None => self.status = tl!("No declaration is known for a problem here").to_owned(),
        }
    }

    /// Show `declaration`: in the document itself, in the open or newly opened schema document.
    pub(crate) fn show_declaration(&mut self, declaration: &DeclarationPlace) {
        // In the document itself (its internal DTD subset): the range is that of the text as it is now.
        let (Some(location), Some(text)) = (&declaration.file, &declaration.text) else {
            let Some(doc) = self.session.active_document() else { return };
            let slice = doc.editor().buffer().slice(declaration.range.clone()).ok().map(|s| s.to_string());
            let within = DeclarationPlace { file: None, range: 0..declaration.range.len(), text: None };
            match slice.as_deref().and_then(|s| within.head_in(s)) {
                Some((head, _)) => {
                    let start = declaration.range.start;
                    self.jump_to(start.saturating_add(head.start)..start.saturating_add(head.end));
                    self.status = tl!("Went to the declaration").to_owned();
                }
                None => self.status = tl!("The declaration has moved: validate again (F8)").to_owned(),
            }
            return;
        };
        let Some((head_range, head)) = declaration.head_in(text) else { return };
        let is_it = |doc: &Document| doc.path().is_some_and(|path| crate::tools::schema::same_location(location, path));
        let open = self.session.documents().iter().find(|d| is_it(d)).map(Document::id);
        let file = xmlcraft_resolve::file_path(location).filter(|path| Path::new(path).is_file());
        let mut copied = false;
        let target = match (open, file) {
            (Some(id), _) => Some(id),
            (None, Some(path)) => self.open_path(Path::new(&path)).then(|| self.session.active_document().map(Document::id)).flatten(),
            // Not a file here: the text as it was read, in a tab of its own (one is enough).
            (None, None) => {
                copied = true;
                let shown = self
                    .session
                    .documents()
                    .iter()
                    .find(|d| d.path().is_none() && d.editor().buffer().len() == text.len() && d.editor().text() == **text)
                    .map(Document::id);
                shown.or_else(|| self.open_generated(name_of(location), text))
            }
        };
        let Some(index) = target.and_then(|id| self.session.position_of(id)) else {
            self.status = fmt(tl!("The declaration is in {file}, which cannot be opened"), &[("file", location)]);
            return;
        };
        let Some(doc) = self.session.document_mut(index) else { return };
        // The text may differ from the one that was read: the place is only selected where it still holds the declaration.
        let holds = doc.editor().buffer().slice(head_range.clone()).is_ok_and(|there| there == head);
        let name = doc.name().to_owned();
        let line = doc.editor().buffer().position(head_range.start.min(doc.editor().buffer().len())).line.saturating_add(1);
        self.session.set_active(Some(index));
        if !holds {
            self.status = tl!("The declaration has moved: validate again (F8)").to_owned();
            return;
        }
        self.jump_to(head_range);
        if let Some(id) = target
            && let Some(view) = self.views.get_mut(&id)
        {
            // A few lines above, so that what holds the declaration can be seen.
            view.view.scroll_to_line(line.saturating_sub(4));
        }
        let what = if copied {
            tl!("Went to the declaration in a copy of {name} (it is not a file here), line {line}")
        } else {
            tl!("Went to the declaration in {name}, line {line}")
        };
        self.status = fmt(what, &[("name", &name), ("line", &line.to_string())]);
    }
}
