//! What a schema document may name: the values of `type`, `base`, `ref` and the like are the components the schema declares, those of the
//! schemas it includes and imports, and the built-in types. The text is read as it is being typed (the lossless tree does not need it to
//! be a valid schema, or even well-formed).

use std::collections::{BTreeMap, HashSet};

use xmlcraft_syntax::{SyntaxKind, SyntaxNode, decode_references, parse};

const XSD_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema";

/// The most documents followed through `include` and `import`.
const MAX_DOCUMENTS: usize = 100;
/// The most text of those documents read.
const MAX_LOADED: usize = 16 * 1024 * 1024;
/// The most components offered.
const MAX_OFFERS: usize = 5_000;
/// The most characters of a component's documentation.
const MAX_DOCUMENTATION: usize = 400;
/// How far before the caret the start of its tag is looked for.
const LOOK_BACK: usize = 4096;

/// The built-in types, without `anyType`.
const SIMPLE_TYPES: [&str; 47] = [
    "string",
    "boolean",
    "decimal",
    "integer",
    "int",
    "long",
    "short",
    "byte",
    "nonNegativeInteger",
    "positiveInteger",
    "unsignedLong",
    "unsignedInt",
    "unsignedShort",
    "unsignedByte",
    "nonPositiveInteger",
    "negativeInteger",
    "double",
    "float",
    "date",
    "dateTime",
    "time",
    "duration",
    "gYear",
    "gYearMonth",
    "gMonth",
    "gMonthDay",
    "gDay",
    "anyURI",
    "QName",
    "NOTATION",
    "base64Binary",
    "hexBinary",
    "normalizedString",
    "token",
    "language",
    "NMTOKEN",
    "NMTOKENS",
    "Name",
    "NCName",
    "ID",
    "IDREF",
    "IDREFS",
    "ENTITY",
    "ENTITIES",
    "anySimpleType",
    "dateTimeStamp",
    "yearMonthDuration",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Component {
    SimpleType,
    ComplexType,
    Element,
    Attribute,
    Group,
    AttributeGroup,
    /// A `key` or a `unique`, which a `keyref` refers to.
    Key,
}

impl Component {
    fn of(local: &str) -> Option<Self> {
        Some(match local {
            "simpleType" => Self::SimpleType,
            "complexType" => Self::ComplexType,
            "element" => Self::Element,
            "attribute" => Self::Attribute,
            "group" => Self::Group,
            "attributeGroup" => Self::AttributeGroup,
            "key" | "unique" => Self::Key,
            _ => return None,
        })
    }

    fn described(self) -> &'static str {
        match self {
            Self::SimpleType => "simple type",
            Self::ComplexType => "complex type",
            Self::Element => "element",
            Self::Attribute => "attribute",
            Self::Group => "group",
            Self::AttributeGroup => "attribute group",
            Self::Key => "key",
        }
    }
}

/// One value that may be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The name as it is written where the caret is (with the prefix in scope there).
    pub value: String,
    /// What it is.
    pub detail: &'static str,
    /// What its `documentation` says.
    pub info: String,
    /// The namespace declaration the name needs, when no prefix in scope says its namespace.
    pub declare: Option<Declare>,
}

/// A namespace declaration to add with a value: the attribute, and where it goes (after the name of the root element).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declare {
    pub at: usize,
    pub text: String,
}

/// Whether an attribute of this name names a component on some element of a schema. Cheap: asked before the text is read.
pub fn is_reference(attribute: &str) -> bool {
    matches!(attribute, "type" | "base" | "ref" | "itemType" | "memberTypes" | "substitutionGroup" | "refer" | "defaultAttributes")
}

/// A prefix that is not taken: `tns` for the schema's own namespace, else `ns1`, `ns2`, ….
fn free_prefix(own: bool, taken: impl Fn(&str) -> bool) -> Option<String> {
    if own && !taken("tns") {
        return Some("tns".to_owned());
    }
    (1..=10_000u32).map(|i| format!("ns{i}")).find(|p| !taken(p))
}

/// Reads the document at `location`, as a document at `base` names it: where it was found and its text.
pub type Load<'a> = dyn FnMut(&str, &str) -> Option<(String, String)> + 'a;

struct Declared {
    namespace: String,
    name: String,
    component: Component,
    info: String,
}

fn local(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn start_tag(element: &SyntaxNode) -> Option<SyntaxNode> {
    element.children().find(|c| c.kind() == SyntaxKind::StartTag)
}

fn name_of(element: &SyntaxNode) -> Option<String> {
    start_tag(element)?.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name).map(|t| t.text().to_owned())
}

fn attributes(element: &SyntaxNode) -> Vec<(String, String)> {
    let Some(tag) = start_tag(element) else { return Vec::new() };
    tag.children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .filter_map(|attribute| {
            let name = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            let value = attribute.children().find(|c| c.kind() == SyntaxKind::AttrValue)?.text().to_string();
            let inner = value.strip_prefix(['"', '\'']).unwrap_or(&value);
            let inner = inner.strip_suffix(['"', '\'']).unwrap_or(inner);
            Some((name.text().to_owned(), decode_references(inner)))
        })
        .collect()
}

fn attribute<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// The text of the `documentation` of `element`'s annotation, on one line.
fn documentation(element: &SyntaxNode) -> String {
    let child =
        |of: &SyntaxNode, wanted: &str| of.children().find(|c| c.kind() == SyntaxKind::Element && name_of(c).is_some_and(|n| local(&n) == wanted));
    let Some(documentation) = child(element, "annotation").and_then(|a| child(&a, "documentation")) else { return String::new() };
    let mut out = String::new();
    for token in documentation.descendants_with_tokens().filter_map(|c| c.into_token()) {
        if !matches!(token.kind(), SyntaxKind::Text | SyntaxKind::CdataText | SyntaxKind::EntityRef | SyntaxKind::CharRef) {
            continue;
        }
        let text = decode_references(token.text());
        for c in text.chars() {
            let c = if c.is_whitespace() { ' ' } else { c };
            if !(c == ' ' && (out.is_empty() || out.ends_with(' '))) {
                out.push(c);
            }
            if out.len() >= MAX_DOCUMENTATION {
                out.push('…');
                return out;
            }
        }
    }
    out.truncate(out.trim_end().len());
    out
}

/// The global declarations of the schema whose root is `root`, and the documents it names: (location, namespace of an import).
fn read(root: &SyntaxNode, namespace: &str, out: &mut Vec<Declared>, named: &mut Vec<(String, Option<String>)>) {
    let mut add = |element: &SyntaxNode| {
        let Some(kind) = name_of(element).as_deref().and_then(|n| Component::of(local(n))) else { return };
        if let Some(name) = attribute(&attributes(element), "name").filter(|n| !n.is_empty()) {
            out.push(Declared { namespace: namespace.to_owned(), name: name.to_owned(), component: kind, info: documentation(element) });
        }
    };
    for child in root.children().filter(|c| c.kind() == SyntaxKind::Element) {
        let Some(name) = name_of(&child) else { continue };
        match local(&name) {
            directive @ ("include" | "redefine" | "override" | "import") => {
                let attributes = attributes(&child);
                if let Some(location) = attribute(&attributes, "schemaLocation") {
                    let import = (directive == "import").then(|| attribute(&attributes, "namespace").unwrap_or_default().to_owned());
                    named.push((location.to_owned(), import));
                }
                // What a redefinition declares replaces what the document it names declares: it counts as declared here.
                child.children().filter(|c| c.kind() == SyntaxKind::Element).for_each(|c| add(&c));
            }
            _ if Component::of(local(&name)) != Some(Component::Key) => add(&child),
            _ => {}
        }
    }
    // Keys are declared inside elements, and their names are one space all the same.
    root.descendants()
        .filter(|n| n.kind() == SyntaxKind::Element && name_of(n).is_some_and(|n| matches!(local(&n), "key" | "unique")))
        .for_each(|n| add(&n));
}

fn schema_root(syntax: &SyntaxNode) -> Option<SyntaxNode> {
    let root = syntax.children().find(|c| c.kind() == SyntaxKind::Element)?;
    let name = name_of(&root)?;
    let prefix = name.rsplit_once(':').map(|(p, _)| p);
    let declaration = prefix.map_or_else(|| "xmlns".to_owned(), |p| format!("xmlns:{p}"));
    (local(&name) == "schema" && attribute(&attributes(&root), &declaration) == Some(XSD_NAMESPACE)).then_some(root)
}

/// The elements the attribute of `element` may name, by the element's and the attribute's local names.
fn wanted(element: &str, attribute: &str) -> Option<&'static [Component]> {
    use Component::{Attribute, AttributeGroup, ComplexType, Element, Group, Key, SimpleType};
    Some(match (element, attribute) {
        ("attribute", "type") | ("list", "itemType") | ("union", "memberTypes") => &[SimpleType],
        ("element" | "alternative", "type") | ("restriction" | "extension", "base") => &[SimpleType, ComplexType],
        ("element", "ref") | ("element", "substitutionGroup") => &[Element],
        ("attribute", "ref") => &[Attribute],
        ("group", "ref") => &[Group],
        ("attributeGroup", "ref") | ("schema", "defaultAttributes") => &[AttributeGroup],
        ("keyref", "refer") => &[Key],
        _ => return None,
    })
}

/// What may be written as the value of `attribute` in the tag around `offset` of the schema document `text`, which is at `base`; none
/// when the attribute there does not name a component, or `text` is not a schema.
pub fn references(text: &str, offset: usize, attribute_name: &str, base: &str, load: &mut Load<'_>) -> Option<Vec<Offer>> {
    // The tag the caret is in, from its `<`.
    let before = text.get(..offset)?;
    let from = (before.len().saturating_sub(LOOK_BACK)..=before.len()).find(|i| before.is_char_boundary(*i))?;
    let tag = from + before.get(from..)?.rfind('<')?;
    let element = text.get(tag + 1..offset)?.split(|c: char| c.is_whitespace() || c == '/' || c == '>').next()?;
    let components = wanted(local(element), attribute_name)?;

    let syntax = parse(text).syntax();
    let root = schema_root(&syntax)?;
    // The namespaces in scope at the tag: the outermost first, so that an inner declaration wins.
    let mut scope: BTreeMap<String, String> = BTreeMap::new();
    let at_tag = syntax
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::Element && usize::from(n.text_range().start()) <= tag && tag < usize::from(n.text_range().end()))
        .last()
        .unwrap_or_else(|| root.clone());
    let mut chain: Vec<SyntaxNode> = at_tag.ancestors().filter(|n| n.kind() == SyntaxKind::Element).collect();
    chain.reverse();
    for node in &chain {
        for (name, value) in attributes(node) {
            if name == "xmlns" {
                scope.insert(String::new(), value);
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                scope.insert(prefix.to_owned(), value);
            }
        }
    }
    let target = attribute(&attributes(&root), "targetNamespace").unwrap_or_default().to_owned();

    let mut declared = Vec::new();
    let mut named = Vec::new();
    read(&root, &target, &mut declared, &mut named);
    // The documents it includes and imports, and theirs. (An included document without a namespace takes the includer's.)
    let mut queue: Vec<(String, Option<String>, String, String)> =
        named.into_iter().map(|(location, import)| (location, import, base.to_owned(), target.clone())).collect();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let (mut loaded, mut size) = (0usize, 0usize);
    let mut next = 0;
    while let Some((location, import, from, namespace)) = queue.get(next).cloned() {
        next += 1;
        if loaded >= MAX_DOCUMENTS || size >= MAX_LOADED {
            break;
        }
        let Some((found, content)) = load(&location, &from) else { continue };
        loaded += 1;
        size = size.saturating_add(content.len());
        let syntax = parse(&content).syntax();
        let Some(other) = schema_root(&syntax) else { continue };
        let own = attribute(&attributes(&other), "targetNamespace").map(str::to_owned);
        let namespace = own.unwrap_or(if import.is_some() { String::new() } else { namespace });
        if !seen.insert((found.clone(), namespace.clone())) {
            continue;
        }
        let mut further = Vec::new();
        read(&other, &namespace, &mut declared, &mut further);
        queue.extend(further.into_iter().map(|(location, import)| (location, import, found.clone(), namespace.clone())));
    }

    let root_name_end = start_tag(&root)
        .and_then(|tag| tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name))
        .map(|name| usize::from(name.text_range().end()));
    // The prefixes made up for namespaces that no prefix in scope says: one each.
    let mut new_prefixes: BTreeMap<String, String> = BTreeMap::new();
    // How a name of `namespace` is written here, and the declaration it then needs; none when it cannot be written (a name of no
    // namespace where a default namespace is declared).
    let mut written = |namespace: &str, name: &str| -> Option<(String, Option<Declare>)> {
        let default = scope.get("").map(String::as_str).unwrap_or_default();
        if default == namespace {
            return Some((name.to_owned(), None));
        }
        if let Some((prefix, _)) = scope.iter().find(|(prefix, ns)| !prefix.is_empty() && ns.as_str() == namespace) {
            return Some((format!("{prefix}:{name}"), None));
        }
        let at = root_name_end.filter(|_| !namespace.is_empty())?;
        let prefix = match new_prefixes.get(namespace) {
            Some(prefix) => prefix.clone(),
            None => {
                let made = free_prefix(namespace == target, |p| scope.contains_key(p) || new_prefixes.values().any(|v| v == p))?;
                new_prefixes.insert(namespace.to_owned(), made.clone());
                made
            }
        };
        let uri = namespace.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
        Some((format!("{prefix}:{name}"), Some(Declare { at, text: format!(" xmlns:{prefix}=\"{uri}\"") })))
    };
    let mut offers: Vec<Offer> = declared
        .iter()
        .filter(|d| components.contains(&d.component))
        .filter_map(|d| {
            let (value, declare) = written(&d.namespace, &d.name)?;
            Some(Offer { value, detail: d.component.described(), info: d.info.clone(), declare })
        })
        .collect();
    offers.sort_by(|a, b| a.value.cmp(&b.value));
    offers.dedup_by(|a, b| a.value == b.value);
    if components.contains(&Component::SimpleType) {
        let any = components.contains(&Component::ComplexType).then_some("anyType");
        offers.extend(SIMPLE_TYPES.iter().copied().chain(any).filter_map(|name| {
            let (value, declare) = written(XSD_NAMESPACE, name)?;
            Some(Offer { value, detail: "built-in type", info: String::new(), declare })
        }));
    }
    offers.truncate(MAX_OFFERS);
    Some(offers)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The offers at `¦`, with `files` to include and import.
    fn at(marked: &str, attribute: &str, files: &[(&str, &str)]) -> Option<Vec<String>> {
        let offset = marked.find('¦').expect("a marker");
        let text = marked.replacen('¦', "", 1);
        let mut load = |location: &str, _: &str| files.iter().find(|(name, _)| *name == location).map(|(n, t)| (n.to_string(), t.to_string()));
        references(&text, offset, attribute, "main.xsd", &mut load).map(|offers| offers.into_iter().map(|o| o.value).collect())
    }

    const HEAD: &str = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:o=\"urn:o\" targetNamespace=\"urn:o\">";

    #[test]
    fn a_type_is_one_of_the_schema_and_of_what_it_includes_and_imports_or_a_built_in_one() {
        let text = format!(
            "{HEAD}<xs:include schemaLocation=\"part.xsd\"/><xs:import namespace=\"urn:c\" schemaLocation=\"common.xsd\"/>\
             <xs:complexType name=\"Order\"/><xs:simpleType name=\"Code\"/><xs:element name=\"order\" type=\"¦\"/></xs:schema>"
        )
        .replace("xmlns:o=\"urn:o\"", "xmlns:o=\"urn:o\" xmlns:c=\"urn:c\"");
        // (The included document has no namespace of its own: it takes the schema's. It includes the schema back.)
        let part = "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\"><include schemaLocation=\"part.xsd\"/><complexType name=\"Line\"/></schema>";
        let common = "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:c\"><simpleType name=\"Money\"/></schema>";
        let offers = at(&text, "type", &[("part.xsd", part), ("common.xsd", common)]).expect("offers");
        assert_eq!(offers[..4], ["c:Money", "o:Code", "o:Line", "o:Order"]);
        assert!(offers.contains(&"xs:string".to_owned()) && offers.contains(&"xs:anyType".to_owned()), "{offers:?}");
    }

    #[test]
    fn the_element_and_the_attribute_say_what_is_named() {
        let body = "<xs:element name=\"item\"/><xs:attribute name=\"id\"/><xs:group name=\"g\"/><xs:attributeGroup name=\"common\"/>\
                    <xs:simpleType name=\"Code\"/><xs:complexType name=\"Order\"/>\
                    <xs:element name=\"e\"><xs:key name=\"byId\"/></xs:element>";
        let offers = |tag: &str, attribute: &str| {
            at(&format!("{HEAD}{body}<xs:complexType name=\"t\"><{tag} {attribute}=\"¦\"/></xs:complexType></xs:schema>"), attribute, &[])
        };
        assert_eq!(offers("xs:element", "ref").expect("offers"), ["o:e", "o:item"]);
        assert_eq!(offers("xs:element", "substitutionGroup").expect("offers"), ["o:e", "o:item"]);
        assert_eq!(offers("xs:attribute", "ref").expect("offers"), ["o:id"]);
        assert_eq!(offers("xs:group", "ref").expect("offers"), ["o:g"]);
        assert_eq!(offers("xs:attributeGroup", "ref").expect("offers"), ["o:common"]);
        assert_eq!(offers("xs:keyref", "refer").expect("offers"), ["o:byId"]);
        let simple = offers("xs:attribute", "type").expect("offers");
        assert_eq!(simple[0], "o:Code");
        assert!(!simple.contains(&"o:Order".to_owned()) && !simple.contains(&"xs:anyType".to_owned()), "{simple:?}");
        assert!(offers("xs:element", "name").is_none());
        assert!(offers("xs:sequence", "type").is_none());
        for attribute in ["type", "base", "ref", "itemType", "memberTypes", "substitutionGroup", "refer", "defaultAttributes"] {
            assert!(is_reference(attribute), "{attribute}");
        }
        assert!(!is_reference("name"));
    }

    #[test]
    fn a_name_is_written_as_the_prefixes_in_scope_say_it_and_documentation_comes_with_it() {
        // No namespace, the schema namespace as the default: the names are written plain, the built-in types too.
        let text = "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\"><element name=\"a\" type=\"¦\"/></schema>";
        assert!(at(text, "type", &[]).expect("offers").contains(&"string".to_owned()));
        // No prefix says the namespace of the schema's own types: they are offered with one, and its declaration.
        let text = "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"urn:o\"><complexType name=\"T\"/><element name=\"a\" type=\"\"/></schema>";
        let offset = text.find("type=\"").expect("there") + 6;
        let offers = references(text, offset, "type", "main.xsd", &mut |_, _| None).expect("offers");
        let own = offers.iter().find(|o| o.value == "tns:T").expect("offered");
        let declare = own.declare.clone().expect("a declaration");
        assert_eq!(declare, Declare { at: "<schema".len(), text: " xmlns:tns=\"urn:o\"".to_owned() });
        // The documentation of a type, on one line.
        let text = format!(
            "{HEAD}<xs:simpleType name=\"Code\"><xs:annotation><xs:documentation>\n  A &amp; B\n  code.\n</xs:documentation></xs:annotation></xs:simpleType><xs:element type=\"\"/></xs:schema>"
        );
        let offset = text.rfind("type=\"").expect("there") + 6;
        let offers = references(&text, offset, "type", "s.xsd", &mut |_, _| None).expect("offers");
        assert_eq!((offers[0].value.as_str(), offers[0].info.as_str()), ("o:Code", "A & B code."));
    }

    #[test]
    fn a_document_that_is_half_typed_or_not_a_schema_is_read_without_harm() {
        // The value is not closed yet.
        let text = format!("{HEAD}<xs:simpleType name=\"Code\"/><xs:element name=\"a\" type=\"o:¦");
        assert!(at(&text, "type", &[]).expect("offers").contains(&"o:Code".to_owned()));
        assert!(at("<a type=\"¦\"/>", "type", &[]).is_none());
        assert!(at("<element type=\"¦\"/>", "type", &[]).is_none());
        for text in ["", "<", "<xs:element type=\"", "é<é é=\"é"] {
            let _ = references(text, text.len(), "type", "s", &mut |_, _| None);
            let _ = references(text, 1, "type", "s", &mut |_, _| None);
        }
    }
}
