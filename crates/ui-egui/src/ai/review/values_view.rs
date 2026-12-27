//! Fill in realistic values: what the document is about, typed or not, and then the values a model proposes that the document
//! can take, to be written as one undo step.

use xmlcraft_engine::ai::values::{self, Filled};

use super::{Act, Kind, Question, Review, Stage, answered_by, what_is_sent};
use crate::XmlCraftApp;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, Footer, PillKind, Tone};
use crate::theme::{self, Tokens};

/// The most characters shown of a path (its end) and of a value.
const SHOWN_PATH: usize = 38;
const SHOWN_VALUE: usize = 200;

/// A path without the document's root, which all of them share.
fn below_root(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix("$.") {
        return rest;
    }
    path.strip_prefix('/').and_then(|p| p.split_once('/')).map_or(path, |(_, rest)| rest)
}

fn end_of(path: &str) -> String {
    let count = path.chars().count();
    if count <= SHOWN_PATH {
        return path.to_owned();
    }
    std::iter::once('…').chain(path.chars().skip(count - SHOWN_PATH + 1)).collect()
}

fn one_line(value: &str) -> String {
    value.chars().map(|c| if c.is_control() { ' ' } else { c }).take(SHOWN_VALUE).collect()
}

/// One cell of the list of changes, of a fixed width so that the columns fill the window.
fn cell(ui: &mut egui::Ui, width: f32, text: String, font: egui::FontId, color: egui::Color32) -> egui::Response {
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(width, 18.0), layout, |ui| {
        ui.set_min_width(width);
        ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(color)).truncate())
    })
    .inner
}

impl XmlCraftApp {
    /// Fill in Realistic Values: ask what the document being shown is about, and then for values.
    pub fn fill_values_with_ai(&mut self) {
        let Some(doc) = self.session.active_document() else { return };
        let (id, version, language) = (doc.id(), doc.editor().version(), doc.language());
        if doc.editor().buffer().len() > crate::tools::query::MAX_BYTES {
            self.status = tl!("The document is too large to be filled in.").to_owned();
            return;
        }
        let text = doc.editor().text();
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        // Said before anything is typed.
        if let Err(why) = values::fields(language, &text) {
            self.status = fmt(tl!("No values can be filled in: {why}"), &[("why", &why)]);
            return;
        }
        let grammar = self.sample_grammars.get(&id).cloned();
        let kind = Kind::Values { wish: String::new(), grammar };
        let question = Question { kind, language, text, location, asked: Vec::new(), open: self.open_documents() };
        self.ask_for_wish(id, version, question);
    }

    pub(super) fn apply_filled(&mut self, review: &mut Review) {
        let Stage::Filled(filled, _) = &review.stage else { return };
        let edits = filled.edits.clone();
        let Some(index) = self.session.position_of(review.document) else {
            review.stage = Stage::Failed(tl!("The document was closed.").to_owned());
            return;
        };
        let Some(doc) = self.session.document_mut(index) else { return };
        if doc.editor().version() != review.version || !doc.editor_mut().apply_edits(&edits) {
            review.stage = Stage::Failed(tl!("The document changed after the question was asked. Nothing was applied; ask again.").to_owned());
            return;
        }
        if let Some(first) = edits.first() {
            let at = first.range.start.min(doc.editor().buffer().len());
            doc.editor_mut().set_selection(at, at);
        }
        self.status =
            plural(edits.len(), tl!("Filled in {count} value. Undo takes it back."), tl!("Filled in {count} values. Undo takes them back."));
    }
}

/// "12 values to fill in · 2 kept as they were · checked against its grammar"
fn summary(filled: &Filled, grammar: bool) -> String {
    let mut parts = vec![plural(filled.changes.len(), tl!("{count} value to fill in"), tl!("{count} values to fill in"))];
    if filled.refused > 0 {
        parts.push(plural(filled.refused, tl!("{count} kept: the new one did not fit"), tl!("{count} kept: the new ones did not fit")));
    }
    parts.push(if grammar { tl!("checked against its grammar").to_owned() } else { tl!("checked as text").to_owned() });
    parts.join(" · ")
}

pub(super) fn filled_ui(ui: &mut egui::Ui, question: &Question, filled: &Filled, grammar: bool) -> Act {
    let t = Tokens::get(ui.ctx());
    let tone = if filled.refused == 0 && !filled.changes.is_empty() { Tone::Good } else { Tone::Warn };
    kit::banner(ui, tone, &summary(filled, grammar));
    if filled.more {
        kit::help(ui, &fmt(tl!("Only the first {count} values are filled in."), &[("count", &filled.asked.to_string())]));
    }
    ui.add_space(8.0);
    // The buttons stay in reach however many values there are.
    let height = (ui.ctx().content_rect().height() - 340.0).max(140.0);
    egui::ScrollArea::vertical().id_salt("xmlcraft-ai-values").max_height(height).show(ui, |ui| {
        const GAP: f32 = 14.0;
        let width = (ui.available_width() - 2.0 * GAP - ui.spacing().scroll.bar_width).max(200.0);
        egui::Grid::new("xmlcraft-ai-values-grid").num_columns(3).striped(true).spacing(egui::vec2(GAP, 4.0)).show(ui, |ui| {
            for change in &filled.changes {
                cell(ui, width * 0.44, end_of(below_root(&change.path)), theme::mono(11.5), t.text_muted).on_hover_text(&change.path);
                cell(ui, width * 0.18, one_line(&change.before), theme::mono(11.5), t.text_faint);
                cell(ui, width * 0.38, one_line(&change.after), theme::mono(12.0), t.text);
                ui.end_row();
            }
        });
    });
    ui.add_space(6.0);
    let mut act = Act::Nothing;
    ui.horizontal(|ui| {
        if matches!(question.kind, Kind::Values { .. }) && kit::pill(ui, PillKind::Ghost, Some("type"), tl!("Change the description")).clicked() {
            act = Act::Reword;
        }
        if kit::pill(ui, PillKind::Ghost, Some("redo-2"), tl!("Ask again")).clicked() {
            act = Act::Retry;
        }
        answered_by(ui, &filled.model);
    });
    what_is_sent(ui, tl!("What was sent"), &filled.sent);
    let count = filled.changes.len();
    let apply = plural(count, tl!("Fill in {count} value"), tl!("Fill in {count} values"));
    match kit::footer(ui, tl!("Discard"), &apply, Some("check"), count > 0, tl!("There is nothing to fill in.")) {
        Footer::Primary => Act::Apply,
        Footer::Cancel => Act::Close,
        Footer::Nothing => act,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_shown_below_the_root_and_long_ones_keep_their_end() {
        let path = format!("/a/{}", "é".repeat(60));
        assert_eq!(end_of(&path).chars().count(), SHOWN_PATH);
        assert!(end_of(&path).starts_with('…'));
        assert_eq!(end_of("/a"), "/a");
        assert_eq!(one_line("a\nb"), "a b");
        assert_eq!(below_root("/order/item[2]/@id"), "item[2]/@id");
        assert_eq!(below_root("/order/@id"), "@id");
        assert_eq!(below_root("/order"), "/order");
        assert_eq!(below_root("$.items[0].id"), "items[0].id");
        assert_eq!(below_root("$[0]"), "$[0]");
    }
}
