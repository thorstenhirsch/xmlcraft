//! Write a query with AI: what is looked for, typed in words, and then the expression a model proposes with what it finds, to
//! be used in the Query panel.

use std::sync::Arc;

use xmlcraft_engine::ai::query::Proposed;

use super::{Act, Kind, Question, Review, Stage, answered_by, what_is_sent};
use crate::XmlCraftApp;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};
use crate::widgets;

impl XmlCraftApp {
    /// Write a query with AI: ask what is looked for in the XML document being shown.
    pub fn query_with_ai(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, language) = (doc.id(), doc.editor().version(), doc.language());
        if !language.is_xml() {
            self.status = tl!("XPath is evaluated on XML documents.").to_owned();
            return;
        }
        if doc.editor().buffer().len() > crate::tools::query::MAX_BYTES {
            self.status = tl!("The document is too large to be queried.").to_owned();
            return;
        }
        let text = doc.editor().text();
        let question = Question { kind: Kind::Query(String::new()), language, text, location: String::new(), asked: Vec::new(), open: Vec::new() };
        let (mut review, usable) = self.review_of(id, version, question);
        if usable {
            review.stage = Stage::Wish { wish: String::new(), focus: true };
        }
        self.show_in_dialog(review);
    }

    /// The words are typed: ask (after the warning, for the free gateway).
    pub(super) fn submit_wish(&mut self, review: &mut Review) {
        let Stage::Wish { wish, .. } = &review.stage else { return };
        let wish = wish.trim().to_owned();
        if wish.is_empty() {
            return;
        }
        Arc::make_mut(&mut review.question).kind = Kind::Query(wish);
        self.send_or_warn(review);
    }

    /// The proposed expression goes into the Query panel and is run there.
    pub(super) fn use_proposed(&mut self, review: &Review) {
        let Stage::Proposed(proposed) = &review.stage else { return };
        if self.session.active_document().map(|d| d.id()) != Some(review.document) {
            self.status = tl!("Another document is shown now; the query was not run.").to_owned();
            return;
        }
        self.evaluate_expression(proposed.expression.clone());
    }
}

pub(super) fn wish_ui(ui: &mut egui::Ui, wish: &mut String, focus: &mut bool) -> Act {
    let t = Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(tl!("What are you looking for?")).font(theme::regular(13.0)).color(t.text));
    ui.add_space(4.0);
    let field = ui.add(
        egui::TextEdit::multiline(wish)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .hint_text(tl!("For example: the names of all buyers with more than ten items")),
    );
    widgets::name_for_assistive_technology(ui, &field, tl!("What are you looking for?"));
    if std::mem::take(focus) {
        field.request_focus();
    }
    let entered = field.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
    kit::help(ui, tl!("The model is told the outline of the document (its names, how often each occurs and one value of each), not the document."));
    let typed = !wish.trim().is_empty();
    match kit::footer(ui, tl!("Cancel"), tl!("Ask"), Some("wand-sparkles"), typed, tl!("Say what you are looking for.")) {
        Footer::Primary => Act::Submit,
        Footer::Cancel => Act::Close,
        Footer::Nothing if entered && typed => Act::Submit,
        Footer::Nothing => Act::Nothing,
    }
}

pub(super) fn proposed_ui(ui: &mut egui::Ui, proposed: &Proposed) -> Act {
    let t = Tokens::get(ui.ctx());
    match &proposed.found {
        Ok(0) => kit::banner(ui, Tone::Warn, tl!("It finds nothing in this document.")),
        Ok(count) => kit::banner(ui, Tone::Good, &plural(*count, tl!("It finds {count} item."), tl!("It finds {count} items."))),
        Err(why) => kit::banner(ui, Tone::Bad, &fmt(tl!("It cannot be run: {why}"), &[("why", why)])),
    }
    ui.add_space(8.0);
    egui::Frame::NONE
        .fill(t.field)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt("xmlcraft-ai-expression").max_height(120.0).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&proposed.expression).font(theme::mono(13.0)).color(t.text)).wrap().selectable(true));
            });
        });
    if !proposed.why.is_empty() {
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(&proposed.why).font(theme::regular(12.5)).color(t.text_muted)).wrap());
    }
    if !proposed.first.is_empty() {
        ui.add_space(8.0);
        let height = (ui.ctx().content_rect().height() - 460.0).max(80.0);
        egui::ScrollArea::vertical().id_salt("xmlcraft-ai-found").max_height(height).show(ui, |ui| {
            for item in &proposed.first {
                let line: String = item.split_whitespace().collect::<Vec<_>>().join(" ");
                ui.add(egui::Label::new(egui::RichText::new(line).font(theme::mono(11.5)).color(t.text_muted)).truncate());
            }
        });
        let more = proposed.found.as_ref().map_or(0, |count| count.saturating_sub(proposed.first.len()));
        if more > 0 {
            kit::help(ui, &fmt(tl!("… and {count} more"), &[("count", &more.to_string())]));
        }
    }
    ui.add_space(6.0);
    let mut act = Act::Nothing;
    ui.horizontal(|ui| {
        if kit::pill(ui, PillKind::Ghost, Some("type"), tl!("Change the wording")).clicked() {
            act = Act::Reword;
        }
        if kit::pill(ui, PillKind::Ghost, Some("redo-2"), tl!("Ask again")).clicked() {
            act = Act::Retry;
        }
        if kit::pill(ui, PillKind::Ghost, Some("copy"), tl!("Copy")).clicked() {
            ui.ctx().copy_text(proposed.expression.clone());
        }
        answered_by(ui, &proposed.model);
    });
    what_is_sent(ui, tl!("What was sent"), &proposed.sent);
    match kit::footer(ui, tl!("Discard"), tl!("Use this query"), Some("search"), true, "") {
        Footer::Primary => Act::UseQuery,
        Footer::Cancel => Act::Close,
        Footer::Nothing => act,
    }
}
