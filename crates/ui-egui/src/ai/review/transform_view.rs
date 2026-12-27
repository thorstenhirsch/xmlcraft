//! Transform with AI: what should come out, typed in words, and then the program a model proposes with what it makes of the
//! document: to be opened as a result, or kept as a query.

use std::sync::Arc;

use xmlcraft_engine::ai::transform::{Input, Proposed};
use xmlcraft_xquery::Serialization;

use super::{Act, Kind, Question, Stage, answered_by, what_is_sent};
use crate::XmlCraftApp;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};

/// The most characters of a result that are shown before it is opened.
const SHOWN_CHARS: usize = 4000;

/// The first of `made`.
fn shown(made: &str) -> String {
    match made.char_indices().nth(SHOWN_CHARS) {
        Some((at, _)) => format!("{}…", made.get(..at).unwrap_or_default()),
        None => made.to_owned(),
    }
}

impl XmlCraftApp {
    /// Transform with AI: ask what should be made of the document being shown.
    pub fn transform_with_ai(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, language) = (doc.id(), doc.editor().version(), doc.language());
        if doc.editor().buffer().len() > crate::tools::query::MAX_BYTES {
            self.status = tl!("The document is too large to be transformed.").to_owned();
            return;
        }
        // Read now, so that a document that cannot be read is said before anything is typed.
        let input = match Input::of(language, &doc.editor().text()) {
            Ok(input) => Arc::new(input),
            Err(why) => {
                self.status = fmt(tl!("It cannot be transformed: {why}"), &[("why", &why)]);
                return;
            }
        };
        let kind = Kind::Transform { wish: String::new(), input };
        let question = Question { kind, language, text: String::new(), location: String::new(), asked: Vec::new(), open: Vec::new() };
        self.ask_for_wish(id, version, question);
    }

    /// Open what the proposed program made, or the program itself, as a new document.
    pub(super) fn open_transformed(&mut self, stage: &Stage, program: bool) {
        let Stage::Transformed(proposed) = stage else { return };
        let (name, text) = if program {
            ("transform.xq".to_owned(), proposed.program.clone())
        } else {
            let Ok(made) = &proposed.output else { return };
            let extension = match proposed.method {
                Serialization::Xml => "xml",
                Serialization::Json => "json",
                Serialization::Text | Serialization::Adaptive => "txt",
            };
            (format!("result.{extension}"), made.clone())
        };
        self.open_generated(&name, &text);
        self.status = fmt(tl!("The result is in {name}"), &[("name", &name)]);
    }
}

/// A block of text in the editor's face, on the colour of a field.
fn block(ui: &mut egui::Ui, id: &str, height: f32, text: &str) {
    let t = Tokens::get(ui.ctx());
    egui::Frame::NONE
        .fill(t.field)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt(id).max_height(height).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(text).font(theme::mono(12.0)).color(t.text)).wrap().selectable(true));
            });
        });
}

pub(super) fn transformed_ui(ui: &mut egui::Ui, proposed: &Proposed) -> Act {
    let t = Tokens::get(ui.ctx());
    match &proposed.output {
        Ok(made) if made.trim().is_empty() => kit::banner(ui, Tone::Warn, tl!("The program writes nothing for this document.")),
        Ok(made) => {
            let size = crate::preferences::human_size(made.len() as u64);
            kit::banner(ui, Tone::Good, &fmt(tl!("The program ran here and wrote {size}."), &[("size", &size)]));
        }
        Err(why) => kit::banner(ui, Tone::Bad, &fmt(tl!("It cannot be run: {why}"), &[("why", why)])),
    }
    if !proposed.why.is_empty() {
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(&proposed.why).font(theme::regular(12.5)).color(t.text_muted)).wrap());
    }
    ui.add_space(8.0);
    // The buttons stay in reach however long the result is.
    let height = (ui.ctx().content_rect().height() - 430.0).max(100.0);
    if let Ok(made) = &proposed.output
        && !made.trim().is_empty()
    {
        block(ui, "xmlcraft-ai-made", height, &shown(made));
    }
    egui::CollapsingHeader::new(tl!("The program (XQuery)")).id_salt("xmlcraft-ai-program").default_open(proposed.output.is_err()).show(ui, |ui| {
        block(ui, "xmlcraft-ai-program-text", height, &proposed.program);
    });
    ui.add_space(6.0);
    let mut act = Act::Nothing;
    ui.horizontal(|ui| {
        if kit::pill(ui, PillKind::Ghost, Some("type"), tl!("Change the wording")).clicked() {
            act = Act::Reword;
        }
        if kit::pill(ui, PillKind::Ghost, Some("redo-2"), tl!("Ask again")).clicked() {
            act = Act::Retry;
        }
        if kit::pill(ui, PillKind::Ghost, Some("file-code"), tl!("Open the program")).clicked() {
            act = Act::OpenProgram;
        }
        answered_by(ui, &proposed.model);
    });
    what_is_sent(ui, tl!("What was sent"), &proposed.sent);
    let made = proposed.output.as_ref().is_ok_and(|made| !made.trim().is_empty());
    match kit::footer(ui, tl!("Discard"), tl!("Open the result"), Some("file-plus"), made, tl!("There is no result to open.")) {
        Footer::Primary => Act::OpenResult,
        Footer::Cancel => Act::Close,
        Footer::Nothing => act,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_result_is_cut_at_a_character() {
        let long = "é".repeat(SHOWN_CHARS + 5);
        assert_eq!(shown(&long), format!("{}…", "é".repeat(SHOWN_CHARS)));
        assert_eq!(shown("short"), "short");
    }
}
