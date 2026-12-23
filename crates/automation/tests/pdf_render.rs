//! `pdf_render_page`: a page of an invoice PDF as a PNG, through the root confinement, end to end.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content, ToolError};

const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

fn call(a: &mut Automation, name: &str, args: Value) -> Result<Value, ToolError> {
    a.call(name, &args).map(|content| match content.into_iter().next() {
        Some(Content::Json(v)) => v,
        None => Value::Null,
    })
}

fn message(e: ToolError) -> String {
    e.to_string()
}

/// A root folder with the hybrid PDF `einvoice_render_pdf` makes of the CII fixture, `invoice.pdf`.
fn workspace() -> (tempfile::TempDir, Automation) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("invoice.xml"), CII).expect("writes");
    let mut a = Automation::with_root(dir.path()).expect("root");
    call(&mut a, "einvoice_render_pdf", json!({ "path": "invoice.xml", "out": "invoice.pdf" })).expect("a PDF");
    (dir, a)
}

/// The width, height and pixels of a PNG file.
fn decode(path: &std::path::Path) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).expect("the PNG")));
    let mut reader = decoder.read_info().expect("a PNG");
    let mut pixels = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut pixels).expect("a frame");
    assert_eq!((info.color_type, info.bit_depth), (png::ColorType::Rgba, png::BitDepth::Eight));
    (info.width, info.height, pixels)
}

#[test]
fn a_page_of_an_invoice_pdf_is_written_as_a_png_under_the_root() {
    let (dir, mut a) = workspace();
    let out = call(&mut a, "pdf_render_page", json!({ "path": "invoice.pdf", "output": "page1.png" })).expect("drawn");
    assert_eq!((out["page"].as_u64(), out["pages"].as_u64()), (Some(1), Some(1)), "{out}");
    // A4 at 96 dpi.
    assert_eq!((out["width"].as_u64(), out["height"].as_u64()), (Some(793), Some(1122)), "{out}");
    assert_eq!(out["limited"], false, "{out}");
    assert_eq!(out["notes"], json!([]), "{out}");
    let (width, height, pixels) = decode(&dir.path().join("page1.png"));
    assert_eq!((width, height), (793, 1122));
    let dark = pixels.as_chunks::<4>().0.iter().filter(|p| p[0] < 128).count();
    assert!(dark > 3_000 && dark < pixels.len() / 16, "text and rules on white: {dark} dark pixels");

    // By width, over an existing file only when asked.
    let taken = json!({ "path": "invoice.pdf", "output": "page1.png", "width": 200 });
    let refused = message(call(&mut a, "pdf_render_page", taken.clone()).expect_err("exists"));
    assert!(refused.contains("overwrite"), "{refused}");
    assert_eq!(decode(&dir.path().join("page1.png")).0, 793, "untouched");
    let mut over = taken;
    over["overwrite"] = json!(true);
    let out = call(&mut a, "pdf_render_page", over).expect("replaced");
    assert_eq!(out["width"].as_u64(), Some(200));
    assert_eq!(decode(&dir.path().join("page1.png")).0, 200);

    // A resolution past the limit is made smaller, and says so.
    let out = call(&mut a, "pdf_render_page", json!({ "path": "invoice.pdf", "output": "fine.png", "dpi": 1200 })).expect("drawn");
    assert_eq!(out["limited"], true, "{out}");
    let (width, height, _) = decode(&dir.path().join("fine.png"));
    assert!(width <= 4096 && height <= 4096 && u64::from(width) * u64::from(height) <= 12_000_000, "{width} x {height}");
}

#[test]
fn what_cannot_be_drawn_or_written_is_an_error_and_writes_nothing() {
    let (dir, mut a) = workspace();
    let mut draw = |args: Value| message(call(&mut a, "pdf_render_page", args).expect_err("refused"));
    let no_page = draw(json!({ "path": "invoice.pdf", "output": "x.png", "page": 2 }));
    assert!(no_page.contains("there is no page 2"), "{no_page}");
    let zero = draw(json!({ "path": "invoice.pdf", "output": "x.png", "page": 0 }));
    assert!(!zero.is_empty());
    let both = draw(json!({ "path": "invoice.pdf", "output": "x.png", "dpi": 96, "width": 100 }));
    assert!(both.contains("not both"), "{both}");
    let negative = draw(json!({ "path": "invoice.pdf", "output": "x.png", "dpi": -5 }));
    assert!(negative.contains("dpi"), "{negative}");
    let not_pdf = draw(json!({ "path": "invoice.xml", "output": "x.png" }));
    assert!(not_pdf.contains("not a PDF"), "{not_pdf}");
    let escape = draw(json!({ "path": "invoice.pdf", "output": "../escape.png" }));
    assert!(!escape.is_empty());
    let outside = draw(json!({ "path": "/etc/hosts", "output": "x.png" }));
    assert!(!outside.is_empty());
    let itself = draw(json!({ "path": "invoice.pdf", "output": "invoice.pdf", "overwrite": true }));
    assert!(itself.contains("the PDF itself"), "{itself}");
    assert!(!dir.path().join("x.png").exists(), "nothing was written");
    assert!(!dir.path().parent().expect("a parent").join("escape.png").exists(), "nothing outside the root");
    assert!(std::fs::read(dir.path().join("invoice.pdf")).expect("the PDF").starts_with(b"%PDF"), "the PDF is as it was");
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_is_not_written_through() {
    let (dir, mut a) = workspace();
    let outside = tempfile::tempdir().expect("dir");
    let target = outside.path().join("there.png");
    std::os::unix::fs::symlink(&target, dir.path().join("link.png")).expect("a link");
    let refused = call(&mut a, "pdf_render_page", json!({ "path": "invoice.pdf", "output": "link.png", "overwrite": true }));
    assert!(refused.is_err(), "{refused:?}");
    assert!(!target.exists(), "nothing was written outside");
}
