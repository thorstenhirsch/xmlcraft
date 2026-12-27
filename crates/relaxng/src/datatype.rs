//! The datatype libraries a schema may use: the built-in one (`string` and `token`), the XML Schema datatypes, and the ID, IDREF and
//! IDREFS of the DTD compatibility specification.

use std::sync::Arc;

use xmlcraft_datatypes::{FacetSpec, NamespaceContext, Setting, SimpleType, Value, XsdVersion, collapse, is_ncname, restrict};

use crate::{COMPATIBILITY_DATATYPES, XSD_DATATYPES};

/// What a datatype means for the ID cross references of the DTD compatibility specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IdType {
    Id,
    IdRef,
    IdRefs,
}

#[derive(Debug)]
enum Kind {
    String,
    Token,
    /// An XML Schema datatype, with the facets the parameters gave.
    Xsd(Arc<SimpleType>),
    Id(IdType),
}

/// A datatype of a `data` or `value` pattern.
#[derive(Debug)]
pub(crate) struct Datatype {
    kind: Kind,
    /// What a value of it is, for messages: `an integer`, `a date`…
    pub label: String,
}

impl Datatype {
    /// Whether a value of it is `true` or `false` (an XML Schema boolean).
    pub(crate) fn is_boolean(&self) -> bool {
        self.label == "true or false"
    }
}

/// The namespace declarations a value is read with: those of the schema for a `value` pattern, those of the document for a value in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Context {
    /// The prefixes, the innermost last.
    pub prefixes: Vec<(String, String)>,
    /// The namespace of an unprefixed name; empty for none.
    pub default: String,
}

impl NamespaceContext for Context {
    fn resolve(&self, prefix: Option<&str>) -> Option<String> {
        let found = match prefix {
            Some("xml") => return Some(xmlcraft_syntax::XML_NAMESPACE.to_owned()),
            Some(prefix) => self.prefixes.iter().rev().find(|(p, _)| p == prefix).map(|(_, uri)| uri.as_str()),
            None => Some(self.default.as_str()),
        };
        found.filter(|uri| !uri.is_empty()).map(str::to_owned)
    }

    fn in_scope(&self) -> Vec<(Option<String>, String)> {
        let mut out: Vec<(Option<String>, String)> = Vec::new();
        for (prefix, uri) in self.prefixes.iter().rev() {
            if !out.iter().any(|(p, _)| p.as_deref() == Some(prefix)) {
                out.push((Some(prefix.clone()), uri.clone()));
            }
        }
        if !self.default.is_empty() {
            out.push((None, self.default.clone()));
        }
        out
    }
}

/// A `value` pattern's value, read by its datatype.
#[derive(Debug)]
pub(crate) enum Literal {
    Text(String),
    Value(Value),
}

/// Whether a datatype library is one this crate has.
pub(crate) fn is_known_library(library: &str) -> bool {
    matches!(library, "" | XSD_DATATYPES | COMPATIBILITY_DATATYPES)
}

/// The datatype `name` of `library` with `params` (the name and value of each). The error says why there is none.
pub(crate) fn datatype(library: &str, name: &str, params: &[(String, String)], context: &Context) -> Result<Datatype, String> {
    let no_params = |what: &str| match params.first() {
        Some((param, _)) => Err(format!("{what} takes no parameters, but '{param}' is given")),
        None => Ok(()),
    };
    match library {
        "" => {
            let kind = match name {
                "string" => Kind::String,
                "token" => Kind::Token,
                _ => return Err(format!("the built-in datatype library has no type '{name}' (it has string and token)")),
            };
            no_params(&format!("the built-in type '{name}'"))?;
            Ok(Datatype { kind, label: "text".to_owned() })
        }
        COMPATIBILITY_DATATYPES => {
            let id = match name {
                "ID" => IdType::Id,
                "IDREF" => IdType::IdRef,
                "IDREFS" => IdType::IdRefs,
                _ => return Err(format!("the DTD compatibility datatype library has no type '{name}' (it has ID, IDREF and IDREFS)")),
            };
            no_params(&format!("the type '{name}'"))?;
            Ok(Datatype { kind: Kind::Id(id), label: label(name) })
        }
        XSD_DATATYPES => xsd(name, params, context),
        _ => Err(format!("the datatype library '{library}' is not supported")),
    }
}

/// What a value of an XML Schema datatype is called in a message.
fn label(name: &str) -> String {
    let what = match name {
        "integer" | "int" | "long" | "short" | "byte" => "a whole number",
        "nonNegativeInteger" | "unsignedInt" | "unsignedLong" | "unsignedShort" | "unsignedByte" => "a whole number that is not negative",
        "positiveInteger" => "a positive whole number",
        "negativeInteger" => "a negative whole number",
        "nonPositiveInteger" => "a whole number that is not positive",
        "decimal" | "float" | "double" => "a number",
        "boolean" => "true or false",
        "date" => "a date",
        "dateTime" => "a date and time",
        "time" => "a time",
        "anyURI" => "a URI",
        "ID" => "a unique name (an ID)",
        "IDREF" => "the ID of another element",
        "IDREFS" => "a list of IDs",
        other => return format!("a value of type {other}"),
    };
    what.to_owned()
}

fn xsd(name: &str, params: &[(String, String)], context: &Context) -> Result<Datatype, String> {
    let base = SimpleType::builtin_in(name, XsdVersion::V1_0)
        .filter(|_| name != "anySimpleType")
        .ok_or_else(|| format!("the XML Schema datatype library has no type '{name}'"))?;
    let mut spec = FacetSpec::default();
    let mut patterns = Vec::new();
    for (param, value) in params {
        let normalised = collapse(value);
        let slot = match param.as_str() {
            "pattern" => {
                patterns.push(value.clone());
                continue;
            }
            "length" => &mut spec.length,
            "minLength" => &mut spec.min_length,
            "maxLength" => &mut spec.max_length,
            "totalDigits" => &mut spec.total_digits,
            "fractionDigits" => &mut spec.fraction_digits,
            "maxInclusive" => &mut spec.max_inclusive,
            "maxExclusive" => &mut spec.max_exclusive,
            "minExclusive" => &mut spec.min_exclusive,
            "minInclusive" => &mut spec.min_inclusive,
            "whiteSpace" | "enumeration" => return Err(format!("the parameter '{param}' is not allowed (use the value pattern or another type)")),
            _ => return Err(format!("'{param}' is not a parameter")),
        };
        if slot.is_some() {
            return Err(format!("the parameter '{param}' is given more than once"));
        }
        *slot = Some(Setting::new(&normalised));
    }
    let mut ty = base;
    let has_bounds = [
        &spec.length,
        &spec.min_length,
        &spec.max_length,
        &spec.total_digits,
        &spec.fraction_digits,
        &spec.max_inclusive,
        &spec.max_exclusive,
        &spec.min_exclusive,
        &spec.min_inclusive,
    ]
    .iter()
    .any(|s| s.is_some());
    if has_bounds {
        ty = restrict(&ty, None, &spec, context).map_err(|e| e.join("; "))?;
    }
    // Every pattern has to match, so each is a restriction of its own (in one restriction step the patterns are alternatives).
    for pattern in patterns {
        let step = FacetSpec { patterns: vec![pattern], ..FacetSpec::default() };
        ty = restrict(&ty, None, &step, context).map_err(|e| e.join("; "))?;
    }
    Ok(Datatype { kind: Kind::Xsd(ty), label: label(name) })
}

/// The tokens of a value, as the whitespace-separated list the specification splits a `list` into.
pub(crate) fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split([' ', '\t', '\n', '\r']).filter(|t| !t.is_empty())
}

impl Datatype {
    pub(crate) fn id_type(&self) -> Option<IdType> {
        match &self.kind {
            Kind::Id(id) => Some(*id),
            // (The XML Schema types of these names have the ID types of their names: the guidelines for RELAX NG, §4.)
            Kind::Xsd(t) => [("IDREFS", IdType::IdRefs), ("IDREF", IdType::IdRef), ("ID", IdType::Id)]
                .into_iter()
                .find(|(name, _)| t.is_derived_from_builtin(name))
                .map(|(_, id)| id),
            Kind::String | Kind::Token => None,
        }
    }

    /// Whether `text` is a value of the type. The error says why not.
    pub(crate) fn allows(&self, text: &str, context: &dyn NamespaceContext) -> Result<(), String> {
        match &self.kind {
            Kind::String | Kind::Token => Ok(()),
            Kind::Xsd(t) => t.validate(text, context).map(|_| ()).map_err(|violation| violation.message),
            Kind::Id(id) => {
                let mut count = 0usize;
                for token in tokens(text) {
                    if !is_ncname(token) {
                        return Err(format!("'{token}' is not a name"));
                    }
                    count = count.saturating_add(1);
                }
                match (id, count) {
                    (_, 0) => Err("it is empty".to_owned()),
                    (IdType::IdRefs, _) | (_, 1) => Ok(()),
                    _ => Err("it has more than one name".to_owned()),
                }
            }
        }
    }

    /// The value the literal of a `value` pattern stands for, with the context of the schema.
    pub(crate) fn literal(&self, text: &str, context: &Context) -> Result<Literal, String> {
        match &self.kind {
            Kind::String => Ok(Literal::Text(text.to_owned())),
            Kind::Token => Ok(Literal::Text(collapse(text))),
            Kind::Id(_) => self.allows(text, context).map(|()| Literal::Text(collapse(text))),
            Kind::Xsd(t) => t.validate(text, context).map(Literal::Value).map_err(|violation| violation.message),
        }
    }

    /// Whether `text` in `context` is the same value as `literal`.
    pub(crate) fn equals(&self, literal: &Literal, text: &str, context: &dyn NamespaceContext) -> bool {
        match (&self.kind, literal) {
            (Kind::String, Literal::Text(wanted)) => wanted == text,
            (Kind::Token | Kind::Id(_), Literal::Text(wanted)) => *wanted == collapse(text),
            (Kind::Xsd(t), Literal::Value(wanted)) => t.validate(text, context).is_ok_and(|found| found.equals(wanted)),
            _ => false,
        }
    }
}
