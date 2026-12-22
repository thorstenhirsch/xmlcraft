//! XmlCraft patch: what `xot` writes, with the characters a reader would change written as character references.
//!
//! Its writers put a tab or a line feed in an attribute value, and a carriage return anywhere, as they are; an XML reader takes the
//! first two for a space and the last for a line feed (XML 1.0 §2.11 and §3.3.3; Serialization 3.1 §5 asks for references).

fn reference(c: char) -> Option<&'static str> {
    match c {
        '\t' => Some("&#x9;"),
        '\n' => Some("&#xA;"),
        '\r' => Some("&#xD;"),
        _ => None,
    }
}

/// `xml`, as `xot` writes it (a `<` in content is escaped, and in an attribute value the quote around it), with those characters as
/// references. Comments, CDATA sections and processing instructions, which have none, stay as they are.
pub fn keep_white_space(xml: String) -> String {
    if !xml.contains(['\t', '\n', '\r']) {
        return xml;
    }
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml.as_str();
    while !rest.is_empty() {
        let verbatim = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")]
            .into_iter()
            .find(|(open, _)| rest.starts_with(open));
        let end = if let Some((open, close)) = verbatim {
            let end = rest.get(open.len()..).and_then(|r| r.find(close)).map_or(rest.len(), |at| {
                at.saturating_add(open.len()).saturating_add(close.len())
            });
            out.push_str(rest.get(..end).unwrap_or_default());
            end
        } else if rest.starts_with('<') {
            // A tag (or the DOCTYPE): the values are what is quoted.
            let mut quote = None;
            let mut end = rest.len();
            for (at, c) in rest.char_indices() {
                match (quote, reference(c)) {
                    (Some(_), Some(written)) => out.push_str(written),
                    _ => out.push(c),
                }
                match quote {
                    Some(q) if c == q => quote = None,
                    None if c == '"' || c == '\'' => quote = Some(c),
                    None if c == '>' => {
                        end = at.saturating_add(1);
                        break;
                    }
                    _ => {}
                }
            }
            end
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            for c in rest.get(..end).unwrap_or_default().chars() {
                match reference(c) {
                    Some(written) if c == '\r' => out.push_str(written),
                    _ => out.push(c),
                }
            }
            end
        };
        rest = rest.get(end..).unwrap_or_default();
    }
    out
}
