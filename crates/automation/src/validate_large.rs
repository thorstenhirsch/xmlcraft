//! `xml_validate` of a document that is too large to be held as a tree: it is validated as it is read
//! (`xmlcraft_engine::stream_validation`), from a file a piece at a time, so that a file larger than the app opens can be checked.
//! The line and column of each problem that is listed are found by reading the text a second time.

use std::collections::HashMap;

use serde_json::{Value, json};
use xmlcraft_engine::analysis::Skipped;
use xmlcraft_engine::stream_validation::{LargeGrammar, LargeRequest, LargeValidation, StrPieces, TextPieces, check_large, places};
use xmlcraft_engine::validation::{ValidationOptions, ValidityProblem, Verdict};
use xmlcraft_syntax::Code;
use xmlcraft_text::Buffer;
use xmlcraft_xsd::ResolvingLoader;

use crate::documents::{Source, json_result, severity_name};
use crate::validate::{MAX_PROBLEMS, add_position, schema_resolver};
use crate::{Automation, Content, Result, ToolError};

/// Where a large document is read from.
pub(crate) enum Large {
    /// An open document or the text of the call.
    Text(Source),
    /// A file, read in pieces (the web has no files).
    #[cfg(not(target_arch = "wasm32"))]
    File(std::path::PathBuf),
}

/// The file of a call, when it is an XML document too large to be held: it is then read in pieces, not by [`crate::documents::source`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn large_file(a: &Automation, args: &Value) -> Result<Option<Large>> {
    use crate::documents::text_arg;
    use xmlcraft_engine::analysis::MAX_ANALYSED_BYTES;
    use xmlcraft_engine::language::Language;

    let (None, Some(path), None) = (args.get("id").and_then(Value::as_u64), text_arg(args, "path"), text_arg(args, "text")) else {
        return Ok(None);
    };
    let path = a.confinement.resolve_read(path)?;
    let language = path.file_name().map_or(Language::Xml, |n| Language::of_name(&n.to_string_lossy()));
    // (The XML of a PDF or an Avro file is made from it, which needs all of it.)
    let embedded = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf") || e.eq_ignore_ascii_case("avro"));
    let large = std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > MAX_ANALYSED_BYTES as u64);
    Ok((language == Language::Xml && !embedded && large).then_some(Large::File(path)))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn large_file(_: &Automation, _: &Value) -> Result<Option<Large>> {
    Ok(None)
}

/// Check the document and report as `xml_validate` does.
pub(crate) fn validate(a: &mut Automation, large: &Large, schema: Option<&str>, options: &ValidationOptions) -> Result<Vec<Content>> {
    let resolver = schema_resolver(a);
    let mut dtd = xmlcraft_dtd::ResolvingSubsetLoader::new(&resolver);
    let mut xsd = ResolvingLoader::new(&resolver);
    let path = match large {
        Large::Text(source) => source.path.as_deref(),
        #[cfg(not(target_arch = "wasm32"))]
        Large::File(path) => Some(path.as_path()),
    };
    let location = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let mut request = LargeRequest { length: 0, version: 0, location: &location, invoice_rules: false, schema, list_syntax: true, options: *options };
    let mut check = |pieces: &mut dyn TextPieces, request: &LargeRequest<'_>| check_large(pieces, request, &mut dtd, &mut xsd, &mut |_| true);
    // The text a second time gives the lines and columns.
    let (checked, lossy, offsets, at) = match large {
        Large::Text(source) => {
            request.length = source.text.len() as u64;
            let checked = check(&mut StrPieces(&source.text), &request);
            let offsets = offsets(&checked);
            let at = places(&mut StrPieces(&source.text), &offsets).map_err(ToolError::Failed)?;
            (checked, source.lossy, offsets, at)
        }
        #[cfg(not(target_arch = "wasm32"))]
        Large::File(path) => {
            use xmlcraft_platform::large_file::FilePieces;
            let failed = |e: std::io::Error| ToolError::Failed(format!("{}: {e}", path.display()));
            let changed = || crate::documents::fail(format!("{}: the file changed while it was validated; validate it again", path.display()));
            let mut pieces = FilePieces::open(path).map_err(failed)?;
            request.length = pieces.len();
            let checked = check(&mut pieces, &request);
            let offsets = offsets(&checked);
            let mut again = FilePieces::open(path).map_err(failed)?;
            if !pieces.unchanged() || again.stamp() != pieces.stamp() {
                return changed();
            }
            let at = places(&mut again, &offsets).map_err(ToolError::Failed)?;
            if !again.unchanged() {
                return changed();
            }
            (checked, pieces.lossy(), offsets, at)
        }
    };

    // The external texts the problems and the declarations are in.
    let mut texts: HashMap<String, Buffer> = HashMap::new();
    let read = dtd.texts().iter().map(|(l, t)| (l, t)).chain(xsd.read.iter().map(|(l, t)| (l, t)));
    for (location, text) in read {
        if checked.validation.problems.iter().take(MAX_PROBLEMS).any(|p| p.file.as_deref() == Some(location.as_str())) {
            texts.entry(location.clone()).or_insert_with(|| Buffer::from_text(text));
        }
    }
    let place = |offset: usize| offsets.binary_search(&offset).ok().and_then(|i| at.get(i)).copied();
    let xsd_read = matches!(checked.grammar, Some(LargeGrammar::Xsd { .. }));
    let verdict = checked.validation.verdict;
    let mut declared: HashMap<String, Buffer> = HashMap::new();
    let problems: Vec<Value> = checked
        .validation
        .problems
        .iter()
        .take(MAX_PROBLEMS)
        .map(|p| {
            let mut value = json!({
                "kind": kind(p, verdict, xsd_read),
                "severity": severity_name(p.diagnostic.severity()),
                "code": p.diagnostic.code.key(),
                "message": p.diagnostic.message(),
                "file": p.file,
                "start": p.diagnostic.span.start,
                "end": p.diagnostic.span.end,
            });
            match &p.file {
                None => {
                    if let (Some(start), Some(end)) = (place(p.diagnostic.span.start), place(p.diagnostic.span.end)) {
                        add_position(&mut value, start, end);
                    }
                }
                Some(file) => {
                    if let Some(buffer) = texts.get(file) {
                        let position = |offset: usize| crate::documents::position_json(buffer, offset.min(buffer.len()));
                        add_position(&mut value, position(p.diagnostic.span.start), position(p.diagnostic.span.end));
                    }
                }
            }
            if let Some(at) = &p.declaration {
                let position = match (&at.file, &at.text) {
                    (Some(file), Some(text)) => {
                        let buffer = declared.entry(file.clone()).or_insert_with(|| Buffer::from_text(text));
                        (at.range.start <= buffer.len()).then(|| crate::documents::position_json(buffer, at.range.start))
                    }
                    (None, _) => place(at.range.start),
                    _ => None,
                };
                if let Some((line, column)) = position {
                    value["declaration"] = json!({ "file": at.file, "line": line, "column": column });
                }
            }
            value
        })
        .collect();

    let well_formed = verdict != Verdict::NotWellFormed;
    let validated = checked.grammar.is_some() && matches!(verdict, Verdict::Valid | Verdict::Invalid);
    let note = match verdict {
        Verdict::Skipped(Skipped::TooLarge) => {
            Some("not validated: the start of the document, up to its root element, is too large to be read".to_owned())
        }
        Verdict::Skipped(_) => Some("not validated".to_owned()),
        _ => checked.note.clone(),
    };
    let (documents, version) = match &checked.grammar {
        Some(LargeGrammar::Xsd { documents, version }) => (documents.clone(), Some(version.name())),
        _ => (Vec::new(), None),
    };
    let mut result = json!({
        "streamed": true,
        "well_formed": well_formed,
        "valid": validated && checked.errors == 0,
        "validated": validated,
        "errors": checked.errors,
        "warnings": checked.warnings,
        "schema_errors": checked.schema_errors,
        "schemas": documents,
        "xsd_version": version,
        "note": note,
        "problems": problems,
        "truncated": checked.validation.found > problems.len(),
        "lossy": lossy,
    });
    if xsd_read {
        result["kind"] = json!("xsd");
    }
    json_result(result)
}

/// What a problem is about.
fn kind(problem: &ValidityProblem, verdict: Verdict, xsd: bool) -> &'static str {
    // (The parser's warnings are listed among the problems of a document that was validated.)
    if verdict == Verdict::NotWellFormed || matches!(problem.diagnostic.code, Code::UnsupportedVersion | Code::NestingTooDeep) {
        "well-formedness"
    } else if xsd && problem.file.is_some() {
        "schema"
    } else {
        "validity"
    }
}

/// The offsets of the document whose line and column are wanted, in ascending order.
fn offsets(checked: &LargeValidation) -> Vec<usize> {
    let mut offsets = Vec::new();
    for problem in checked.validation.problems.iter().take(MAX_PROBLEMS) {
        if problem.file.is_none() {
            offsets.extend([problem.diagnostic.span.start, problem.diagnostic.span.end]);
        }
        if let Some(at) = problem.declaration.as_ref().filter(|at| at.file.is_none()) {
            offsets.push(at.range.start);
        }
    }
    offsets.sort_unstable();
    offsets.dedup();
    offsets
}
