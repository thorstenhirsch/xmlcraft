//! The text entities of a document's internal DTD subset, and the values that XML's references stand for.

use std::borrow::Cow;
use std::collections::HashMap;

use xmlcraft_dtd::{DoctypeInput, EntityValue, NoLoader, doctype_parts, parse_doctype};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode, char_ref_value};

/// An entity's replacement text is expanded no deeper than this, and no longer.
const MAX_DEPTH: usize = 16;
const MAX_ENTITY_BYTES: usize = 64 * 1024;
const MAX_ENTITIES: usize = 10_000;

/// The general entities of the internal subset whose replacement text is text (no markup), by name. External and unparsed entities,
/// and those that hold markup, are not among them: a reference to one is text that is not known here.
#[derive(Default)]
pub(crate) struct Entities(HashMap<String, String>);

impl Entities {
    pub(crate) fn of(root: &SyntaxNode) -> Self {
        let Some(parts) = doctype_parts(root) else { return Self::default() };
        let Some(doctype) = root.children().find(|n| n.kind() == SyntaxKind::Doctype) else { return Self::default() };
        let start = usize::from(doctype.text_range().start());
        let text = doctype.text().to_string();
        let internal = parts.subset.and_then(|range| {
            let relative = range.start.checked_sub(start)?..range.end.checked_sub(start)?;
            text.get(relative).map(|subset| (subset, range.start))
        });
        let read = parse_doctype(&DoctypeInput { external: None, internal, location: "" }, &mut NoLoader);
        let written: HashMap<&str, &str> = read
            .dtd
            .general_entities
            .iter()
            .filter(|e| e.notation.is_none())
            .filter_map(|e| match &e.value {
                EntityValue::Internal(value) => Some((e.name.as_str(), value.as_str())),
                EntityValue::External(_) => None,
            })
            .take(MAX_ENTITIES)
            .collect();
        let mut done = Self::default();
        let mut total = 0usize;
        for name in written.keys() {
            if let Some(value) = expand(name, &written, 0) {
                total = total.saturating_add(value.len());
                // (An entity bomb ends here: what is past the bound is not known.)
                if total > MAX_ENTITIES.saturating_mul(1024) {
                    break;
                }
                done.0.insert((*name).to_owned(), value);
            }
        }
        done
    }

    /// The text a reference (`&name;`, `&#10;`) stands for; `None` when it is not known.
    pub(crate) fn text_of<'a>(&'a self, reference: &str) -> Option<Cow<'a, str>> {
        let predefined = match reference {
            "&lt;" => Some("<"),
            "&gt;" => Some(">"),
            "&amp;" => Some("&"),
            "&quot;" => Some("\""),
            "&apos;" => Some("'"),
            _ => None,
        };
        if let Some(text) = predefined {
            return Some(Cow::Borrowed(text));
        }
        if reference.starts_with("&#") {
            return char_ref_value(reference).map(|c| Cow::Owned(c.to_string()));
        }
        let name = reference.strip_prefix('&')?.strip_suffix(';')?;
        self.0.get(name).map(|v| Cow::Borrowed(v.as_str()))
    }

    /// The value of an attribute as XML reads it (§3.3.3): a line end or a tab written as such is a space, then the references are
    /// replaced. `None` when it holds a reference whose text is not known.
    pub(crate) fn attribute_value(&self, written: &str) -> Option<String> {
        let spaced = normalize_line_ends(written);
        let spaced = if spaced.contains(['\n', '\t']) { Cow::Owned(spaced.replace(['\n', '\t'], " ")) } else { spaced };
        if !spaced.contains('&') {
            return Some(spaced.into_owned());
        }
        let mut out = String::with_capacity(spaced.len());
        let mut rest: &str = &spaced;
        while let Some(at) = rest.find('&') {
            out.push_str(rest.get(..at)?);
            let tail = rest.get(at..)?;
            let end = tail.find(';')?;
            let reference = tail.get(..=end)?;
            out.push_str(&self.text_of(reference)?);
            if out.len() > MAX_ENTITY_BYTES.saturating_mul(64) {
                return None;
            }
            rest = tail.get(end + 1..)?;
        }
        out.push_str(rest);
        Some(out)
    }
}

/// The replacement text of the entity `name` with the references in it replaced; `None` for one with markup, one that refers to an
/// entity that is not here, one that is recursive or too large.
fn expand(name: &str, written: &HashMap<&str, &str>, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    let value = written.get(name)?;
    let mut out = String::new();
    let mut rest: &str = value;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at)?);
        let tail = rest.get(at..)?;
        let end = tail.find(';')?;
        let reference = tail.get(..=end)?;
        if reference.starts_with("&#") {
            out.push(char_ref_value(reference)?);
        } else {
            match reference {
                "&lt;" => out.push('<'),
                "&gt;" => out.push('>'),
                "&amp;" => out.push('&'),
                "&quot;" => out.push('"'),
                "&apos;" => out.push('\''),
                _ => out.push_str(&expand(reference.strip_prefix('&')?.strip_suffix(';')?, written, depth + 1)?),
            }
        }
        if out.len() > MAX_ENTITY_BYTES {
            return None;
        }
        rest = tail.get(end + 1..)?;
    }
    out.push_str(rest);
    // A replacement text with markup is not text: what it holds is not looked into.
    (!value.contains('<') && out.len() <= MAX_ENTITY_BYTES).then_some(out)
}

/// Text as XML reads it: a line ends with one `\n`, however the file ends its lines (XML §2.11).
pub(crate) fn normalize_line_ends(text: &str) -> Cow<'_, str> {
    if !text.contains('\r') {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
}
