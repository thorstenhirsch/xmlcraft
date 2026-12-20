//! XmlCraft patch: `fn:unparsed-text`, `fn:unparsed-text-lines`, `fn:unparsed-text-available` (F&O 3.1 §14.6) and `fn:json-doc`
//! (§17.5.3), written from the specification. The text is read only through the embedder's
//! [`crate::context::TextResources`]; the engine opens no file and no connection.

use xee_xpath_macros::xpath_fn;

use crate::context::DynamicContext;
use crate::error;
use crate::function;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::sequence;
use crate::wrap_xpath_fn;

/// The largest resource read (more is FOUT1170: it cannot be retrieved here).
const MAX_RESOURCE_BYTES: usize = 64 * 1024 * 1024;

fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// Decode `bytes`: a byte order mark first, then the encoding asked for, then UTF-8 (F&O 3.1 §14.6.1).
fn decode(bytes: &[u8], encoding: Option<&str>) -> error::Result<String> {
    let asked = encoding.map(|e| e.trim().to_ascii_lowercase());
    let known = |e: &str| {
        matches!(
            e,
            "utf-8"
                | "utf8"
                | "utf-16"
                | "utf-16le"
                | "utf-16be"
                | "iso-8859-1"
                | "latin1"
                | "us-ascii"
                | "ascii"
        )
    };
    if let Some(e) = &asked {
        if !known(e) {
            return Err(error::Error::FOUT1190);
        }
    }
    let utf16 = |data: &[u8], big: bool| -> error::Result<String> {
        if data.len() % 2 != 0 {
            return Err(error::Error::FOUT1190);
        }
        let units = data.chunks_exact(2).map(|c| match c {
            [a, b] if big => u16::from_be_bytes([*a, *b]),
            [a, b] => u16::from_le_bytes([*a, *b]),
            _ => 0,
        });
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| error::Error::FOUT1190)
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8(rest.to_vec()).map_err(|_| error::Error::FOUT1190)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, true)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, false)?
    } else {
        match asked.as_deref() {
            Some("utf-16") | Some("utf-16be") => utf16(bytes, true)?,
            Some("utf-16le") => utf16(bytes, false)?,
            Some("iso-8859-1") | Some("latin1") => bytes.iter().map(|b| char::from(*b)).collect(),
            Some("us-ascii") | Some("ascii") => {
                if !bytes.is_ascii() {
                    return Err(error::Error::FOUT1190);
                }
                bytes.iter().map(|b| char::from(*b)).collect()
            }
            _ => String::from_utf8(bytes.to_vec()).map_err(|_| error::Error::FOUT1190)?,
        }
    };
    if !text.chars().all(is_xml_char) {
        return Err(error::Error::FOUT1190);
    }
    Ok(text)
}

/// The text of the resource `href` names.
fn read_text(
    context: &DynamicContext,
    href: &str,
    encoding: Option<&str>,
) -> error::Result<String> {
    // A fragment identifier, or something that is not a URI reference, is FOUT1170.
    if href.contains('#') {
        return Err(error::Error::FOUT1170);
    }
    let _: &iri_string::types::IriReferenceStr =
        href.try_into().map_err(|_| error::Error::FOUT1170)?;
    let bytes = match context.text_resource(href) {
        Some(Ok(bytes)) => bytes,
        Some(Err(_)) | None => return Err(error::Error::FOUT1170),
    };
    if bytes.len() > MAX_RESOURCE_BYTES {
        return Err(error::Error::FOUT1170);
    }
    crate::limits::string(bytes.len())?;
    decode(&bytes, encoding)
}

/// The lines of a text: separated by CRLF, CR or LF; a line break at the end ends the last line (no empty line after it).
fn lines(text: &str) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let body = normalized.strip_suffix('\n').unwrap_or(&normalized);
    if normalized.is_empty() {
        return Vec::new();
    }
    body.split('\n').map(str::to_owned).collect()
}

#[xpath_fn("fn:unparsed-text($href as xs:string?) as xs:string?")]
fn unparsed_text1(context: &DynamicContext, href: Option<&str>) -> error::Result<Option<String>> {
    href.map(|h| read_text(context, h, None)).transpose()
}

#[xpath_fn("fn:unparsed-text($href as xs:string?, $encoding as xs:string) as xs:string?")]
fn unparsed_text2(
    context: &DynamicContext,
    href: Option<&str>,
    encoding: &str,
) -> error::Result<Option<String>> {
    href.map(|h| read_text(context, h, Some(encoding)))
        .transpose()
}

#[xpath_fn("fn:unparsed-text-lines($href as xs:string?) as xs:string*")]
fn unparsed_text_lines1(
    context: &DynamicContext,
    href: Option<&str>,
) -> error::Result<Vec<String>> {
    Ok(href
        .map(|h| read_text(context, h, None))
        .transpose()?
        .map(|t| lines(&t))
        .unwrap_or_default())
}

#[xpath_fn("fn:unparsed-text-lines($href as xs:string?, $encoding as xs:string) as xs:string*")]
fn unparsed_text_lines2(
    context: &DynamicContext,
    href: Option<&str>,
    encoding: &str,
) -> error::Result<Vec<String>> {
    Ok(href
        .map(|h| read_text(context, h, Some(encoding)))
        .transpose()?
        .map(|t| lines(&t))
        .unwrap_or_default())
}

#[xpath_fn("fn:unparsed-text-available($href as xs:string?) as xs:boolean")]
fn unparsed_text_available1(context: &DynamicContext, href: Option<&str>) -> bool {
    href.is_some_and(|h| read_text(context, h, None).is_ok())
}

#[xpath_fn("fn:unparsed-text-available($href as xs:string?, $encoding as xs:string) as xs:boolean")]
fn unparsed_text_available2(context: &DynamicContext, href: Option<&str>, encoding: &str) -> bool {
    href.is_some_and(|h| read_text(context, h, Some(encoding)).is_ok())
}

#[xpath_fn("fn:json-doc($href as xs:string?) as item()?")]
fn json_doc1(
    context: &DynamicContext,
    href: Option<&str>,
) -> error::Result<Option<sequence::Item>> {
    let Some(href) = href else { return Ok(None) };
    let text = read_text(context, href, None)?;
    super::json::parse_json1(Some(&text))
}

#[xpath_fn("fn:json-doc($href as xs:string?, $options as map(*)) as item()?")]
fn json_doc2(
    context: &DynamicContext,
    interpreter: &mut Interpreter,
    href: Option<&str>,
    options: function::Map,
) -> error::Result<Option<sequence::Item>> {
    let Some(href) = href else { return Ok(None) };
    let text = read_text(context, href, None)?;
    super::json::parse_json2(context, interpreter, Some(&text), options)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(unparsed_text1),
        wrap_xpath_fn!(unparsed_text2),
        wrap_xpath_fn!(unparsed_text_lines1),
        wrap_xpath_fn!(unparsed_text_lines2),
        wrap_xpath_fn!(unparsed_text_available1),
        wrap_xpath_fn!(unparsed_text_available2),
        wrap_xpath_fn!(json_doc1),
        wrap_xpath_fn!(json_doc2),
    ]
}
