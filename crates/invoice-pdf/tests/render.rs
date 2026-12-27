//! The invoice PDF, read back by XmlCraft's own PDF reader: the embedded XML is byte for byte the source, named and related as
//! Factur-X says, the XMP carries the Factur-X fields, and the pages show the invoice; a long invoice flows over pages with its header.

use xmlcraft_invoice_pdf::layout::{Item, lay_out};
use xmlcraft_invoice_pdf::{Branding, Options, RenderError, Rgb, TemplateSource, branding, font, girocode, render, template};
use xmlcraft_pdf::{Object, Pdf};

const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");
const UBL: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-ubl.xml");
/// 2026-11-12 00:00:00 UTC.
const TIME: i64 = 1_794_441_600;

fn options(template: TemplateSource<'_>) -> Options<'_> {
    Options { template, time: TIME, icc_profile: None, branding: Default::default() }
}

/// The catalog's `/Metadata` as text, and the decoded content streams of the pages.
fn metadata_and_pages(pdf: &Pdf) -> (String, Vec<Vec<u8>>) {
    let root = pdf.resolve(pdf.trailer().get("Root").expect("a root"));
    let catalog = root.as_dict().expect("a catalog").clone();
    let meta = match pdf.resolve(catalog.get("Metadata").expect("metadata")) {
        Object::Stream(s) => String::from_utf8(pdf.stream_data(&s).expect("decoded")).expect("UTF-8"),
        other => panic!("{other:?}"),
    };
    let pages = pdf.resolve(catalog.get("Pages").expect("pages"));
    let kids = pages.as_dict().and_then(|d| d.get("Kids")).and_then(Object::as_array).expect("kids").to_vec();
    let contents = kids
        .iter()
        .map(|k| {
            let page = pdf.resolve(k);
            match pdf.resolve(page.as_dict().and_then(|d| d.get("Contents")).expect("contents")) {
                Object::Stream(s) => pdf.stream_data(&s).expect("decoded"),
                other => panic!("{other:?}"),
            }
        })
        .collect();
    (meta, contents)
}

/// Whether the content stream draws `text` in the regular face (its glyph ids, as the writer writes them).
fn draws(content: &[u8], text: &str, face: font::Face) -> bool {
    let f = font::Font::load(face).expect("font");
    let hex: String = f.glyph_bytes(text).iter().map(|b| format!("{b:02X}")).collect();
    String::from_utf8_lossy(content).contains(&hex)
}

#[test]
fn a_cii_xrechnung_becomes_a_pdf_with_its_xml_embedded_byte_for_byte() {
    let out = render(CII, CII.as_bytes(), &options(TemplateSource::De)).expect("renders");
    assert_eq!(out.pages, 1);
    assert_eq!(out.facturx.profile.as_deref(), Some("XRECHNUNG"));
    assert_eq!((out.facturx.file_name.as_str(), out.facturx.relationship.as_str()), ("xrechnung.xml", "Alternative"));
    assert!(out.pdfa && out.facturx.hybrid && out.facturx.reason.is_none(), "the built-in sRGB profile is the output intent");
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let pdf = Pdf::open(out.bytes.clone()).expect("XmlCraft reads it");
    assert!(!pdf.recovered(), "the cross-reference is right");
    let files = pdf.embedded_files();
    assert_eq!(files.len(), 1, "{files:?}");
    let file = &files[0];
    assert_eq!((file.name.as_str(), file.relationship.as_deref(), file.mime.as_deref()), ("xrechnung.xml", Some("Alternative"), Some("text/xml")));
    assert_eq!(pdf.embedded_data(file).expect("data"), CII.as_bytes(), "byte for byte");
    assert_eq!(file.size, Some(CII.len() as u64));
    let (meta, pages) = metadata_and_pages(&pdf);
    for needle in [
        "<fx:DocumentType>INVOICE</fx:DocumentType>",
        "<fx:DocumentFileName>xrechnung.xml</fx:DocumentFileName>",
        "<fx:Version>1.0</fx:Version>",
        "<fx:ConformanceLevel>XRECHNUNG</fx:ConformanceLevel>",
        "urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#",
        "<pdfaSchema:prefix>fx</pdfaSchema:prefix>",
        "Rechnung RE-2026-0001",
    ] {
        assert!(meta.contains(needle), "{needle} in {meta}");
    }
    assert!(
        meta.contains("<pdfaid:part>3</pdfaid:part>") && meta.contains("<pdfaid:conformance>B</pdfaid:conformance>"),
        "PDF/A-3b is identified: {meta}"
    );
    let root = pdf.resolve(pdf.trailer().get("Root").expect("a root"));
    let intents = root.as_dict().and_then(|d| d.get("OutputIntents")).and_then(Object::as_array).expect("an output intent").to_vec();
    let intent = pdf.resolve(&intents[0]);
    let intent = intent.as_dict().expect("a dictionary");
    assert_eq!(
        intent.get("OutputConditionIdentifier").and_then(Object::as_string).map(<[u8]>::to_vec),
        Some(b"sRGB IEC61966-2.1".to_vec()),
        "the built-in profile"
    );
    match pdf.resolve(intent.get("DestOutputProfile").expect("a profile")) {
        Object::Stream(s) => assert!(pdf.stream_data(&s).expect("decoded").starts_with(&[0, 0, 1, 200]), "the 456-byte sRGB profile"),
        other => panic!("{other:?}"),
    }
    assert!(draws(&pages[0], "RE-2026-0001", font::Face::Regular), "the invoice number is on the page");
    assert!(draws(&pages[0], "Beispiel Amt", font::Face::Regular), "the buyer is on the page");
    assert!(draws(&pages[0], "119,00 EUR", font::Face::Bold), "the amount due, in bold");
    assert!(draws(&pages[0], "01.11.2026", font::Face::Regular), "the issue date in German form");
    assert!(draws(&pages[0], "Seite 1 von 1", font::Face::Regular), "the footer");
}

#[test]
fn with_an_output_profile_the_file_says_it_is_pdf_a_3b() {
    // A synthetic gray display profile header: enough for the output intent's checks (the profile is not verified further).
    let mut icc = vec![0u8; 132];
    icc[0..4].copy_from_slice(&132u32.to_be_bytes());
    icc[8] = 2;
    icc[12..16].copy_from_slice(b"mntr");
    icc[16..20].copy_from_slice(b"GRAY");
    icc[36..40].copy_from_slice(b"acsp");
    let out = render(CII, CII.as_bytes(), &Options { icc_profile: Some(&icc), ..options(TemplateSource::En) }).expect("renders");
    assert!(out.pdfa && out.facturx.hybrid && out.facturx.reason.is_none());
    let pdf = Pdf::open(out.bytes).expect("reads");
    let (meta, pages) = metadata_and_pages(&pdf);
    assert!(meta.contains("<pdfaid:part>3</pdfaid:part>") && meta.contains("<pdfaid:conformance>B</pdfaid:conformance>"), "{meta}");
    assert!(draws(&pages[0], "Invoice RE-2026-0001", font::Face::Bold), "the English title");
    let root = pdf.resolve(pdf.trailer().get("Root").expect("root"));
    assert!(root.as_dict().and_then(|d| d.get("OutputIntents")).is_some());
    // A scanner profile is no output intent.
    icc[12..16].copy_from_slice(b"scnr");
    let e = render(CII, CII.as_bytes(), &Options { icc_profile: Some(&icc), ..options(TemplateSource::En) }).expect_err("refused");
    assert!(matches!(&e, RenderError::Icc(why) if why.contains("scnr")), "{e:?}");
}

#[test]
fn a_ubl_invoice_is_attached_as_a_plain_associated_file() {
    let out = render(UBL, UBL.as_bytes(), &options(TemplateSource::En)).expect("renders");
    assert_eq!((out.facturx.profile, out.facturx.hybrid), (None, false));
    assert!(out.facturx.reason.as_deref().is_some_and(|r| r.contains("CII only")));
    let pdf = Pdf::open(out.bytes).expect("reads");
    let files = pdf.embedded_files();
    assert_eq!(files.len(), 1);
    assert_eq!((files[0].name.as_str(), files[0].relationship.as_deref()), ("invoice.xml", Some("Source")));
    assert_eq!(pdf.embedded_data(&files[0]).expect("data"), UBL.as_bytes());
    let (meta, _) = metadata_and_pages(&pdf);
    assert!(!meta.contains("fx:"), "no Factur-X metadata for UBL");
}

#[test]
fn the_same_input_gives_the_same_file() {
    let a = render(CII, CII.as_bytes(), &options(TemplateSource::De)).expect("renders");
    let b = render(CII, CII.as_bytes(), &options(TemplateSource::De)).expect("renders");
    assert_eq!(a.bytes, b.bytes);
}

/// The CII fixture with `n` lines.
fn long_invoice(n: usize) -> String {
    let start = CII.find("<ram:IncludedSupplyChainTradeLineItem>").expect("a line");
    let end = CII.find("</ram:IncludedSupplyChainTradeLineItem>").expect("its end") + "</ram:IncludedSupplyChainTradeLineItem>".len();
    let line = &CII[start..end];
    let lines: String = (1..=n).map(|i| line.replace("<ram:LineID>1</ram:LineID>", &format!("<ram:LineID>{i}</ram:LineID>"))).collect();
    format!("{}{lines}{}", &CII[..start], &CII[end..])
}

#[test]
fn three_hundred_lines_flow_over_pages_with_the_table_header_and_the_page_header_on_each() {
    let xml = long_invoice(300);
    let invoice = xmlcraft_einvoice::model::read(&xml).expect("an invoice");
    assert_eq!(invoice.lines.len(), 300);
    let t = template::read(template::DE).expect("the template");
    let regular = font::Font::load(font::Face::Regular).expect("font");
    let bold = font::Font::load(font::Face::Bold).expect("font");
    let laid = lay_out(&t, &invoice, &regular, &bold, &Branding::default(), None).expect("laid out");
    assert_eq!(laid.pages.len(), 8, "a stable page count");
    let texts = |page: &xmlcraft_invoice_pdf::layout::Page| -> Vec<String> {
        page.items.iter().filter_map(|i| if let Item::Text { text, .. } = i { Some(text.clone()) } else { None }).collect()
    };
    for (i, page) in laid.pages.iter().enumerate() {
        let t = texts(page);
        assert!(t.contains(&"Beispiel Lieferant GmbH".to_owned()), "the header on page {}", i + 1);
        assert!(t.contains(&format!("Seite {} von 8", i + 1)), "the footer on page {}: {t:?}", i + 1);
        if i < 7 {
            assert!(t.contains(&"Bezeichnung".to_owned()), "the table header on page {}", i + 1);
        }
        // Nothing is drawn below the footer's top or over the page edge.
        for item in &page.items {
            if let Item::Text { y, x, .. } = item {
                assert!(*y > 0.0 && *y < laid.size.1 && *x >= 0.0 && *x < laid.size.0, "{item:?}");
            }
        }
    }
    // Every line is drawn once.
    let all: Vec<String> = laid.pages.iter().flat_map(texts).collect();
    for n in [1, 150, 300] {
        assert_eq!(all.iter().filter(|t| **t == n.to_string()).count(), 1, "line {n}");
    }
    let out = render(&xml, xml.as_bytes(), &options(TemplateSource::De)).expect("renders");
    assert_eq!(out.pages, 8);
    let pdf = Pdf::open(out.bytes).expect("reads");
    assert_eq!(metadata_and_pages(&pdf).1.len(), 8);
}

#[test]
fn unknown_placeholders_are_warnings_and_template_errors_are_located() {
    let t = r#"<invoice-template version="1"><body><block>{number} {seller.nmae}</block><block if="buyer.foo">x</block><block>{page}</block></body></invoice-template>"#;
    let out = render(CII, CII.as_bytes(), &options(TemplateSource::Text(t))).expect("renders");
    let w = out.warnings.join("\n");
    assert!(w.contains("{seller.nmae} names nothing"), "{w}");
    assert!(w.contains("if=\"buyer.foo\""), "{w}");
    assert!(w.contains("header and the footer only"), "{w}");
    let e = render(CII, CII.as_bytes(), &options(TemplateSource::Text("<invoice-template version=\"1\">\n<body><x/></body></invoice-template>")))
        .expect_err("refused");
    assert!(matches!(&e, RenderError::Template(t) if t.line == 2), "{e:?}");
    assert!(matches!(render("<a/>", b"<a/>", &options(TemplateSource::De)), Err(RenderError::NotAnInvoice(_))));
}

#[test]
fn characters_the_face_lacks_are_reported_not_dropped() {
    let xml = CII.replace("<ram:Name>Beratung</ram:Name>", "<ram:Name>Beratung 漢字</ram:Name>");
    let out = render(&xml, xml.as_bytes(), &options(TemplateSource::De)).expect("renders");
    assert!(out.warnings.iter().any(|w| w.contains("U+6F22")), "{:?}", out.warnings);
}

/// The glyph strings the content stream shows (the `<…>` operands of `Tj` and `TJ`; the `/ActualText` of a marked span is not one).
fn shown_glyph_strings(content: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(content);
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with("/Span")) {
        let mut rest = line;
        while let Some(open) = rest.find('<') {
            let Some(close) = rest[open..].find('>') else { break };
            out.push(rest[open + 1..open + close].to_owned());
            rest = &rest[open + close + 1..];
        }
    }
    out
}

/// veraPDF 1.30.4 (PDF/A-3b, rule 6.2.11.8) failed a page that drew a character Inter lacks as `.notdef`: the page now leaves its
/// room with a `TJ` adjustment, draws an outlined box there, and keeps the text in `/ActualText`.
#[test]
fn a_character_the_face_lacks_is_never_shown_as_notdef() {
    let xml = CII.replace("<ram:Name>Beratung</ram:Name>", "<ram:Name>Beratung 漢字 😀</ram:Name>");
    let out = render(&xml, xml.as_bytes(), &options(TemplateSource::De)).expect("renders");
    let pdf = Pdf::open(out.bytes).expect("XmlCraft reads it");
    let (_, pages) = metadata_and_pages(&pdf);
    let content = pages.concat();
    let strings = shown_glyph_strings(&content);
    assert!(!strings.is_empty());
    for s in &strings {
        assert_eq!(s.len() % 4, 0, "two bytes a glyph: {s}");
        let codes: Vec<&str> = (0..s.len() / 4).map(|i| &s[i * 4..i * 4 + 4]).collect();
        assert!(!codes.contains(&"0000"), "a text-showing operator shows glyph 0: <{s}>");
    }
    let text = String::from_utf8_lossy(&content);
    // "Beratung 漢字 😀": the text is kept whole (UTF-16BE, the emoji as a surrogate pair) and the gaps are boxed.
    assert!(text.contains("/ActualText <FEFF004200650072006100740075006E006700206F225B570020D83DDE00>"), "{text}");
    assert!(text.contains("] TJ ET") && text.contains(" re "), "{text}");
}

mod properties {
    use super::*;
    use proptest::prelude::*;

    fn escape(s: &str) -> String {
        s.replace('&', "&amp;").replace('<', "&lt;")
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

        /// Arbitrary (bounded) values and line counts never panic the layout or the writer.
        #[test]
        fn any_invoice_is_laid_out_and_written(
            name in "\\PC{0,300}",
            amount in "[-0-9.,a-z ]{0,30}",
            date in "[0-9a-z-]{0,12}",
            lines in 0usize..40,
            words in proptest::collection::vec("\\PC{0,40}", 0..30),
        ) {
            let xml = long_invoice(lines)
                .replace("Beratung", &escape(&name))
                .replace("<ram:DuePayableAmount>119.00", &format!("<ram:DuePayableAmount>{}", escape(&amount)))
                .replace(">20261101<", &format!(">{}<", escape(&date)))
                .replace("Zahlbar innerhalb von 30 Tagen.", &escape(&words.join(" ")));
            for template in [TemplateSource::De, TemplateSource::En] {
                let out = render(&xml, xml.as_bytes(), &options(template));
                prop_assert!(out.is_ok(), "{:?}", out.err());
            }
        }
    }
}

/// Writes the German rendering of the CII fixture where `XMLCRAFT_INVOICE_PDF_SAMPLE` says (to look at it); nothing otherwise.
#[test]
fn a_sample_is_written_when_asked() {
    let Ok(path) = std::env::var("XMLCRAFT_INVOICE_PDF_SAMPLE") else { return };
    let out = render(CII, CII.as_bytes(), &options(TemplateSource::De)).expect("renders");
    std::fs::write(path, out.bytes).expect("written");
}

/// A PNG of `width`×`height` red pixels, the left column see-through.
fn logo_png(width: u32, height: u32) -> Vec<u8> {
    let mut data = Vec::new();
    for _ in 0..height {
        for x in 0..width {
            data.extend_from_slice(&[200, 0, 0, if x == 0 { 0 } else { 255 }]);
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(&data).expect("data");
    writer.finish().expect("done");
    out
}

fn lay(template_text: &str, branding: &Branding<'_>, logo: Option<&branding::Logo>) -> xmlcraft_invoice_pdf::layout::Laid {
    let invoice = xmlcraft_einvoice::model::read(CII).expect("an invoice");
    let t = template::read(template_text).expect("a template");
    let regular = font::Font::load(font::Face::Regular).expect("font");
    let bold = font::Font::load(font::Face::Bold).expect("font");
    lay_out(&t, &invoice, &regular, &bold, branding, logo).expect("laid out")
}

fn place_of(laid: &xmlcraft_invoice_pdf::layout::Laid, wanted: &str) -> (f64, f64) {
    laid.pages[0]
        .items
        .iter()
        .find_map(|i| match i {
            Item::Text { x, y, text, .. } if text == wanted => Some((*x, *y)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("{wanted} is not drawn"))
}

#[test]
fn a_logo_an_accent_a_footer_and_a_payment_code_are_added_without_moving_the_address() {
    let png = logo_png(60, 20);
    let logo = branding::logo(&png).expect("a logo");
    let plain = lay(template::DE, &Branding::default(), None);
    let branding = Branding {
        logo: Some(&png),
        accent: Some(Rgb(0x1a, 0x5f, 0xb4)),
        footer: "Geschäftsführung: Erika Muster\nAmtsgericht Berlin HRB 0",
        payment_code: true,
    };
    let own = lay(template::DE, &branding, Some(&logo));
    assert!(own.warnings.is_empty(), "{:?}", own.warnings);
    // The recipient stays in the window of the envelope.
    let buyer = "Beispiel Amt";
    assert_eq!(place_of(&own, buyer), place_of(&plain, buyer));
    let boxes: Vec<(f64, f64, f64, f64)> = own.pages[0]
        .items
        .iter()
        .filter_map(|i| if let Item::Box { x, y, width, height } = i { Some((*x, *y, *width, *height)) } else { None })
        .collect();
    assert!(!boxes.is_empty(), "the code");
    assert!(own.pages[0].items.iter().any(|i| matches!(i, Item::Logo { height, width, .. } if (width / height - 3.0).abs() < 0.01)));
    assert!(plain.pages[0].items.iter().all(|i| !matches!(i, Item::Box { .. } | Item::Logo { .. })));
    // The footer is the sender's lines above the template's, inside the page.
    let (_, register) = place_of(&own, "Amtsgericht Berlin HRB 0");
    let (_, number) = place_of(&own, "Seite 1 von 1");
    assert!(register < number && number < 297.0 * 72.0 / 25.4);
    // The boxes are the modules of the code of this invoice, row by row, inside a quiet zone.
    let invoice = xmlcraft_einvoice::model::read(CII).expect("an invoice");
    let code = girocode::encode(&girocode::payload(&invoice).expect("payable")).expect("a code");
    let module = boxes.iter().map(|b| b.3).fold(f64::MAX, f64::min);
    let left = boxes.iter().map(|b| b.0).fold(f64::MAX, f64::min);
    let top = boxes.iter().map(|b| b.1).fold(f64::MAX, f64::min);
    let mut drawn = vec![false; code.size * code.size];
    for (x, y, width, _) in &boxes {
        let (column, row) = (((x - left) / module).round() as usize, ((y - top) / module).round() as usize);
        for i in 0..(width / module).round() as usize {
            drawn[row * code.size + column + i] = true;
        }
    }
    assert_eq!(drawn, code.dark);
}

#[test]
fn the_branded_pdf_holds_the_logo_and_stays_pdf_a() {
    let png = logo_png(60, 20);
    let branding = Branding { logo: Some(&png), accent: Some(Rgb(0x1a, 0x5f, 0xb4)), footer: "", payment_code: true };
    let out = render(CII, CII.as_bytes(), &Options { branding, ..options(TemplateSource::De) }).expect("renders");
    assert!(out.pdfa && out.warnings.is_empty(), "{:?}", out.warnings);
    let pdf = Pdf::open(out.bytes.clone()).expect("XmlCraft reads it");
    let (_, pages) = metadata_and_pages(&pdf);
    let first = String::from_utf8_lossy(&pages[0]);
    assert!(first.contains("/Im1 Do") && first.contains(" re f"), "the logo and the code");
    assert!(first.contains(" rg /F2 ") && first.contains(" RG "), "the accent fills headings and strokes rules");
    let root = pdf.resolve(pdf.trailer().get("Root").expect("a root"));
    let tree = pdf.resolve(root.as_dict().and_then(|d| d.get("Pages")).expect("pages"));
    let page = pdf.resolve(&tree.as_dict().and_then(|d| d.get("Kids")).and_then(Object::as_array).expect("kids")[0]);
    let page = page.as_dict().expect("a page");
    assert!(page.get("Group").is_some(), "a soft mask needs the page's transparency group");
    let resources = pdf.resolve(page.get("Resources").expect("resources"));
    let images = pdf.resolve(resources.as_dict().and_then(|d| d.get("XObject")).expect("XObject"));
    let image = match pdf.resolve(images.as_dict().and_then(|d| d.get("Im1")).expect("Im1")) {
        Object::Stream(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(pdf.stream_data(&image).expect("decoded").len(), 60 * 20 * 3);
}

#[test]
fn a_gray_output_intent_gets_no_colour() {
    let mut icc = vec![0u8; 128];
    icc[..4].copy_from_slice(&128u32.to_be_bytes());
    icc[8] = 2;
    icc[12..16].copy_from_slice(b"mntr");
    icc[16..20].copy_from_slice(b"GRAY");
    icc[36..40].copy_from_slice(b"acsp");
    let png = logo_png(6, 2);
    let branding = Branding { logo: Some(&png), accent: Some(Rgb(255, 0, 0)), ..Branding::default() };
    let out = render(CII, CII.as_bytes(), &Options { icc_profile: Some(&icc), branding, ..options(TemplateSource::En) }).expect("renders");
    let pdf = Pdf::open(out.bytes.clone()).expect("XmlCraft reads it");
    let (_, pages) = metadata_and_pages(&pdf);
    let first = String::from_utf8_lossy(&pages[0]);
    assert!(!first.contains(" rg ") && !first.contains(" RG "), "{first}");
    assert!(!String::from_utf8_lossy(&out.bytes).contains("/DeviceRGB"));
    assert!(out.warnings.iter().any(|w| w.contains("gray")), "{:?}", out.warnings);
}

#[test]
fn what_cannot_be_shown_is_said() {
    let bad = Branding { logo: Some(b"GIF89a"), ..Branding::default() };
    let e = render(CII, CII.as_bytes(), &Options { branding: bad, ..options(TemplateSource::De) }).expect_err("refused");
    assert!(matches!(&e, RenderError::Logo(why) if why.contains("PNG or JPEG")), "{e}");
    // A template of one's own without the blocks.
    let bare = r#"<invoice-template version="1"><body><block>{number}</block></body></invoice-template>"#;
    let png = logo_png(6, 2);
    let logo = branding::logo(&png).expect("a logo");
    let laid = lay(bare, &Branding { logo: Some(&png), payment_code: true, ..Branding::default() }, Some(&logo));
    assert!(
        laid.warnings.iter().any(|w| w.contains("<logo/>")) && laid.warnings.iter().any(|w| w.contains("<payment-code/>")),
        "{:?}",
        laid.warnings
    );
    // An invoice that is not paid by credit transfer gets no code, and says why.
    let debit = CII.replacen("<ram:TypeCode>58<", "<ram:TypeCode>59<", 1);
    let branding = Branding { payment_code: true, ..Branding::default() };
    let out = render(&debit, debit.as_bytes(), &Options { branding, ..options(TemplateSource::De) }).expect("renders");
    assert!(out.warnings.iter().any(|w| w.starts_with("no payment code: ")), "{:?}", out.warnings);
    // Sizes and colours of a template are checked with their place.
    for (bad, why) in [
        (r#"<invoice-template version="1" accent="blue"><body/></invoice-template>"#, "colour"),
        (r#"<invoice-template version="1"><body><payment-code size="5mm"/></body></invoice-template>"#, "length"),
        (r#"<invoice-template version="1"><body><logo height="1m"/></body></invoice-template>"#, "length"),
        (r#"<invoice-template version="1"><body><logo>text</logo></body></invoice-template>"#, "text"),
    ] {
        let e = template::read(bad).expect_err(bad);
        assert!(e.message.contains(why), "{bad}: {e}");
    }
}
