// XmlCraft patch: what XmlCraft's XSLT compiler asks of the run-time about the stylesheet itself: `xsl:next-match` and
// `xsl:apply-imports`, `document()`, `system-property()`, `element-available()` and `function-available()`.

use std::collections::{HashMap, HashSet};

use ibig::IBig;
use xee_xpath_macros::xpath_fn;
use xot::xmlname::OwnedName;

use crate::error;
use crate::function::StaticFunctionDescription;
use crate::interpreter::{copy_budget, deep_copy, Interpreter};
use crate::library::xslt_runtime::{raise, strings};
use crate::sequence;
use crate::wrap_xpath_fn;

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const FN: &str = "http://www.w3.org/2005/xpath-functions";
/// The most documents one run reads with `document()`.
const MAX_DOCUMENTS: usize = 1000;

/// The instructions the compiler implements, for `element-available()`.
const INSTRUCTIONS: &[&str] = &[
    "analyze-string",
    "try",
    "catch",
    "result-document",
    "perform-sort",
    "document",
    "apply-imports",
    "apply-templates",
    "attribute",
    "call-template",
    "choose",
    "comment",
    "copy",
    "copy-of",
    "element",
    "for-each",
    "for-each-group",
    "if",
    "iterate",
    "break",
    "next-iteration",
    "on-completion",
    "message",
    "namespace",
    "next-match",
    "number",
    "processing-instruction",
    "sequence",
    "text",
    "value-of",
    "variable",
];
/// The functions the compiler makes of its own helpers, with their arities, for `function-available()`.
const XSLT_FUNCTIONS: &[(&str, &[u8])] = &[
    ("current", &[0]),
    ("current-group", &[0]),
    ("current-grouping-key", &[0]),
    ("copy-of", &[0, 1]),
    ("document", &[1, 2]),
    ("element-available", &[1]),
    ("function-available", &[1, 2]),
    ("key", &[2, 3]),
    ("snapshot", &[0, 1]),
    ("system-property", &[1]),
];

/// What one run knows of its stylesheet.
#[derive(Default)]
pub(crate) struct Stylesheet {
    /// (prefix, namespace), the main module's first.
    pub(super) namespaces: Vec<(String, String)>,
    /// `{namespace}local#arity` of the stylesheet's functions.
    functions: HashSet<String>,
    /// (location, text) of each module, when an expression calls `document()`.
    modules: Vec<(String, String)>,
    /// The documents read: by the location they were read from, and the location each root was read from.
    documents: HashMap<String, xot::Node>,
    locations: HashMap<xot::Node, String>,
}

#[xpath_fn("fn:xmlcraft-xslt-stylesheet($namespaces as item()*, $functions as item()*, $modules as item()*) as item()*")]
fn xmlcraft_xslt_stylesheet(
    interpreter: &mut Interpreter,
    namespaces: &sequence::Sequence,
    functions: &sequence::Sequence,
    modules: &sequence::Sequence,
) -> error::Result<sequence::Sequence> {
    let pairs = |all: Vec<String>| -> Vec<(String, String)> {
        all.chunks(2).filter_map(|c| Some((c.first()?.clone(), c.get(1)?.clone()))).collect()
    };
    let stylesheet = &mut interpreter.xslt.stylesheet;
    stylesheet.namespaces = pairs(strings(namespaces)?);
    stylesheet.functions = strings(functions)?.into_iter().collect();
    stylesheet.modules = pairs(strings(modules)?);
    Ok(sequence::Sequence::default())
}

#[xpath_fn("fn:xmlcraft-xslt-apply-next($item as item()*, $position as item()*, $last as item()*, $imports as xs:boolean) as item()*")]
fn xmlcraft_xslt_apply_next(
    interpreter: &mut Interpreter,
    item: &sequence::Sequence,
    position: &sequence::Sequence,
    last: &sequence::Sequence,
    imports: bool,
) -> error::Result<sequence::Sequence> {
    let Some(item) = item.iter().next() else {
        return Err(raise("XTTE0565", "xsl:next-match and xsl:apply-imports need a context item".to_string()));
    };
    interpreter.apply_next_rule(item, position.clone(), last.clone(), imports)
}

/// The expanded name `lexical` writes: (namespace, local), an unprefixed name being in `default`.
fn expanded(interpreter: &Interpreter, lexical: &str, default: &str, code: &str) -> error::Result<(String, String)> {
    let lexical = lexical.trim();
    let bad = || raise(code, format!("'{lexical}' is not a name"));
    if let Some(rest) = lexical.strip_prefix("Q{") {
        let (namespace, local) = rest.split_once('}').ok_or_else(bad)?;
        return Ok((namespace.to_string(), local.to_string()));
    }
    match lexical.split_once(':') {
        None if lexical.is_empty() => Err(bad()),
        None => Ok((default.to_string(), lexical.to_string())),
        Some((prefix, local)) => {
            // (In `use-when` the run has no stylesheet yet: the expression's own namespaces say.)
            let declared = interpreter.xslt.stylesheet.namespaces.iter().find(|(p, _)| p == prefix).map(|(_, n)| n.clone());
            let namespace = declared
                .or_else(|| interpreter.runnable().static_context().namespaces().by_prefix(prefix).map(str::to_string))
                .ok_or_else(bad)?;
            Ok((namespace, local.to_string()))
        }
    }
}

#[xpath_fn("fn:xmlcraft-xslt-system-property($name as xs:string) as xs:string")]
fn xmlcraft_xslt_system_property(interpreter: &mut Interpreter, name: &str) -> error::Result<String> {
    let (namespace, local) = expanded(interpreter, name, "", "XTDE1390")?;
    if namespace != XSL {
        return Ok(String::new());
    }
    Ok(match local.as_str() {
        "version" => "3.0",
        "xpath-version" => "3.1",
        "xsd-version" => "1.0",
        "vendor" => "XmlCraft",
        "vendor-url" => "https://github.com/thorstenhirsch/xmlcraft",
        "product-name" => "XmlCraft",
        "product-version" => env!("CARGO_PKG_VERSION"),
        "is-schema-aware" | "supports-streaming" | "supports-dynamic-evaluation" | "supports-namespace-axis" => "no",
        "supports-serialization" | "supports-backwards-compatibility" | "supports-higher-order-functions" => "yes",
        _ => "",
    }
    .to_string())
}

#[xpath_fn("fn:xmlcraft-xslt-element-available($name as xs:string) as xs:boolean")]
fn xmlcraft_xslt_element_available(interpreter: &mut Interpreter, name: &str) -> error::Result<bool> {
    let stylesheet = &interpreter.xslt.stylesheet;
    let default = stylesheet.namespaces.iter().find(|(p, _)| p.is_empty()).map(|(_, n)| n.clone()).unwrap_or_default();
    let (namespace, local) = expanded(interpreter, name, &default, "XTDE1440")?;
    Ok(namespace == XSL && INSTRUCTIONS.contains(&local.as_str()))
}

fn function_exists(interpreter: &Interpreter, name: &str, arity: Option<u8>) -> error::Result<bool> {
    let stylesheet = &interpreter.xslt.stylesheet;
    let (namespace, local) = expanded(interpreter, name, FN, "XTDE1400")?;
    if namespace == FN {
        if let Some((_, arities)) = XSLT_FUNCTIONS.iter().find(|(n, _)| *n == local) {
            return Ok(arity.is_none_or(|a| arities.contains(&a)));
        }
        if local.starts_with("xmlcraft-") {
            return Ok(false);
        }
    }
    let written = format!("{{{namespace}}}{local}#");
    let static_context = interpreter.runnable().static_context();
    let known = OwnedName::new(local, namespace, String::new());
    Ok(match arity {
        Some(a) => stylesheet.functions.contains(&format!("{written}{a}")) || static_context.function_id_by_name(&known, a).is_some(),
        None => {
            stylesheet.functions.iter().any(|f| f.starts_with(&written))
                || (0..=16).any(|a| static_context.function_id_by_name(&known, a).is_some())
        }
    })
}

#[xpath_fn("fn:xmlcraft-xslt-function-available($name as xs:string) as xs:boolean")]
fn xmlcraft_xslt_function_available(interpreter: &mut Interpreter, name: &str) -> error::Result<bool> {
    function_exists(interpreter, name, None)
}

#[xpath_fn("fn:xmlcraft-xslt-function-available-arity($name as xs:string, $arity as xs:integer) as xs:boolean")]
fn xmlcraft_xslt_function_available_arity(interpreter: &mut Interpreter, name: &str, arity: IBig) -> error::Result<bool> {
    match u8::try_from(&arity) {
        Ok(arity) => function_exists(interpreter, name, Some(arity)),
        Err(_) => Ok(false),
    }
}

/// The location of module number `module` of the stylesheet (empty: it has none).
pub(crate) fn module_location(interpreter: &Interpreter, module: &IBig) -> error::Result<String> {
    let module = usize::try_from(module).map_err(|_| error::Error::XPTY0004)?;
    Ok(interpreter.xslt.stylesheet.modules.get(module).map(|(location, _)| location.clone()).unwrap_or_default())
}

/// A copy of `node` without its parent.
fn copy_node(xot: &mut xot::Xot, node: xot::Node) -> error::Result<xot::Node> {
    copy_budget(xot, node)?;
    Ok(deep_copy(xot, node))
}

/// `node` copied with a copy of each of its ancestors, each ancestor with its attributes and namespaces and nothing else beside.
fn snapshot_node(xot: &mut xot::Xot, node: xot::Node) -> error::Result<xot::Node> {
    let ancestors: Vec<xot::Node> = xot.ancestors(node).skip(1).collect();
    if ancestors.is_empty() {
        return copy_node(xot, node);
    }
    let attribute = xot.attribute_node(node).map(|a| a.name());
    let mut parent: Option<xot::Node> = None;
    for ancestor in ancestors.iter().rev().copied() {
        let copy = if let Some(element) = xot.element(ancestor) {
            let name = element.name();
            let attributes: Vec<(xot::NameId, String)> = xot.attributes(ancestor).iter().map(|(n, v)| (n, v.clone())).collect();
            let namespaces: Vec<(xot::PrefixId, xot::NamespaceId)> = xot.namespaces(ancestor).iter().map(|(p, n)| (p, *n)).collect();
            crate::limits::built(1usize.saturating_add(attributes.len()), attributes.iter().map(|(_, v)| v.len()).sum())?;
            let copy = xot.new_element(name);
            for (prefix, namespace) in namespaces {
                xot.namespaces_mut(copy).insert(prefix, namespace);
            }
            for (name, value) in attributes {
                xot.set_attribute(copy, name, value);
            }
            copy
        } else {
            xot.new_document()
        };
        if let Some(parent) = parent {
            xot.append(parent, copy).map_err(|_| error::Error::XPTY0004)?;
        }
        parent = Some(copy);
    }
    let Some(parent) = parent else { return copy_node(xot, node) };
    if let Some(name) = attribute {
        let found = xot.attribute_nodes(parent).find(|a| xot.attribute_node(*a).is_some_and(|a| a.name() == name));
        return found.ok_or(error::Error::XPTY0004);
    }
    let copy = copy_node(xot, node)?;
    // (A namespace node stays without its parent.)
    if xot.namespace_node(node).is_none() {
        xot.append(parent, copy).map_err(|_| error::Error::XPTY0004)?;
    }
    Ok(copy)
}

fn each_copied(
    interpreter: &mut Interpreter,
    items: &sequence::Sequence,
    copy: fn(&mut xot::Xot, xot::Node) -> error::Result<xot::Node>,
) -> error::Result<sequence::Sequence> {
    let mut out = Vec::new();
    for item in items.iter() {
        out.push(match item {
            sequence::Item::Node(node) => {
                let copied = copy(interpreter.xot_mut(), node)?;
                interpreter.tell_copied(node, copied, true);
                sequence::Item::Node(copied)
            }
            item => item,
        });
    }
    Ok(out.into())
}

// `copy-of` (XSLT 3.0 §18.5.1): each node as a deep copy, anything else as it is.
#[xpath_fn("fn:xmlcraft-xslt-copy-of($items as item()*) as item()*")]
fn xmlcraft_xslt_copy_of(interpreter: &mut Interpreter, items: &sequence::Sequence) -> error::Result<sequence::Sequence> {
    each_copied(interpreter, items, copy_node)
}

// `snapshot` (XSLT 3.0 §18.5.2).
#[xpath_fn("fn:xmlcraft-xslt-snapshot($items as item()*) as item()*")]
fn xmlcraft_xslt_snapshot(interpreter: &mut Interpreter, items: &sequence::Sequence) -> error::Result<sequence::Sequence> {
    each_copied(interpreter, items, snapshot_node)
}

/// The document at `href`, read from the module or document at `base`, and kept: the same place gives the same nodes.
fn read_document(interpreter: &mut Interpreter, href: &str, base: &str) -> error::Result<xot::Node> {
    let failed = |why: String| raise("FODC0002", format!("document('{href}') cannot be read: {why}"));
    if href.contains('#') {
        return Err(failed("a fragment identifier is not implemented".to_string()));
    }
    // An empty reference is the module itself, which the run has.
    let own = interpreter.xslt.stylesheet.modules.iter().find(|(location, _)| href.is_empty() && location == base).cloned();
    let (location, text) = match own {
        Some(module) => module,
        None => {
            let Some(resources) = interpreter.runnable().dynamic_context().text_resources.clone() else {
                return Err(failed("no other files are read here".to_string()));
            };
            resources.0.document(href, base).map_err(failed)?
        }
    };
    if let Some(root) = interpreter.xslt.stylesheet.documents.get(&location) {
        return Ok(*root);
    }
    if interpreter.xslt.stylesheet.documents.len() >= MAX_DOCUMENTS {
        return Err(failed(format!("more than {MAX_DOCUMENTS} documents are read")));
    }
    crate::limits::built(1, text.len())?;
    let resources = interpreter.runnable().dynamic_context().text_resources.clone();
    let xot = interpreter.xot_mut();
    let root = xot.parse(&text).map_err(|e| failed(format!("it is not well-formed XML: {e}")))?;
    if let Some(resources) = resources {
        resources.0.prepare(xot, root);
    }
    let stylesheet = &mut interpreter.xslt.stylesheet;
    stylesheet.documents.insert(location.clone(), root);
    stylesheet.locations.insert(root, location);
    Ok(root)
}

/// The documents `uris` names: a relative reference in a string is read from module number `module`, one in a node from the
/// node's own document; `base`, when given, is the node they are all read from.
fn documents(
    interpreter: &mut Interpreter,
    uris: &sequence::Sequence,
    base: Option<xot::Node>,
    module: &IBig,
) -> error::Result<sequence::Sequence> {
    let module = module_location(interpreter, module)?;
    let location_of = |interpreter: &mut Interpreter, node: xot::Node| {
        let root = interpreter.xot().root(node);
        interpreter.xslt.stylesheet.locations.get(&root).cloned().or_else(|| {
            interpreter.runnable().dynamic_context().text_resources.as_ref().and_then(|r| r.0.location(root))
        })
    };
    let given = match base {
        Some(node) => location_of(interpreter, node),
        None => None,
    };
    let mut found: Vec<sequence::Item> = Vec::new();
    let mut seen = HashSet::new();
    let items: Vec<sequence::Item> = uris.iter().collect();
    for item in items {
        let (hrefs, from) = match &item {
            sequence::Item::Node(node) => {
                let from = location_of(interpreter, *node);
                (vec![interpreter.xot().string_value(*node)], from)
            }
            _ => (strings(&item.clone().into())?, None),
        };
        let from = given.clone().or(from).unwrap_or_else(|| module.clone());
        // The node whose base a reference is relative to, if it is a node's.
        let home = base.or(match &item {
            sequence::Item::Node(node) => Some(*node),
            _ => None,
        });
        for href in hrefs {
            // (An empty reference to a node's base is that node's own document.)
            let root = match home {
                Some(node) if href.trim().is_empty() => interpreter.xot().root(node),
                _ => read_document(interpreter, href.trim(), &from)?,
            };
            if seen.insert(root) {
                found.push(sequence::Item::Node(root));
            }
        }
    }
    Ok(found.into())
}

#[xpath_fn("fn:xmlcraft-xslt-document($uris as item()*, $module as xs:integer) as item()*")]
fn xmlcraft_xslt_document(interpreter: &mut Interpreter, uris: &sequence::Sequence, module: IBig) -> error::Result<sequence::Sequence> {
    documents(interpreter, uris, None, &module)
}

#[xpath_fn("fn:xmlcraft-xslt-document-at($uris as item()*, $base as node(), $module as xs:integer) as item()*")]
fn xmlcraft_xslt_document_at(
    interpreter: &mut Interpreter,
    uris: &sequence::Sequence,
    base: xot::Node,
    module: IBig,
) -> error::Result<sequence::Sequence> {
    documents(interpreter, uris, Some(base), &module)
}

// `fn:doc` and `fn:doc-available` in a stylesheet: read like `document()`, a relative reference from module number `$module`.
#[xpath_fn("fn:xmlcraft-xslt-doc($uri as xs:string?, $module as xs:integer) as item()*")]
fn xmlcraft_xslt_doc(interpreter: &mut Interpreter, uri: Option<&str>, module: IBig) -> error::Result<sequence::Sequence> {
    match uri {
        Some(uri) => documents(interpreter, &sequence::Item::from(uri.to_string()).into(), None, &module),
        None => Ok(sequence::Sequence::default()),
    }
}

#[xpath_fn("fn:xmlcraft-xslt-doc-available($uri as xs:string?, $module as xs:integer) as xs:boolean")]
fn xmlcraft_xslt_doc_available(interpreter: &mut Interpreter, uri: Option<&str>, module: IBig) -> error::Result<bool> {
    Ok(match uri {
        Some(uri) => documents(interpreter, &sequence::Item::from(uri.to_string()).into(), None, &module).is_ok(),
        None => false,
    })
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(xmlcraft_xslt_stylesheet),
        wrap_xpath_fn!(xmlcraft_xslt_apply_next),
        wrap_xpath_fn!(xmlcraft_xslt_system_property),
        wrap_xpath_fn!(xmlcraft_xslt_element_available),
        wrap_xpath_fn!(xmlcraft_xslt_function_available),
        wrap_xpath_fn!(xmlcraft_xslt_function_available_arity),
        wrap_xpath_fn!(xmlcraft_xslt_document),
        wrap_xpath_fn!(xmlcraft_xslt_document_at),
        wrap_xpath_fn!(xmlcraft_xslt_doc),
        wrap_xpath_fn!(xmlcraft_xslt_doc_available),
        wrap_xpath_fn!(xmlcraft_xslt_copy_of),
        wrap_xpath_fn!(xmlcraft_xslt_snapshot),
    ]
}
