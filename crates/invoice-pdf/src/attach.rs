//! Putting an invoice's XML into a PDF the sender already has, so the pages stay as they were made.
//!
//! The file is updated incrementally (ISO 32000-1 §7.5.6): the original bytes are the beginning of the result, untouched, and what
//! is added is the embedded XML with its file specification, the name tree and `/AF` that find it, and the XMP metadata of
//! Factur-X.
//!
//! - **PDF/A.** Factur-X is PDF/A-3. An original that says it is PDF/A-2 or PDF/A-3 is PDF/A-3 after the XML is added (part 3 is
//!   part 2 with any embedded file). Any other original is not made PDF/A by this, and the result says so.
//! - **Refused:** an encrypted or signed PDF (adding a file would break the signature), and a PDF that already carries an invoice.
//! - The metadata stream is rewritten from the document information; properties of other namespaces are not carried over, and a
//!   warning names them.
//!
//! Every input is untrusted: sizes, the depth and number of names and the metadata are bounded.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use craft_pdf::cos::{Dict, Document, ObjRef, Object, PdfString, SaveOptions, Stream, write_incremental};
use xmlcraft_einvoice::model;

use crate::{FacturX, RenderError, embedding, pdf};

/// The largest PDF the XML is added to.
pub const MAX_PDF_BYTES: usize = 64 * 1024 * 1024;
/// The most embedded files and `/AF` entries read.
const MAX_NAMES: usize = 1_000;
/// The deepest name tree.
const MAX_TREE_DEPTH: usize = 32;
/// The largest metadata stream read.
const MAX_METADATA: usize = 4 * 1024 * 1024;
/// The names under which an invoice is embedded (Factur-X §6.2; ZUGFeRD 1.0 and 2.0 used others).
const INVOICE_NAMES: [&str; 4] = ["factur-x.xml", "xrechnung.xml", "zugferd-invoice.xml", "order-x.xml"];

/// The PDF with the invoice in it.
#[derive(Debug)]
pub struct Attached {
    pub bytes: Vec<u8>,
    /// How many pages the file has, as its page tree says.
    pub pages: usize,
    pub warnings: Vec<String>,
    pub facturx: FacturX,
    /// Whether the file identifies itself as PDF/A-3. No validator checks this file at run time.
    pub pdfa: bool,
    /// Why it does not, when it does not.
    pub pdfa_reason: Option<String>,
    /// The original was damaged: it was repaired and written anew, so its bytes are not the start of the result.
    pub repaired: bool,
}

fn refused(why: impl Into<String>) -> RenderError {
    RenderError::Pdf(why.into())
}

/// Add the invoice `xml`, whose original bytes `bytes` are embedded unchanged, to the PDF `original`. `time` is now, in seconds
/// since 1970 (UTC).
pub fn attach(original: &[u8], xml: &str, bytes: &[u8], time: i64) -> Result<Attached, RenderError> {
    let invoice = model::read(xml)
        .ok_or_else(|| RenderError::NotAnInvoice("the document is not a UBL Invoice or CreditNote or a UN/CEFACT CII CrossIndustryInvoice".into()))?;
    if original.len() > MAX_PDF_BYTES {
        return Err(refused(format!("the PDF is larger than {} MiB", MAX_PDF_BYTES / (1024 * 1024))));
    }
    let mut doc = Document::open(Arc::new(original.to_vec())).map_err(|e| refused(format!("the PDF cannot be opened: {e}")))?;
    if doc.trailer().get(b"Encrypt").is_some() {
        return Err(refused("the PDF is encrypted, which PDF/A forbids: save it without protection first"));
    }
    let root = doc.root().ok_or_else(|| refused("the PDF has no document catalog"))?;
    let mut catalog = doc.dict(&doc.get(root)).ok_or_else(|| refused("the PDF has no document catalog"))?;
    if signed(&doc, &catalog) {
        return Err(refused("the PDF is signed, and adding a file would break the signature: add the XML before signing"));
    }
    let names = catalog.get(b"Names").and_then(|n| doc.dict(n)).unwrap_or_default();
    let mut files = embedded_files(&doc, &names)?;
    let associated: Vec<Object> = catalog.get(b"AF").and_then(|a| doc.resolve(a).as_array().cloned()).unwrap_or_default();
    if associated.len() > MAX_NAMES {
        return Err(refused("the PDF has too many associated files"));
    }
    let specs = files.values().chain(&associated);
    let held: Vec<String> = specs.filter_map(|s| doc.dict(s)).flat_map(|d| file_names(&doc, &d)).chain(files.keys().map(|k| text_of(k))).collect();
    if let Some(name) = held.iter().find(|n| INVOICE_NAMES.iter().any(|i| n.eq_ignore_ascii_case(i))) {
        return Err(refused(format!("the PDF already carries an invoice ({name}): open it instead of adding another")));
    }

    let (level, file_name, relationship, mut reason) = embedding(xml, &invoice);
    if held.iter().any(|n| n.eq_ignore_ascii_case(file_name)) {
        return Err(refused(format!("the PDF already has a file named {file_name}")));
    }
    let mut warnings = Vec::new();
    let repaired = doc.reconstructed();
    if repaired {
        warnings.push("the PDF was damaged; it is written anew, repaired".to_owned());
    }
    let pages = catalog
        .get(b"Pages")
        .and_then(|p| doc.dict(p))
        .and_then(|p| p.get(b"Count").and_then(|c| doc.resolve(c).as_int()))
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0);
    let previous = metadata_text(&doc, &catalog);
    let claim = previous.as_deref().and_then(pdfa_claim);
    let conformance = match claim {
        Some((2 | 3, level)) => Some(level),
        _ => None,
    };
    let pdfa_reason = match claim {
        Some((2 | 3, _)) => None,
        Some((part, _)) => Some(format!("the PDF says it is PDF/A-{part}, which allows no attached XML")),
        None => Some("the PDF does not say it is PDF/A, and adding a file does not make it so".to_owned()),
    };
    if let Some(why) = &pdfa_reason {
        warnings.push(format!("{why}: a ZUGFeRD / Factur-X invoice is PDF/A-3, so export your document as PDF/A, or make the PDF from a template"));
        if reason.is_none() {
            reason = Some("the PDF is not PDF/A-3".to_owned());
        }
    }
    if let Some(dropped) = previous.as_deref().map(other_namespaces).filter(|d| !d.is_empty()) {
        warnings.push(format!("the metadata is rewritten; its properties of {} are not carried over", dropped.join(", ")));
    }

    // The embedded file, then the tree and the array that find it.
    let description = if level.is_some() { "Factur-X invoice" } else { "The invoice as XML" };
    let attachment = pdf::Attachment { name: file_name, data: bytes, relationship, description };
    let spec = pdf::embed(&mut doc, &attachment, time).map_err(RenderError::Pdf)?;
    files.insert(file_name.as_bytes().to_vec(), Object::Ref(spec));
    let flat: Vec<Object> = files.into_iter().flat_map(|(name, spec)| [Object::String(PdfString::literal(name)), spec]).collect();
    let mut tree = Dict::new();
    tree.set(b"Names".to_vec(), Object::Array(flat));
    let tree = doc.add(Object::Dict(tree));
    let mut names = names;
    names.set(b"EmbeddedFiles".to_vec(), Object::Ref(tree));
    catalog.set(b"Names".to_vec(), Object::Dict(names));
    let mut associated = associated;
    associated.push(Object::Ref(spec));
    catalog.set(b"AF".to_vec(), Object::Array(associated));

    // The metadata, from what the document information says.
    let info = doc.trailer().get(b"Info").and_then(|i| doc.dict(i)).unwrap_or_default();
    let told = |key: &[u8]| info.get(key).and_then(|v| doc.resolve(v).as_string().map(PdfString::to_text)).filter(|t| !t.trim().is_empty());
    let number = invoice.number.as_ref().map(|n| n.text.as_str()).unwrap_or_default();
    let title = told(b"Title").unwrap_or_else(|| format!("Invoice {number}"));
    let about = pdf::About {
        author: told(b"Author"),
        subject: told(b"Subject"),
        keywords: told(b"Keywords"),
        creator_tool: told(b"Creator"),
        producer: told(b"Producer"),
        created: told(b"CreationDate").and_then(|d| xmp_date(&d)),
    };
    let meta = pdf::Meta {
        title: &title,
        lang: "",
        time,
        facturx: level.map(|l| pdf::FacturXMeta { level: l, file_name }),
        icc: None,
        pdfa: conformance,
        id: [0; 16],
        about: Some(&about),
    };
    let metadata = pdf::metadata_object(&mut doc, &meta);
    catalog.set(b"Metadata".to_vec(), Object::Ref(metadata));
    // Associated files are a feature of PDF 1.7 (ISO 19005-3 builds on it).
    if doc.version() < "1.7" {
        catalog.set(b"Version".to_vec(), Object::name("1.7"));
    }
    doc.set(root, Object::Dict(catalog));

    let id_hex = xmlcraft_pdf::md5_hex(&[original.get(..original.len().min(1024)).unwrap_or_default(), bytes].concat());
    let seed = id_hex.get(..16).and_then(|h| u64::from_str_radix(h, 16).ok()).unwrap_or(1);
    let options = SaveOptions { mod_date: Some(xmlcraft_pdf::pdf_date(time)), id_seed: seed, ..SaveOptions::default() };
    let out = write_incremental(&doc, &options).map_err(|e| refused(format!("the PDF could not be written: {e}")))?;
    check(&out, file_name, bytes)?;
    Ok(Attached {
        bytes: out,
        pages,
        warnings,
        facturx: FacturX {
            hybrid: level.is_some() && conformance.is_some(),
            profile: level.map(str::to_owned),
            file_name: file_name.to_owned(),
            relationship: relationship.to_owned(),
            reason,
        },
        pdfa: conformance.is_some(),
        pdfa_reason,
        repaired,
    })
}

/// The result, read back: the file is there with its bytes.
fn check(out: &[u8], name: &str, data: &[u8]) -> Result<(), RenderError> {
    let read = xmlcraft_pdf::Pdf::open(out.to_vec()).map_err(|e| refused(format!("the written PDF cannot be read back: {e}")))?;
    let files = read.embedded_files();
    let found = files.iter().find(|f| f.name == name).and_then(|f| read.embedded_data(f).ok());
    if found.as_deref() != Some(data) {
        return Err(refused("the XML cannot be read back from the written PDF; nothing was saved"));
    }
    Ok(())
}

/// Whether the document holds a signature (ISO 32000-1 §12.7.2, §12.8.4).
fn signed(doc: &Document, catalog: &Dict) -> bool {
    let flags = catalog.get(b"AcroForm").and_then(|f| doc.dict(f)).and_then(|f| f.get(b"SigFlags").and_then(|v| doc.resolve(v).as_int()));
    catalog.get(b"Perms").is_some() || flags.is_some_and(|f| f & 1 != 0)
}

/// The files of the `/EmbeddedFiles` name tree by name (ISO 32000-1 §7.9.6), the tree walked no deeper than [`MAX_TREE_DEPTH`],
/// each node once.
fn embedded_files(doc: &Document, names: &Dict) -> Result<BTreeMap<Vec<u8>, Object>, RenderError> {
    let too_much = || refused("the PDF's list of embedded files is too large or loops");
    let mut out = BTreeMap::new();
    let mut seen: HashSet<ObjRef> = HashSet::new();
    let mut nodes: Vec<(Object, usize)> = names.get(b"EmbeddedFiles").map(|t| (t.clone(), 0)).into_iter().collect();
    let mut visited = 0usize;
    while let Some((node, depth)) = nodes.pop() {
        visited = visited.saturating_add(1);
        if depth > MAX_TREE_DEPTH || visited > MAX_NAMES {
            return Err(too_much());
        }
        if let Object::Ref(r) = &node
            && !seen.insert(*r)
        {
            return Err(too_much());
        }
        let Some(node) = doc.dict(&node) else { continue };
        if let Some(pairs) = node.get(b"Names").and_then(|n| doc.resolve(n).as_array().cloned()) {
            for [name, spec] in pairs.as_chunks::<2>().0 {
                let Some(name) = doc.resolve(name).as_string().map(|s| s.bytes.clone()) else { continue };
                out.insert(name, spec.clone());
                if out.len() > MAX_NAMES {
                    return Err(too_much());
                }
            }
        }
        if let Some(kids) = node.get(b"Kids").and_then(|k| doc.resolve(k).as_array().cloned()) {
            if kids.len() > MAX_NAMES {
                return Err(too_much());
            }
            nodes.extend(kids.into_iter().map(|k| (k, depth.saturating_add(1))));
        }
    }
    Ok(out)
}

/// The names a file specification gives its file.
fn file_names(doc: &Document, spec: &Dict) -> Vec<String> {
    [b"F".as_slice(), b"UF"].iter().filter_map(|k| spec.get(k).and_then(|v| doc.resolve(v).as_string().map(PdfString::to_text))).collect()
}

fn text_of(name: &[u8]) -> String {
    PdfString::literal(name.to_vec()).to_text()
}

fn metadata_text(doc: &Document, catalog: &Dict) -> Option<String> {
    let object = catalog.get(b"Metadata").map(|m| doc.resolve(m))?;
    let Object::Stream(stream): &Object = &object else { return None };
    let stream: &Stream = stream;
    let data = stream.decoded_within(MAX_METADATA).ok()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// The value of the XMP property `name`, written as an element or as an attribute.
fn property<'a>(xmp: &'a str, name: &str) -> Option<&'a str> {
    for (at, _) in xmp.match_indices(name).take(16) {
        let rest = xmp.get(at.checked_add(name.len())?..)?.trim_start();
        let value = if let Some(rest) = rest.strip_prefix('>') {
            rest.split('<').next()
        } else if let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.trim_start();
            let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            rest.get(1..)?.split(quote).next()
        } else {
            None
        };
        if let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) {
            return Some(value);
        }
    }
    None
}

/// The PDF/A part and conformance level the metadata claims (ISO 19005-1 §6.7.11).
fn pdfa_claim(xmp: &str) -> Option<(u8, char)> {
    let part: u8 = property(xmp, "pdfaid:part")?.parse().ok()?;
    let level = property(xmp, "pdfaid:conformance").and_then(|c| c.chars().next()).map(|c| c.to_ascii_uppercase());
    Some((part, level.filter(|c| matches!(c, 'A' | 'B' | 'U'))?))
}

/// The prefixes of the metadata's namespaces that the rewritten packet does not keep.
fn other_namespaces(xmp: &str) -> Vec<String> {
    // (The last is a mark of the toolkit that wrote a packet, not something said of the document.)
    const KEPT: [&str; 12] = [
        "adobe:ns:meta/",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
        "http://purl.org/dc/elements/1.1/",
        "http://ns.adobe.com/xap/1.0/",
        "http://ns.adobe.com/pdf/1.3/",
        "http://www.aiim.org/pdfa/ns/id/",
        "http://www.aiim.org/pdfa/ns/extension/",
        "http://www.aiim.org/pdfa/ns/schema#",
        "http://www.aiim.org/pdfa/ns/property#",
        "http://ns.adobe.com/xap/1.0/mm/",
        "http://ns.adobe.com/xap/1.0/sType/ResourceRef#",
        "http://ns.adobe.com/iX/1.0/",
    ];
    let mut out: Vec<String> = Vec::new();
    for (at, _) in xmp.match_indices("xmlns:").take(200) {
        let Some(rest) = xmp.get(at.saturating_add(6)..) else { continue };
        let Some((prefix, value)) = rest.split_once('=') else { continue };
        let value = value.trim_start();
        let Some(uri) = value.chars().next().and_then(|q| value.get(1..)?.split(q).next()) else { continue };
        // Only a name is a prefix (the warning shows it), and a declaration of nothing declares nothing.
        let prefix: String = prefix.trim().chars().take(30).collect();
        let named = !prefix.is_empty() && prefix.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if named && !uri.is_empty() && !KEPT.contains(&uri) && !out.contains(&prefix) && out.len() < 8 {
            out.push(prefix);
        }
    }
    out
}

/// A PDF date (`D:YYYYMMDDHHmmSS+HH'mm'`, ISO 32000-1 §7.9.4) as XMP writes dates.
fn xmp_date(value: &str) -> Option<String> {
    let value = value.trim().strip_prefix("D:").unwrap_or(value.trim());
    let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
    let at = |from: usize, len: usize| digits.get(from..from.checked_add(len)?);
    let (year, month, day) = (at(0, 4)?, at(4, 2).unwrap_or("01"), at(6, 2).unwrap_or("01"));
    let (hour, minute, second) = (at(8, 2).unwrap_or("00"), at(10, 2).unwrap_or("00"), at(12, 2).unwrap_or("00"));
    let zone: String = value.get(digits.len()..)?.chars().filter(|c| *c != '\'').collect();
    let zone = match zone.chars().next() {
        Some(sign @ ('+' | '-')) => {
            let offset = zone.get(1..)?;
            let hours = offset.get(0..2)?;
            let minutes = offset.get(2..4).unwrap_or("00");
            format!("{sign}{hours}:{minutes}")
        }
        _ => "Z".to_owned(),
    };
    let out = format!("{year}-{month}-{day}T{hour}:{minute}:{second}{zone}");
    chrono::DateTime::parse_from_rfc3339(&out).ok().map(|_| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_are_read_from_elements_and_attributes() {
        let element = "<rdf:Description><pdfaid:part>2</pdfaid:part><pdfaid:conformance> u </pdfaid:conformance></rdf:Description>";
        assert_eq!(pdfa_claim(element), Some((2, 'U')));
        assert_eq!(pdfa_claim(r#"<rdf:Description pdfaid:part="1" pdfaid:conformance='A'/>"#), Some((1, 'A')));
        for none in ["", "<pdfaid:part>x</pdfaid:part>", "<pdfaid:part>3</pdfaid:part>", "pdfaid:part", "pdfaid:part=\"", "pdfaid:part=ö"] {
            assert_eq!(pdfa_claim(none), None, "{none}");
        }
    }

    #[test]
    fn dates_of_the_document_information_become_xmp_dates() {
        assert_eq!(xmp_date("D:20261227101500+01'00'").as_deref(), Some("2026-12-27T10:15:00+01:00"));
        assert_eq!(xmp_date("D:20261227101500Z").as_deref(), Some("2026-12-27T10:15:00Z"));
        assert_eq!(xmp_date("D:2026").as_deref(), Some("2026-01-01T00:00:00Z"));
        for bad in ["", "D:", "D:2026-12-27", "yesterday", "D:20261399000000", "D:20261227101500+9", "D:ö"] {
            assert!(xmp_date(bad).is_none_or(|d| d.starts_with("2026-01-01") || d.starts_with("2026-")), "{bad}");
        }
        assert_eq!(xmp_date("D:20261399000000"), None);
    }

    #[test]
    fn other_namespaces_are_named() {
        let xmp =
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><a xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:acme='urn:acme' xmlns:acme="urn:acme"/>"#;
        assert_eq!(other_namespaces(xmp), ["acme"]);
        assert_eq!(other_namespaces(r#"<x:xmpmeta xmlns:iX="http://ns.adobe.com/iX/1.0/">"#), Vec::<String>::new());
        assert_eq!(other_namespaces("xmlns: xmlns:=\" xmlns:a b=\"u\" xmlns:e=\"\""), Vec::<String>::new());
    }
}
