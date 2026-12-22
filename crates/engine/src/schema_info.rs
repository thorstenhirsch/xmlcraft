//! What the schema says about what is at a place of a document: the element or attribute there, or, in a schema document, the
//! declaration written there. The facts are those of `xmlcraft_schema_view::info`; this finds what they are asked about.
//!
//! In a document the element is looked up along the elements around it, following what the document itself says: a member of a
//! substitution group stands for its head, `xsi:type` gives an element another type, and a wildcard lets in global elements. What
//! the schema does not declare has no facts: nothing is guessed from a name.

use std::fmt;

use xmlcraft_schema_view::{
    AttributeAnswer, ComponentId, ComponentKind, Diagram, Expansion, Info, MAX_LEVELS, NodeKind, Space, ViewState, attribute_info,
    attribute_written_at, build, info, root_key,
};
use xmlcraft_syntax::parse;
use xmlcraft_xsd::dom::{self, Dom};
use xmlcraft_xsd::model::QName;

use crate::analysis::MAX_ANALYSED_BYTES;
use crate::schema_view::{SchemaModel, component_at, path_to, reveal_path};

const XSI_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Why there is nothing to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoInfo {
    /// The place is in no element (the prolog, or behind the document element).
    NotInAnElement,
    /// The schema declares no element of this name there.
    NotDeclared {
        name: String,
        inside: Option<String>,
    },
    /// The element's type does not declare the attribute.
    AttributeNotDeclared {
        name: String,
        element: String,
    },
    /// A wildcard lets the attribute in, and no schema document declares it.
    AttributeUnchecked {
        name: String,
        element: String,
    },
    /// `xsi:type` and its like belong to XML Schema itself.
    BuiltInAttribute {
        name: String,
    },
    /// In a schema document, the place is in no declaration.
    NoDeclarationHere,
    /// The element is deeper than the schema is followed.
    TooDeep,
    TooLarge,
}

impl fmt::Display for NoInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInAnElement => f.write_str("the place is in no element"),
            Self::NotDeclared { name, inside: Some(inside) } => write!(f, "the schema declares no element <{name}> in <{inside}>"),
            Self::NotDeclared { name, inside: None } => write!(f, "the schema declares no element <{name}>"),
            Self::AttributeNotDeclared { name, element } => write!(f, "the schema declares no attribute {name} for <{element}>"),
            Self::AttributeUnchecked { name, element } => {
                write!(f, "<{element}> takes the attribute {name} by a wildcard, and no schema document declares it")
            }
            Self::BuiltInAttribute { name } => write!(f, "{name} belongs to XML Schema instances, not to this schema"),
            Self::NoDeclarationHere => f.write_str("there is no declaration here"),
            Self::TooDeep => f.write_str("the element is nested more deeply than the schema is followed"),
            Self::TooLarge => f.write_str("the document is too large"),
        }
    }
}

/// How an element came to be allowed where it is, when not simply by a declaration there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum How {
    /// The content of the element named follows the type its `xsi:type` gives it.
    XsiType { element: String, type_name: String },
    /// An element stands for the head of its substitution group.
    Substitutes { element: String, head: String },
    /// Let in by `xs:any` or `xs:anyAttribute`: what is said is what the global declaration says.
    Wildcard { name: String },
}

impl fmt::Display for How {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::XsiType { element, type_name } => write!(f, "<{element}> has the type {type_name} by xsi:type"),
            Self::Substitutes { element, head } => write!(f, "<{element}> stands in for <{head}> (substitution group)"),
            Self::Wildcard { name } => write!(f, "{name} is let in by a wildcard"),
        }
    }
}

/// What the schema says about what was asked, and where it is in the schema's diagram.
#[derive(Clone, Debug)]
pub struct SchemaInfo {
    pub info: Info,
    /// The global component whose diagram holds it.
    pub component: ComponentId,
    /// The view of that diagram that shows it.
    pub state: ViewState,
    /// The key of the node of the element (for an attribute, of the element that has it).
    pub key: String,
    pub how: Vec<How>,
    /// For an attribute, the name of its element.
    pub element: Option<String>,
}

/// What the schema of `model` says about `text` at `offset`. `document` is the number of the schema document that `text` is, when it
/// is one of the schema's own.
pub fn info_at(model: &SchemaModel, text: &str, offset: usize, document: Option<usize>) -> Result<SchemaInfo, NoInfo> {
    if text.len() > MAX_ANALYSED_BYTES {
        return Err(NoInfo::TooLarge);
    }
    match document {
        Some(document) => written_at(model, document, offset),
        None => at_instance(model, text, offset),
    }
}

/// The declaration written at `offset` of the schema document `document`.
fn written_at(model: &SchemaModel, document: usize, offset: usize) -> Result<SchemaInfo, NoInfo> {
    let component = component_at(model, document, offset).ok_or(NoInfo::NoDeclarationHere)?;
    let mut state = ViewState::default();
    // Open the way to the innermost part written around the place.
    let mut diagram = build(&model.set, &[component], &state);
    for _ in 0..MAX_LEVELS * 4 {
        let closed = diagram.node_at(document, offset).and_then(|i| diagram.node(i)).filter(|n| n.expansion == Expansion::Closed);
        let Some(key) = closed.map(|n| n.key.clone()) else { break };
        if !state.opened.insert(key) {
            break;
        }
        diagram = build(&model.set, &[component], &state);
    }
    let mut at = diagram.node_at(document, offset).or_else(|| diagram.roots.first().copied());
    let described = |k: NodeKind| {
        matches!(
            k,
            NodeKind::Element | NodeKind::Attribute | NodeKind::ComplexType | NodeKind::SimpleType | NodeKind::Group | NodeKind::AttributeGroup
        )
    };
    while let Some(node) = at.and_then(|i| diagram.node(i))
        && !described(node.kind)
    {
        at = node.parent;
    }
    let key = at.and_then(|i| diagram.node(i)).map(|n| n.key.clone()).ok_or(NoInfo::NoDeclarationHere)?;
    let found = match attribute_written_at(&model.set, component, &state, &key, document, offset) {
        Some(attribute) => {
            let element = info(&model.set, component, &state, &key, None).map(|i| i.name);
            SchemaInfo { info: attribute, component, state, key, how: Vec::new(), element }
        }
        None => {
            let info = info(&model.set, component, &state, &key, None).ok_or(NoInfo::NoDeclarationHere)?;
            SchemaInfo { info, component, state, key, how: Vec::new(), element: None }
        }
    };
    Ok(found)
}

/// The elements of a document from its root to the one at a place, and what they say of themselves.
struct Path {
    tree: Dom,
    elements: Vec<usize>,
}

impl Path {
    fn name(&self, at: usize) -> Option<QName> {
        let element = self.tree.elements.get(*self.elements.get(at)?)?;
        Some(QName { namespace: element.namespace.clone(), local: element.local.clone() })
    }

    /// The name as written, for messages.
    fn written(&self, at: usize) -> String {
        self.elements.get(at).and_then(|&i| self.tree.elements.get(i)).map(|e| e.qname.clone()).unwrap_or_default()
    }

    /// The type an element's `xsi:type` names, and as it is written.
    fn xsi_type(&self, at: usize) -> Option<(QName, String)> {
        let index = *self.elements.get(at)?;
        let element = self.tree.elements.get(index)?;
        let written = element.attrs.iter().find(|a| a.local == "type" && a.namespace.as_deref() == Some(XSI_NAMESPACE))?.value.trim();
        let (prefix, local) = match written.split_once(':') {
            Some((prefix, local)) => (Some(prefix), local),
            None => (None, written),
        };
        let namespace = self.tree.lookup(index, prefix);
        if local.is_empty() || (prefix.is_some() && namespace.is_none()) {
            return None;
        }
        Some((QName { namespace, local: local.to_owned() }, written.to_owned()))
    }
}

/// Where the element asked about is in the schema.
struct Found {
    component: ComponentId,
    state: ViewState,
    key: String,
    type_name: Option<QName>,
    how: Vec<How>,
}

fn at_instance(model: &SchemaModel, text: &str, offset: usize) -> Result<SchemaInfo, NoInfo> {
    let tree = dom::build(&parse(text).syntax());
    let elements = path_to(&tree, offset);
    let Some(&innermost) = elements.last() else { return Err(NoInfo::NotInAnElement) };
    let path = Path { tree, elements };
    let found = find_element(model, &path)?;
    let Some(element) = path.tree.elements.get(innermost) else { return Err(NoInfo::NotInAnElement) };
    let attribute = element.attrs.iter().find(|a| a.name_range.start <= offset && offset <= a.value_range.end.saturating_add(1));
    let Found { component, state, key, type_name, mut how } = found;
    let type_name = type_name.as_ref();
    let Some(attribute) = attribute else {
        let info = info(&model.set, component, &state, &key, type_name).ok_or(NoInfo::NotDeclared { name: element.qname.clone(), inside: None })?;
        return Ok(SchemaInfo { info, component, state, key, how, element: None });
    };
    let name = attribute.qname.clone();
    if attribute.namespace.as_deref() == Some(XSI_NAMESPACE) {
        return Err(NoInfo::BuiltInAttribute { name });
    }
    let wanted = QName { namespace: attribute.namespace.clone(), local: attribute.local.clone() };
    let element_name = element.qname.clone();
    match attribute_info(&model.set, component, &state, &key, type_name, &wanted) {
        Some(AttributeAnswer::Declared(info)) => Ok(SchemaInfo { info: *info, component, state, key, how, element: Some(element_name) }),
        Some(AttributeAnswer::Wildcard) => {
            let unchecked = NoInfo::AttributeUnchecked { name: name.clone(), element: element_name.clone() };
            let global = model.set.find(Space::Attribute, &wanted).ok_or_else(|| unchecked.clone())?;
            let root = root_key(ComponentKind::Attribute, &wanted);
            let state = ViewState::default();
            let info = info(&model.set, global, &state, &root, None).ok_or(unchecked)?;
            how.push(How::Wildcard { name });
            Ok(SchemaInfo { info, component: global, state, key: root, how, element: Some(element_name) })
        }
        Some(AttributeAnswer::NotAllowed) | None => Err(NoInfo::AttributeNotDeclared { name, element: element_name }),
    }
}

/// The names of the elements a diagram's node is under, from the element (or type) at its root to itself.
fn elements_to<'d>(diagram: &'d Diagram, key: &str) -> Vec<&'d xmlcraft_schema_view::Node> {
    let Some(at) = diagram.find(key) else { return Vec::new() };
    let mut out: Vec<_> = diagram
        .path_to(at)
        .into_iter()
        .filter_map(|i| diagram.node(i))
        .filter(|n| n.kind == NodeKind::Element || (n.parent.is_none() && n.kind == NodeKind::ComplexType))
        .collect();
    out.reverse();
    out
}

fn find_element(model: &SchemaModel, path: &Path) -> Result<Found, NoInfo> {
    let names: Vec<QName> = (0..path.elements.len()).filter_map(|i| path.name(i)).collect();
    let Some(first) = names.first() else { return Err(NoInfo::NotInAnElement) };
    let last = names.len().saturating_sub(1);
    let undeclared = |at: usize| NoInfo::NotDeclared { name: path.written(at), inside: at.checked_sub(1).map(|i| path.written(i)) };
    let mut component = model.set.find(Space::Element, first).ok_or_else(|| undeclared(0))?;
    // Which element of the path the diagram starts at, and which element's type it is when it starts at a type.
    let mut start = 0usize;
    let mut typed: Option<usize> = None;
    let mut how = Vec::new();
    // Each turn starts the diagram further down the path (or at the type of the same element, once).
    for _ in 0..names.len().saturating_mul(2).saturating_add(2) {
        let Some(root) = model.set.component(component) else { return Err(undeclared(start)) };
        let root = root_key(root.kind, &root.name);
        let mut state = ViewState::default();
        let rest = names.get(start..).unwrap_or_default();
        let key = if rest.len() <= 1 { root.clone() } else { reveal_path(model, component, &mut state, rest).unwrap_or_else(|| root.clone()) };
        let diagram = build(&model.set, &[component], &state);
        let chain = elements_to(&diagram, &key);
        let matched = start.saturating_add(chain.len().saturating_sub(1));
        // Where the diagram has to start again: at a substitute, or at the type an `xsi:type` gives.
        let mut again: Option<(usize, ComponentId, bool, How)> = None;
        for (depth, node) in chain.iter().enumerate() {
            let at = start.saturating_add(depth);
            let Some(name) = names.get(at) else { break };
            let is_type_root = node.kind == NodeKind::ComplexType;
            if at > start && !is_type_root && (node.name != name.local || node.namespace != name.namespace) {
                let substitute = node
                    .component
                    .into_iter()
                    .flat_map(|head| model.set.substitutes(head))
                    .find(|&s| model.set.component(s).is_some_and(|s| s.name == *name));
                let Some(substitute) = substitute else { return Err(undeclared(at)) };
                again = Some((at, substitute, false, How::Substitutes { element: path.written(at), head: node.name.clone() }));
                break;
            }
            if at < last
                && typed != Some(at)
                && let Some((type_name, written)) = path.xsi_type(at)
                && let Some(ty) = model.set.find(Space::Type, &type_name)
                && model.set.component(ty).is_some_and(|c| c.kind == ComponentKind::ComplexType)
                && node.type_component != Some(ty)
            {
                again = Some((at, ty, true, How::XsiType { element: path.written(at), type_name: written }));
                break;
            }
        }
        if let Some((at, next, is_type, note)) = again {
            start = at;
            component = next;
            typed = is_type.then_some(at);
            how.push(note);
            continue;
        }
        if matched >= last {
            // The innermost element may give itself another type.
            let own = path.xsi_type(last).filter(|(n, _)| xmlcraft_schema_view::SchemaSet::is_builtin(n) || model.set.find(Space::Type, n).is_some());
            let type_name = own.map(|(name, written)| {
                how.push(How::XsiType { element: path.written(last), type_name: written });
                name
            });
            // (An element that is the type at the root of the diagram already has it.)
            return Ok(Found { component, state, key, type_name: type_name.filter(|_| typed != Some(last)), how });
        }
        let next = matched.saturating_add(1);
        if next.saturating_sub(start) >= MAX_LEVELS {
            return Err(NoInfo::TooDeep);
        }
        // Not declared below the last element found: a wildcard there may let in a global element.
        let type_name = path.xsi_type(matched).map(|(n, _)| n).filter(|_| typed != Some(matched));
        let wildcard = info(&model.set, component, &state, &key, type_name.as_ref()).is_some_and(|i| i.any_element);
        let global = names.get(next).and_then(|n| model.set.find(Space::Element, n));
        let Some(global) = global.filter(|_| wildcard) else { return Err(undeclared(next)) };
        component = global;
        start = next;
        typed = None;
        how.push(How::Wildcard { name: format!("<{}>", path.written(next)) });
    }
    Err(undeclared(last))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use xmlcraft_resolve::{Buffers, Environment, FileAccess, FixedClock, Policy, Resolver};

    use super::*;
    use crate::schema_view::load_model;

    struct Files(HashMap<String, Vec<u8>>);

    impl FileAccess for Files {
        fn read(&self, path: &str) -> Result<Vec<u8>, String> {
            self.0.get(path).cloned().ok_or_else(|| format!("{path}: no such file"))
        }
    }

    struct NoBuffers;

    impl Buffers for NoBuffers {
        fn text(&self, _: &str) -> Option<Arc<str>> {
            None
        }
    }

    const SCHEMA: &str = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element ref="note" minOccurs="0"/>
        <xs:element name="party" type="Party" minOccurs="0"/>
        <xs:any namespace="##any" processContents="lax" minOccurs="0"/>
      </xs:sequence>
      <xs:attribute name="id" type="xs:int"/>
    </xs:complexType>
  </xs:element>
  <xs:element name="note" type="xs:string"/>
  <xs:element name="gift" substitutionGroup="note" type="Gift"/>
  <xs:element name="extra" type="xs:boolean"/>
  <xs:simpleType name="Gift"><xs:restriction base="xs:string"><xs:maxLength value="9"/></xs:restriction></xs:simpleType>
  <xs:complexType name="Party">
    <xs:sequence><xs:element name="name" type="xs:string"/></xs:sequence>
  </xs:complexType>
  <xs:complexType name="Person">
    <xs:complexContent>
      <xs:extension base="Party">
        <xs:sequence><xs:element name="born" type="xs:date"/></xs:sequence>
        <xs:anyAttribute processContents="skip"/>
      </xs:extension>
    </xs:complexContent>
  </xs:complexType>
</xs:schema>
"###;

    fn model(text: &str) -> SchemaModel {
        let files = HashMap::from([("/s/r.xsd".to_owned(), SCHEMA.as_bytes().to_vec())]);
        let env =
            Environment { buffers: Arc::new(NoBuffers), files: Arc::new(Files(files)), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
        let resolver = Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[]);
        load_model(text, "/s/doc.xml", Some("r.xsd"), &resolver).expect("the schema loads")
    }

    /// What is said at the first `|` of `marked`.
    fn at(marked: &str) -> Result<SchemaInfo, NoInfo> {
        let offset = marked.find('|').expect("a mark");
        let text = marked.replacen('|', "", 1);
        info_at(&model(&text), &text, offset, None)
    }

    fn said(marked: &str) -> (String, Option<String>, Vec<String>) {
        let found = at(marked).unwrap_or_else(|why| panic!("{marked}: {why}"));
        (found.info.name, found.info.type_label, found.how.iter().map(ToString::to_string).collect())
    }

    fn owned(name: &str, ty: &str, how: &[&str]) -> (String, Option<String>, Vec<String>) {
        (name.to_owned(), Some(ty.to_owned()), how.iter().map(|h| (*h).to_owned()).collect())
    }

    const XSI: &str = "xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"";

    #[test]
    fn elements_and_attributes_of_a_document_are_looked_up_where_they_are() {
        assert_eq!(said("<order><pa|rty><name>a</name></party></order>"), owned("party", "Party", &[]));
        assert_eq!(said("<order><party><name>|a</name></party></order>"), owned("name", "xs:string", &[]));
        assert_eq!(said("<order i|d=\"1\"/>"), owned("id", "xs:int", &[]));
        assert_eq!(said("<order id=\"1|\"/>"), owned("id", "xs:int", &[]));
        assert_eq!(at("<order id=\"1\"/>|").map(|f| f.info.name), Err(NoInfo::NotInAnElement));
        assert_eq!(
            at("<order><party><oth|er/></party></order>").map(|f| f.info.name),
            Err(NoInfo::NotDeclared { name: "other".to_owned(), inside: Some("party".to_owned()) })
        );
        assert_eq!(at("<nope|/>").map(|f| f.info.name), Err(NoInfo::NotDeclared { name: "nope".to_owned(), inside: None }));
        assert_eq!(
            at("<order co|lour=\"red\"/>").map(|f| f.info.name),
            Err(NoInfo::AttributeNotDeclared { name: "colour".to_owned(), element: "order".to_owned() })
        );
        let nil = format!("<order {XSI} xsi:n|il=\"false\"/>");
        assert_eq!(at(&nil).map(|f| f.info.name), Err(NoInfo::BuiltInAttribute { name: "xsi:nil".to_owned() }));
    }

    #[test]
    fn a_substitute_a_wildcard_and_an_xsi_type_are_followed() {
        assert_eq!(said("<order><gi|ft>x</gift></order>"), owned("gift", "Gift", &["<gift> stands in for <note> (substitution group)"]));
        assert_eq!(said("<order><extr|a>true</extra></order>"), owned("extra", "xs:boolean", &["<extra> is let in by a wildcard"]));
        let by_type = format!("<order {XSI}><pa|rty xsi:type=\"Person\"/></order>");
        assert_eq!(said(&by_type), owned("party", "Person", &["<party> has the type Person by xsi:type"]));
        // What the given type adds is found below it.
        let below = format!("<order {XSI}><party xsi:type=\"Person\"><bo|rn/></party></order>");
        assert_eq!(said(&below), owned("born", "xs:date", &["<party> has the type Person by xsi:type"]));
        let open = format!("<order {XSI}><party xsi:type=\"Person\" sh|oe=\"44\"/></order>");
        assert_eq!(at(&open).map(|f| f.info.name), Err(NoInfo::AttributeUnchecked { name: "shoe".to_owned(), element: "party".to_owned() }));
    }

    #[test]
    fn in_a_schema_document_the_declaration_written_there_is_described() {
        let said = |needle: &str| {
            let offset = SCHEMA.find(needle).expect("in the schema") + 2;
            let mut own = model("<order/>");
            own.own = true;
            info_at(&own, SCHEMA, offset, Some(0)).map(|f| (f.info.kind, f.info.name))
        };
        assert_eq!(said("name=\"born\""), Ok((NodeKind::Element, "born".to_owned())));
        assert_eq!(said("name=\"id\""), Ok((NodeKind::Attribute, "id".to_owned())));
        assert_eq!(said("<xs:maxLength"), Ok((NodeKind::SimpleType, "Gift".to_owned())));
        assert_eq!(said("name=\"Person\""), Ok((NodeKind::ComplexType, "Person".to_owned())));
        assert_eq!(said("<xs:schema"), Err(NoInfo::NoDeclarationHere));
    }

    #[test]
    fn broken_and_odd_documents_have_answers() {
        for text in ["", "<", "<order", "<order></wrong>", "<order><party></order>", "<a:b/>", "<?xml version=\"1.0\"?>", "é<é/>"] {
            let model = model("<order/>");
            for offset in 0..=text.len() + 1 {
                let _ = info_at(&model, text, offset, None);
                let _ = info_at(&model, text, offset, Some(0));
            }
        }
        // Deeper than a diagram is opened.
        let mut deep = String::from("<order>");
        deep.push_str(&"<x>".repeat(100));
        deep.push('|');
        deep.push_str(&"</x>".repeat(100));
        deep.push_str("</order>");
        assert!(at(&deep).is_err());
    }
}
