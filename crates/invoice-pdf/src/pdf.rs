//! Writing the laid-out invoice as a PDF with craft-libs' PDF object layer (`craft-pdf`'s `cos`, formerly PdfCraft's `pdfcraft-cos`): pages of text and rules, the two embedded
//! faces, the invoice XML as an associated embedded file, and the XMP metadata of Factur-X and PDF/A-3.
//!
//! The structure follows the Factur-X 1.07.2 specification (= ZUGFeRD 2.3), section 6: the XML is embedded at document level, named
//! in the catalog's `/AF` array and in the `/EmbeddedFiles` name tree, with the MIME type `text/xml` and `/Params` with a `/ModDate`
//! (§6.2, §6.2.1); the `/AFRelationship` follows the table of §6.2.2; the XMP carries the Factur-X extension schema of §6.3.1 and
//! its PDF/A description. PDF/A-3 (ISO 19005-3) further needs every font embedded (done), no encryption (none), and an output intent
//! with an ICC profile: the built-in sRGB profile unless the caller gives one; a file is identified as PDF/A-3b (`pdfaid`) when it has one.

use craft_pdf::cos::{Dict, Document, ObjRef, Object, PdfString, SaveOptions, Stream, write_full};

use crate::branding::{Logo, Samples};
use crate::font::{Face, Font, Piece};
use crate::layout::{Ink, Item, Laid};

/// The associated file and how the PDF describes it.
pub struct Attachment<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
    pub relationship: &'a str,
    pub description: &'a str,
}

/// The Factur-X identification of the XMP (§6.3.1): the conformance level, and the file name.
pub struct FacturXMeta<'a> {
    pub level: &'a str,
    pub file_name: &'a str,
}

pub struct Meta<'a> {
    pub title: &'a str,
    pub lang: &'a str,
    /// Seconds since 1970 (UTC): the creation and modification time.
    pub time: i64,
    pub facturx: Option<FacturXMeta<'a>>,
    /// The output intent: the ICC profile, its number of components, the output condition identifier and its description.
    pub icc: Option<(&'a [u8], u8, &'a str, &'a str)>,
    /// The PDF/A-3 conformance level the file claims (`B`, `U` or `A`), or none.
    pub pdfa: Option<char>,
    /// The file identifier (16 bytes).
    pub id: [u8; 16],
    /// What the document information of an existing file says, for its metadata; without it XmlCraft made the file.
    pub about: Option<&'a About>,
}

/// The document information carried into the XMP (ISO 32000-1 §14.3.3).
#[derive(Debug, Default)]
pub struct About {
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator_tool: Option<String>,
    pub producer: Option<String>,
    /// The creation date as XMP writes it.
    pub created: Option<String>,
}

fn dict(pairs: Vec<(&str, Object)>) -> Dict {
    let mut d = Dict::new();
    for (k, v) in pairs {
        d.set(k.as_bytes().to_vec(), v);
    }
    d
}

fn name(n: &str) -> Object {
    Object::name(n)
}

fn text(s: &str) -> Object {
    Object::String(PdfString::text(s))
}

fn real(v: f64) -> Object {
    // Two decimals are well below a printer's dot; a number that is not finite is never written.
    let v = if v.is_finite() { (v * 100.0).round() / 100.0 } else { 0.0 };
    if v.fract() == 0.0 && v.abs() < 1e15 { Object::Int(v as i64) } else { Object::Real(v) }
}

fn num(v: f64) -> String {
    let v = if v.is_finite() { (v * 100.0).round() / 100.0 } else { 0.0 };
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn xml_escape(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            c => c.to_string(),
        })
        .collect()
}

/// The XMP packet (ISO 16684-1) with Dublin Core, XMP basic, PDF, and when they apply PDF/A identification and the Factur-X
/// extension schema with its PDF/A description (ISO 19005-3 §6.6.2.3; Factur-X 1.07.2 §6.3.1).
pub fn xmp(meta: &Meta<'_>) -> String {
    let date = chrono::DateTime::from_timestamp(meta.time, 0).unwrap_or_default().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut s = String::from(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    );
    if let Some(level) = meta.pdfa.filter(char::is_ascii_uppercase) {
        s.push_str(&format!("<rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\">\n<pdfaid:part>3</pdfaid:part>\n<pdfaid:conformance>{level}</pdfaid:conformance>\n</rdf:Description>\n"));
    }
    let none = About::default();
    let about = meta.about.unwrap_or(&none);
    let element = |name: &str, value: &Option<String>, around: (&str, &str)| {
        value.as_deref().map_or_else(String::new, |v| format!("<{name}>{}{}{}</{name}>\n", around.0, xml_escape(v), around.1))
    };
    let alt = ("<rdf:Alt><rdf:li xml:lang=\"x-default\">", "</rdf:li></rdf:Alt>");
    s.push_str(&format!(
        "<rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n<dc:format>application/pdf</dc:format>\n<dc:title>{}{}{}</dc:title>\n{}{}</rdf:Description>\n",
        alt.0,
        xml_escape(meta.title),
        alt.1,
        element("dc:creator", &about.author, ("<rdf:Seq><rdf:li>", "</rdf:li></rdf:Seq>")),
        element("dc:description", &about.subject, alt),
    ));
    let created = about.created.clone().unwrap_or_else(|| date.clone());
    let made = meta.about.is_none();
    let tool = if made { Some("XmlCraft".to_owned()) } else { about.creator_tool.clone() };
    let producer = if made { Some("XmlCraft".to_owned()) } else { about.producer.clone() };
    s.push_str(&format!(
        "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n<xmp:CreateDate>{created}</xmp:CreateDate>\n<xmp:ModifyDate>{date}</xmp:ModifyDate>\n<xmp:MetadataDate>{date}</xmp:MetadataDate>\n{}</rdf:Description>\n",
        element("xmp:CreatorTool", &tool, ("", ""))
    ));
    s.push_str(&format!(
        "<rdf:Description rdf:about=\"\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\">\n{}{}</rdf:Description>\n",
        element("pdf:Producer", &producer, ("", "")),
        element("pdf:Keywords", &about.keywords, ("", ""))
    ));
    if let Some(fx) = &meta.facturx {
        s.push_str(&format!(
            "<rdf:Description rdf:about=\"\" xmlns:fx=\"urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#\">\n<fx:DocumentType>INVOICE</fx:DocumentType>\n<fx:DocumentFileName>{}</fx:DocumentFileName>\n<fx:Version>1.0</fx:Version>\n<fx:ConformanceLevel>{}</fx:ConformanceLevel>\n</rdf:Description>\n",
            xml_escape(fx.file_name),
            xml_escape(fx.level)
        ));
        let property = |name: &str, description: &str| {
            format!(
                "<rdf:li rdf:parseType=\"Resource\">\n<pdfaProperty:name>{name}</pdfaProperty:name>\n<pdfaProperty:valueType>Text</pdfaProperty:valueType>\n<pdfaProperty:category>external</pdfaProperty:category>\n<pdfaProperty:description>{description}</pdfaProperty:description>\n</rdf:li>\n"
            )
        };
        s.push_str(
            "<rdf:Description rdf:about=\"\" xmlns:pdfaExtension=\"http://www.aiim.org/pdfa/ns/extension/\" xmlns:pdfaSchema=\"http://www.aiim.org/pdfa/ns/schema#\" xmlns:pdfaProperty=\"http://www.aiim.org/pdfa/ns/property#\">\n<pdfaExtension:schemas>\n<rdf:Bag>\n<rdf:li rdf:parseType=\"Resource\">\n<pdfaSchema:schema>Factur-X PDFA Extension Schema</pdfaSchema:schema>\n<pdfaSchema:namespaceURI>urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#</pdfaSchema:namespaceURI>\n<pdfaSchema:prefix>fx</pdfaSchema:prefix>\n<pdfaSchema:property>\n<rdf:Seq>\n",
        );
        s.push_str(&property("DocumentFileName", "The name of the embedded XML document"));
        s.push_str(&property("DocumentType", "The type of the hybrid document in capital letters, e.g. INVOICE or ORDER"));
        s.push_str(&property("Version", "The actual version of the standard applying to the embedded XML document"));
        s.push_str(&property("ConformanceLevel", "The conformance level of the embedded XML document"));
        s.push_str("</rdf:Seq>\n</pdfaSchema:property>\n</rdf:li>\n</rdf:Bag>\n</pdfaExtension:schemas>\n</rdf:Description>\n");
    }
    s.push_str("</rdf:RDF>\n</x:xmpmeta>\n");
    // Room for an editor to grow the packet in place (ISO 16684-1 §7.3.3).
    for _ in 0..20 {
        s.push_str(&" ".repeat(99));
        s.push('\n');
    }
    s.push_str("<?xpacket end=\"w\"?>");
    s
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

/// The operator that sets the fill colour (`upper` false) or the stroke colour to `ink`.
fn paint(ink: Ink, upper: bool) -> String {
    match ink {
        Ink::Gray(g) => format!("{} {}", num(g), if upper { "G" } else { "g" }),
        Ink::Accent(c) => {
            let part = |v: u8| num(f64::from(v) / 255.0);
            format!("{} {} {} {}", part(c.0), part(c.1), part(c.2), if upper { "RG" } else { "rg" })
        }
    }
}

/// The logo as an image XObject, its transparency as the soft mask (ISO 32000-1 §8.9.5, §11.6.5.3).
fn image_object(doc: &mut Document, logo: &Logo) -> ObjRef {
    let shape = |color: &str| {
        vec![
            ("Type", name("XObject")),
            ("Subtype", name("Image")),
            ("Width", Object::Int(i64::from(logo.width))),
            ("Height", Object::Int(i64::from(logo.height))),
            ("ColorSpace", name(color)),
            ("BitsPerComponent", Object::Int(8)),
        ]
    };
    let mask = logo.alpha.as_ref().map(|alpha| doc.add(Object::Stream(Stream::flate(dict(shape("DeviceGray")), alpha))));
    let mut pairs = shape(if logo.gray { "DeviceGray" } else { "DeviceRGB" });
    if let Some(mask) = mask {
        pairs.push(("SMask", Object::Ref(mask)));
    }
    let stream = match &logo.samples {
        Samples::Jpeg(file) => {
            pairs.push(("Filter", name("DCTDecode")));
            Stream::from_raw(dict(pairs), file.clone())
        }
        Samples::Raw(samples) => Stream::flate(dict(pairs), samples),
    };
    doc.add(Object::Stream(stream))
}

/// The content stream of a page, encoding its text with the faces (which remember the glyphs used).
fn content(items: &[Item], height: f64, regular: &mut Font, bold: &mut Font) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        match item {
            Item::Rule { x1, y1, x2, y2, width, ink } => {
                out.extend_from_slice(
                    format!("{} {} w {} {} m {} {} l S\n", paint(*ink, true), num(*width), num(*x1), num(height - y1), num(*x2), num(height - y2))
                        .as_bytes(),
                );
            }
            Item::Box { x, y, width, height: h } => {
                out.extend_from_slice(format!("0 g {} {} {} {} re f\n", num(*x), num(height - y - h), num(*width), num(*h)).as_bytes());
            }
            Item::Logo { x, y, width, height: h } => {
                out.extend_from_slice(format!("q {} 0 0 {} {} {} cm /Im1 Do Q\n", num(*width), num(*h), num(*x), num(height - y - h)).as_bytes());
            }
            Item::Text { x, y, size, face, ink, text } => {
                let (font, resource) = match face {
                    Face::Regular => (&mut *regular, "F1"),
                    Face::Bold => (&mut *bold, "F2"),
                };
                let pieces = font.pieces(text);
                if pieces.is_empty() {
                    continue;
                }
                let start = format!("BT {} /{resource} {} Tf 1 0 0 1 {} {} Tm", paint(*ink, false), num(*size), num(*x), num(height - y));
                if let [Piece::Glyphs(glyphs)] = pieces.as_slice() {
                    out.extend_from_slice(format!("{start} <{}> Tj ET\n", hex(glyphs)).as_bytes());
                    continue;
                }
                // A character the face lacks: no glyph is shown for it (never .notdef, ISO 19005-3 §6.2.11.8). A `TJ` adjustment leaves
                // its room, an outlined box marks the place, and `/ActualText` keeps the text whole for extraction (ISO 32000-1 §14.9.4).
                let mut array = String::new();
                let mut boxes = String::new();
                let mut at = 0.0f64;
                for piece in &pieces {
                    match piece {
                        Piece::Glyphs(glyphs) => {
                            array.push_str(&format!("<{}>", hex(glyphs)));
                            at += glyphs
                                .chunks(2)
                                .map(|g| font.advance_of(u16::from_be_bytes([g.first().copied().unwrap_or(0), g.get(1).copied().unwrap_or(0)])))
                                .sum::<f64>();
                        }
                        Piece::Missing(room) => {
                            array.push_str(&format!(" {} ", num(-room)));
                            let left = x + (at + room * 0.1) * size / 1000.0;
                            boxes.push_str(&format!(
                                "{} {} {} {} re ",
                                num(left),
                                num(height - y),
                                num(room * 0.8 * size / 1000.0),
                                num(font.cap_height * size / 1000.0)
                            ));
                            at += room;
                        }
                    }
                }
                let actual: String =
                    text.chars().filter(|c| !c.is_control()).collect::<String>().encode_utf16().map(|u| format!("{u:04X}")).collect();
                out.extend_from_slice(
                    format!(
                        "/Span <</ActualText <FEFF{actual}>>> BDC\n{start} [{}] TJ ET\nq {} 0.5 w {boxes}S Q\nEMC\n",
                        array.trim(),
                        paint(*ink, true)
                    )
                    .as_bytes(),
                );
            }
        }
    }
    out
}

/// The Type 0 font of a face, with its descendant, descriptor, subset program and `/ToUnicode` (ISO 32000-1 §9.7.4–9.7.6).
fn font_object(doc: &mut Document, font: &Font) -> Result<ObjRef, String> {
    let program = font.subset().map_err(|e| e.0)?;
    let length = i64::try_from(program.len()).map_err(|_| "font program too large")?;
    let file = doc.add(Object::Stream(Stream::flate(dict(vec![("Length1", Object::Int(length))]), &program)));
    let base = font.subset_name();
    let descriptor = doc.add(Object::Dict(dict(vec![
        ("Type", name("FontDescriptor")),
        ("FontName", name(&base)),
        ("Flags", Object::Int(32)),
        ("FontBBox", Object::Array(font.bbox.iter().map(|v| real(*v)).collect())),
        ("ItalicAngle", real(font.italic_angle)),
        ("Ascent", real(font.ascent)),
        ("Descent", real(font.descent)),
        ("CapHeight", real(font.cap_height)),
        ("StemV", Object::Int(if font.face == Face::Bold { 120 } else { 80 })),
        ("FontFile2", Object::Ref(file)),
    ])));
    let widths: Vec<Object> = font
        .widths()
        .into_iter()
        .flat_map(|(first, ws)| [Object::Int(i64::from(first)), Object::Array(ws.into_iter().map(real).collect())])
        .collect();
    let cid = doc.add(Object::Dict(dict(vec![
        ("Type", name("Font")),
        ("Subtype", name("CIDFontType2")),
        ("BaseFont", name(&base)),
        (
            "CIDSystemInfo",
            Object::Dict(dict(vec![
                ("Registry", Object::String(PdfString::literal(b"Adobe".to_vec()))),
                ("Ordering", Object::String(PdfString::literal(b"Identity".to_vec()))),
                ("Supplement", Object::Int(0)),
            ])),
        ),
        ("FontDescriptor", Object::Ref(descriptor)),
        ("W", Object::Array(widths)),
        ("CIDToGIDMap", name("Identity")),
    ])));
    let to_unicode = doc.add(Object::Stream(Stream::flate(Dict::new(), &font.to_unicode())));
    Ok(doc.add(Object::Dict(dict(vec![
        ("Type", name("Font")),
        ("Subtype", name("Type0")),
        ("BaseFont", name(&base)),
        ("Encoding", name("Identity-H")),
        ("DescendantFonts", Object::Array(vec![Object::Ref(cid)])),
        ("ToUnicode", Object::Ref(to_unicode)),
    ]))))
}

/// The embedded file and its file specification (Factur-X §6.2: text/xml, `/Params` with `/ModDate`; the caller puts the
/// specification into the name tree and `/AF`).
pub(crate) fn embed(doc: &mut Document, attachment: &Attachment<'_>, time: i64) -> Result<ObjRef, String> {
    let date = xmlcraft_pdf::pdf_date(time);
    let size = i64::try_from(attachment.data.len()).map_err(|_| "the XML is too large")?;
    let checksum: Vec<u8> =
        (0..16).filter_map(|i| xmlcraft_pdf::md5_hex(attachment.data).get(i * 2..i * 2 + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect();
    let embedded = doc.add(Object::Stream(Stream::flate(
        dict(vec![
            ("Type", name("EmbeddedFile")),
            ("Subtype", name("text/xml")),
            (
                "Params",
                Object::Dict(dict(vec![
                    ("ModDate", Object::String(PdfString::literal(date.as_bytes().to_vec()))),
                    ("CreationDate", Object::String(PdfString::literal(date.as_bytes().to_vec()))),
                    ("Size", Object::Int(size)),
                    ("CheckSum", Object::String(PdfString { bytes: checksum, hex: true })),
                ])),
            ),
        ]),
        attachment.data,
    )));
    Ok(doc.add(Object::Dict(dict(vec![
        ("Type", name("Filespec")),
        ("F", Object::String(PdfString::literal(attachment.name.as_bytes().to_vec()))),
        ("UF", text(attachment.name)),
        ("Desc", text(attachment.description)),
        ("AFRelationship", name(attachment.relationship)),
        ("EF", Object::Dict(dict(vec![("F", Object::Ref(embedded)), ("UF", Object::Ref(embedded))]))),
    ]))))
}

/// The XMP metadata stream, uncompressed (ISO 19005-3 §6.6.2.1).
pub(crate) fn metadata_object(doc: &mut Document, meta: &Meta<'_>) -> ObjRef {
    doc.add(Object::Stream(Stream::from_raw(dict(vec![("Type", name("Metadata")), ("Subtype", name("XML"))]), xmp(meta).into_bytes())))
}

/// The PDF of a laid-out invoice with its attachment, and the logo its pages place.
pub fn write(laid: &Laid, attachment: &Attachment<'_>, meta: &Meta<'_>, logo: Option<&Logo>) -> Result<Vec<u8>, String> {
    let mut regular = Font::load(Face::Regular).map_err(|e| e.0)?;
    let mut bold = Font::load(Face::Bold).map_err(|e| e.0)?;
    let mut doc = Document::new_empty();
    doc.set_version("1.7");
    let (w, h) = laid.size;
    let contents: Vec<Vec<u8>> = laid.pages.iter().map(|p| content(&p.items, h, &mut regular, &mut bold)).collect();
    let f1 = font_object(&mut doc, &regular)?;
    let f2 = font_object(&mut doc, &bold)?;
    let mut resources = dict(vec![("Font", Object::Dict(dict(vec![("F1", Object::Ref(f1)), ("F2", Object::Ref(f2))])))]);
    let placed = laid.pages.iter().any(|p| p.items.iter().any(|i| matches!(i, Item::Logo { .. })));
    if let Some(logo) = logo.filter(|_| placed) {
        let image = image_object(&mut doc, logo);
        resources.set(b"XObject".to_vec(), Object::Dict(dict(vec![("Im1", Object::Ref(image))])));
    }
    // The page tree: its object number first, so the pages can name their parent.
    let pages_ref = doc.add(Object::Null);
    // A page with a soft mask blends in DeviceRGB or DeviceGray; its transparency group says which (ISO 19005-3 §6.2.10).
    let group = logo.filter(|l| placed && l.alpha.is_some()).map(|l| if l.gray { "DeviceGray" } else { "DeviceRGB" });
    let mut kids = Vec::new();
    for c in contents {
        let stream = doc.add(Object::Stream(Stream::flate(Dict::new(), &c)));
        let mut page = dict(vec![
            ("Type", name("Page")),
            ("Parent", Object::Ref(pages_ref)),
            ("MediaBox", Object::Array(vec![Object::Int(0), Object::Int(0), real(w), real(h)])),
            ("Resources", Object::Dict(resources.clone())),
            ("Contents", Object::Ref(stream)),
        ]);
        if let Some(space) = group {
            page.set(b"Group".to_vec(), Object::Dict(dict(vec![("Type", name("Group")), ("S", name("Transparency")), ("CS", name(space))])));
        }
        kids.push(Object::Ref(doc.add(Object::Dict(page))));
    }
    let count = i64::try_from(kids.len()).map_err(|_| "too many pages")?;
    doc.set(pages_ref, Object::Dict(dict(vec![("Type", name("Pages")), ("Kids", Object::Array(kids)), ("Count", Object::Int(count))])));
    let filespec = embed(&mut doc, attachment, meta.time)?;
    let metadata = metadata_object(&mut doc, meta);
    let mut catalog = vec![
        ("Type", name("Catalog")),
        ("Pages", Object::Ref(pages_ref)),
        ("Metadata", Object::Ref(metadata)),
        ("Lang", text(meta.lang)),
        ("AF", Object::Array(vec![Object::Ref(filespec)])),
        (
            "Names",
            Object::Dict(dict(vec![(
                "EmbeddedFiles",
                Object::Dict(dict(vec![(
                    "Names",
                    Object::Array(vec![Object::String(PdfString::literal(attachment.name.as_bytes().to_vec())), Object::Ref(filespec)]),
                )])),
            )])),
        ),
        ("ViewerPreferences", Object::Dict(dict(vec![("DisplayDocTitle", Object::Bool(true))]))),
        ("PageMode", name("UseAttachments")),
    ];
    if let Some((profile, components, condition, info)) = meta.icc {
        let icc = doc.add(Object::Stream(Stream::flate(dict(vec![("N", Object::Int(i64::from(components)))]), profile)));
        let intent = dict(vec![
            ("Type", name("OutputIntent")),
            ("S", name("GTS_PDFA1")),
            ("OutputConditionIdentifier", text(condition)),
            ("Info", text(info)),
            ("DestOutputProfile", Object::Ref(icc)),
        ]);
        catalog.push(("OutputIntents", Object::Array(vec![Object::Dict(intent)])));
    }
    let root = match doc.trailer().get(b"Root") {
        Some(Object::Ref(r)) => *r,
        _ => doc.add(Object::Null),
    };
    doc.set(root, Object::Dict(dict(catalog)));
    let id = Object::String(PdfString { bytes: meta.id.to_vec(), hex: true });
    doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(root));
    doc.trailer_mut().set(b"ID".to_vec(), Object::Array(vec![id.clone(), id]));
    write_full(&doc, &SaveOptions { object_streams: true, ..SaveOptions::default() }).map_err(|e| format!("the PDF could not be written: {e}"))
}

/// What an ICC profile is, from its header (ICC.1:2010 §7.2): the number of components of an output (`prtr`) or display (`mntr`)
/// profile of version 2 or 4, which a PDF/A output intent may use (ISO 19005-2 §6.2.3).
pub fn icc_components(profile: &[u8]) -> Result<u8, String> {
    let get = |r: std::ops::Range<usize>| profile.get(r).ok_or_else(|| "the ICC profile is shorter than its header".to_owned());
    if profile.len() < 128 {
        return Err("the ICC profile is shorter than its header".into());
    }
    let declared = get(0..4)
        .and_then(|b| <[u8; 4]>::try_from(b).map_err(|_| "the ICC profile is shorter than its header".to_owned()))
        .map(u32::from_be_bytes)?;
    if usize::try_from(declared).ok() != Some(profile.len()) {
        return Err("the ICC profile's size does not match its header".into());
    }
    if get(36..40)? != b"acsp" {
        return Err("this is no ICC profile (no acsp signature)".into());
    }
    let version = *get(8..9)?.first().unwrap_or(&0);
    if !(2..=4).contains(&version) {
        return Err(format!("ICC version {version} is not one PDF/A-3 allows (2 to 4)"));
    }
    match get(12..16)? {
        b"prtr" | b"mntr" => {}
        other => return Err(format!("a PDF/A output intent needs an output or display profile, not class {}", String::from_utf8_lossy(other))),
    }
    match get(16..20)? {
        b"RGB " => Ok(3),
        b"GRAY" => Ok(1),
        b"CMYK" => Ok(4),
        other => Err(format!("the ICC profile's colour space {} is not RGB, gray or CMYK", String::from_utf8_lossy(other))),
    }
}
