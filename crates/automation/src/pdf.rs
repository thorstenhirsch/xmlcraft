//! `pdf_files`: the files embedded in a PDF (the XML of an invoice, say), and the text of one of them; `pdf_replace_file`: a copy with
//! one of them replaced; `pdf_render_page`: a page of a PDF as a PNG.
//!
//! The PDF is a file read through the root confinement, and what is written is too.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};
use xmlcraft_pdf::{EmbeddedFile, Pdf};
use xmlcraft_pdf_render as render;
use xmlcraft_text::encoding::{decode, sniff};

use crate::documents::{fail, json_result};
use crate::tools::ToolDef;
use crate::{Automation, Content, Result, ToolError};

/// The most bytes of an embedded file that are returned as text.
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Whether a file is text: by its media type (`text/*`, XML and JSON), else by the extension of its name.
fn looks_textual(file: &EmbeddedFile) -> bool {
    if let Some(mime) = file.mime.as_deref().map(str::to_ascii_lowercase) {
        let textual = mime.starts_with("text/")
            || matches!(mime.as_str(), "application/xml" | "application/json" | "application/xhtml+xml" | "application/xslt+xml")
            || mime.ends_with("+xml")
            || mime.ends_with("+json");
        if textual {
            return true;
        }
        // A media type that names something else (an image, a font, `application/octet-stream`) is believed unless it is the generic one.
        if mime != "application/octet-stream" {
            return false;
        }
    }
    let extension = file.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        extension.as_deref(),
        Some("xml" | "xsd" | "xsl" | "xslt" | "json" | "txt" | "csv" | "html" | "htm" | "md" | "yaml" | "yml" | "svg" | "rdf")
    )
}

/// How long a page may take to draw. (The web has no thread to wait for.)
#[cfg(not(target_arch = "wasm32"))]
const RENDER_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The largest PDF the tool writes (what `read_file` reads back: it refuses more).
const MAX_BYTES: usize = 256 * 1024 * 1024;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "pdf_render_page",
            title: "Draw a page of a PDF as a PNG image",
            description: "Draw one page of a PDF file (an invoice PDF, say) and write it as a PNG to `output` (inside the root; an existing file is replaced \
                          only with `overwrite: true`, never the PDF itself). `page` counts from 1 (default 1). The size is `dpi` (default 96, at most \
                          1200) or `width` in pixels, not both. A picture is at most 4096 pixels a side and 12,000,000 pixels: a finer one is made smaller \
                          and `limited` says so. Refused: encrypted PDFs, files over 64 MB, pages over 14,400 points, more than 2000 pages; drawing that \
                          takes more than 30 seconds is given up. `notes` says what may be missing from the picture (an image that could not be decoded, \
                          a font that could not be used, cut content, a file with no end marker). Text is drawn with the fonts the PDF embeds, and with \
                          open stand-ins for the standard ones it does not.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The PDF (inside the root)" },
                    "output": { "type": "string", "description": "Where to write the PNG (inside the root)" },
                    "page": { "type": "integer", "minimum": 1, "description": "The page, from 1 (default 1)" },
                    "dpi": { "type": "number", "description": "Pixels per inch (default 96)" },
                    "width": { "type": "integer", "minimum": 1, "maximum": render::MAX_SIDE, "description": "The width in pixels, instead of dpi" },
                    "overwrite": { "type": "boolean", "description": "Replace `output` if it exists (default false)" }
                },
                "required": ["path", "output"],
                "additionalProperties": false
            }),
            read_only: false,
            destructive: false,
            handler: pdf_render_page,
        },
        ToolDef {
            name: "pdf_files",
            title: "List and read the files embedded in a PDF",
            description: "Read a PDF file and list the files embedded in it (the `/EmbeddedFiles` name tree and the associated files `/AF`: the XML of a Factur-X, ZUGFeRD \
                      or XRechnung PDF, say): each with its `name`, `relationship` (Data, Source, Alternative, …), `mime` type, declared `size` and the number of \
                      its stream. With `extract` (a file name, or its index from 0) the file's bytes are decoded and returned as `text` when they are text (an \
                      XML file is read in the encoding it declares). Encrypted PDFs are refused. A PDF whose cross-reference is damaged is read by scanning it \
                      and `recovered` says so. Nothing is written.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The PDF file (inside the root)" },
                    "extract": { "description": "The name of an embedded file, or its index from 0", "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
            read_only: true,
            destructive: false,
            handler: pdf_files,
        },
    ]
}

/// Draw on a thread of its own, given up after [`RENDER_LIMIT`] (the thread stops at its next step).
#[cfg(not(target_arch = "wasm32"))]
fn draw_within(bytes: Arc<Vec<u8>>, request: render::Request) -> Result<render::Page> {
    let cancel = Arc::new(AtomicBool::new(false));
    let (send, receive) = std::sync::mpsc::channel();
    let stop = cancel.clone();
    std::thread::Builder::new()
        .name("pdf-render".into())
        .stack_size(render::STACK_BYTES)
        .spawn(move || {
            let _ = send.send(render::render(bytes, &request, stop));
        })
        .map_err(|e| ToolError::Failed(format!("the page was not drawn: {e}")))?;
    match receive.recv_timeout(RENDER_LIMIT) {
        Ok(drawn) => drawn.map_err(|e| ToolError::Failed(e.to_string())),
        Err(_) => {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            Err(ToolError::Failed(format!("drawing the page took more than {} seconds and was given up", RENDER_LIMIT.as_secs())))
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn draw_within(bytes: Arc<Vec<u8>>, request: render::Request) -> Result<render::Page> {
    render::render(bytes, &request, Arc::new(AtomicBool::new(false))).map_err(|e| ToolError::Failed(e.to_string()))
}

fn pdf_render_page(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let text_arg = |key: &str| args.get(key).and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs(format!("`{key}` is required")));
    let (path, output) = (text_arg("path")?, text_arg("output")?);
    let overwrite = args.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
    let number = |key: &str| match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| ToolError::InvalidArgs(format!("`{key}` is a whole number"))),
    };
    let page = number("page")?.unwrap_or(1);
    let index = page.checked_sub(1).and_then(|p| usize::try_from(p).ok()).ok_or_else(|| ToolError::InvalidArgs("`page` counts from 1".into()))?;
    let dpi = match args.get("dpi") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().filter(|d| d.is_finite() && *d > 0.0).ok_or_else(|| ToolError::InvalidArgs("`dpi` is a number above 0".into()))?),
    };
    let scale = match (dpi, number("width")?) {
        (Some(_), Some(_)) => return Err(ToolError::InvalidArgs("give `dpi` or `width`, not both".into())),
        // (The cast saturates, and the renderer takes at most its own limit.)
        (Some(dpi), None) => render::Scale::Dpi(dpi as f32),
        (None, Some(width)) => render::Scale::Width(u32::try_from(width).unwrap_or(u32::MAX)),
        (None, None) => render::Scale::Dpi(96.0),
    };
    let input = a.confinement.resolve_read(path)?;
    let target = a.confinement.resolve_write(output)?;
    // A symbolic link (even one that leads nowhere yet) could lead out of the root when written through.
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("{} is a symbolic link, and is not written through", target.display()));
    }
    if target.exists() {
        if !overwrite {
            return fail(format!("{} exists: pass overwrite: true to replace it", target.display()));
        }
        if target.canonicalize().ok() == input.canonicalize().ok() {
            return fail(format!("{} is the PDF itself, and is not replaced by a picture", target.display()));
        }
    }
    let size = std::fs::metadata(&input).map_err(|e| ToolError::Failed(format!("{}: {e}", input.display())))?.len();
    if size > render::MAX_FILE_BYTES as u64 {
        return fail(format!("{}: {}", input.display(), render::Error::FileTooLarge { bytes: usize::try_from(size).unwrap_or(usize::MAX) }));
    }
    let loaded = xmlcraft_platform::files::read_file(&input).map_err(|e| ToolError::Failed(format!("{}: {e}", input.display())))?;
    let drawn = draw_within(Arc::new(loaded.bytes), render::Request::new(index, scale))?;
    let image = render::png(&drawn).map_err(|e| ToolError::Failed(e.to_string()))?;
    let written = xmlcraft_platform::files::write_file(&target, &image).map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    let notes: Vec<&str> = drawn
        .notes
        .iter()
        .map(|n| match n {
            render::Note::ImageMissing => "an image could not be decoded and is missing",
            render::Note::FontUnsupported => "a font could not be used",
            render::Note::ContentCut => "part of the page's content is missing",
            render::Note::CutOff => "the file has no end marker: it seems cut off",
        })
        .collect();
    json_result(json!({
        "written": target.display().to_string(),
        "bytes": image.len(),
        "page": page,
        "pages": drawn.pages,
        "width": drawn.width,
        "height": drawn.height,
        "dpi": (f64::from(drawn.dpi()) * 100.0).round() / 100.0,
        "page_points": [(f64::from(drawn.points.0) * 1000.0).round() / 1000.0, (f64::from(drawn.points.1) * 1000.0).round() / 1000.0],
        "limited": drawn.limited,
        "notes": notes,
        "warning": written.not_flushed,
    }))
}

fn describe(index: usize, f: &EmbeddedFile) -> Value {
    json!({
        "index": index,
        "name": f.name,
        "description": f.description,
        "relationship": f.relationship,
        "mime": f.mime,
        "size": f.size,
        "stream": f.stream.number,
    })
}

fn pdf_files(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let path = args.get("path").and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs("`path` is required".into()))?;
    let path = a.confinement.resolve_read(path)?;
    let loaded = xmlcraft_platform::files::read_file(&path).map_err(|e| ToolError::Failed(format!("{}: {e}", path.display())))?;
    let pdf = match Pdf::open(loaded.bytes) {
        Ok(pdf) => pdf,
        Err(e) => return fail(format!("{}: {e}", path.display())),
    };
    let files = pdf.embedded_files();
    let listed: Vec<Value> = files.iter().enumerate().map(|(i, f)| describe(i, f)).collect();
    let mut result = json!({ "recovered": pdf.recovered(), "count": files.len(), "files": listed });
    if let Some(wanted) = args.get("extract") {
        let file = match wanted {
            Value::Number(n) => {
                let index = n
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or_else(|| ToolError::InvalidArgs("extract is a file name or an index from 0".into()))?;
                files.get(index)
            }
            Value::String(name) => files.iter().find(|f| &f.name == name),
            _ => return Err(ToolError::InvalidArgs("extract is a file name or an index".into())),
        };
        let Some(file) = file else { return fail(format!("the PDF has no embedded file {wanted}")) };
        let bytes = pdf.embedded_data(file).map_err(|e| ToolError::Failed(e.to_string()))?;
        result["extracted"] = json!({ "name": file.name, "bytes": bytes.len() });
        // Text is returned for a file that is text by its media type or its name (valid UTF-8 alone proves nothing: unmarked bytes
        // are guessed to be UTF-8), and not beyond a size a response can carry.
        let textual = looks_textual(file);
        result["extracted"]["textual"] = json!(textual);
        if textual && bytes.len() > MAX_TEXT_BYTES {
            result["extracted"]["text_omitted"] = json!(format!("the file is larger than {} MB", MAX_TEXT_BYTES / (1024 * 1024)));
        } else if textual {
            let decoded = decode(&bytes, &sniff(&bytes));
            if decoded.lossy {
                result["extracted"]["text_omitted"] = json!("its bytes are not valid in its encoding");
            } else {
                result["extracted"]["text"] = json!(decoded.text);
            }
        }
    }
    json_result(result)
}

pub(crate) fn replace_tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "pdf_replace_file",
        title: "Replace the XML embedded in a PDF",
        description: "Write a copy of a PDF in which an embedded file (the XML of an invoice, say) has new content. The change is an incremental update appended after \
                      the original bytes: every byte of the original stays, the file's `/Params` (size, modification date, MD5 checksum) and the second half of the file \
                      identifier are made right, and a new cross-reference section is added, as a table or a stream like the one the file had. Refused (and nothing \
                      written): encrypted, signed or certified PDFs, a PDF whose cross-reference is damaged, a file inside an object stream. `file` is the file's name or \
                      index (default 0); `text` is the new content, written as UTF-8 (an XML declaration for another encoding is refused). `output` is the new PDF; it must \
                      not exist unless `overwrite` is true (which may name the input itself).",
        input_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "The PDF (inside the root)" },
                "file": { "description": "The name of the embedded file, or its index from 0 (default 0)", "oneOf": [{ "type": "string" }, { "type": "integer", "minimum": 0 }] },
                "text": { "type": "string", "description": "The new content of the embedded file" },
                "output": { "type": "string", "description": "Where to write the changed PDF (inside the root)" },
                "overwrite": { "type": "boolean", "description": "Replace `output` if it exists (default false)" }
            },
            "required": ["path", "text", "output"],
            "additionalProperties": false
        }),
        read_only: false,
        destructive: true,
        handler: pdf_replace_file,
    }]
}

/// The encoding an XML declaration at the start of `text` names, if it has one (`<?xml`, white space, then the pseudo-attributes
/// `version`, `encoding` and `standalone`; a processing instruction that only starts alike, `<?xml-stylesheet`, is not one).
pub(crate) fn declared_encoding(text: &str) -> Option<String> {
    let head = text.trim_start_matches('\u{feff}').strip_prefix("<?xml")?;
    if !head.starts_with([' ', '\t', '\r', '\n']) {
        return None;
    }
    let mut rest = head.get(..head.find("?>")?)?;
    // name = "value" pairs, in order.
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return None;
        }
        let name_end = rest.find(|c: char| c == '=' || c.is_whitespace())?;
        let (name, after_name) = rest.split_at_checked(name_end)?;
        let value_part = after_name.trim_start().strip_prefix('=')?.trim_start();
        let quote = value_part.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let inner = value_part.get(1..)?;
        let (value, remainder) = inner.split_once(quote)?;
        if name == "encoding" {
            return Some(value.to_owned());
        }
        rest = remainder;
    }
}

fn pdf_replace_file(a: &mut Automation, args: &Value) -> Result<Vec<Content>> {
    let text_arg = |key: &str| args.get(key).and_then(Value::as_str).ok_or_else(|| ToolError::InvalidArgs(format!("`{key}` is required")));
    let (path, text, output) = (text_arg("path")?, text_arg("text")?, text_arg("output")?);
    let overwrite = match args.get("overwrite") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(ToolError::InvalidArgs("overwrite is true or false".into())),
    };
    if let Some(encoding) = declared_encoding(text)
        && !encoding.eq_ignore_ascii_case("utf-8")
        && !encoding.eq_ignore_ascii_case("utf8")
    {
        return fail(format!("the text declares the encoding {encoding}; it is written as UTF-8, so change the declaration or remove it"));
    }
    let input = a.confinement.resolve_read(path)?;
    let target = a.confinement.resolve_write(output)?;
    // A symbolic link (even one that leads nowhere yet) could lead out of the root when written through.
    if std::fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
        return fail(format!("{} is a symbolic link, and is not written through", target.display()));
    }
    if target.exists() && !overwrite {
        return fail(format!("{} exists: pass overwrite: true to replace it", target.display()));
    }
    let loaded = xmlcraft_platform::files::read_file(&input).map_err(|e| ToolError::Failed(format!("{}: {e}", input.display())))?;
    let pdf = Pdf::open(loaded.bytes).map_err(|e| ToolError::Failed(format!("{}: {e}", input.display())))?;
    let files = pdf.embedded_files();
    let file = match args.get("file") {
        None => files.first(),
        Some(Value::Number(n)) => {
            let index =
                n.as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| ToolError::InvalidArgs("file is a name or an index from 0".into()))?;
            files.get(index)
        }
        Some(Value::String(name)) => files.iter().find(|f| &f.name == name),
        Some(_) => return Err(ToolError::InvalidArgs("file is a name or an index".into())),
    };
    let Some(file) = file else { return fail("the PDF has no such embedded file".to_owned()) };
    let now = xmlcraft_resolve::Clock::now(&xmlcraft_platform::network::SystemClock);
    let changed = pdf.replace_embedded(file, text.as_bytes(), &xmlcraft_pdf::pdf_date(now)).map_err(|e| ToolError::Failed(e.to_string()))?;
    if changed.len() > MAX_BYTES {
        return fail(format!("the changed PDF would be larger than {} MB, which is more than is read back", MAX_BYTES / (1024 * 1024)));
    }
    let written = xmlcraft_platform::files::write_file(&target, &changed).map_err(|e| ToolError::Failed(format!("{}: {e}", target.display())))?;
    json_result(json!({
        "written": target.display().to_string(),
        "bytes": changed.len(),
        "added": changed.len().saturating_sub(pdf.bytes().len()),
        "file": file.name,
        "warning": written.not_flushed,
    }))
}
