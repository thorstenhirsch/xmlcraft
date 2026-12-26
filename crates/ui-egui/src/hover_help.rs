//! What the tip says about a name in an XML document: the element or attribute under the pointer, as the DTD or the XML Schema
//! declares it. The words are those of [`xmlcraft_engine::hover`]; this finds the grammar of the document being shown.

use xmlcraft_engine::hover::{Hover, from_dtd, from_schema, tag_at};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::schema_info::info_at;

use crate::XmlCraftApp;
use crate::i18n::tl;
use crate::theme::{self, Tokens};
use crate::tools;

/// The largest document that is looked into.
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// The place a tip was made for: the document, its version, the offset and the schema read for it.
type Key = (u64, u64, usize, usize);

/// The last tip made: resting the pointer asks every frame.
#[derive(Debug, Default)]
pub(crate) struct HoverHelp {
    cache: Option<(Key, Option<Hover>)>,
}

impl XmlCraftApp {
    /// What the grammar says of the name at `offset` of the document being shown; nothing while the grammar is still being read.
    pub(crate) fn grammar_hover(&mut self, ctx: &egui::Context, offset: usize) -> Option<Hover> {
        let doc = self.session.active_document()?;
        if doc.language() != Language::Xml || doc.editor().buffer().len() > MAX_BYTES {
            return None;
        }
        let (id, version) = (doc.id(), doc.editor().version());
        let has_doctype = self.views.get(&id)?.analysis.as_ref()?.doctype.is_some();
        let dtd = if has_doctype { Some(self.active_grammar()?) } else { None };
        // A schema document, and a document whose schema was read, are answered as the Info window answers them.
        let model = if has_doctype || !self.has_grammar() {
            None
        } else {
            let source = self.schema_source()?;
            self.update_schema_model(ctx, source);
            match self.schema_tool.model_of(source) {
                Some(Ok(model)) => Some((model.clone(), source)),
                _ => return None,
            }
        };
        let grammar = dtd
            .as_ref()
            .map_or_else(|| model.as_ref().map_or(0, |(m, _)| std::sync::Arc::as_ptr(m) as usize), |g| std::sync::Arc::as_ptr(g) as usize);
        let key = (id, version, offset, grammar);
        if let Some((seen, tip)) = &self.hover_help.cache
            && *seen == key
        {
            return tip.clone();
        }
        let doc = self.session.active_document()?;
        let text = doc.editor().text();
        // Only on a name: a tip over every character of the text would be in the way.
        let tip = tag_at(&text, offset).and_then(|place| match (&dtd, &model) {
            (Some(grammar), _) => from_dtd(grammar, place),
            (None, Some((model, source))) => {
                let written_in = if model.own && id == *source {
                    Some(0)
                } else {
                    doc.path().and_then(|p| model.locations.iter().position(|l| tools::schema::same_location(l, p)))
                };
                xmlcraft_engine::guard(|| info_at(model, &text, offset, written_in)).ok().and_then(Result::ok).map(|found| from_schema(&found.info))
            }
            (None, None) => None,
        });
        self.hover_help.cache = Some((key, tip.clone()));
        tip
    }
}

/// Draw the tip: the name and its type, the facts, the values and what the annotation says.
pub(crate) fn show(ui: &mut egui::Ui, tip: &Hover) {
    let t = Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(&tip.title).font(theme::semibold(13.0)).color(t.text));
    for fact in &tip.facts {
        ui.label(egui::RichText::new(fact).font(theme::regular(12.0)).color(t.text_muted));
    }
    if !tip.values.is_empty() {
        let more = if tip.more_values { ", …" } else { "" };
        let values = format!("{} {}{more}", tl!("values:"), tip.values.join(", "));
        ui.label(egui::RichText::new(values).font(theme::regular(12.0)).color(t.text_muted));
    }
    if let Some(documentation) = &tip.documentation {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(documentation).font(theme::regular(12.5)).color(t.text));
    }
}
