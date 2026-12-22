//! Editing XML catalogs (OASIS XML Catalogs 1.1): sending an identifier, a system identifier or a namespace to a file, written into a
//! catalog as a minimal edit, and listing what a catalog maps.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use xmlcraft_catalog::uri::{normalize_public, normalize_uri, unwrap_publicid_urn};
use xmlcraft_catalog::{Catalog, Entry};
use xmlcraft_syntax::{SyntaxKind, SyntaxNode, decode_references, parse};
use xmlcraft_text::Edit;
use xmlcraft_text::eol::LineEndings;

use crate::assign::relative_location;

/// A catalog that maps nothing yet.
pub const NEW_CATALOG: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<catalog xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\">\n</catalog>\n";

/// How deep `group` elements are looked into.
const MAX_DEPTH: usize = 64;

/// What is sent to a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingKind {
    /// A namespace name, or the address of a schema or another resource (`uri`).
    Uri,
    /// The system identifier of a DTD or an entity (`system`).
    System,
    /// The public identifier of a DTD or an entity (`public`).
    Public,
}

impl MappingKind {
    pub const ALL: [MappingKind; 3] = [MappingKind::Uri, MappingKind::System, MappingKind::Public];

    /// The element of the entry, which is also the kind's name.
    pub fn name(self) -> &'static str {
        match self {
            MappingKind::Uri => "uri",
            MappingKind::System => "system",
            MappingKind::Public => "public",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    fn key_attribute(self) -> &'static str {
        match self {
            MappingKind::Uri => "name",
            MappingKind::System => "systemId",
            MappingKind::Public => "publicId",
        }
    }

    /// Keys as catalogs compare them.
    fn comparable(self, key: &str) -> String {
        match self {
            MappingKind::Public => normalize_public(&unwrap_publicid_urn(key).unwrap_or_else(|| key.to_owned())),
            MappingKind::System | MappingKind::Uri => normalize_uri(key),
        }
    }
}

/// One line of what a catalog maps: the element's name, what it matches, and where that goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub kind: &'static str,
    pub key: String,
    pub target: String,
}

/// What `catalog` maps, in its order.
pub fn list(catalog: &Catalog) -> Vec<Listed> {
    catalog
        .entries()
        .iter()
        .map(|entry| {
            let (kind, key, target) = match entry {
                Entry::Public { id, uri, .. } => ("public", id, uri),
                Entry::System { id, uri } => ("system", id, uri),
                Entry::RewriteSystem { start, prefix } => ("rewriteSystem", start, prefix),
                Entry::SystemSuffix { suffix, uri } => ("systemSuffix", suffix, uri),
                Entry::DelegatePublic { start, catalog, .. } => ("delegatePublic", start, catalog),
                Entry::DelegateSystem { start, catalog } => ("delegateSystem", start, catalog),
                Entry::Uri { name, uri } => ("uri", name, uri),
                Entry::RewriteUri { start, prefix } => ("rewriteURI", start, prefix),
                Entry::UriSuffix { suffix, uri } => ("uriSuffix", suffix, uri),
                Entry::DelegateUri { start, catalog } => ("delegateURI", start, catalog),
                Entry::NextCatalog { catalog } => return Listed { kind: "nextCatalog", key: String::new(), target: catalog.clone() },
            };
            Listed { kind, key: key.clone(), target: target.clone() }
        })
        .collect()
}

/// What the catalog `text`, found at `location`, maps, and what was left out of it; why it is not a catalog otherwise.
pub fn read(text: &str, location: &str) -> Result<(Vec<Listed>, Vec<String>), String> {
    let catalog = Catalog::parse(text, location).map_err(|e| e.to_string())?;
    Ok((list(&catalog), catalog.warnings().to_vec()))
}

/// A path as a URI reference writes it: everything that may not stand as itself in a segment is percent-escaped.
fn escaped(path: &str, keep_colon: bool) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/!$&'()*+,;=@".contains(&byte) || (keep_colon && byte == b':') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The `file:` URI of an absolute path.
fn file_uri(path: &str) -> String {
    let slashed = if cfg!(windows) { path.replace('\\', "/") } else { path.to_owned() };
    let rooted = if slashed.starts_with('/') { slashed } else { format!("/{slashed}") };
    format!("file://{}", escaped(&rooted, cfg!(windows)))
}

/// How the catalog `text`, which is the file `catalog`, writes the place of `file`: from its own folder when they are on the same root
/// (and the catalog does not set another base with `xml:base`), else as a `file:` URI.
pub fn reference_to(text: &str, catalog: &Path, file: &Path) -> String {
    // Windows gives a path back from `canonicalize` as `\\?\C:\…`, which is the same place as `C:\…` but not the same text.
    let plain = |path: &Path| match cfg!(windows) {
        true => PathBuf::from(xmlcraft_resolve::without_verbatim(&path.to_string_lossy())),
        false => path.to_path_buf(),
    };
    let (catalog, file) = (&plain(catalog), &plain(file));
    let rebased = root_of(&parse(text).syntax()).is_some_and(|root| attributes(&root).iter().any(|a| a.name == "xml:base"));
    let same_root = catalog.components().next() == file.components().next()
        && matches!(file.components().next(), Some(Component::RootDir | Component::Prefix(_)));
    if rebased || !same_root { file_uri(&file.to_string_lossy()) } else { escaped(&relative_location(catalog, file), false) }
}

struct Attribute {
    name: String,
    /// The value between its quotes.
    value: Range<usize>,
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

fn root_of(syntax: &SyntaxNode) -> Option<SyntaxNode> {
    syntax.children().find(|c| c.kind() == SyntaxKind::Element)
}

fn start_tag(element: &SyntaxNode) -> Option<SyntaxNode> {
    element.children().find(|c| c.kind() == SyntaxKind::StartTag)
}

fn name_of(element: &SyntaxNode) -> Option<String> {
    let tag = start_tag(element)?;
    tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name).map(|t| t.text().to_owned())
}

fn attributes(element: &SyntaxNode) -> Vec<Attribute> {
    let Some(tag) = start_tag(element) else { return Vec::new() };
    tag.children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .filter_map(|attribute| {
            let name = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            let value = range_of(&attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue)?);
            // (The document has no errors: a value is in its quotes.)
            let inner = value.start.saturating_add(1)..value.end.saturating_sub(1).max(value.start.saturating_add(1));
            Some(Attribute { name: name.text().to_owned(), value: inner })
        })
        .collect()
}

/// The entry of `kind` that matches `key`, in `element` or its groups: where its `uri` value is.
fn entry_of(text: &str, element: &SyntaxNode, wanted: &str, kind: MappingKind, key: &str, depth: usize) -> Option<Range<usize>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let prefixed = |local: &str| wanted.rsplit_once(':').map_or_else(|| local.to_owned(), |(prefix, _)| format!("{prefix}:{local}"));
    for child in element.children().filter(|c| c.kind() == SyntaxKind::Element) {
        let Some(name) = name_of(&child) else { continue };
        if name == prefixed("group") {
            if let Some(found) = entry_of(text, &child, wanted, kind, key, depth.saturating_add(1)) {
                return Some(found);
            }
            continue;
        }
        if name != wanted {
            continue;
        }
        let attributes = attributes(&child);
        let value = |name: &str| attributes.iter().find(|a| a.name == name).map(|a| a.value.clone());
        let matches = value(kind.key_attribute()).and_then(|r| text.get(r)).is_some_and(|k| kind.comparable(&decode_references(k)) == key);
        if matches && let Some(uri) = value("uri") {
            return Some(uri);
        }
    }
    None
}

fn in_attribute(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;")
}

/// The edits that make the catalog `text` send `key` to `reference` (a URI reference, as it is to be written): the `uri` of the entry
/// that matches the key changed, or an entry added before the end of the catalog; none when it says so already.
pub fn add_mapping(text: &str, kind: MappingKind, key: &str, reference: &str) -> Result<Vec<Edit>, String> {
    if key.trim().is_empty() || key.chars().any(char::is_control) {
        return Err("what is to be mapped is empty or has a control character".to_owned());
    }
    if reference.is_empty() || reference.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("where it goes is empty or has a space, which a URI writes as %20".to_owned());
    }
    Catalog::parse(text, "").map_err(|e| e.to_string())?;
    let syntax = parse(text).syntax();
    let root = root_of(&syntax).ok_or("the catalog has no root element")?;
    let root_name = name_of(&root).ok_or("the root element has no name")?;
    let wanted = root_name.rsplit_once(':').map_or_else(|| kind.name().to_owned(), |(prefix, _)| format!("{prefix}:{}", kind.name()));
    if let Some(value) = entry_of(text, &root, &wanted, kind, &kind.comparable(key), 0) {
        let new = in_attribute(reference);
        return Ok(if text.get(value.clone()) == Some(new.as_str()) { Vec::new() } else { vec![Edit { range: value, text: new }] });
    }
    let entry = format!("<{wanted} {}=\"{}\" uri=\"{}\"/>", kind.key_attribute(), in_attribute(key), in_attribute(reference));
    let eol = LineEndings::count(text).dominant().as_str();
    let line_start = |at: usize| text.get(..at).and_then(|before| before.rfind(['\n', '\r'])).map_or(0, |i| i.saturating_add(1));
    let blank_before = |at: usize| text.get(line_start(at)..at).filter(|before| before.trim().is_empty());
    // As the last entry that has a line of its own is indented.
    let indent =
        root.children().filter(|c| c.kind() == SyntaxKind::Element).filter_map(|child| blank_before(range_of(&child).start)).last().unwrap_or("  ");
    if let Some(end) = root.children().find(|c| c.kind() == SyntaxKind::EndTag) {
        let end = range_of(&end).start;
        return Ok(vec![match blank_before(end) {
            Some(_) => Edit::insert(line_start(end), format!("{indent}{entry}{eol}")),
            None => Edit::insert(end, format!("{eol}{indent}{entry}{eol}")),
        }]);
    }
    // `<catalog …/>`: the element is opened for its first entry.
    let tag = start_tag(&root).ok_or("the root element has no start tag")?;
    let close = tag
        .children_with_tokens()
        .filter_map(|c| c.into_token())
        .find(|t| t.kind() == SyntaxKind::SlashGt)
        .ok_or("the catalog element is not closed")?;
    let close = usize::from(close.text_range().start())..usize::from(close.text_range().end());
    Ok(vec![Edit { range: close, text: format!(">{eol}{indent}{entry}{eol}</{root_name}>") }])
}

#[cfg(test)]
mod tests {

    use super::*;

    fn apply(text: &str, edits: &[Edit]) -> String {
        xmlcraft_text::apply_edits(text, edits)
    }

    fn mapped(text: &str, kind: MappingKind, key: &str, reference: &str) -> String {
        apply(text, &add_mapping(text, kind, key, reference).expect("maps"))
    }

    fn lists(text: &str) -> Vec<(&'static str, String, String)> {
        list(&Catalog::parse(text, "file:///c/catalog.xml").expect("a catalog")).into_iter().map(|l| (l.kind, l.key, l.target)).collect()
    }

    #[test]
    fn an_entry_is_added_as_the_others_are_indented_and_read_back() {
        let text = mapped(NEW_CATALOG, MappingKind::Uri, "urn:a&b", "a.xsd");
        assert_eq!(text, NEW_CATALOG.replace("</catalog>", "  <uri name=\"urn:a&amp;b\" uri=\"a.xsd\"/>\n</catalog>"));
        let text = mapped(&text, MappingKind::Public, "-//X//DTD  Y//EN", "y.dtd");
        let text = mapped(&text, MappingKind::System, "http://example.com/y.dtd", "y.dtd");
        assert_eq!(
            lists(&text),
            [
                ("uri", "urn:a&b".to_owned(), "file:///c/a.xsd".to_owned()),
                ("public", "-//X//DTD Y//EN".to_owned(), "file:///c/y.dtd".to_owned()),
                ("system", "http://example.com/y.dtd".to_owned(), "file:///c/y.dtd".to_owned()),
            ]
        );
    }

    #[test]
    fn a_key_that_is_mapped_already_is_sent_elsewhere_and_nothing_else_changes() {
        let text = "<?xml version='1.0'?>\r\n<c:catalog xmlns:c='urn:oasis:names:tc:entity:xmlns:xml:catalog'>\r\n\t<!-- ours -->\r\n\t<c:group>\r\n\t\t<c:public publicId='-//X//DTD Y//EN' uri='old.dtd'/>\r\n\t</c:group>\r\n</c:catalog>\r\n";
        // The same public identifier, written with more white space: it is one key.
        let edited = mapped(text, MappingKind::Public, "-//X//DTD   Y//EN", "new.dtd");
        assert_eq!(edited, text.replace("old.dtd", "new.dtd"));
        assert!(add_mapping(&edited, MappingKind::Public, "-//X//DTD Y//EN", "new.dtd").expect("maps").is_empty());
        // Another key is added, with the prefix and the line endings of the file.
        let more = mapped(&edited, MappingKind::Uri, "urn:z", "z.xsd");
        assert_eq!(more, edited.replace("</c:catalog>", "\t<c:uri name=\"urn:z\" uri=\"z.xsd\"/>\r\n</c:catalog>"));
    }

    #[test]
    fn an_empty_catalog_element_and_a_tag_on_one_line_are_opened() {
        let ns = "xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\"";
        assert_eq!(
            mapped(&format!("<catalog {ns}/>"), MappingKind::Uri, "n", "f"),
            format!("<catalog {ns}>\n  <uri name=\"n\" uri=\"f\"/>\n</catalog>")
        );
        assert_eq!(
            mapped(&format!("<catalog {ns}></catalog>"), MappingKind::Uri, "n", "f"),
            format!("<catalog {ns}>\n  <uri name=\"n\" uri=\"f\"/>\n</catalog>")
        );
    }

    #[test]
    fn what_is_not_a_catalog_or_cannot_be_written_is_refused() {
        for (text, key, reference) in [
            ("<a/>", "n", "f"),
            ("<catalog", "n", "f"),
            ("", "n", "f"),
            (NEW_CATALOG, "", "f"),
            (NEW_CATALOG, "a\nb", "f"),
            (NEW_CATALOG, "n", ""),
            (NEW_CATALOG, "n", "a b"),
        ] {
            assert!(add_mapping(text, MappingKind::Uri, key, reference).is_err(), "{text:?} {key:?} {reference:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_written_from_the_folder_of_the_catalog_with_what_a_uri_cannot_hold_escaped() {
        let catalog = std::path::PathBuf::from("/w/conf/catalog.xml");
        assert_eq!(reference_to(NEW_CATALOG, &catalog, Path::new("/w/schemas/a b#1:2.xsd")), "../schemas/a%20b%231%3A2.xsd");
        let based = "<catalog xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\" xml:base=\"other/\"/>";
        assert_eq!(reference_to(based, &catalog, Path::new("/w/a.xsd")), "file:///w/a.xsd");
        // What was written is read back as the file.
        let reference = reference_to(NEW_CATALOG, &catalog, Path::new("/w/conf/é x.xsd"));
        let text = mapped(NEW_CATALOG, MappingKind::Uri, "n", &reference);
        let read = list(&Catalog::parse(&text, "file:///w/conf/catalog.xml").expect("a catalog"));
        assert_eq!(xmlcraft_resolve::file_path(&read[0].target).as_deref(), Some("/w/conf/é x.xsd"));
    }

    #[cfg(windows)]
    #[test]
    fn both_spellings_of_a_windows_path_are_one_place() {
        let catalog = Path::new(r"C:\w\conf\catalog.xml");
        assert_eq!(reference_to(NEW_CATALOG, catalog, Path::new(r"\\?\C:\w\schemas\a b.xsd")), "../schemas/a%20b.xsd");
        assert_eq!(reference_to(NEW_CATALOG, catalog, Path::new(r"\\?\D:\a.xsd")), "file:///D:/a.xsd");
    }
}
