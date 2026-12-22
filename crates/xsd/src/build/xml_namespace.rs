//! The attributes of the `xml` namespace (`xml:lang`, `xml:space`, `xml:base`, `xml:id`) for a schema that imports the namespace
//! and brings no document for it, as most schemas do. Their types are those the W3C's own schema for the namespace gives them.

use std::sync::Arc;

use xmlcraft_datatypes::{FacetSpec, NoNamespaces, SimpleType, XsdVersion, restrict, union_of};
use xmlcraft_syntax::XML_NAMESPACE;

use super::Builder;
use crate::model::QName;
use crate::schema::{AttributeDecl, AttributeId, Origin};

/// A restriction of the built-in type `base` to the values listed.
fn one_of(base: &str, values: &[&str], version: XsdVersion) -> Option<Arc<SimpleType>> {
    let base = SimpleType::builtin_in(base, version)?;
    let spec = FacetSpec { enumeration: values.iter().map(|v| (*v).to_owned()).collect(), ..FacetSpec::default() };
    restrict(&base, None, &spec, &NoNamespaces).ok()
}

impl Builder<'_> {
    /// Declare the four attributes, when a document imports the namespace and none defines it.
    pub(super) fn declare_xml_attributes(&mut self) {
        let namespace = Some(XML_NAMESPACE.to_owned());
        if self.docs.list.iter().any(|d| d.namespace == namespace) {
            return;
        }
        let Some(document) = self.docs.list.iter().position(|d| d.imports.contains(&namespace)) else { return };
        let version = self.schema.version;
        let builtin = |name: &str| SimpleType::builtin_in(name, version);
        // `xml:lang` is a language, or empty to say that there is none.
        let lang = builtin("language").zip(one_of("string", &[""], version)).and_then(|(a, b)| union_of(&[a, b], None).ok());
        for (local, type_) in
            [("lang", lang), ("space", one_of("NCName", &["default", "preserve"], version)), ("base", builtin("anyURI")), ("id", builtin("ID"))]
        {
            let Some(type_) = type_ else { continue };
            let name = QName { namespace: namespace.clone(), local: local.to_owned() };
            let id = AttributeId(self.schema.attributes.len());
            self.schema.attributes.push(AttributeDecl {
                name: name.clone(),
                type_,
                value_constraint: None,
                global: true,
                inheritable: false,
                origin: Origin { document, range: 0..0 },
            });
            self.schema.global_attributes.insert(name, id);
        }
    }
}
