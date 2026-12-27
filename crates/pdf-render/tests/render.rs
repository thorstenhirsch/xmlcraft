//! The pages of a hybrid invoice PDF are drawn, and files that cannot be drawn are errors, never a crash. The PDFs are made here.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use xmlcraft_pdf_render::text::text;
use xmlcraft_pdf_render::{Error, MAX_FILE_BYTES, Note, Page, Request, STACK_BYTES, Scale, png, render};

const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

/// The hybrid PDF `xmlcraft-invoice-pdf` makes of the fixture invoice.
fn hybrid() -> Vec<u8> {
    // 2026-11-12 00:00:00 UTC.
    let options = xmlcraft_invoice_pdf::Options {
        template: xmlcraft_invoice_pdf::TemplateSource::De,
        time: 1_794_441_600,
        icc_profile: None,
        branding: Default::default(),
    };
    xmlcraft_invoice_pdf::render(CII, CII.as_bytes(), &options).expect("renders").bytes
}

fn draw(bytes: Vec<u8>, request: Request) -> Result<Page, Error> {
    render(Arc::new(bytes), &request, Arc::new(AtomicBool::new(false)))
}

fn first(bytes: Vec<u8>) -> Result<Page, Error> {
    draw(bytes, Request::new(0, Scale::Dpi(72.0)))
}

/// A one-page PDF with the given page box and content stream, and a correct cross-reference table.
fn pdf(media_box: &str, content: &str) -> Vec<u8> {
    pdf_of(media_box, "<< >>", content)
}

/// The same, with Helvetica as `/F1`.
fn pdf_with_font(media_box: &str, content: &str) -> Vec<u8> {
    pdf_of(media_box, "<< /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>", content)
}

fn pdf_of(media_box: &str, resources: &str, content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox {media_box} /Contents 4 0 R /Resources {resources} >>"),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
    out.into_bytes()
}

/// How many pixels are not white.
fn inked(page: &Page) -> usize {
    page.rgba.as_chunks::<4>().0.iter().filter(|p| p[0] < 200 || p[1] < 200 || p[2] < 200).count()
}

#[test]
fn a_hybrid_invoice_pdf_is_drawn_and_is_not_blank() {
    let bytes = hybrid();
    let page = first(bytes.clone()).expect("the first page");
    // A4 at 72 dpi: its points are its pixels.
    assert_eq!((page.index, page.pages, page.width, page.height), (0, 1, 595, 841), "{page:?}");
    assert!((page.points.0 - 595.276).abs() < 0.01 && (page.points.1 - 841.89).abs() < 0.01, "{page:?}");
    assert_eq!(page.rgba.len(), 595 * 841 * 4);
    assert!(page.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "opaque");
    assert!(page.notes.is_empty() && !page.limited, "{page:?}");
    // The page has text and rules, on white: many dark pixels, and many white ones.
    let dark = inked(&page);
    assert!(dark > 2_000 && dark < page.rgba.len() / 8, "{dark} dark pixels");

    let wide = draw(bytes, Request::new(0, Scale::Width(1190))).expect("fit width");
    assert_eq!(wide.width, 1190);
    assert!((wide.dpi() - 144.0).abs() < 0.2, "{}", wide.dpi());
    assert!(inked(&wide) > dark * 2, "twice the size, several times the dark pixels");
}

#[test]
fn a_page_that_is_not_there_and_a_cancelled_drawing_are_errors() {
    let bytes = hybrid();
    let request = Request::new(1, Scale::Dpi(72.0));
    assert_eq!(draw(bytes.clone(), request), Err(Error::NoSuchPage { page: 1, pages: 1 }));
    let cancelled = render(Arc::new(bytes), &Request::new(0, Scale::Dpi(72.0)), Arc::new(AtomicBool::new(true)));
    assert_eq!(cancelled, Err(Error::Cancelled));
}

#[test]
fn garbage_and_truncated_files_are_errors() {
    assert_eq!(first(Vec::new()), Err(Error::NotAPdf));
    assert_eq!(first(b"<?xml version=\"1.0\"?><a/>".to_vec()), Err(Error::NotAPdf));
    assert_eq!(first((0u8..=255).cycle().take(5000).collect()), Err(Error::NotAPdf));
    for garbage in [&b"%PDF-1.7\n"[..], b"%PDF-1.7\nnothing at all\n%%EOF", b"%PDF-1.7\n1 0 obj << /Type /Catalog >> endobj"] {
        assert!(first(garbage.to_vec()).is_err(), "{:?}", String::from_utf8_lossy(garbage));
    }
    let bytes = hybrid();
    for length in [8, 100, 500, bytes.len() / 20] {
        let result = first(bytes[..length].to_vec());
        assert!(result.is_err(), "{length} bytes: {result:?}");
    }
}

#[test]
fn a_file_cut_near_its_end_says_so() {
    let bytes = hybrid();
    let result = first(bytes[..bytes.len() - 40].to_vec());
    match result {
        Ok(page) => assert!(page.notes.contains(&Note::CutOff), "{page:?}"),
        Err(e) => panic!("the end marker alone is missing, and the file is read: {e}"),
    }
}

#[test]
fn a_huge_page_an_empty_page_box_and_an_oversized_file_are_errors() {
    for media_box in ["[0 0 100000 100000]", "[0 0 1000000000000 10]", "[0 0 10 1000000]"] {
        let result = first(pdf(media_box, "0 0 10 10 re f"));
        assert!(matches!(result, Err(Error::PageSize { .. })), "{media_box}: {result:?}");
    }
    // The renderer gives a page with an empty box the size of US Letter, as viewers do.
    let page = first(pdf("[0 0 0 0]", "0 0 100 100 re f")).expect("drawn as Letter");
    assert_eq!((page.width, page.height), (612, 792));
    let mut big = b"%PDF-1.7\n".to_vec();
    big.resize(MAX_FILE_BYTES + 1, b' ');
    assert_eq!(first(big), Err(Error::FileTooLarge { bytes: MAX_FILE_BYTES + 1 }));
}

#[test]
fn a_small_page_is_drawn_as_it_says() {
    let page = first(pdf("[0 0 100 50]", "1 0 0 rg 0 0 50 50 re f")).expect("drawn");
    assert_eq!((page.width, page.height), (100, 50));
    let pixel = |x: usize, y: usize| page.rgba[(y * 100 + x) * 4..][..4].to_vec();
    assert_eq!(pixel(10, 25), [255, 0, 0, 255], "red at the left");
    assert_eq!(pixel(90, 25), [255, 255, 255, 255], "white at the right");
}

#[test]
fn a_picture_is_written_as_a_png() {
    let page = first(pdf("[0 0 40 20]", "0 0 10 10 re f")).expect("drawn");
    let png = png(&page).expect("encodes");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    // The header chunk: width and height.
    assert_eq!(&png[16..24], &[0, 0, 0, 40, 0, 0, 0, 20]);
}

/// A fixed xorshift, so a failure comes again.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn damaged_copies_of_a_pdf_are_drawn_or_refused_and_nothing_crashes() {
    let bytes = hybrid();
    std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let mut state = 0x9E37_79B9_7F4A_7C15_u64;
            for round in 0..150 {
                let mut copy = bytes.clone();
                for _ in 0..1 + next(&mut state) % 8 {
                    let at = (next(&mut state) % copy.len() as u64) as usize;
                    match next(&mut state) % 3 {
                        0 => copy[at] = next(&mut state) as u8,
                        1 => copy[at] = b'9',
                        _ => {
                            let end = (at + 1 + (next(&mut state) % 64) as usize).min(copy.len());
                            copy.drain(at..end);
                        }
                    }
                }
                // Drawn or refused; the failure of the test would be a panic or an abort.
                let _ = first(copy).map_err(|e| assert_ne!(e.to_string(), "", "round {round}"));
            }
        })
        .expect("a thread")
        .join()
        .expect("no panic");
}

#[test]
fn the_text_of_a_page_is_read_as_it_is_seen() {
    let found = text(Arc::new(hybrid()), Arc::new(AtomicBool::new(false))).expect("read");
    let lines: Vec<&str> = found.pages.iter().flat_map(|p| p.lines.iter().map(|l| l.text.as_str())).collect();
    let all = lines.join("\n");
    for expected in ["RE-2026-0001", "Beispiel Lieferant GmbH", "Beispiel Amt", "DE123456789", "119,00", "DE02120300000000202051"] {
        assert!(all.contains(expected), "{expected:?} is not in:\n{all}");
    }
    assert!(found.hidden == 0 && found.unreadable == 0 && !found.truncated, "{found:?}");
    // Where a word is: inside the page, and as high as a line of print.
    let page = &found.pages[0];
    let line = page.lines.iter().find(|l| l.text.contains("RE-2026-0001")).expect("the number");
    let at = line.text.find("RE-2026-0001").map(|b| line.text[..b].chars().count()).expect("there");
    let [left, top, right, bottom] = line.rect(at..at + 12).expect("a box");
    assert!(left > 0.0 && right < page.points.0 && right - left > 30.0 && right - left < 150.0, "{left} {right}");
    assert!(top > 0.0 && bottom < page.points.1 && bottom - top > 5.0 && bottom - top < 30.0, "{top} {bottom}");
}

#[test]
fn text_that_is_not_painted_is_counted_and_left_out() {
    let seen = "BT /F1 12 Tf 20 100 Td (seen) Tj ET";
    let unseen = "BT /F1 12 Tf 3 Tr 20 60 Td (unseen) Tj ET";
    let off = "BT /F1 12 Tf 0 Tr 900 100 Td (off) Tj ET";
    let bytes = pdf_with_font("[0 0 200 200]", &format!("{seen}\n{unseen}\n{off}"));
    let found = text(Arc::new(bytes), Arc::new(AtomicBool::new(false))).expect("read");
    let lines: Vec<&str> = found.pages.iter().flat_map(|p| p.lines.iter().map(|l| l.text.as_str())).collect();
    assert_eq!(lines, ["seen"]);
    assert_eq!(found.hidden, "unseen".len() + "off".len());
    assert!(text(Arc::new(b"not a PDF".to_vec()), Arc::new(AtomicBool::new(false))).is_err());
    assert!(matches!(text(Arc::new(bytes_of_a_page()), Arc::new(AtomicBool::new(true))), Err(Error::Cancelled)));
}

fn bytes_of_a_page() -> Vec<u8> {
    pdf("[0 0 10 10]", "")
}
