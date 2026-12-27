//! The document header, above the text: where the caret is (a breadcrumb of the elements around it), which grammar the document follows,
//! whether it is valid, and whether schemas may be downloaded. What matters about a document is in one place, and each part is a control
//! for what to do about it.

use std::ops::Range;

use egui::{Align, Layout, Sense, Stroke, vec2};
use xmlcraft_engine::analysis::{Analysis, OutlineItem, Skipped};
use xmlcraft_engine::doc_kind::DocKind;
use xmlcraft_engine::language::{JsonFlavor, Language};
use xmlcraft_engine::validation::{Validation, Verdict};
use xmlcraft_syntax::Code;

use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, Tone};
use crate::theme::{self, Tokens};
use crate::{Panel, XmlCraftApp, icons};

const HEADER_HEIGHT: f32 = 40.0;
/// The most elements of the path shown; a deeper one is cut at its top with "…".
const MAX_CRUMBS: usize = 6;

/// The elements around the caret, outermost first: every element whose start and end tags enclose it.
pub(crate) fn element_path(outline: &[OutlineItem], caret: usize) -> Vec<&OutlineItem> {
    outline.iter().filter(|item| item.range.start <= caret && caret <= item.range.end).collect()
}

/// What kind of grammar a document follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrammarKind {
    Dtd,
    Xsd,
    /// The JSON Schema a JSON or YAML document names.
    Json,
    /// The RELAX NG schema an XML document names with `xml-model`.
    RelaxNg,
}

/// The quoted strings of a DOCTYPE declaration, in order (the public identifier and the system identifier).
fn quoted(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(['"', '\'']) {
        let quote = rest[start..].chars().next().unwrap_or('"');
        let after = &rest[start + 1..];
        let Some(end) = after.find(quote) else { break };
        found.push(&after[..end]);
        rest = &after[end + 1..];
    }
    found
}

/// A short name for the DTD a DOCTYPE declaration names: the file of its system identifier, else its public identifier, else that it is
/// declared in the document.
pub(crate) fn dtd_label(doctype: &str) -> String {
    let (has_system, has_public) = external_id_keywords(doctype);
    let strings = quoted(doctype);
    let system = if has_system {
        strings.first().copied()
    } else if has_public {
        strings.get(1).copied()
    } else {
        None
    };
    let file = system.and_then(|s| s.rsplit('/').next()).filter(|f| !f.is_empty());
    match (file, strings.first()) {
        (Some(file), _) => file.to_owned(),
        (None, Some(public)) if has_public => (*public).to_owned(),
        _ => tl!("declared in the document").to_owned(),
    }
}

/// Whether the DOCTYPE's external identifier starts with SYSTEM or with PUBLIC: the keywords outside the quoted literals and before the
/// internal subset, so that a `SYSTEM` inside a public identifier or an entity declaration is not taken for one.
fn external_id_keywords(doctype: &str) -> (bool, bool) {
    let mut outside = String::new();
    let mut quote = None;
    for c in doctype.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                outside.push(' ');
            }
            None if c == '[' => break,
            None => outside.push(c),
        }
    }
    let words: Vec<&str> = outside.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    (words.contains(&"SYSTEM"), words.contains(&"PUBLIC"))
}

/// Whether a DOCTYPE declaration names no DTD at all: no external identifier and no internal subset (`<!DOCTYPE html>`).
pub(crate) fn is_bare_doctype(doctype: &str) -> bool {
    external_id_keywords(doctype) == (false, false) && !doctype.contains('[')
}

/// A short name for the schema a hint names: the file of its location, else its namespace.
pub(crate) fn schema_label(location: &str, namespace: Option<&str>) -> String {
    // (The schemas of UBL 2.1 that ship with the app are named for what they are, not for their long namespace.)
    if let Some(document) = namespace.and_then(|n| n.strip_prefix("urn:oasis:names:specification:ubl:schema:xsd:")).and_then(|r| r.strip_suffix("-2"))
    {
        return format!("UBL 2.1 {document}");
    }
    let file = location.rsplit(['/', '\\']).next().filter(|f| !f.is_empty());
    match (file, namespace) {
        (Some(file), _) => file.to_owned(),
        (None, Some(namespace)) => namespace.to_owned(),
        _ => tl!("a schema").to_owned(),
    }
}

/// What the grammar chip says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GrammarChip {
    pub kind: Option<GrammarKind>,
    pub label: String,
    pub tone: Tone,
    /// Shown on hover.
    pub tip: String,
    /// A click opens Assign Schema (not for a file that has no place for one).
    pub clickable: bool,
}

pub(crate) fn grammar_chip(app: &XmlCraftApp) -> Option<GrammarChip> {
    let doc = app.session.active_document()?;
    // A DTD file and a schema in the compact syntax are grammars themselves: they follow none.
    if doc.language().is_dtd() || doc.language().is_relax_ng_compact() {
        return None;
    }
    let analysis = app.active_analysis()?;
    let helpers = app.views.get(&doc.id()).map(|v| &v.helpers);
    // A JSON or YAML document names a JSON Schema (`$schema`, the modeline): the chip says which, and whether it was read.
    if doc.language().is_data()
        && let Some(view) = app.views.get(&doc.id())
        && let Some(reference) = view.data_schema.reference_if_current(doc.editor().version())
    {
        let label = schema_label(&reference, None);
        let (tone, tip) = match (&view.data_schema.error, view.data_schema.set.is_some()) {
            (Some(why), _) => (Tone::Warn, fmt(tl!("The schema {name} could not be read: {why}"), &[("name", &label), ("why", why)])),
            (None, true) => {
                (Tone::Accent, fmt(tl!("This document is checked against the JSON Schema {name}. Click to assign another."), &[("name", &label)]))
            }
            (None, false) => (Tone::Neutral, fmt(tl!("Reading the schema {name}…"), &[("name", &label)])),
        };
        return Some(GrammarChip { kind: Some(GrammarKind::Json), label, tone, tip, clickable: true });
    }
    if let Some(range) = &analysis.doctype {
        let text = doc.editor().buffer().slice(app.active_shift().map_range(range)).unwrap_or_default();
        // (`<!DOCTYPE html>` is how a page says it is HTML: it names no DTD.)
        if doc.language().is_html() && is_bare_doctype(&text) {
            return None;
        }
        let label = dtd_label(&text);
        let loaded = helpers.is_some_and(|h| h.grammar.is_some());
        return Some(GrammarChip {
            kind: Some(GrammarKind::Dtd),
            tone: if loaded { Tone::Accent } else { Tone::Neutral },
            tip: if loaded {
                fmt(tl!("This document is checked against the DTD {name}. Click to assign another."), &[("name", &label)])
            } else {
                fmt(
                    tl!("The DTD {name} could not be loaded, so the document is not checked against it. Click to assign another."),
                    &[("name", &label)],
                )
            },
            label,
            clickable: true,
        });
    }
    if let Some(hint) = analysis.schema_hints.first() {
        let label = schema_label(&hint.location, hint.namespace.as_deref());
        let error = helpers.and_then(|h| h.xsd_error.clone());
        let loaded = helpers.is_some_and(|h| h.xsd.is_some());
        let (tone, tip) = match (&error, loaded) {
            (Some(why), _) => (Tone::Warn, fmt(tl!("The schema {name} could not be read: {why}"), &[("name", &label), ("why", why)])),
            (None, true) => {
                (Tone::Accent, fmt(tl!("This document is checked against the schema {name}. Click to assign another."), &[("name", &label)]))
            }
            (None, false) => (Tone::Neutral, fmt(tl!("Reading the schema {name}…"), &[("name", &label)])),
        };
        return Some(GrammarChip { kind: Some(GrammarKind::Xsd), label, tone, tip, clickable: true });
    }
    if let Some(named) = &analysis.relaxng {
        let label = schema_label(&named.href, None);
        // (A validation says when the schema cannot be used.)
        let unusable = app.active_validation().is_some_and(|v| v.problems.iter().any(|p| p.diagnostic.code == Code::RelaxNgUnavailable));
        let (tone, tip) = if unusable {
            (Tone::Warn, fmt(tl!("The RELAX NG schema {name} cannot be used: Messages says why."), &[("name", &label)]))
        } else {
            (Tone::Accent, fmt(tl!("This document is checked against the RELAX NG schema {name}. Click to assign another."), &[("name", &label)]))
        };
        return Some(GrammarChip { kind: Some(GrammarKind::RelaxNg), label, tone, tip, clickable: true });
    }
    if let (Some(namespace), true) = (&analysis.root_namespace, helpers.is_some_and(|h| h.xsd.is_some())) {
        let label = schema_label("", Some(namespace));
        return Some(GrammarChip {
            kind: Some(GrammarKind::Xsd),
            tip: fmt(tl!("The schema that ships with the app for {name} helps with this document. Click to assign one."), &[("name", &label)]),
            label,
            tone: Tone::Neutral,
            clickable: true,
        });
    }
    let (language, kind) = (doc.language(), app.active_doc_kind());
    // A query, a page, a DTD and a RELAX NG schema have no schema to be given: nothing is offered for them.
    let is_relaxng_schema = analysis.root_namespace.as_deref() == Some(xmlcraft_engine::relaxng::NAMESPACE);
    if language.is_html() || language == Language::XQuery || kind == Some(DocKind::Dtd) || is_relaxng_schema {
        return None;
    }
    // Where a data file has no place for Assign Schema to write one, the chip is no button.
    // (A BSON file of several documents is refused by the dialog: telling which one this is would read all of it every frame.)
    let (clickable, tip) = match language {
        Language::Json(JsonFlavor::Lines) => (false, tl!("This file names no schema. A \"$schema\" member in its first object names one.")),
        _ if language.is_data() => (true, tl!("This document names no schema. Click to assign one.")),
        _ => (true, tl!("This document follows no DTD or schema. Click to assign one.")),
    };
    Some(GrammarChip { kind: None, label: tl!("No schema").to_owned(), tone: Tone::Neutral, tip: tip.to_owned(), clickable })
}

/// What the validity pill says: how the document stands, from the well-formedness check and, when it has been asked for, the validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Standing {
    pub tone: Tone,
    pub icon: &'static str,
    pub text: String,
}

pub(crate) fn standing(analysis: Option<&Analysis>, validation: Option<(usize, bool)>) -> Standing {
    let plain = |tone, icon, text: &str| Standing { tone, icon, text: text.to_owned() };
    match analysis {
        None => plain(Tone::Neutral, "clock", tl!("Checking…")),
        Some(a) if a.skipped == Some(Skipped::Failed) => plain(Tone::Bad, "circle-x", tl!("The check failed")),
        Some(a) if a.skipped.is_some() => plain(Tone::Neutral, "info", tl!("Too large to check")),
        Some(a) if a.error_count() > 0 => {
            Standing { tone: Tone::Bad, icon: "circle-x", text: plural(a.error_count(), tl!("{count} error"), tl!("{count} errors")) }
        }
        // (A query is read, not checked for well-formedness.)
        Some(a) if a.language == Language::XQuery => plain(Tone::Good, "check", tl!("No problems")),
        Some(_) => match validation {
            Some((errors, _)) if errors > 0 => {
                Standing { tone: Tone::Bad, icon: "circle-x", text: plural(errors, tl!("{count} validity error"), tl!("{count} validity errors")) }
            }
            Some((_, true)) => plain(Tone::Good, "circle-check", tl!("Valid")),
            _ if analysis.is_some_and(|a| !a.language.says_well_formed()) => plain(Tone::Good, "check", tl!("No syntax errors")),
            // (A large document is not validated unasked.)
            _ if analysis.is_some_and(|a| a.large) => plain(Tone::Good, "check", tl!("Well-formed (large file)")),
            _ => plain(Tone::Good, "check", tl!("Well-formed")),
        },
    }
}

/// [`standing`] of the validation that is shown. Where its list of problems was cut short the length of the list says nothing: the
/// number that were found does, and an error that is not listed is one all the same.
fn standing_of(analysis: Option<&Analysis>, validation: Option<&Validation>) -> Standing {
    let listed = standing(analysis, validation.map(|v| (v.error_count(), v.is_valid())));
    let checked = analysis.is_some_and(|a| a.skipped.is_none() && a.error_count() == 0);
    match validation {
        Some(v) if checked && v.truncated && v.verdict == Verdict::Invalid => {
            Standing { tone: Tone::Bad, icon: "circle-x", text: fmt(tl!("{found} problems"), &[("found", &v.found.to_string())]) }
        }
        _ => listed,
    }
}

/// The room between two chips, and the width a chip with a long label is shortened to before any chip is reduced to its icon.
const CHIP_GAP: f32 = 8.0;
const CHIP_STUB: f32 = 88.0;

/// The least room (in points) the breadcrumb is drawn in: an ellipsis, a separator and a crumb that can be read.
const MIN_BREADCRUMB: f32 = 90.0;

/// The header panel for the document being shown. Call after the side panels, so that it spans the width of the text only.
pub fn show(app: &mut XmlCraftApp, ui: &mut egui::Ui) {
    if !app.session.has_document() || app.session.active().is_none() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    let business = app.business_chip(ui.ctx());
    let (path, grammar, standing_now) = {
        let caret = app.session.active_document().map_or(0, |d| d.editor().primary().head());
        // The outline is in the places of the analysed text: the caret is looked up there, and a crumb goes to where its name is now.
        let shift = app.active_shift();
        let path: Vec<(String, Option<String>, Range<usize>)> = app
            .active_analysis()
            .map(|a| {
                let around = element_path(&a.outline, shift.map_back(caret));
                around.into_iter().map(|i| (i.name.clone(), i.label.clone(), shift.map_range(&i.name_range))).collect()
            })
            .unwrap_or_default();
        (path, grammar_chip(app), standing_now(app))
    };
    let mut jump = None;
    let mut command: Option<&'static str> = None;
    let mut show_problems = false;
    egui::Panel::top("document_header")
        .exact_size(HEADER_HEIGHT)
        .frame(egui::Frame::NONE.fill(t.panel).inner_margin(egui::Margin::symmetric(14, 0)).stroke(Stroke::new(1.0, t.divider)))
        .show(ui, |ui| {
            let full = ui.max_rect();
            // The chips first, from the right: a long path gives way to them, and not the other way round. Chips that do not fit
            // between the panes are shortened, never cut off (see `fit_chips`).
            let mut widths = [
                grammar.as_ref().map_or(0.0, |c| kit::chip_width(ui, true, &grammar_text(c))),
                business.as_ref().map_or(0.0, |c| kit::chip_width(ui, true, &c.label)),
                kit::chip_width(ui, true, &standing_now.text),
            ];
            if let Some((name, label, _)) = path.last() {
                let text = label.as_ref().map_or_else(|| name.clone(), |label| format!("{name}  {label}"));
                let natural = ui.painter().layout_no_wrap(text, theme::semibold(12.5), t.text).size().x + 12.0;
                let wanted = (natural + CRUMB_ELLIPSIS + CRUMB_SEPARATOR + 18.0).min(full.width() / 2.0);
                make_room(&mut widths, wanted, full.width(), CHIP_GAP);
            }
            fit_chips(&mut widths, full.width(), CHIP_GAP);
            let [grammar_width, business_width, standing_width] = widths;
            let chips = ui.scope_builder(egui::UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = CHIP_GAP;
                if header_chip(ui, standing_now.tone, standing_now.icon, &standing_now.text, tl!("Show the problems"), true, standing_width) {
                    show_problems = true;
                }
                if let Some(chip) = &business
                    && business_width > 0.0
                {
                    let (icon, tone) = if chip.warn { ("triangle-alert", Tone::Warn) } else { ("file-check", Tone::Accent) };
                    if header_chip(ui, tone, icon, &chip.label, &chip.tip, true, business_width) {
                        show_problems = true;
                    }
                }
                if let Some(chip) = &grammar
                    && grammar_width > 0.0
                {
                    let icon = match chip.kind {
                        Some(GrammarKind::Dtd) => "file-code",
                        Some(GrammarKind::Xsd) => "book-open",
                        Some(GrammarKind::Json) => "braces",
                        Some(GrammarKind::RelaxNg) => "book-open",
                        None if chip.clickable => "plus",
                        None => "info",
                    };
                    if header_chip(ui, chip.tone, icon, &grammar_text(chip), &chip.tip, chip.clickable, grammar_width) {
                        command = Some("xml.assign_schema");
                    }
                }
            });
            let crumbs = egui::Rect::from_min_max(full.min, egui::pos2((chips.response.rect.left() - 14.0).max(full.min.x), full.max.y));
            // A path that has no room (a narrow editor between wide panes) is left out rather than drawn under the chips, and what is
            // drawn never leaves its room.
            if crumbs.width() >= MIN_BREADCRUMB {
                ui.scope_builder(egui::UiBuilder::new().max_rect(crumbs).layout(Layout::left_to_right(Align::Center)), |ui| {
                    ui.shrink_clip_rect(crumbs);
                    jump = breadcrumb(ui, &path, crumbs.width());
                });
            }
        });
    if let Some(range) = jump {
        app.jump_to(range.start..range.start);
    }
    if let Some(id) = command {
        app.execute(id);
    }
    // (Shown, never hidden: what was clicked says there is something to read.)
    if show_problems {
        app.set_panel_visible(Panel::Problems, true);
    }
}

/// How the document being shown stands right now, a validation that is running included.
pub(crate) fn standing_now(app: &XmlCraftApp) -> Standing {
    match app.validation_progress() {
        Some(progress) => {
            Standing {
                tone: Tone::Neutral, icon: "clock", text: fmt(tl!("Validating… {percent}%"), &[("percent", &progress.percent().to_string())])
            }
        }
        None => standing_of(app.active_analysis(), app.active_validation()),
    }
}

/// What the grammar chip reads.
pub(crate) fn grammar_text(chip: &GrammarChip) -> String {
    match chip.kind {
        Some(GrammarKind::Dtd) => format!("DTD · {}", chip.label),
        Some(GrammarKind::Xsd) => format!("XSD · {}", chip.label),
        Some(GrammarKind::Json) => format!("Schema · {}", chip.label),
        Some(GrammarKind::RelaxNg) => format!("RELAX NG · {}", chip.label),
        None => chip.label.clone(),
    }
}

/// A chip of the header in the width it has been given. What had to be cut off its label is shown on hover, above the tip. True when
/// it was clicked.
fn header_chip(ui: &mut egui::Ui, tone: Tone, icon: &str, label: &str, tip: &str, clickable: bool, width: f32) -> bool {
    let (response, cut) = kit::chip_within(ui, tone, Some(icon), label, clickable, width);
    let response = if cut { response.on_hover_text(format!("{label}\n{tip}")) } else { response.on_hover_text(tip) };
    clickable && response.clicked()
}

/// Make chips of these natural widths (0 where there is none) fit into `room`. They are listed in the order they give way, and the
/// last is the one that matters most: the others are first shortened to a stub that can still be read, then to their icons; only then
/// does the last give way; and at last the others are left out (0). The last one is never left out.
fn fit_chips(widths: &mut [f32], room: f32, gap: f32) {
    let total = |widths: &[f32]| {
        let shown = widths.iter().filter(|w| **w > 0.0);
        shown.clone().sum::<f32>() + gap * shown.count().saturating_sub(1) as f32
    };
    let last = widths.len().saturating_sub(1);
    let others = (0..last).map(|i| (i, CHIP_STUB)).chain((0..last).map(|i| (i, kit::CHIP_ICON_ONLY)));
    for (i, floor) in others.chain([(last, CHIP_STUB), (last, kit::CHIP_ICON_ONLY)]) {
        let excess = total(widths) - room;
        if excess <= 0.0 {
            return;
        }
        if let Some(width) = widths.get_mut(i) {
            *width = (*width - excess).max(width.min(floor));
        }
    }
    for i in 0..last {
        if total(widths) <= room {
            return;
        }
        if let Some(width) = widths.get_mut(i) {
            *width = 0.0;
        }
    }
}

/// What a separator between two crumbs and the "…" before them take.
const CRUMB_SEPARATOR: f32 = 16.0;
const CRUMB_ELLIPSIS: f32 = 14.0;

/// Which crumbs of a path are drawn in `room`, from the natural width of each (outermost first): the current one (the last) and its
/// ancestors from the nearest outwards while their whole names fit, so that what gives way is the far end of the path and not every
/// name a little. Returns the first one drawn and the most the last one may take.
fn fit_crumbs(widths: &[f32], room: f32) -> (usize, f32) {
    let Some(last) = widths.len().checked_sub(1) else { return (0, room) };
    let lead = |first: usize| if first > 0 { CRUMB_ELLIPSIS + CRUMB_SEPARATOR } else { 0.0 };
    let mut taken = widths.get(last).copied().unwrap_or(0.0);
    let mut first = last;
    while first > 0 && widths.len() - first < MAX_CRUMBS {
        let next = first - 1;
        let more = taken + widths.get(next).copied().unwrap_or(0.0) + CRUMB_SEPARATOR;
        if more + lead(next) > room {
            break;
        }
        (first, taken) = (next, more);
    }
    let rest = taken - widths.get(last).copied().unwrap_or(0.0);
    (first, (room - rest - lead(first)).max(40.0))
}

/// The current element's name is worth more than the end of a long chip: the chips before the last (see [`fit_chips`]) give way
/// until `wanted` is free beside them in `room`, though none below its stub.
fn make_room(widths: &mut [f32], wanted: f32, room: f32, gap: f32) {
    let shown = widths.iter().filter(|w| **w > 0.0).count();
    let mut short = widths.iter().sum::<f32>() + gap * shown.saturating_sub(1) as f32 + wanted - room;
    let others = widths.len().saturating_sub(1);
    for width in widths.iter_mut().take(others) {
        if short <= 0.0 {
            return;
        }
        let given = short.min((*width - CHIP_STUB).max(0.0));
        *width -= given;
        short -= given;
    }
}

/// The path drawn as a breadcrumb, in the room it has: each name selects its element. Returns the name range to jump to.
fn breadcrumb(ui: &mut egui::Ui, path: &[(String, Option<String>, Range<usize>)], room: f32) -> Option<Range<usize>> {
    let t = Tokens::get(ui.ctx());
    let mut jump = None;
    let crumb = |i: usize, name: &str, label: &Option<String>| {
        let last = i + 1 == path.len();
        let font = if last { theme::semibold(12.5) } else { theme::medium(12.5) };
        let text = match label {
            Some(label) if last => format!("{name}  {label}"),
            _ => name.to_owned(),
        };
        (text, font, if last { t.text } else { t.text_muted })
    };
    // Only the nearest crumbs can be drawn, so only they are measured.
    let beyond = path.len().saturating_sub(MAX_CRUMBS);
    let widths: Vec<f32> = path
        .iter()
        .enumerate()
        .map(|(i, (name, label, _))| {
            if i < beyond {
                return f32::MAX;
            }
            let (text, font, colour) = crumb(i, name, label);
            ui.painter().layout_no_wrap(text, font, colour).size().x + 12.0
        })
        .collect();
    let (skipped, last_room) = fit_crumbs(&widths, room - 4.0);
    ui.allocate_ui_with_layout(vec2(room, HEADER_HEIGHT - 8.0), Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if skipped > 0 {
            ui.label(egui::RichText::new("…").font(theme::regular(12.5)).color(t.text_faint));
        }
        for (i, (name, label, range)) in path.iter().enumerate().skip(skipped) {
            if i > skipped || skipped > 0 {
                let middle = ui.max_rect().center().y;
                icons::paint(
                    ui,
                    egui::Rect::from_min_size(egui::pos2(ui.cursor().min.x, middle - 6.0), vec2(12.0, 12.0)),
                    "chevron-right",
                    11.0,
                    t.text_faint,
                );
                ui.add_space(12.0);
            }
            let (text, font, colour) = crumb(i, name, label);
            // An ancestor is drawn whole or not at all; the current element is elided when it alone is wider than the room.
            let mut job = egui::text::LayoutJob::simple_singleline(text.clone(), font, colour);
            if i + 1 == path.len() {
                job.wrap =
                    egui::text::TextWrapping { max_width: (last_room - 12.0).max(28.0), max_rows: 1, break_anywhere: true, ..Default::default() };
            }
            let galley = ui.painter().layout_job(job);
            let elided = galley.elided;
            let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 12.0, 24.0), Sense::click());
            let name = fmt(tl!("Select element {name}"), &[("name", &text)]);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            let press = theme::Press::track(ui, &resp);
            press.wash(ui, rect, 6, false);
            ui.painter().galley(rect.center() - galley.size() / 2.0 + press.offset(), galley, colour);
            let resp = if elided { resp.on_hover_text(&text) } else { resp };
            if theme::hand(resp).clicked() {
                jump = Some(range.clone());
            }
        }
    });
    jump
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(depth: usize, name: &str, range: Range<usize>) -> OutlineItem {
        OutlineItem {
            depth,
            name: name.to_owned(),
            label: None,
            name_range: range.start + 1..range.start + 1 + name.len(),
            start_tag: range.clone(),
            end_tag: None,
            end_name_range: None,
            range,
            kind: xmlcraft_engine::analysis::OutlineKind::Empty,
            children: 0,
            preview: String::new(),
        }
    }

    #[test]
    fn a_breadcrumb_drops_its_outermost_names_and_keeps_the_current_one_whole() {
        let widths = [80.0, 60.0, 70.0, 90.0];
        assert_eq!(fit_crumbs(&widths, 400.0).0, 0, "all of it: 300 and three separators");
        // Without the outermost: 90 + 70 + 60, two separators, and the "…" with its own.
        assert_eq!(fit_crumbs(&widths, 282.0).0, 1);
        assert_eq!(fit_crumbs(&widths, 281.0).0, 2);
        let (first, last) = fit_crumbs(&widths, 100.0);
        assert_eq!(first, 3, "only the current element");
        assert_eq!(last, 70.0, "which is elided to what is left beside the \"…\"");
        assert!(fit_crumbs(&widths, 400.0).1 >= 90.0, "with room, the current element is not cut");
        assert_eq!(fit_crumbs(&[50.0], 30.0), (0, 40.0));
        assert_eq!(fit_crumbs(&[], 100.0), (0, 100.0));
        let deep = [10.0; 20];
        assert_eq!(fit_crumbs(&deep, 1000.0).0, 20 - MAX_CRUMBS);
    }

    #[test]
    fn long_chips_give_way_to_the_current_name_down_to_their_stubs() {
        let mut widths = [280.0, 0.0, 100.0];
        make_room(&mut widths, 160.0, 560.0, 8.0);
        assert_eq!(widths, [280.0, 0.0, 100.0], "there is room: nothing is cut");
        make_room(&mut widths, 200.0, 560.0, 8.0);
        assert_eq!(widths, [252.0, 0.0, 100.0]);
        make_room(&mut widths, 600.0, 560.0, 8.0);
        assert_eq!(widths, [CHIP_STUB, 0.0, 100.0], "not below a stub, and the last keeps its width");
        let mut widths = [50.0, 40.0];
        make_room(&mut widths, 600.0, 100.0, 8.0);
        assert_eq!(widths, [50.0, 40.0], "a chip under its stub is left as it is");
        make_room(&mut [], 10.0, 0.0, 8.0);
    }

    #[test]
    fn the_path_is_the_elements_around_the_caret_outermost_first() {
        let outline = vec![item(0, "a", 0..40), item(1, "b", 3..20), item(2, "c", 6..12), item(1, "d", 21..38)];
        let names = |caret| element_path(&outline, caret).iter().map(|i| i.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(8), ["a", "b", "c"]);
        assert_eq!(names(25), ["a", "d"]);
        assert_eq!(names(1), ["a"]);
        assert_eq!(names(99), Vec::<&str>::new(), "past the root");
        assert_eq!(names(0), ["a"], "at the very start");
        assert_eq!(names(40), ["a"], "right after the end of the root is still in it (the caret is at its edge)");
        assert_eq!(names(20), ["a", "b"], "and at the end of a child");
        assert_eq!(names(41), Vec::<&str>::new());
        assert!(element_path(&[], 0).is_empty());
    }

    #[test]
    fn a_doctype_is_named_by_its_dtd_file_its_public_identifier_or_where_it_is() {
        assert_eq!(dtd_label("<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\">"), "xhtml11.dtd");
        assert_eq!(dtd_label("<!DOCTYPE r SYSTEM \"r.dtd\">"), "r.dtd");
        assert_eq!(dtd_label("<!DOCTYPE r PUBLIC \"-//X//DTD R//EN\">"), "-//X//DTD R//EN");
        assert_eq!(dtd_label("<!DOCTYPE r [<!ELEMENT r EMPTY>]>"), "declared in the document");
        assert_eq!(dtd_label("<!DOCTYPE r SYSTEM 'a/b/'>"), "declared in the document", "no file name in it");
        assert_eq!(
            dtd_label("<!DOCTYPE r PUBLIC \"-//X//SYSTEM R//EN\" \"http://x/r.dtd\">"),
            "r.dtd",
            "SYSTEM inside a public identifier is not the keyword"
        );
        assert_eq!(dtd_label("<!DOCTYPE r [<!ENTITY e SYSTEM \"e.txt\">]>"), "declared in the document", "an entity is not the DTD");
        assert_eq!(dtd_label(""), "declared in the document");
        assert_eq!(dtd_label("<!DOCTYPE r SYSTEM \"unterminated"), "declared in the document");
    }

    #[test]
    fn a_schema_is_named_by_its_file_or_its_namespace() {
        assert_eq!(schema_label("../s/library.xsd", None), "library.xsd");
        assert_eq!(schema_label("C:\\s\\library.xsd", None), "library.xsd");
        assert_eq!(schema_label("http://example.com/s/", Some("urn:x")), "urn:x");
        assert_eq!(schema_label("", Some("urn:x")), "urn:x");
        assert_eq!(schema_label("", None), "a schema");
    }

    #[test]
    fn chips_give_way_in_order_and_the_last_is_never_left_out() {
        let fit = |mut widths: [f32; 3], room: f32| {
            fit_chips(&mut widths, room, 8.0);
            widths
        };
        assert_eq!(fit([140.0, 170.0, 110.0], 500.0), [140.0, 170.0, 110.0], "room for all");
        assert_eq!(fit([140.0, 170.0, 110.0], 400.0), [104.0, 170.0, 110.0], "the first gives way first");
        assert_eq!(fit([140.0, 170.0, 110.0], 300.0), [86.0, 88.0, 110.0], "both to their stubs, then the first towards its icon");
        assert_eq!(fit([140.0, 170.0, 110.0], 240.0), [34.0, 80.0, 110.0], "icons before the last one is touched");
        assert_eq!(fit([140.0, 170.0, 110.0], 160.0), [34.0, 34.0, 76.0], "then the last is shortened");
        assert_eq!(fit([140.0, 170.0, 110.0], 80.0), [0.0, 34.0, 34.0], "then the first is left out");
        assert_eq!(fit([140.0, 170.0, 110.0], 0.0), [0.0, 0.0, 34.0], "the last stays");
        assert_eq!(fit([0.0, 0.0, 110.0], 50.0), [0.0, 0.0, 50.0], "chips that are not there take no room or gap");
        assert_eq!(fit([140.0, 0.0, 110.0], -1.0), [0.0, 0.0, 34.0]);
    }

    #[test]
    fn a_list_of_problems_that_was_cut_short_is_counted_by_what_was_found() {
        let good = xmlcraft_engine::analysis::analyze("<r/>", 0);
        // (None of the listed problems is an error: the one that makes it invalid is past the list.)
        let mut validation = Validation {
            version: 0,
            verdict: Verdict::Invalid,
            problems: Vec::new(),
            truncated: true,
            found: 340_003,
            invoice: None,
            consulted: Vec::new(),
        };
        let shown = standing_of(Some(&good), Some(&validation));
        assert_eq!((shown.tone, shown.text.as_str()), (Tone::Bad, "340003 problems"));
        validation.verdict = Verdict::Valid;
        validation.truncated = false;
        assert_eq!(standing_of(Some(&good), Some(&validation)).text, "Valid");
    }

    #[test]
    fn a_doctype_that_names_nothing_is_bare() {
        assert!(is_bare_doctype("<!DOCTYPE html>"));
        assert!(is_bare_doctype(""));
        assert!(!is_bare_doctype("<!DOCTYPE r SYSTEM \"r.dtd\">"));
        assert!(!is_bare_doctype("<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"x.dtd\">"));
        assert!(!is_bare_doctype("<!DOCTYPE r [<!ELEMENT r EMPTY>]>"));
    }

    #[test]
    fn the_standing_says_how_the_document_is() {
        assert_eq!(standing(None, None).text, "Checking…");
        let analysis = |text: &str| xmlcraft_engine::analysis::analyze(text, 0);
        let good = analysis("<a/>");
        assert_eq!((standing(Some(&good), None).tone, standing(Some(&good), None).text), (Tone::Good, "Well-formed".to_owned()));
        assert_eq!(standing(Some(&good), Some((0, true))).text, "Valid");
        assert_eq!(standing(Some(&good), Some((1, false))).tone, Tone::Bad, "one validity error is an error");
        assert_eq!(standing(Some(&good), Some((2, false))).text, "2 validity errors");
        assert_eq!(standing(Some(&good), Some((2, false))).tone, Tone::Bad);
        let bad = analysis("<a>");
        assert_eq!(standing(Some(&bad), Some((0, true))).tone, Tone::Bad, "a text that is not well-formed is not valid whatever a validation said");
        assert_eq!(standing(Some(&bad), None).text, "1 error");
        // Large-file mode checks the form of the text only, and says so.
        let mut large = analysis("<a/>");
        large.large = true;
        assert_eq!(standing(Some(&large), None).text, "Well-formed (large file)");
        // A check that was not made, or that failed, is not a verdict.
        let mut skipped = analysis("<a/>");
        skipped.skipped = Some(Skipped::TooLarge);
        assert_eq!(
            (standing(Some(&skipped), Some((0, true))).tone, standing(Some(&skipped), None).text),
            (Tone::Neutral, "Too large to check".to_owned())
        );
        skipped.skipped = Some(Skipped::Failed);
        assert_eq!((standing(Some(&skipped), None).tone, standing(Some(&skipped), None).text), (Tone::Bad, "The check failed".to_owned()));
    }

    #[test]
    fn well_formed_is_said_of_xml_only() {
        use xmlcraft_engine::language::{JsonFlavor, Language};
        for (language, text) in [
            (Language::Json(JsonFlavor::Json), "{\"a\": 1}"),
            (Language::Yaml, "a: 1\n"),
            (Language::Dtd, "<!ELEMENT a (#PCDATA)>\n<!ATTLIST a id ID #IMPLIED>\n"),
        ] {
            let a = xmlcraft_engine::analysis::analyze_as(language, text, 0);
            assert_eq!(standing(Some(&a), None).text, "No syntax errors", "{language:?}");
            assert_eq!(standing(Some(&a), Some((0, true))).text, "Valid", "{language:?}");
        }
        // A DTD file is not an XML document: it has no root element, and that is not a problem.
        let dtd = xmlcraft_engine::analysis::analyze_as(Language::Dtd, "<!ELEMENT a ANY>", 0);
        assert_eq!(dtd.error_count(), 0);
    }
}
