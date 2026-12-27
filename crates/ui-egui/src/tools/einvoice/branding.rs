//! The sender's own on the invoice PDF: logo, colour, footer and the payment code, kept between documents and runs.

use serde::{Deserialize, Serialize};
use xmlcraft_invoice_pdf::{Branding, Rgb};

use super::overview::caption;
use super::*;

/// The colours offered beside none.
const SWATCHES: [(&str, &str); 6] =
    [("#1f4e79", "Blue"), ("#0f766e", "Teal"), ("#2f6b2f", "Green"), ("#7a1f3d", "Burgundy"), ("#9a4d0b", "Orange"), ("#4b3f8c", "Violet")];
/// The longest footer that is kept, in characters.
const MAX_FOOTER_CHARS: usize = 600;

/// What is chosen, and saved with the preferences.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BrandingForm {
    /// The logo file (PNG or JPEG).
    pub logo: Option<String>,
    /// `#rrggbb`, or empty for none.
    pub accent: String,
    pub footer: String,
    pub payment_code: bool,
}

impl BrandingForm {
    /// The logo's bytes, read when the PDF is made (at most what a logo may be).
    pub(super) fn logo_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(path) = &self.logo else { return Ok(None) };
        let unread = |why: String| fmt(tl!("The logo {path} cannot be read: {why}"), &[("path", path), ("why", &why)]);
        let size = std::fs::metadata(path).map_err(|e| unread(e.to_string()))?.len();
        if size > xmlcraft_invoice_pdf::branding::MAX_LOGO_BYTES as u64 {
            return Err(unread(tl!("the file is too large for a logo").to_owned()));
        }
        xmlcraft_platform::files::read_file(Path::new(path)).map(|l| Some(l.bytes)).map_err(|e| unread(e.to_string()))
    }

    /// What the renderer is given, with the logo's `bytes`.
    pub(super) fn to_render<'a>(&'a self, logo: Option<&'a [u8]>) -> Branding<'a> {
        Branding { logo, accent: Rgb::parse(self.accent.trim()), footer: &self.footer, payment_code: self.payment_code }
    }

    fn colour_refused(&self) -> bool {
        !self.accent.trim().is_empty() && Rgb::parse(self.accent.trim()).is_none()
    }
}

/// The form's part for the sender's own.
pub(super) fn branding_form(ui: &mut egui::Ui, form: &mut BrandingForm, asked: &mut Asked) {
    let t = Tokens::get(ui.ctx());
    caption(ui, tl!("Logo"));
    ui.horizontal(|ui| {
        let name = form.logo.as_deref().map_or_else(
            || tl!("No logo").to_owned(),
            |p| Path::new(p).file_name().map_or_else(|| p.to_owned(), |n| n.to_string_lossy().into_owned()),
        );
        ui.label(name);
        let choose = ui.button(tl!("Choose…"));
        widgets::name_for_assistive_technology(ui, &choose, tl!("Choose a logo"));
        if choose.on_hover_text(tl!("A PNG or JPEG picture, shown at the top of the page")).clicked() {
            asked.pick_logo = true;
        }
        if form.logo.is_some() && ui.button(tl!("Remove")).clicked() {
            form.logo = None;
        }
    });
    ui.add_space(kit::GAP);
    caption(ui, tl!("Colour"));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut swatch = |ui: &mut egui::Ui, value: &str, name: &str, color: Option<egui::Color32>| {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
            let chosen = form.accent.trim().eq_ignore_ascii_case(value);
            match color {
                Some(c) => {
                    ui.painter().circle_filled(rect.center(), 8.0, c);
                }
                None => {
                    ui.painter().circle_stroke(rect.center(), 8.0, egui::Stroke::new(1.5, t.text_muted));
                    ui.painter().line_segment(
                        [rect.center() + egui::vec2(-5.0, 5.0), rect.center() + egui::vec2(5.0, -5.0)],
                        egui::Stroke::new(1.5, t.text_muted),
                    );
                }
            }
            if chosen {
                ui.painter().circle_stroke(rect.center(), 11.0, egui::Stroke::new(2.0, t.accent));
            }
            let spoken = fmt(tl!("Colour: {name}"), &[("name", name)]);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen, spoken.clone()));
            if theme::hand(response).on_hover_text(name).clicked() {
                form.accent = value.to_owned();
            }
        };
        swatch(ui, "", tl!("None"), None);
        for (value, name) in SWATCHES {
            let color = Rgb::parse(value).map(|Rgb(r, g, b)| egui::Color32::from_rgb(r, g, b));
            swatch(ui, value, crate::i18n::t(name), color);
        }
        let field = ui.add(widgets::line(&mut form.accent).desired_width(86.0).hint_text("#rrggbb").char_limit(7));
        widgets::name_for_assistive_technology(ui, &field, tl!("Colour as #rrggbb"));
    });
    if form.colour_refused() {
        kit::help(ui, tl!("Not a colour: write it as #rrggbb, such as #1f4e79."));
    }
    ui.add_space(kit::GAP);
    caption(ui, tl!("Footer"));
    let footer = ui.add(
        egui::TextEdit::multiline(&mut form.footer)
            .desired_rows(2)
            .desired_width(f32::INFINITY)
            .char_limit(MAX_FOOTER_CHARS)
            .hint_text(tl!("Managing directors, register court, tax number…")),
    );
    widgets::name_for_assistive_technology(ui, &footer, tl!("Footer text"));
    ui.add_space(4.0);
    ui.add(widgets::checkbox(&mut form.payment_code, tl!("Payment code (GiroCode)")));
    kit::help(ui, tl!("A code a banking app reads to fill in the transfer: euro invoices paid by credit transfer."));
}
