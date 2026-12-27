//! Adding the invoice XML to a PDF someone already has: the original bytes stay, the XML is embedded and found, the metadata says
//! what the file is, and what cannot be done is refused or said.

use std::sync::Arc;

use craft_pdf::cos::{Dict, Document, Object, PdfString, SaveOptions, Stream, write_full};
use xmlcraft_invoice_pdf::attach::{MAX_PDF_BYTES, attach};
use xmlcraft_pdf::{Object as Read, Pdf};

const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");
/// 2026-12-27 00:00:00 UTC.
const TIME: i64 = 1_798_329_600;

fn dict(pairs: &[(&str, Object)]) -> Dict {
    let mut d = Dict::new();
    for (k, v) in pairs {
        d.set(k.as_bytes().to_vec(), v.clone());
    }
    d
}

fn literal(s: &str) -> Object {
    Object::String(PdfString::literal(s.as_bytes().to_vec()))
}

/// A one-page PDF as some other program might write it; `xmp` is its metadata and `extra` goes into the catalog.
fn original(xmp: Option<&str>, extra: &[(&str, Object)]) -> Vec<u8> {
    let mut doc = Document::new_empty();
    doc.set_version("1.6");
    let pages = doc.add(Object::Null);
    let content = doc.add(Object::Stream(Stream::flate(Dict::new(), b"0 0 m 10 10 l S")));
    let page = doc.add(Object::Dict(dict(&[
        ("Type", Object::name("Page")),
        ("Parent", Object::Ref(pages)),
        ("MediaBox", Object::Array(vec![Object::Int(0), Object::Int(0), Object::Int(595), Object::Int(842)])),
        ("Contents", Object::Ref(content)),
    ])));
    doc.set(
        pages,
        Object::Dict(dict(&[("Type", Object::name("Pages")), ("Kids", Object::Array(vec![Object::Ref(page)])), ("Count", Object::Int(1))])),
    );
    let mut catalog = dict(&[("Type", Object::name("Catalog")), ("Pages", Object::Ref(pages))]);
    if let Some(xmp) = xmp {
        let metadata = doc.add(Object::Stream(Stream::from_raw(
            dict(&[("Type", Object::name("Metadata")), ("Subtype", Object::name("XML"))]),
            xmp.as_bytes().to_vec(),
        )));
        catalog.set(b"Metadata".to_vec(), Object::Ref(metadata));
    }
    for (k, v) in extra {
        catalog.set(k.as_bytes().to_vec(), v.clone());
    }
    let root = doc.add(Object::Dict(catalog));
    let info = doc.add(Object::Dict(dict(&[
        ("Title", literal("Rechnung aus dem Büro")),
        ("Author", literal("Erika Muster")),
        ("Creator", literal("Text & Co")),
        ("CreationDate", literal("D:20261101093000+01'00'")),
    ])));
    doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(root));
    doc.trailer_mut().set(b"Info".to_vec(), Object::Ref(info));
    write_full(&doc, &SaveOptions::default()).expect("writes")
}

fn pdfa_xmp(part: u8, level: &str) -> String {
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/" pdfaid:part="{part}" pdfaid:conformance="{level}"/></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#
    )
}

fn catalog_of(pdf: &Pdf) -> Vec<(String, Read)> {
    let root = pdf.resolve(pdf.trailer().get("Root").expect("a root"));
    let catalog = root.as_dict().expect("a catalog");
    ["Metadata", "Names", "AF", "Version", "Pages"].iter().filter_map(|k| catalog.get(k).map(|v| ((*k).to_owned(), pdf.resolve(v)))).collect()
}

fn metadata_of(pdf: &Pdf) -> String {
    match catalog_of(pdf).into_iter().find(|(k, _)| k == "Metadata") {
        Some((_, Read::Stream(s))) => String::from_utf8(pdf.stream_data(&s).expect("decoded")).expect("UTF-8"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pdf_a_original_becomes_a_hybrid_and_keeps_every_byte_it_had() {
    let before = original(Some(&pdfa_xmp(2, "U")), &[]);
    let out = attach(&before, CII, CII.as_bytes(), TIME).expect("attaches");
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    assert!(out.pdfa && out.pdfa_reason.is_none() && out.facturx.hybrid);
    assert_eq!((out.facturx.file_name.as_str(), out.facturx.relationship.as_str()), ("xrechnung.xml", "Alternative"));
    assert!(out.bytes.starts_with(&before), "an incremental update");
    let pdf = Pdf::open(out.bytes.clone()).expect("reads");
    assert!(!pdf.recovered(), "the appended cross-reference is right");
    let files = pdf.embedded_files();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        (files[0].name.as_str(), files[0].relationship.as_deref(), files[0].mime.as_deref()),
        ("xrechnung.xml", Some("Alternative"), Some("text/xml"))
    );
    assert_eq!(pdf.embedded_data(&files[0]).expect("data"), CII.as_bytes());
    let xmp = metadata_of(&pdf);
    for part in [
        "<pdfaid:part>3</pdfaid:part>",
        "<pdfaid:conformance>U</pdfaid:conformance>",
        "<fx:DocumentFileName>xrechnung.xml</fx:DocumentFileName>",
        "<fx:ConformanceLevel>XRECHNUNG</fx:ConformanceLevel>",
        "Rechnung aus dem",
        "Erika Muster",
        "<xmp:CreatorTool>Text &amp; Co</xmp:CreatorTool>",
        "<xmp:CreateDate>2026-11-01T09:30:00+01:00</xmp:CreateDate>",
    ] {
        assert!(xmp.contains(part), "{part} in {xmp}");
    }
    assert!(!xmp.contains("pdfaid:part=\"2\""));
    let catalog = catalog_of(&pdf);
    assert!(catalog.iter().any(|(k, _)| k == "AF") && catalog.iter().any(|(k, v)| k == "Version" && format!("{v:?}").contains("1.7")), "{catalog:?}");
    // A second invoice is not added.
    let again = attach(&out.bytes, CII, CII.as_bytes(), TIME).expect_err("refused");
    assert!(again.to_string().contains("already carries an invoice"), "{again}");
}

#[test]
fn a_plain_original_gets_the_xml_and_is_said_not_to_be_pdf_a() {
    for (xmp, why) in [(None, "does not say it is PDF/A"), (Some(pdfa_xmp(1, "B")), "PDF/A-1")] {
        let out = attach(&original(xmp.as_deref(), &[]), CII, CII.as_bytes(), TIME).expect("attaches");
        assert!(!out.pdfa && !out.facturx.hybrid && out.pdfa_reason.as_deref().is_some_and(|r| r.contains(why)), "{:?}", out.pdfa_reason);
        assert!(out.warnings.iter().any(|w| w.contains("PDF/A-3")), "{:?}", out.warnings);
        let pdf = Pdf::open(out.bytes).expect("reads");
        assert_eq!(pdf.embedded_files().len(), 1);
        assert!(!metadata_of(&pdf).contains("pdfaid:part>"));
    }
    let own = pdfa_xmp(3, "B").replace("<rdf:Description ", "<rdf:Description xmlns:acme=\"urn:acme\" acme:order=\"7\" ");
    let out = attach(&original(Some(&own), &[]), CII, CII.as_bytes(), TIME).expect("attaches");
    assert!(out.warnings.iter().any(|w| w.contains("acme")), "{:?}", out.warnings);
}

#[test]
fn other_attachments_stay_and_what_cannot_be_done_is_refused() {
    // Another attached file, in a tree with a kid node.
    let mut doc = Document::open(Arc::new(original(None, &[]))).expect("opens");
    let data = doc.add(Object::Stream(Stream::flate(dict(&[("Type", Object::name("EmbeddedFile"))]), b"Tag;Stunden")));
    let spec = doc.add(Object::Dict(dict(&[
        ("Type", Object::name("Filespec")),
        ("F", literal("zeiten.csv")),
        ("EF", Object::Dict(dict(&[("F", Object::Ref(data))]))),
    ])));
    let kid = Object::Dict(dict(&[("Names", Object::Array(vec![literal("zeiten.csv"), Object::Ref(spec)]))]));
    let names = Object::Dict(dict(&[("EmbeddedFiles", Object::Dict(dict(&[("Kids", Object::Array(vec![kid]))])))]));
    let root = doc.root().expect("root");
    let mut catalog = doc.dict(&doc.get(root)).expect("catalog");
    catalog.set(b"Names".to_vec(), names);
    doc.set(root, Object::Dict(catalog));
    let with_file = write_full(&doc, &SaveOptions::default()).expect("writes");
    let out = attach(&with_file, CII, CII.as_bytes(), TIME).expect("attaches");
    let pdf = Pdf::open(out.bytes).expect("reads");
    let names: Vec<String> = pdf.embedded_files().into_iter().map(|f| f.name).collect();
    assert_eq!(names, ["xrechnung.xml", "zeiten.csv"], "sorted, and the other one stays");

    let signature = Object::Dict(dict(&[("SigFlags", Object::Int(3))]));
    let signed = attach(&original(None, &[("AcroForm", signature)]), CII, CII.as_bytes(), TIME).expect_err("signed");
    assert!(signed.to_string().contains("signed"), "{signed}");
    let zugferd = Object::Dict(dict(&[("Type", Object::name("Filespec")), ("UF", literal("ZUGFeRD-invoice.xml"))]));
    let held = attach(&original(None, &[("AF", Object::Array(vec![zugferd]))]), CII, CII.as_bytes(), TIME).expect_err("held");
    assert!(held.to_string().contains("ZUGFeRD-invoice.xml"), "{held}");
    for bad in [&b""[..], b"not a PDF", b"%PDF-1.7\n"] {
        assert!(attach(bad, CII, CII.as_bytes(), TIME).is_err());
    }
    assert!(attach(&vec![0; MAX_PDF_BYTES + 1], CII, CII.as_bytes(), TIME).expect_err("large").to_string().contains("MiB"));
    assert!(attach(&original(None, &[]), "<a/>", b"<a/>", TIME).is_err(), "no invoice");
}

#[test]
fn a_broken_original_never_panics() {
    let good = original(Some(&pdfa_xmp(2, "B")), &[]);
    for cut in (0..good.len()).step_by(7) {
        let _ = attach(good.get(..cut).unwrap_or_default(), CII, CII.as_bytes(), TIME);
    }
    for at in (0..good.len()).step_by(11) {
        let mut bent = good.clone();
        bent[at] ^= 0x55;
        let _ = attach(&bent, CII, CII.as_bytes(), TIME);
    }
    // A name tree that refers to itself.
    let mut doc = Document::open(Arc::new(original(None, &[]))).expect("opens");
    let node = doc.add(Object::Null);
    doc.set(node, Object::Dict(dict(&[("Kids", Object::Array(vec![Object::Ref(node)]))])));
    let root = doc.root().expect("root");
    let mut catalog = doc.dict(&doc.get(root)).expect("catalog");
    catalog.set(b"Names".to_vec(), Object::Dict(dict(&[("EmbeddedFiles", Object::Ref(node))])));
    doc.set(root, Object::Dict(catalog));
    let looped = write_full(&doc, &SaveOptions::default()).expect("writes");
    let e = attach(&looped, CII, CII.as_bytes(), TIME).expect_err("refused");
    assert!(e.to_string().contains("loops"), "{e}");
}

#[test]
fn a_damaged_original_is_repaired_and_said_to_be() {
    let sound = original(Some(&pdfa_xmp(3, "B")), &[]);
    assert!(!attach(&sound, CII, CII.as_bytes(), TIME).expect("attaches").repaired);
    // Without the start of its header nothing is where the file says it is.
    let damaged = &sound[3..];
    let made = attach(damaged, CII, CII.as_bytes(), TIME).expect("attaches");
    assert!(made.repaired);
    assert!(made.warnings.iter().any(|w| w.contains("written anew")), "{:?}", made.warnings);
    assert!(Pdf::open(made.bytes).is_ok());
}

/// The PDF is somebody else's. Damaged in any way, the XML is added to it or it is refused; and what is added keeps its bytes.
mod damaged {
    use proptest::prelude::*;
    use proptest::sample::Index;

    use super::*;

    /// Mostly where the file says what it is made of: names, dictionaries, arrays and numbers.
    fn place(bytes: &[u8], at: &Index) -> usize {
        let structural: Vec<usize> = bytes
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| matches!(pair, [b'/' | b'<' | b'[', _]) || matches!(pair, [b' ' | b'\n', d] if d.is_ascii_digit()))
            .map(|(i, _)| i + 1)
            .collect();
        if at.index(10) == 0 || structural.is_empty() { at.index(bytes.len().max(1)) } else { structural[at.index(structural.len())] }
    }

    fn damage() -> impl Strategy<Value = (Index, usize, String)> {
        // Where, how many bytes go, and what comes instead.
        (any::<Index>(), 0usize..24, "(-1|0|1|999999999999| 0 R|<<|>>|\\[|\\]|\\(|/Kids|/Parent|/Names|/AF|null|.)?")
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn a_damaged_original_gets_the_xml_or_is_refused(all in prop::collection::vec(damage(), 1..6), claims in any::<bool>()) {
            let xmp = claims.then(|| pdfa_xmp(3, "B"));
            let mut bytes = original(xmp.as_deref(), &[]);
            for (at, gone, new) in &all {
                let from = place(&bytes, at).min(bytes.len());
                let to = from.saturating_add(*gone).min(bytes.len());
                bytes.splice(from..to, new.bytes());
            }
            if let Ok(made) = attach(&bytes, CII, CII.as_bytes(), TIME) {
                // A file that had to be repaired is written anew and says so; any other is only added to.
                prop_assert_eq!(made.repaired, made.warnings.iter().any(|w| w.contains("written anew")));
                prop_assert!(made.repaired || made.bytes.starts_with(&bytes), "the original bytes are not the start of the result");
                prop_assert!(Pdf::open(made.bytes).is_ok(), "what was written does not open");
            }
        }
    }
}
