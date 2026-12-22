//! Where the rule that a validity problem breaks is declared, with the text it is declared in. The texts are kept while the DTD and
//! the schema documents are read, so that a reader can be taken to a declaration and told that it has moved, and so that a schema
//! that is no file (a bundled or a downloaded one) can still be shown.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use xmlcraft_dtd::{LoadRequest as SubsetRequest, Loaded as SubsetLoaded, SubsetLoader};
use xmlcraft_validate::Declaration;
use xmlcraft_xsd::{LoadRequest, Loaded, SchemaLoader};

/// Where a rule is declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclarationPlace {
    /// Where the declaring text was read from; none for the document itself (a declaration of its internal DTD subset).
    pub file: Option<String>,
    /// The declaration, as byte offsets of that text.
    pub range: Range<usize>,
    /// The declaring text as it was read; none for the document itself.
    pub text: Option<Arc<str>>,
}

impl DeclarationPlace {
    /// What of the declaration is pointed at in `text`, the text it is declared in: the start tag or the DTD declaration it begins
    /// with, or the whole range for one that begins with neither (the test of an XSD 1.1 assertion). `None` when the range is not
    /// in the text.
    pub fn head_in<'t>(&self, text: &'t str) -> Option<(Range<usize>, &'t str)> {
        let all = text.get(self.range.clone())?;
        let end = if all.starts_with('<') { end_of_tag(all) } else { all.len() };
        let head = all.get(..end)?;
        Some((self.range.start..self.range.start.saturating_add(end), head))
    }
}

/// The length of the tag or declaration `text` begins with: up to the first `>` that is not in a quoted value or in a comment of a
/// DTD declaration (the whole text when there is none).
fn end_of_tag(text: &str) -> usize {
    let mut quote = None;
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), c) if c == open => quote = None,
            (None, '>') => return at.saturating_add(1),
            _ => {}
        }
    }
    text.len()
}

/// A loader that keeps what another one reads.
pub(crate) struct Recording<'a, L: ?Sized> {
    inner: &'a mut L,
    texts: HashMap<String, Arc<str>>,
}

impl<'a, L: ?Sized> Recording<'a, L> {
    pub(crate) fn new(inner: &'a mut L) -> Self {
        Self { inner, texts: HashMap::new() }
    }

    /// The declaration `found`, which is in the text read from `locations[found.document]`; `None` when that text was not read here
    /// or does not hold the range.
    pub(crate) fn place(&self, found: &Option<Declaration>, locations: &[String]) -> Option<DeclarationPlace> {
        let found = found.as_ref()?;
        let location = locations.get(found.document)?;
        let text = self.texts.get(location)?;
        text.get(found.range.clone())?;
        Some(DeclarationPlace { file: Some(location.clone()), range: found.range.clone(), text: Some(text.clone()) })
    }
}

impl SchemaLoader for Recording<'_, dyn SchemaLoader + '_> {
    fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
        let loaded = self.inner.load(request)?;
        self.texts.insert(loaded.location.clone(), Arc::from(loaded.text.as_str()));
        Ok(loaded)
    }

    fn identity(&self, location: &str) -> String {
        self.inner.identity(location)
    }
}

impl SubsetLoader for Recording<'_, dyn SubsetLoader + '_> {
    fn load(&mut self, request: &SubsetRequest<'_>) -> Result<SubsetLoaded, String> {
        let loaded = self.inner.load(request)?;
        self.texts.insert(loaded.location.clone(), Arc::from(loaded.text.as_str()));
        Ok(loaded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(text: &str, range: Range<usize>) -> Option<&str> {
        DeclarationPlace { file: None, range, text: None }.head_in(text).map(|(_, head)| head)
    }

    #[test]
    fn the_head_of_a_declaration_is_its_start_tag_or_all_of_it() {
        let text = "<a x=\">\" y='>'><b/></a>";
        assert_eq!(head(text, 0..text.len()), Some("<a x=\">\" y='>'>"));
        assert_eq!(head("x <e n=\"1\"/> y", 2..12), Some("<e n=\"1\"/>"));
        assert_eq!(head("test=\"@a lt 3\"", 6..13), Some("@a lt 3"));
        assert_eq!(head("<!ELEMENT a (b)>", 0..16), Some("<!ELEMENT a (b)>"));
        assert_eq!(head("<a", 0..2), Some("<a"), "no end: all of it");
        assert_eq!(head("<a/>", 2..9), None, "not in the text");
        assert_eq!(head("é<a/>", 1..3), None, "not on a character boundary");
    }
}
