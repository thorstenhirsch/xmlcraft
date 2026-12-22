//! The declarations a schema text makes, by name: the elements, attributes, types, groups and attribute groups of an XML Schema (also
//! one inside a WSDL), and the elements, attributes, entities and notations of a DTD. What Find in Schemas lists over the files of a
//! project (`xmlcraft_platform::project`).
//!
//! Each file is read on its own: nothing it names (an include, an import, an external parameter entity) is loaded, and a file with
//! mistakes gives what can be read of it.

use std::ops::Range;

use xmlcraft_dtd::{DtdDiagnostic, NoLoader, Place};
use xmlcraft_syntax::{is_name_char, parse};
use xmlcraft_xsd::XSD_NAMESPACE;
use xmlcraft_xsd::dom::{self, Dom, El};

use crate::analysis::MAX_ANALYSED_BYTES;

/// What kind of thing is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeclKind {
    Element,
    Attribute,
    ComplexType,
    SimpleType,
    Group,
    AttributeGroup,
    Entity,
    Notation,
}

impl DeclKind {
    /// The name used in the tools' answers.
    pub fn name(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::Attribute => "attribute",
            Self::ComplexType => "complex_type",
            Self::SimpleType => "simple_type",
            Self::Group => "group",
            Self::AttributeGroup => "attribute_group",
            Self::Entity => "entity",
            Self::Notation => "notation",
        }
    }
}

/// Which declarations are wanted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KindFilter {
    #[default]
    Any,
    Element,
    Attribute,
    /// Complex and simple types.
    Type,
    /// Groups and attribute groups.
    Group,
    Entity,
    Notation,
}

impl KindFilter {
    pub const NAMES: [&'static str; 7] = ["any", "element", "attribute", "type", "group", "entity", "notation"];

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "any" => Self::Any,
            "element" => Self::Element,
            "attribute" => Self::Attribute,
            "type" => Self::Type,
            "group" => Self::Group,
            "entity" => Self::Entity,
            "notation" => Self::Notation,
            _ => return None,
        })
    }

    pub fn admits(self, kind: DeclKind) -> bool {
        match self {
            Self::Any => true,
            Self::Element => kind == DeclKind::Element,
            Self::Attribute => kind == DeclKind::Attribute,
            Self::Type => matches!(kind, DeclKind::ComplexType | DeclKind::SimpleType),
            Self::Group => matches!(kind, DeclKind::Group | DeclKind::AttributeGroup),
            Self::Entity => kind == DeclKind::Entity,
            Self::Notation => kind == DeclKind::Notation,
        }
    }
}

/// One declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub kind: DeclKind,
    pub name: String,
    /// The namespace the name is in (a DTD has none: its names are written with their prefixes).
    pub namespace: Option<String>,
    /// Declared at the top of its schema (a DTD's elements, entities and notations are; its attributes belong to an element).
    pub global: bool,
    /// What it is declared inside (`complexType Address`, `element order`; for a DTD attribute, its element).
    pub container: Option<String>,
    /// The `type` of an element or attribute, as written.
    pub type_name: Option<String>,
    /// The byte range of the name in the text.
    pub name_span: Range<usize>,
}

/// Which schema language a file's name says it is written in, if it is one Find in Schemas reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaFile {
    /// XML Schema, alone (`.xsd`) or inside a WSDL (`.wsdl`).
    Xsd,
    /// A DTD or one of its modules or entity sets (`.dtd`, `.mod`, `.ent`).
    Dtd,
}

/// What Find in Schemas reads the file called `name` as, `None` for a file that is not a schema.
pub fn schema_file(name: &str) -> Option<SchemaFile> {
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "xsd" | "wsdl" => Some(SchemaFile::Xsd),
        "dtd" | "mod" | "ent" => Some(SchemaFile::Dtd),
        _ => None,
    }
}

/// The declarations of `text`, read as `kind`, at most `max` of them in document order; the flag says there were more (or that the text
/// was too large to read).
pub fn declarations(kind: SchemaFile, text: &str, location: &str, max: usize) -> (Vec<Declaration>, bool) {
    if text.len() > MAX_ANALYSED_BYTES {
        return (Vec::new(), true);
    }
    match kind {
        SchemaFile::Xsd => xsd_declarations(text, max),
        SchemaFile::Dtd => dtd_declarations(text, location, max),
    }
}

fn attr<'e>(el: &'e El, name: &str) -> Option<&'e str> {
    el.attrs.iter().find(|a| a.namespace.is_none() && a.local == name).map(|a| a.value.as_str())
}

fn is_xsd(el: &El, local: &str) -> bool {
    el.namespace.as_deref() == Some(XSD_NAMESPACE) && el.local == local
}

/// The `xs:schema` element that `at` is in.
fn schema_of(dom: &Dom, at: usize) -> Option<&El> {
    let mut current = dom.elements.get(at)?.parent;
    while let Some(i) = current {
        let el = dom.elements.get(i)?;
        if is_xsd(el, "schema") {
            return Some(el);
        }
        current = el.parent;
    }
    None
}

/// The nearest named component around `at`, as `complexType Address`.
fn container_of(dom: &Dom, at: usize) -> Option<String> {
    let mut current = dom.elements.get(at)?.parent;
    while let Some(i) = current {
        let el = dom.elements.get(i)?;
        if el.namespace.as_deref() == Some(XSD_NAMESPACE)
            && matches!(el.local.as_str(), "element" | "complexType" | "simpleType" | "group" | "attributeGroup")
            && let Some(name) = attr(el, "name")
        {
            return Some(format!("{} {name}", el.local));
        }
        current = el.parent;
    }
    None
}

fn xsd_declarations(text: &str, max: usize) -> (Vec<Declaration>, bool) {
    let dom = dom::build(&parse(text).syntax());
    let mut out = Vec::new();
    let mut truncated = dom.truncated.is_some();
    for (at, el) in dom.elements.iter().enumerate() {
        if el.namespace.as_deref() != Some(XSD_NAMESPACE) {
            continue;
        }
        let kind = match el.local.as_str() {
            "element" => DeclKind::Element,
            "attribute" => DeclKind::Attribute,
            "complexType" => DeclKind::ComplexType,
            "simpleType" => DeclKind::SimpleType,
            "group" => DeclKind::Group,
            "attributeGroup" => DeclKind::AttributeGroup,
            "notation" => DeclKind::Notation,
            _ => continue,
        };
        // (A reference has no `name`: it declares nothing.)
        let Some(named) = el.attrs.iter().find(|a| a.namespace.is_none() && a.local == "name") else { continue };
        if named.value.is_empty() {
            continue;
        }
        if out.len() >= max {
            truncated = true;
            break;
        }
        let parent = el.parent.and_then(|p| dom.elements.get(p));
        let global = parent.is_some_and(|p| is_xsd(p, "schema") || is_xsd(p, "redefine") || is_xsd(p, "override"));
        let schema = schema_of(&dom, at);
        let target = schema.and_then(|s| attr(s, "targetNamespace")).filter(|ns| !ns.is_empty());
        let namespace = match kind {
            // A local element or attribute is in the target namespace only when it is qualified.
            DeclKind::Element | DeclKind::Attribute if !global => {
                let default = if kind == DeclKind::Element { "elementFormDefault" } else { "attributeFormDefault" };
                let qualified = attr(el, "form").or_else(|| schema.and_then(|s| attr(s, default))) == Some("qualified");
                target.filter(|_| qualified)
            }
            _ => target,
        };
        out.push(Declaration {
            kind,
            name: named.value.clone(),
            namespace: namespace.map(str::to_owned),
            global,
            container: (!global).then(|| container_of(&dom, at)).flatten(),
            type_name: matches!(kind, DeclKind::Element | DeclKind::Attribute).then(|| attr(el, "type").map(str::to_owned)).flatten(),
            name_span: named.value_range.clone(),
        });
    }
    (out, truncated)
}

/// Where `name` is written in the declaration at `range` of `text`, as a whole word after the `skip` bytes of its keyword; the start of
/// the declaration when it is not there (it came from a parameter entity's text).
fn name_in(text: &str, range: &Range<usize>, name: &str, skip: usize) -> Range<usize> {
    let declaration = text.get(range.clone()).unwrap_or_default();
    let mut from = skip.min(declaration.len());
    while let Some(rest) = declaration.get(from..) {
        let Some(found) = rest.find(name) else { break };
        let start = from + found;
        let end = start + name.len();
        let before = declaration.get(..start).and_then(|s| s.chars().next_back());
        let after = declaration.get(end..).and_then(|s| s.chars().next());
        if before.is_none_or(|c| !is_name_char(c)) && after.is_none_or(|c| !is_name_char(c)) {
            return range.start + start..range.start + end;
        }
        from = start + name.chars().next().map_or(1, char::len_utf8);
    }
    range.start..range.start
}

fn dtd_declarations(text: &str, location: &str, max: usize) -> (Vec<Declaration>, bool) {
    // The file is read as an external subset on its own: its external parameter entities are not loaded.
    let parsed = xmlcraft_dtd::parse_dtd_file(text, location, &mut NoLoader);
    let mut truncated = parsed.diagnostics.iter().any(|d: &DtdDiagnostic| d.diagnostic.code == xmlcraft_syntax::Code::DtdLimit);
    let dtd = &parsed.dtd;
    let mut found: Vec<Declaration> = Vec::new();
    // Source 1 is the file itself.
    let here = |place: &Place| place.source == 1 && place.range.end <= text.len();
    let mut push = |kind: DeclKind, name: &str, place: &Place, skip: usize, global: bool, container: Option<String>| {
        if here(place) {
            found.push(Declaration {
                kind,
                name: name.to_owned(),
                namespace: None,
                global,
                container,
                type_name: None,
                name_span: name_in(text, &place.range, name, skip),
            });
        }
    };
    for e in &dtd.elements {
        push(DeclKind::Element, &e.name, &e.place, "<!ELEMENT".len(), true, None);
    }
    for list in &dtd.attlists {
        for def in &list.defs {
            push(DeclKind::Attribute, &def.name, &def.place, 0, false, Some(format!("element {}", list.element)));
        }
    }
    for e in dtd.general_entities.iter().chain(&dtd.parameter_entities) {
        push(DeclKind::Entity, &e.name, &e.place, "<!ENTITY".len(), true, None);
    }
    for n in &dtd.notations {
        push(DeclKind::Notation, &n.name, &n.place, "<!NOTATION".len(), true, None);
    }
    found.sort_by_key(|d| d.name_span.start);
    truncated |= found.len() > max;
    found.truncate(max);
    (found, truncated)
}

/// What to look for in the declarations of a project.
#[derive(Clone, Debug, Default)]
pub struct DeclQuery {
    /// The name, or part of it; `{namespace}name` looks in one namespace only, and a `prefix:` is ignored for schema names (a DTD writes
    /// them with it). Empty: every declaration.
    pub text: String,
    pub kind: KindFilter,
    /// Only a name that is exactly this (case included).
    pub exact: bool,
}

/// How well a declaration answers a query: smaller is better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Exact,
    ExactIgnoringCase,
    Prefix,
    Part,
}

/// A [`DeclQuery`] made ready to be asked of many declarations.
#[derive(Clone, Debug)]
pub struct Matcher {
    namespace: Option<String>,
    name: String,
    lower: String,
    /// The part after the last `:`, for schema names.
    local: String,
    local_lower: String,
    kind: KindFilter,
    exact: bool,
}

impl Matcher {
    pub fn new(query: &DeclQuery) -> Self {
        let mut text = query.text.trim();
        let mut namespace = None;
        if let Some((ns, rest)) = text.strip_prefix('{').and_then(|r| r.split_once('}')) {
            namespace = Some(ns.to_owned());
            text = rest;
        }
        let local = text.rsplit_once(':').map_or(text, |(_, l)| l);
        Self {
            namespace,
            name: text.to_owned(),
            lower: text.to_lowercase(),
            local: local.to_owned(),
            local_lower: local.to_lowercase(),
            kind: query.kind,
            exact: query.exact,
        }
    }

    /// How well `d` (a declaration of a DTD when `dtd`) answers, `None` when it does not.
    pub fn rank(&self, d: &Declaration, dtd: bool) -> Option<Rank> {
        if !self.kind.admits(d.kind) {
            return None;
        }
        if let Some(ns) = &self.namespace
            && d.namespace.as_deref().unwrap_or("") != ns
        {
            return None;
        }
        // A schema name has no prefix; a DTD's is written with one.
        let (wanted, wanted_lower) = if dtd { (&self.name, &self.lower) } else { (&self.local, &self.local_lower) };
        if d.name == *wanted {
            return Some(Rank::Exact);
        }
        if self.exact {
            return None;
        }
        let lower = d.name.to_lowercase();
        if lower == *wanted_lower {
            Some(Rank::ExactIgnoringCase)
        } else if lower.starts_with(wanted_lower.as_str()) {
            Some(Rank::Prefix)
        } else if lower.contains(wanted_lower.as_str()) {
            Some(Rank::Part)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XS: &str = "http://www.w3.org/2001/XMLSchema";

    fn summary(found: &[Declaration]) -> Vec<String> {
        found
            .iter()
            .map(|d| {
                format!(
                    "{} {} ns={} global={} in={} type={}",
                    d.kind.name(),
                    d.name,
                    d.namespace.as_deref().unwrap_or("-"),
                    d.global,
                    d.container.as_deref().unwrap_or("-"),
                    d.type_name.as_deref().unwrap_or("-")
                )
            })
            .collect()
    }

    #[test]
    fn a_schema_lists_its_global_and_local_declarations_with_where_they_are() {
        let text = format!(
            r#"<xs:schema xmlns:xs="{XS}" targetNamespace="urn:o" elementFormDefault="qualified">
  <xs:element name="order" type="o:Order"/>
  <xs:complexType name="Order">
    <xs:sequence><xs:element name="id" type="xs:int"/><xs:element ref="o:note"/></xs:sequence>
    <xs:attribute name="version"/>
  </xs:complexType>
  <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
  <xs:group name="g"><xs:sequence/></xs:group>
  <xs:attributeGroup name="ag"><xs:attribute name="at" form="qualified"/></xs:attributeGroup>
</xs:schema>"#
        );
        let (found, truncated) = declarations(SchemaFile::Xsd, &text, "a.xsd", 100);
        assert!(!truncated);
        assert_eq!(
            summary(&found),
            [
                "element order ns=urn:o global=true in=- type=o:Order",
                "complex_type Order ns=urn:o global=true in=- type=-",
                "element id ns=urn:o global=false in=complexType Order type=xs:int",
                // An unqualified local attribute is in no namespace.
                "attribute version ns=- global=false in=complexType Order type=-",
                "simple_type Code ns=urn:o global=true in=- type=-",
                "group g ns=urn:o global=true in=- type=-",
                "attribute_group ag ns=urn:o global=true in=- type=-",
                "attribute at ns=urn:o global=false in=attributeGroup ag type=-",
            ]
        );
        for d in &found {
            assert_eq!(text.get(d.name_span.clone()), Some(d.name.as_str()), "{}", d.name);
        }
    }

    #[test]
    fn a_wsdl_declares_what_its_inline_schema_does_and_a_broken_schema_gives_what_can_be_read() {
        let wsdl = format!(
            r#"<definitions xmlns="http://schemas.xmlsoap.org/wsdl/"><types><s:schema xmlns:s="{XS}" targetNamespace="urn:w"><s:element name="Req"/></s:schema></types></definitions>"#
        );
        let (found, _) = declarations(SchemaFile::Xsd, &wsdl, "a.wsdl", 10);
        assert_eq!(summary(&found), ["element Req ns=urn:w global=true in=- type=-"]);
        let broken = format!(r#"<xs:schema xmlns:xs="{XS}"><xs:element name="a"/><xs:element name="b"#);
        let (found, _) = declarations(SchemaFile::Xsd, &broken, "b.xsd", 10);
        assert_eq!(found.first().map(|d| d.name.as_str()), Some("a"));
        assert!(declarations(SchemaFile::Xsd, "not xml <", "c.xsd", 10).0.is_empty());
        assert!(declarations(SchemaFile::Xsd, "", "d.xsd", 10).0.is_empty());
    }

    #[test]
    fn the_lists_are_capped_and_say_so() {
        let many: String = (0..20).map(|i| format!("<!ELEMENT e{i} EMPTY>")).collect();
        let (found, truncated) = declarations(SchemaFile::Dtd, &many, "a.dtd", 5);
        assert_eq!((found.len(), truncated), (5, true));
        let schema =
            format!("<xs:schema xmlns:xs=\"{XS}\">{}</xs:schema>", (0..20).map(|i| format!("<xs:element name=\"e{i}\"/>")).collect::<String>());
        let (found, truncated) = declarations(SchemaFile::Xsd, &schema, "a.xsd", 5);
        assert_eq!((found.len(), truncated), (5, true));
    }

    #[test]
    fn a_dtd_lists_elements_attributes_entities_and_notations_at_their_names() {
        let text = "<?xml encoding=\"UTF-8\"?>\n<!ELEMENT note (to)>\n<!ELEMENT to (#PCDATA)>\n<!ATTLIST note to CDATA #IMPLIED\n  id ID #REQUIRED>\n<!ENTITY % text \"#PCDATA\">\n<!ENTITY copy \"(c)\">\n<!NOTATION png SYSTEM \"image/png\">\n";
        let (found, truncated) = declarations(SchemaFile::Dtd, text, "n.dtd", 100);
        assert!(!truncated);
        assert_eq!(
            summary(&found),
            [
                "element note ns=- global=true in=- type=-",
                "element to ns=- global=true in=- type=-",
                "attribute to ns=- global=false in=element note type=-",
                "attribute id ns=- global=false in=element note type=-",
                "entity text ns=- global=true in=- type=-",
                "entity copy ns=- global=true in=- type=-",
                "notation png ns=- global=true in=- type=-",
            ]
        );
        for d in &found {
            assert_eq!(text.get(d.name_span.clone()), Some(d.name.as_str()), "{} {:?}", d.name, d.name_span);
        }
        // The attribute `to` is the one in the ATTLIST, not the element of the same name.
        let attribute = found.iter().find(|d| d.kind == DeclKind::Attribute && d.name == "to").map(|d| d.name_span.start);
        assert!(attribute.is_some_and(|at| text.get(..at).is_some_and(|b| b.contains("ATTLIST note "))));
        assert!(declarations(SchemaFile::Dtd, "<!ELEMENT", "x.dtd", 10).0.is_empty());
    }

    #[test]
    fn only_schema_names_are_read() {
        assert_eq!(schema_file("a.XSD"), Some(SchemaFile::Xsd));
        assert_eq!(schema_file("svc.wsdl"), Some(SchemaFile::Xsd));
        assert_eq!(schema_file("a.mod"), Some(SchemaFile::Dtd));
        assert_eq!(schema_file("a.ent"), Some(SchemaFile::Dtd));
        for name in ["a.xml", "a", "xsd", "", "a.json"] {
            assert_eq!(schema_file(name), None, "{name}");
        }
    }

    #[test]
    fn a_query_ranks_exact_names_before_prefixes_and_parts() {
        let d = |name: &str, kind: DeclKind| Declaration {
            kind,
            name: name.to_owned(),
            namespace: Some("urn:a".to_owned()),
            global: true,
            container: None,
            type_name: None,
            name_span: 0..0,
        };
        let m = |text: &str| Matcher::new(&DeclQuery { text: text.to_owned(), ..DeclQuery::default() });
        let q = m("Order");
        assert_eq!(q.rank(&d("Order", DeclKind::Element), false), Some(Rank::Exact));
        assert_eq!(q.rank(&d("order", DeclKind::Element), false), Some(Rank::ExactIgnoringCase));
        assert_eq!(q.rank(&d("OrderLine", DeclKind::Element), false), Some(Rank::Prefix));
        assert_eq!(q.rank(&d("myOrder", DeclKind::Element), false), Some(Rank::Part));
        assert_eq!(q.rank(&d("item", DeclKind::Element), false), None);
        assert!(Rank::Exact < Rank::ExactIgnoringCase && Rank::Prefix < Rank::Part);
        assert_eq!(m("tns:Order").rank(&d("Order", DeclKind::Element), false), Some(Rank::Exact), "a prefix says nothing of a schema name");
        assert_eq!(m("tns:Order").rank(&d("Order", DeclKind::Element), true), None, "a DTD name has its prefix");
        assert_eq!(m("{urn:a}Order").rank(&d("Order", DeclKind::Element), false), Some(Rank::Exact));
        assert_eq!(m("{urn:b}Order").rank(&d("Order", DeclKind::Element), false), None);
        assert_eq!(m("").rank(&d("Order", DeclKind::Element), false), Some(Rank::Prefix), "everything");
        let types = Matcher::new(&DeclQuery { text: "Order".into(), kind: KindFilter::Type, exact: false });
        assert_eq!(types.rank(&d("Order", DeclKind::Element), false), None);
        assert_eq!(types.rank(&d("Order", DeclKind::SimpleType), false), Some(Rank::Exact));
        let exact = Matcher::new(&DeclQuery { text: "order".into(), exact: true, ..DeclQuery::default() });
        assert_eq!(exact.rank(&d("Order", DeclKind::Element), false), None);
        assert_eq!(KindFilter::from_name("group"), Some(KindFilter::Group));
        assert!(KindFilter::Group.admits(DeclKind::AttributeGroup));
        assert!(KindFilter::NAMES.iter().all(|n| KindFilter::from_name(n).is_some()));
    }
}
