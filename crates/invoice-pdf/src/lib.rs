#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

//! The visual rendering of an electronic invoice: a PDF that shows the invoice to people and carries the original XML unchanged, so
//! that a UN/CEFACT CII invoice becomes a ZUGFeRD 2.x / Factur-X hybrid invoice.
//!
//! - **Layer:** L4, no UI and no I/O (the caller reads and writes files), so it compiles for the web.
//! - The invoice is read into the neutral model of `xmlcraft-einvoice`; a [`template`] says what the pages show; [`layout`] places
//!   it; [`pdf`] writes it with craft-libs' PDF object layer (`craft-pdf`'s `cos`), with the Inter faces embedded as subsets.
//! - The XML is embedded byte for byte. A CII invoice with a Factur-X profile (or the XRECHNUNG reference profile) is embedded as
//!   `factur-x.xml` (`xrechnung.xml` for XRECHNUNG) with the Factur-X XMP; a UBL invoice is attached as a plain associated file
//!   (Factur-X is CII only).
//! - PDF/A-3: the file is written to the parts of ISO 19005-3 XmlCraft can meet (embedded fonts, XMP, associated file, no
//!   encryption, an sRGB output intent from the built-in profile or the caller's, no `.notdef` glyph shown) and says it is PDF/A-3b.
//!   Nothing is validated at run time; the output for the fixture set is checked with veraPDF and Mustang by `cargo xtask pdf-oracle`
//!   (passed with veraPDF 1.30.4 and Mustang 2.26.0, 2026-11-18; see the README).

pub mod attach;
pub mod branding;
pub mod font;
pub mod format;
pub mod girocode;
pub mod layout;
pub mod pdf;
pub mod template;

pub use branding::{Branding, Rgb};
use xmlcraft_einvoice::model::{self, Invoice};
use xmlcraft_einvoice::{Standard, Syntax, detect};

pub use template::TemplateError;

/// Which template to use.
#[derive(Clone, Copy, Debug)]
pub enum TemplateSource<'a> {
    De,
    En,
    /// The text of a template.
    Text(&'a str),
}

/// The built-in output intent profile: the compact sRGB v2 profile of saucecontrol/Compact-ICC-Profiles (CC0-1.0).
static SRGB_PROFILE: &[u8] = include_bytes!("../../../assets/icc/sRGB-v2-micro.icc");

pub struct Options<'a> {
    pub template: TemplateSource<'a>,
    /// The time the file is made, in seconds since 1970 (UTC).
    pub time: i64,
    /// An ICC output or display profile for the PDF/A output intent, instead of the built-in sRGB profile.
    pub icc_profile: Option<&'a [u8]>,
    /// The sender's logo, colour, footer text and payment code.
    pub branding: Branding<'a>,
}

/// How the invoice XML is embedded and whether that makes a Factur-X hybrid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacturX {
    /// Whether the file is written as a Factur-X / ZUGFeRD hybrid (CII with a known profile, PDF/A-3 identified). No validator
    /// checks this file at run time.
    pub hybrid: bool,
    /// The Factur-X conformance level (`MINIMUM`, `BASIC WL`, `BASIC`, `EN 16931`, `EXTENDED`, `XRECHNUNG`).
    pub profile: Option<String>,
    /// The name the XML is embedded under.
    pub file_name: String,
    /// The `/AFRelationship`.
    pub relationship: String,
    /// Why it is not a hybrid, when it is not.
    pub reason: Option<String>,
}

#[derive(Debug)]
pub struct Rendered {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub warnings: Vec<String>,
    pub facturx: FacturX,
    /// Whether the file identifies itself as PDF/A-3b (it has an output intent). No validator checks this file at run time.
    pub pdfa: bool,
    /// Why it does not, when it does not.
    pub pdfa_reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RenderError {
    /// The document is no invoice this renders (and why).
    NotAnInvoice(String),
    /// The logo cannot be read (and why).
    Logo(String),
    Template(TemplateError),
    /// The invoice does not fit (too many pages) or the template leaves no room.
    Layout(String),
    /// The ICC profile cannot be an output intent.
    Icc(String),
    Pdf(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::NotAnInvoice(why) | RenderError::Logo(why) => f.write_str(why),
            RenderError::Template(e) => write!(f, "{e}"),
            RenderError::Layout(why) => write!(f, "the invoice cannot be laid out: {why}"),
            RenderError::Icc(why) => write!(f, "the ICC profile cannot be used: {why}"),
            RenderError::Pdf(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for RenderError {}

/// The Factur-X conformance level of a CII invoice, from what its guideline identifier says (Factur-X 1.07.2 §6.3.1).
fn facturx_level(xml: &str) -> Option<&'static str> {
    let d = detect(xml)?;
    if d.syntax != Syntax::Cii {
        return None;
    }
    match d.standard {
        Standard::XRechnung => Some("XRECHNUNG"),
        Standard::En16931 => Some("EN 16931"),
        Standard::FacturX | Standard::Zugferd2 => match d.profile.as_deref()? {
            "minimum" => Some("MINIMUM"),
            "basic WL" => Some("BASIC WL"),
            "basic" => Some("BASIC"),
            "EN 16931" => Some("EN 16931"),
            "extended" => Some("EXTENDED"),
            _ => None,
        },
        _ => None,
    }
}

/// How the XML is embedded: the Factur-X level (if any), the file name, the `/AFRelationship` and why it is no hybrid (Factur-X
/// 1.07.2 §6.2: factur-x.xml, xrechnung.xml for the XRECHNUNG reference profile; the table of §6.2.2: Data for MINIMUM and BASIC WL,
/// whose XML holds less than the page, Alternative for BASIC, EN 16931, EXTENDED and XRECHNUNG, as required in Germany and allowed
/// in France).
pub(crate) fn embedding(xml: &str, invoice: &Invoice) -> (Option<&'static str>, &'static str, &'static str, Option<String>) {
    let level = (invoice.syntax == Syntax::Cii).then(|| facturx_level(xml)).flatten();
    let (file_name, relationship) = match level {
        Some("XRECHNUNG") => ("xrechnung.xml", "Alternative"),
        Some("MINIMUM" | "BASIC WL") => ("factur-x.xml", "Data"),
        Some(_) => ("factur-x.xml", "Alternative"),
        // Not Factur-X: the page was made from the XML, which is its source (ISO 32000-2 §14.13, `Source`).
        None => ("invoice.xml", "Source"),
    };
    let reason = match level {
        Some(_) => None,
        None if invoice.syntax == Syntax::Ubl => {
            Some("Factur-X / ZUGFeRD embeds UN/CEFACT CII only; the UBL invoice is attached as a plain associated file".to_owned())
        }
        None => Some("the CII invoice names no Factur-X profile and no XRechnung or EN 16931 specification".to_owned()),
    };
    (level, file_name, relationship, reason)
}

/// Render the invoice `xml`, whose original bytes `bytes` are embedded unchanged.
pub fn render(xml: &str, bytes: &[u8], options: &Options<'_>) -> Result<Rendered, RenderError> {
    let invoice: Invoice = model::read(xml)
        .ok_or_else(|| RenderError::NotAnInvoice("the document is not a UBL Invoice or CreditNote or a UN/CEFACT CII CrossIndustryInvoice".into()))?;
    let template = template::read(match options.template {
        TemplateSource::De => template::DE,
        TemplateSource::En => template::EN,
        TemplateSource::Text(t) => t,
    })
    .map_err(RenderError::Template)?;
    // The output intent: the caller's profile, else the built-in sRGB one (the page is drawn in DeviceGray, which any RGB intent allows).
    let icc = match options.icc_profile {
        Some(p) => Some((p, pdf::icc_components(p).map_err(RenderError::Icc)?, "Custom", "The ICC profile given to XmlCraft")),
        None => Some((SRGB_PROFILE, 3, "sRGB IEC61966-2.1", "sRGB IEC61966-2.1 (built-in compact v2 profile)")),
    };
    let regular = font::Font::load(font::Face::Regular).map_err(|e| RenderError::Pdf(e.0))?;
    let bold = font::Font::load(font::Face::Bold).map_err(|e| RenderError::Pdf(e.0))?;
    // An output intent that is not RGB cannot carry colour (ISO 19005-3 §6.2.4.3): the logo and the accent are then drawn in gray.
    let color = icc.is_none_or(|(_, components, _, _)| components == 3);
    let mut branding = options.branding;
    let mut logo = branding.logo.map(branding::logo).transpose().map_err(RenderError::Logo)?;
    let mut gray_note = None;
    let template = if color {
        template
    } else {
        if branding.accent.is_some() || template.accent.is_some() {
            gray_note = Some("the ICC profile is not RGB, so the accent colour is not used".to_owned());
        }
        branding.accent = None;
        if let Some(read) = &logo
            && !read.gray
        {
            logo = read.to_gray();
            gray_note = Some(match &logo {
                Some(_) => "the ICC profile is not RGB, so the logo and the titles are gray".to_owned(),
                None => "the ICC profile is not RGB, so the colour JPEG logo is left out; use a PNG".to_owned(),
            });
        }
        template::Template { accent: None, ..template }
    };
    let mut laid = layout::lay_out(&template, &invoice, &regular, &bold, &branding, logo.as_ref()).map_err(RenderError::Layout)?;
    laid.warnings.extend(gray_note);

    let (level, file_name, relationship, reason) = embedding(xml, &invoice);
    let number = invoice.number.as_ref().map(|n| n.text.as_str()).unwrap_or_default();
    let title = match template.lang {
        template::Lang::De => format!("Rechnung {number}"),
        template::Lang::En => format!("Invoice {number}"),
    };
    let id_hex = xmlcraft_pdf::md5_hex(&[bytes, title.as_bytes(), &options.time.to_be_bytes()].concat());
    let mut id = [0u8; 16];
    for (i, slot) in id.iter_mut().enumerate() {
        *slot = id_hex.get(i * 2..i * 2 + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
    }
    let meta = pdf::Meta {
        title: &title,
        lang: match template.lang {
            template::Lang::De => "de",
            template::Lang::En => "en",
        },
        time: options.time,
        facturx: level.map(|l| pdf::FacturXMeta { level: l, file_name }),
        icc,
        pdfa: icc.map(|_| 'B'),
        id,
        about: None,
    };
    let description = if level.is_some() { "Factur-X invoice" } else { "The invoice as XML" };
    let attachment = pdf::Attachment { name: file_name, data: bytes, relationship, description };
    let out = pdf::write(&laid, &attachment, &meta, logo.as_ref()).map_err(RenderError::Pdf)?;
    Ok(Rendered {
        bytes: out,
        pages: laid.pages.len(),
        warnings: laid.warnings,
        facturx: FacturX {
            hybrid: level.is_some(),
            profile: level.map(str::to_owned),
            file_name: file_name.to_owned(),
            relationship: relationship.to_owned(),
            reason,
        },
        pdfa: true,
        pdfa_reason: None,
    })
}
