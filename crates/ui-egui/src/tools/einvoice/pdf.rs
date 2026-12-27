//! The PDF and Pages tabs: making the hybrid PDF (on a thread) and showing its pages.

use super::overview::{caption, label_value, missing, rows};
use super::*;
use std::sync::atomic::AtomicBool;

/// The least and the most height of the preview.
const PREVIEW_HEIGHT: f32 = 440.0;
const PREVIEW_MOST: f32 = 1100.0;

/// The files a choice names, read.
struct Named {
    template: Option<String>,
    logo: Option<Vec<u8>>,
}

fn named(choice: &Choice) -> Result<Named, String> {
    let template = match &choice.template_file {
        Some(path) => {
            let loaded = xmlcraft_platform::files::read_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            Some(
                String::from_utf8(loaded.bytes)
                    .map_err(|_| fmt(tl!("The template {path} is not UTF-8."), &[("path", &path.display().to_string())]))?,
            )
        }
        None => None,
    };
    Ok(Named { template, logo: choice.branding.logo_bytes()? })
}

/// The PDF of `text` as `choice` says, in memory.
fn made_of(text: &str, bytes: &[u8], choice: &Choice) -> Result<(xmlcraft_invoice_pdf::Rendered, Option<Kept>), String> {
    if choice.from == PagesFrom::Own {
        return added_to(text, bytes, choice).map(|(made, _, kept)| (made, Some(kept)));
    }
    let named = named(choice)?;
    let template = match (choice.template, named.template.as_deref()) {
        (_, Some(t)) => xmlcraft_invoice_pdf::TemplateSource::Text(t),
        (Template::English, None) => xmlcraft_invoice_pdf::TemplateSource::En,
        _ => xmlcraft_invoice_pdf::TemplateSource::De,
    };
    let time = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
    let branding = choice.branding.to_render(named.logo.as_deref());
    let options = xmlcraft_invoice_pdf::Options { template, time, icc_profile: None, branding };
    xmlcraft_engine::einvoice::einvoice_render_pdf(text, bytes, &options)
        .map_err(|why| fmt(tl!("Making the PDF failed: {why}"), &[("why", &why)]))?
        .map(|made| (made, None))
        .map_err(|e| e.to_string())
}

/// The person's own PDF with the XML added to it, the file as it was, and how its pages came through.
fn added_to(text: &str, bytes: &[u8], choice: &Choice) -> Result<(xmlcraft_invoice_pdf::Rendered, Vec<u8>, Kept), String> {
    let Some(path) = &choice.own else { return Err(tl!("Choose the PDF whose pages to keep.").to_owned()) };
    let original = xmlcraft_platform::files::read_file(path).map_err(|e| format!("{}: {e}", path.display()))?.bytes;
    let time = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
    let made = xmlcraft_engine::einvoice::einvoice_attach_pdf(&original, text, bytes, time)
        .map_err(|why| fmt(tl!("Making the PDF failed: {why}"), &[("why", &why)]))?
        .map_err(|e| e.to_string())?;
    let xmlcraft_invoice_pdf::attach::Attached { bytes, pages, warnings, facturx, pdfa, pdfa_reason, repaired } = made;
    let kept = if repaired { Kept::Repaired } else { Kept::AsTheyWere };
    Ok((xmlcraft_invoice_pdf::Rendered { bytes, pages, warnings, facturx, pdfa, pdfa_reason }, original, kept))
}

/// The preview: the PDF and what was said in making it, and for a PDF of one's own how its pages agree with the XML. Nothing is
/// written.
pub(super) fn preview(text: &str, bytes: &[u8], choice: &Choice) -> PreviewResult {
    if choice.from == PagesFrom::Template {
        return made_of(text, bytes, choice).map(|(r, _)| Preview0 { pdf: r.bytes, warnings: r.warnings, own: None });
    }
    let (made, original, _) = added_to(text, bytes, choice)?;
    let check = xmlcraft_einvoice::model::read(text)
        .ok_or_else(|| tl!("The document could not be read as an invoice.").to_owned())
        .and_then(|invoice| xmlcraft_engine::invoice_check::check_pdf(text, &invoice, Arc::new(original), Arc::new(AtomicBool::new(false))));
    // (What keeps the file from being PDF/A-3 is said in the form, where the choice is made: not a second time above the page.)
    let warnings = made.warnings.into_iter().filter(|w| made.pdfa_reason.as_ref().is_none_or(|why| !w.starts_with(why.as_str()))).collect();
    Ok(Preview0 { pdf: made.bytes, warnings, own: Some(Own { check, not_pdfa: made.pdfa_reason }) })
}

/// Make the hybrid PDF of `text` (whose bytes `bytes` are embedded) and write it to `out` (a file that is there only when `replace`).
pub(super) fn render(text: &str, bytes: &[u8], choice: &Choice, out: &Path, replace: bool) -> Result<Made, String> {
    // (Asked again here: a file may have appeared since the form asked.)
    if std::fs::symlink_metadata(out).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(fmt(tl!("{path} is a symbolic link, and is not written through."), &[("path", &out.display().to_string())]));
    }
    if !replace && out.exists() {
        return Err(fmt(tl!("{path} is there already; nothing was written."), &[("path", &out.display().to_string())]));
    }
    let (rendered, kept) = made_of(text, bytes, choice)?;
    let written = xmlcraft_platform::files::write_file(out, &rendered.bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut warnings = rendered.warnings;
    // Written, but its folder could not be flushed: one more warning, not a failure.
    warnings.extend(written.not_flushed);
    let f = rendered.facturx;
    Ok(Made {
        path: out.to_path_buf(),
        pages: rendered.pages,
        bytes: rendered.bytes.len(),
        hybrid: f.hybrid,
        profile: f.profile,
        file_name: f.file_name,
        relationship: f.relationship,
        reason: f.reason,
        pdfa: rendered.pdfa,
        pdfa_reason: rendered.pdfa_reason,
        warnings,
        kept,
        pdf: Arc::new(rendered.bytes),
    })
}

/// What the hybrid PDF just made is, above its pages.
pub(super) fn made_strip(ui: &mut egui::Ui, made: &Made, made_from: Key, key: Key, asked: &mut Asked) {
    let name = made.path.file_name().map_or_else(|| made.path.display().to_string(), |n| n.to_string_lossy().into_owned());
    kit::banner(ui, Tone::Good, &fmt(tl!("Wrote {name}"), &[("name", &name)]));
    let profile = match (&made.profile, made.hybrid) {
        (Some(p), true) => fmt(tl!("Factur-X {profile}"), &[("profile", p)]),
        _ => fmt(tl!("{file} attached"), &[("file", &made.file_name)]),
    };
    let archive = if made.pdfa { tl!("says PDF/A-3b") } else { tl!("not PDF/A") };
    ui.horizontal_wrapped(|ui| {
        let t = Tokens::get(ui.ctx());
        ui.label(egui::RichText::new(format!("{profile} · {archive}")).font(theme::regular(12.0)).color(t.text_muted));
        if ui.button(tl!("Details")).on_hover_text(tl!("Everything about the PDF that was made, on the PDF tab")).clicked() {
            asked.show_details = true;
        }
    });
    for w in &made.warnings {
        kit::help(ui, &fmt(tl!("Warning: {what}"), &[("what", w)]));
    }
    if made_from.1 != key.1 {
        kit::help(ui, tl!("The document changed since: make it again to carry the new text."));
    }
}

/// The Pages tab: of the hybrid PDF just made from the document, or of the PDF it was opened from.
pub(super) fn pages(ui: &mut egui::Ui, tool: &mut EInvoiceTool, key: Key, facts: &DocFacts, asked: &mut Asked) {
    let made = match &tool.pdf.result {
        Some((from, Ok(made))) if from.0 == key.0 => Some((*from, made.clone())),
        _ => None,
    };
    if tool.pdf.waiting.is_some_and(|(_, from)| from.0 == key.0) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Making the PDF…"));
        });
    }
    if made.is_some() && facts.file.is_some() {
        kit::segmented(ui, &mut tool.preview.source, &[(Source::Made, tl!("Just made")), (Source::Opened, tl!("Opened PDF"))]);
        ui.add_space(4.0);
    }
    let pdf = match (&made, &facts.file) {
        (Some((from, made)), file) if file.is_none() || tool.preview.source == Source::Made => {
            made_strip(ui, made, *from, key, asked);
            made.pdf.clone()
        }
        (_, Some(file)) => {
            if facts.dirty {
                kit::help(ui, tl!("These are the pages of the PDF as saved. Editing the XML changes the data inside it, never what the pages show."));
            }
            file.clone()
        }
        _ => {
            tools::needs(ui, tl!("No pages to show"), tl!("Make a hybrid PDF of this invoice on the PDF tab, or open a PDF that carries it."));
            ui.vertical_centered(|ui| {
                if ui.button(tl!("Go to the PDF tab")).clicked() {
                    asked.show_details = true;
                }
            });
            return;
        }
    };
    ui.add_space(4.0);
    asked.draw = einvoice_pages::show(ui, &mut tool.preview, &pdf);
}

/// The PDF tab.
pub(super) fn pdf(ui: &mut egui::Ui, tool: &mut EInvoiceTool, key: Key, facts: &DocFacts, asked: &mut Asked) {
    if ui.available_width() < tools::TWO_COLUMNS {
        egui::ScrollArea::vertical().id_salt("xmlcraft-einvoice-pdf").auto_shrink([false, false]).show(ui, |ui| {
            pdf_form(ui, tool, key, facts, asked);
            pdf_result(ui, tool, key, asked);
            live_view(ui, tool, key, asked);
        });
        return;
    }
    let asked = std::cell::RefCell::new(asked);
    tools::columns(
        ui,
        tool,
        |ui, tool| {
            egui::ScrollArea::vertical()
                .id_salt(("xmlcraft-einvoice-pdf", 0))
                .auto_shrink([false, false])
                .show(ui, |ui| pdf_form(ui, tool, key, facts, &mut asked.borrow_mut()));
        },
        |ui, tool| {
            egui::ScrollArea::vertical().id_salt(("xmlcraft-einvoice-pdf", 1)).auto_shrink([false, false]).show(ui, |ui| {
                pdf_result(ui, tool, key, &mut asked.borrow_mut());
                live_view(ui, tool, key, &mut asked.borrow_mut());
            });
        },
    );
}

/// The PDF whose pages are kept, and what it is beside the XML.
fn own_pdf(ui: &mut egui::Ui, form: &PdfForm, key: Key, asked: &mut Asked) {
    ui.horizontal(|ui| {
        let name =
            form.own.as_ref().and_then(|p| p.file_name()).map_or_else(|| tl!("No file chosen").to_owned(), |n| n.to_string_lossy().into_owned());
        ui.label(name);
        let choose = ui.button(tl!("Choose…"));
        widgets::name_for_assistive_technology(ui, &choose, tl!("Choose the PDF whose pages to keep"));
        if choose.clicked() {
            asked.pick_own = true;
        }
    });
    kit::help(ui, tl!("Its pages stay as they are; the XML is added to a copy."));
    // What is said of it is said of the file and the text as they are now.
    let Some(((of, choice), shown)) = &form.live.shown else { return };
    if *of != key || *choice != form.choice() {
        if form.own.is_some() {
            ui.spinner();
        }
        return;
    }
    let Ok(Page { own: Some(own), .. }) = shown else { return };
    ui.add_space(4.0);
    if let Some(why) = &own.not_pdfa {
        let text = tl!("Not a ZUGFeRD / Factur-X file: {why}. Export your document as PDF/A, or use a template.");
        kit::banner(ui, Tone::Warn, &fmt(text, &[("why", why)]));
    }
    match &own.check {
        Ok(check) => {
            against::summary(ui, check);
            if ui.button(tl!("Compare value by value")).clicked() {
                asked.compare_own = true;
            }
        }
        Err(why) => kit::help(ui, &fmt(tl!("The pages were not compared with the XML: {why}"), &[("why", why)])),
    }
}

pub(super) fn pdf_form(ui: &mut egui::Ui, tool: &mut EInvoiceTool, key: Key, facts: &DocFacts, asked: &mut Asked) {
    let form = &mut tool.pdf;
    kit::help(ui, tl!("Make a PDF that shows the invoice to people and carries its XML unchanged, byte for byte (ZUGFeRD / Factur-X for CII)."));
    ui.add_space(kit::GAP);
    caption(ui, tl!("Pages"));
    kit::segmented(ui, &mut form.from, &[(PagesFrom::Template, tl!("From a template")), (PagesFrom::Own, tl!("My own PDF"))]);
    ui.add_space(4.0);
    if form.from == PagesFrom::Own {
        own_pdf(ui, form, key, asked);
    } else {
        caption(ui, tl!("Template"));
        kit::segmented(
            ui,
            &mut form.template,
            &[(Template::German, tl!("German")), (Template::English, tl!("English")), (Template::File, tl!("File"))],
        );
        if form.template == Template::File {
            ui.horizontal(|ui| {
                let name = form
                    .template_file
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map_or_else(|| tl!("No file chosen").to_owned(), |n| n.to_string_lossy().into_owned());
                ui.label(name);
                if ui.button(tl!("Choose…")).clicked() {
                    asked.pick_template = true;
                }
            });
            kit::help(
                ui,
                tl!("A template in the invoice-template format (blocks, columns, fields, tables and totals with {path|filter} placeholders)."),
            );
        }
        // Closed until something is set: most invoices are made as the template says.
        egui::CollapsingHeader::new(tl!("Your branding"))
            .id_salt("xmlcraft-invoice-branding")
            .default_open(form.branding != BrandingForm::default())
            .show(ui, |ui| branding::branding_form(ui, &mut form.branding, asked));
    }
    ui.add_space(kit::GAP);
    caption(ui, tl!("Save as"));
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 90.0).max(120.0);
        let response = ui.add(widgets::line(&mut form.out).desired_width(width));
        widgets::name_for_assistive_technology(ui, &response, tl!("The PDF to write"));
        if response.changed() {
            form.confirm = None;
        }
        let choose = ui.button(tl!("Choose…"));
        widgets::name_for_assistive_technology(ui, &choose, tl!("Choose where to save the PDF"));
        if choose.on_hover_text(tl!("Choose where to save the PDF")).clicked() {
            asked.pick_out = true;
        }
    });
    ui.add(widgets::checkbox(&mut form.open_result, tl!("Open the result as a document")));
    kit::help(ui, tl!("A PDF opens as the XML embedded in it."));
    if let Some(path) = form.confirm.clone() {
        ui.add_space(kit::GAP);
        kit::banner(ui, Tone::Warn, &fmt(tl!("{name} is there already."), &[("name", &path.display().to_string())]));
        ui.horizontal(|ui| {
            if kit::pill_sized(ui, kit::PillKind::Primary, None, tl!("Replace"), kit::TOOL_CONTROL).clicked() {
                asked.make = Some(true);
            }
            if kit::pill_sized(ui, kit::PillKind::Ghost, None, tl!("Cancel"), kit::TOOL_CONTROL).clicked() {
                form.confirm = None;
            }
        });
    }
    if let Some((name, relationship, xml_bytes, pdf_bytes)) = &facts.pdf {
        kit::section(ui, tl!("This invoice is inside a PDF"), |ui| {
            rows(ui, "xmlcraft-einvoice-inside", |ui| {
                caption(ui, tl!("PDF"));
                label_value(ui, &fmt(tl!("{name} ({bytes} bytes)"), &[("name", &facts.name), ("bytes", &pdf_bytes.to_string())]));
                ui.end_row();
                caption(ui, tl!("Embedded file"));
                label_value(ui, &fmt(tl!("{name} ({bytes} bytes)"), &[("name", name), ("bytes", &xml_bytes.to_string())]));
                ui.end_row();
                caption(ui, tl!("Relationship"));
                match relationship {
                    Some(r) => label_value(ui, r),
                    None => missing(ui),
                }
                ui.end_row();
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button(tl!("Show pages")).clicked() {
                    asked.show_pages = true;
                }
                if ui.button(tl!("Save XML as…")).clicked() {
                    asked.save_xml = true;
                }
            });
            kit::help(ui, tl!("Opening the PDF in the system's viewer is not available yet."));
        });
    }
}

/// The page as the form would make it, before anything is written.
fn live_view(ui: &mut egui::Ui, tool: &mut EInvoiceTool, key: Key, asked: &mut Asked) {
    kit::section(ui, tl!("Preview"), |ui| {
        let Some(((of, _), shown)) = &tool.pdf.live.shown else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Making the preview…"));
            });
            return;
        };
        // (Another document's page is not shown while this one's is made.)
        if of.0 != key.0 {
            ui.spinner();
            return;
        }
        match shown {
            Err(why) => kit::banner(ui, Tone::Warn, &fmt(tl!("No preview: {why}"), &[("why", why)])),
            Ok(Page { pdf, warnings, .. }) => {
                for w in warnings {
                    kit::help(ui, &fmt(tl!("Warning: {what}"), &[("what", w)]));
                }
                let pdf = pdf.clone();
                let height = ui.available_height().clamp(PREVIEW_HEIGHT, PREVIEW_MOST);
                ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                    ui.set_min_height(height);
                    asked.draw_live = einvoice_pages::show(ui, &mut tool.live_pages, &pdf);
                });
            }
        }
    });
}

pub(super) fn pdf_result(ui: &mut egui::Ui, tool: &EInvoiceTool, key: Key, asked: &mut Asked) {
    let form = &tool.pdf;
    if form.waiting.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Making the PDF…"));
        });
        return;
    }
    let Some((made_from, result)) = &form.result else { return };
    ui.add_space(kit::GAP);
    match result {
        Err(why) => kit::banner(ui, Tone::Bad, why),
        Ok(made) => {
            let name = made.path.file_name().map_or_else(|| made.path.display().to_string(), |n| n.to_string_lossy().into_owned());
            kit::banner(ui, Tone::Good, &fmt(tl!("Wrote {name}"), &[("name", &name)]));
            kit::help(ui, &made.path.display().to_string());
            if made_from.0 == key.0 && made_from.1 != key.1 {
                kit::help(ui, tl!("The document changed since: make it again to carry the new text."));
            }
            if made_from.0 == key.0 && ui.button(tl!("Show pages")).clicked() {
                asked.show_pages = true;
            }
            ui.add_space(kit::GAP);
            rows(ui, "xmlcraft-einvoice-made", |ui| {
                let line = |ui: &mut egui::Ui, label: &str, text: &str| {
                    caption(ui, label);
                    label_value(ui, text);
                    ui.end_row();
                };
                line(ui, tl!("Pages"), &made.pages.to_string());
                line(ui, tl!("Size"), &fmt(tl!("{bytes} bytes"), &[("bytes", &made.bytes.to_string())]));
                let profile = match (&made.profile, made.hybrid) {
                    (Some(p), true) => fmt(tl!("Factur-X {profile}"), &[("profile", p)]),
                    _ => tl!("not a Factur-X hybrid").to_owned(),
                };
                line(ui, tl!("Profile"), &profile);
                line(ui, tl!("Embedded as"), &format!("{} ({})", made.file_name, made.relationship));
                line(ui, tl!("PDF/A"), if made.pdfa { tl!("says PDF/A-3b") } else { tl!("no") });
            });
            if let Some(reason) = &made.reason {
                kit::help(ui, reason);
            }
            if let Some(reason) = &made.pdfa_reason {
                kit::help(ui, reason);
            }
            for w in &made.warnings {
                kit::help(ui, &fmt(tl!("Warning: {what}"), &[("what", w)]));
            }
            ui.add_space(kit::GAP);
            kit::help(
                ui,
                match made.kept {
                    Some(Kept::AsTheyWere) => tl!(
                        "Your pages were kept as they were. Nothing checked the file for PDF/A conformance: check a file that matters with a validator."
                    ),
                    Some(Kept::Repaired) => tl!(
                        "Your PDF was damaged, so it was repaired and written anew: look through its pages before you send it. Nothing checked the file for PDF/A conformance."
                    ),
                    None => tl!(
                        "Not verified for this file. XmlCraft's PDFs of its test invoices pass veraPDF 1.30.4 (PDF/A-3b) and, as CII hybrids, Mustang 2.26.0: check a file that matters with a validator."
                    ),
                },
            );
        }
    }
}
