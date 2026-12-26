//! What the tip says about a name in an XML document: the element or attribute under the pointer, as the DTD or the XML Schema
//! declares it. The words are those of [`xmlcraft_engine::hover`]; this finds the grammar of the document being shown.

use std::ops::Range;

use xmlcraft_engine::dtd_refs::describe;
use xmlcraft_engine::entity_ref::entity_at;
use xmlcraft_engine::hover::{Hover, from_dtd, from_schema, tag_at};
use xmlcraft_engine::language::Language;
use xmlcraft_engine::schema_info::info_at;

use crate::XmlCraftApp;
use crate::i18n::tl;
use crate::theme::{self, Tokens};
use crate::tools;

/// The largest document that is looked into.
const MAX_BYTES: usize = 4 * 1024 * 1024;

/// What is put into the text for a look: what it replaces, and what is written there instead.
type Put = (Range<usize>, String);

/// The place a tip was made for: the document, its version, the offset, the schema read for it and what was put there for the look.
type Key = (u64, u64, usize, usize, Option<Put>);

/// The last tip made: resting the pointer asks every frame.
#[derive(Debug, Default)]
pub(crate) struct HoverHelp {
    cache: Option<(Key, Option<Hover>)>,
}

impl XmlCraftApp {
    /// What the grammar says of the name at `offset` of the document being shown; nothing while the grammar is still being read.
    pub(crate) fn grammar_hover(&mut self, ctx: &egui::Context, offset: usize) -> Option<Hover> {
        self.tip_at(ctx, offset, None)
    }

    /// What the grammar would say of the name at `name_at` of `snippet`, once the snippet stands where `replaced` is: what a choice
    /// is, before it is taken. The document is not changed.
    pub(crate) fn would_be_hover(&mut self, ctx: &egui::Context, replaced: Range<usize>, snippet: &str, name_at: usize) -> Option<Hover> {
        let offset = replaced.start.checked_add(name_at)?;
        self.tip_at(ctx, offset, Some((replaced, snippet.to_owned())))
    }

    /// What the DTD file being edited says of the name at `offset`: its declarations and the comment before them.
    fn dtd_tip(&mut self, offset: usize) -> Option<Hover> {
        let doc = self.session.active_document()?;
        if doc.editor().buffer().len() > MAX_BYTES {
            return None;
        }
        let key = (doc.id(), doc.editor().version(), offset, 0, None);
        if let Some((seen, tip)) = &self.hover_help.cache
            && *seen == key
        {
            return tip.clone();
        }
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let text = doc.editor().text();
        let resolver = self.network.resolver(std::sync::Arc::new(xmlcraft_engine::validation::OpenDocuments::new(self.open_documents())));
        let tip = xmlcraft_engine::guard(|| describe(&text, &location, offset, &resolver)).ok().flatten();
        self.hover_help.cache = Some((key, tip.clone()));
        tip
    }

    /// What the document type declaration says of the entity referred to at `offset`, if there is such a reference.
    fn entity_tip(&mut self, offset: usize) -> Option<Hover> {
        let doc = self.session.active_document()?;
        let buffer = doc.editor().buffer();
        if doc.language() != Language::Xml || buffer.len() > MAX_BYTES {
            return None;
        }
        // Looked at before the text is copied: a reference starts with `&` on the line.
        let line_start = buffer.line_start(buffer.line_of(offset))?;
        let before = buffer.slice(line_start..offset).ok()?;
        if !before.contains('&') && buffer.char_at(offset) != Some('&') {
            return None;
        }
        // (The key's grammar tells these tips from those of names.)
        let key = (doc.id(), doc.editor().version(), offset, usize::MAX, None);
        if let Some((seen, tip)) = &self.hover_help.cache
            && *seen == key
        {
            return tip.clone();
        }
        let location = doc.path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let text = doc.editor().text();
        let resolver = self.network.resolver(std::sync::Arc::new(xmlcraft_engine::validation::OpenDocuments::new(self.open_documents())));
        let tip = xmlcraft_engine::guard(|| entity_at(&text, &location, offset, &resolver, true).map(|found| found.hover)).ok().flatten();
        self.hover_help.cache = Some((key, tip.clone()));
        tip
    }

    fn tip_at(&mut self, ctx: &egui::Context, offset: usize, put: Option<Put>) -> Option<Hover> {
        if put.is_none()
            && let Some(mut tip) = self.entity_tip(offset)
        {
            // How to get to it, with the keys the person has.
            let keys = crate::commands::command_shortcut_label(ctx, "xml.go_to_definition");
            if !keys.is_empty() {
                tip.facts.push(crate::i18n::fmt(tl!("{keys}: Go to Definition"), &[("keys", &keys)]));
            }
            return Some(tip);
        }
        if put.is_none() && self.session.active_document()?.language() == Language::Dtd {
            return self.dtd_tip(offset);
        }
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
                // (The places of a schema document are those of the text as it is read, not of a text with something put in.)
                Some(Ok(model)) if put.is_none() || !(model.own && id == source) => Some((model.clone(), source)),
                _ => return None,
            }
        };
        let grammar = dtd
            .as_ref()
            .map_or_else(|| model.as_ref().map_or(0, |(m, _)| std::sync::Arc::as_ptr(m) as usize), |g| std::sync::Arc::as_ptr(g) as usize);
        let key = (id, version, offset, grammar, put);
        if let Some((seen, tip)) = &self.hover_help.cache
            && *seen == key
        {
            return tip.clone();
        }
        let doc = self.session.active_document()?;
        let mut text = doc.editor().text();
        if let Some((replaced, snippet)) = &key.4 {
            text = format!("{}{snippet}{}", text.get(..replaced.start)?, text.get(replaced.end..)?);
        }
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
