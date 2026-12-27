//! A second opinion on an invoice PDF: asked from the PDF check tab, which shows the answer beside the comparison.

use std::sync::Arc;

use xmlcraft_engine::invoice_check::Check;
use xmlcraft_pdf_render::text::DocumentText;

use super::*;

/// What the question is about: a comparison of the text with a PDF.
#[derive(Clone, Debug)]
pub(super) struct About {
    pub pdf: Arc<Vec<u8>>,
    pub check: Arc<Check>,
    pub pages: Arc<DocumentText>,
}

impl XmlCraftApp {
    /// Ask a model for a second opinion on the comparison shown for the active document.
    pub(crate) fn second_opinion_with_ai(&mut self) {
        let Some((id, version, comparison)) = self.invoice_comparison() else {
            self.status = tl!("Compare the XML with its PDF first.").to_owned();
            return;
        };
        let Some(doc) = self.session.active_document() else { return };
        let about = About { pdf: comparison.pdf, check: comparison.check, pages: comparison.pages };
        let question = Question {
            kind: Kind::Opinion { about, language: self.answer_language() },
            language: doc.language(),
            text: String::new(),
            location: String::new(),
            asked: Vec::new(),
            open: Vec::new(),
        };
        self.ask_ai(id, version, question);
    }
}
