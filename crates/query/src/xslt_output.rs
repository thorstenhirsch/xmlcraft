//! What a stylesheet's declarations ask of the run around the engine: how the result is serialized (`xsl:output`, XSLT 3.0 §26 and
//! Serialization 3.1) and which white space of the source document is stripped (`xsl:strip-space`, `xsl:preserve-space`, §4.3).
//!
//! The engine compiles the templates; these declarations are read here from the stylesheet's text. A serialization parameter or value
//! XmlCraft does not implement is an error that names it, never ignored.

use std::collections::{BTreeMap, HashMap, HashSet};

use xee_interpreter::context::ResultDocument;
use xee_interpreter::interpreter::hook::Hook;
use xee_interpreter::sequence::Sequence;
use xot::Xot;

use crate::xslt::{TransformError, attribute, is_xslt};

/// The output method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Method {
    #[default]
    Xml,
    Html,
    Xhtml,
    Text,
}

/// The serialization parameters of the unnamed output definition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// `None`: the default (html for a result whose first element is `html`, else xml).
    pub method: Option<Method>,
    pub indent: Option<bool>,
    pub omit_xml_declaration: Option<bool>,
    pub encoding: Option<String>,
    pub doctype_public: Option<String>,
    pub doctype_system: Option<String>,
    pub standalone: Option<bool>,
    pub include_content_type: Option<bool>,
    pub media_type: Option<String>,
    pub version: Option<String>,
    /// (namespace, local) of each `cdata-section-elements` name.
    pub cdata_section_elements: Vec<(String, String)>,
    pub item_separator: Option<String>,
    /// The names `use-character-maps` gives, expanded, lowest precedence first.
    pub(crate) use_maps: Vec<MapName>,
    /// What those maps together write for each character they name.
    pub(crate) character_map: BTreeMap<char, String>,
}

/// A name test of `xsl:strip-space` or `xsl:preserve-space`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NameTest {
    /// `*`
    Any,
    /// `prefix:*` (the namespace)
    Namespace(String),
    /// `*:local`
    Local(String),
    /// A QName: (namespace, local).
    Name(String, String),
}

impl NameTest {
    fn priority(&self) -> i32 {
        match self {
            NameTest::Any => -2,
            NameTest::Namespace(_) | NameTest::Local(_) => -1,
            NameTest::Name(..) => 0,
        }
    }

    fn matches(&self, namespace: &str, local: &str) -> bool {
        match self {
            NameTest::Any => true,
            NameTest::Namespace(ns) => ns == namespace,
            NameTest::Local(l) => l == local,
            NameTest::Name(ns, l) => ns == namespace && l == local,
        }
    }
}

/// What the stylesheet declares for the run.
#[derive(Clone, Debug, Default)]
pub struct Declared {
    pub output: Output,
    /// The white-space name tests in the order of the declarations: (import precedence, strip, test).
    space: Vec<(u32, bool, NameTest)>,
    maps: HashMap<MapName, CharacterMap>,
    /// The `xsl:output` definitions that have a name, for `xsl:result-document format`.
    named: HashMap<MapName, Output>,
}

/// (namespace, local) of a character map.
type MapName = (String, String);

#[derive(Clone, Debug)]
struct CharacterMap {
    precedence: u32,
    uses: Vec<MapName>,
    characters: Vec<(char, String)>,
}

/// The most characters the maps of a stylesheet name, all together, and the most bytes one is written as.
const MAX_MAPPED: usize = 20_000;
const MAX_REPLACEMENT: usize = 1000;
/// The first of the private-use characters that stand in for mapped ones while the result is written.
const PLACEHOLDERS: u32 = 0xF0000;

/// The expanded name `token` gives at `node` (an unprefixed one is in no namespace).
fn expanded(xot: &Xot, node: xot::Node, token: &str) -> Result<MapName, TransformError> {
    if let Some((namespace, local)) = token.strip_prefix("Q{").and_then(|rest| rest.split_once('}')) {
        return Ok((namespace.to_owned(), local.to_owned()));
    }
    let (prefix, local) = token.split_once(':').unwrap_or(("", token));
    let namespace =
        namespace_of(xot, node, prefix).ok_or_else(|| TransformError { message: format!("the prefix of '{token}' is not declared (XTSE0280)") })?;
    Ok((namespace, local.to_owned()))
}

fn names(xot: &Xot, node: xot::Node, name: &str) -> Result<Vec<MapName>, TransformError> {
    attribute(xot, node, name).unwrap_or_default().split_whitespace().map(|token| expanded(xot, node, token)).collect()
}

fn read_character_map(xot: &Xot, node: xot::Node, precedence: u32, out: &mut Declared) -> Result<(), TransformError> {
    let fail = |message: String| Err(TransformError { message });
    let Some(written) = attribute(xot, node, "name") else { return fail("xsl:character-map needs a name (XTSE0010)".to_owned()) };
    let name = expanded(xot, node, written.trim())?;
    let mut characters = Vec::new();
    for child in xot.children(node) {
        if !xot.is_element(child) {
            continue;
        }
        let (character, string) = match (attribute(xot, child, "character"), attribute(xot, child, "string")) {
            (Some(character), Some(string)) if is_xslt(xot, child, "output-character") => (character, string),
            _ => return fail(format!("the character map {written} holds only xsl:output-character with character and string (XTSE0010)")),
        };
        let mut chars = character.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return fail(format!("xsl:output-character character=\"{character}\" is not one character (XTSE0020)"));
        };
        if string.len() > MAX_REPLACEMENT {
            return fail(format!("the character map {written} writes more than {MAX_REPLACEMENT} bytes for one character"));
        }
        characters.push((c, string));
    }
    let total: usize = out.maps.values().map(|m| m.characters.len()).sum();
    if total.saturating_add(characters.len()) > MAX_MAPPED {
        return fail(format!("the stylesheet's character maps name more than {MAX_MAPPED} characters"));
    }
    let map = CharacterMap { precedence, uses: names(xot, node, "use-character-maps")?, characters };
    if out.maps.insert(name, map).is_some_and(|other| other.precedence == precedence) {
        return fail(format!("the character map {written} is declared twice (XTSE1580)"));
    }
    Ok(())
}

impl Declared {
    /// What the maps `names` write, together.
    fn characters(&self, names: &[MapName]) -> Result<BTreeMap<char, String>, TransformError> {
        let mut characters = BTreeMap::new();
        self.expand_maps(names, &mut characters, &mut Vec::new())?;
        Ok(characters)
    }

    /// Whether white space is stripped from any element.
    pub(crate) fn strips(&self) -> bool {
        self.space.iter().any(|(_, strip, _)| *strip)
    }

    /// The output definition of an `xsl:result-document`: the one `format` names (else the unnamed one), with what the
    /// instruction's own attributes say over it.
    pub(crate) fn result_output(&self, result: &ResultDocument) -> Result<Output, TransformError> {
        let resolve = |prefix: &str| match prefix {
            "" => Some(String::new()),
            "xml" => Some("http://www.w3.org/XML/1998/namespace".to_owned()),
            prefix => result.namespaces.iter().find(|(p, _)| p == prefix).map(|(_, ns)| ns.clone()),
        };
        let name_of = |token: &str| -> Result<MapName, TransformError> {
            if let Some((namespace, local)) = token.strip_prefix("Q{").and_then(|rest| rest.split_once('}')) {
                return Ok((namespace.to_owned(), local.to_owned()));
            }
            let (prefix, local) = token.split_once(':').unwrap_or(("", token));
            let namespace =
                resolve(prefix).ok_or_else(|| TransformError { message: format!("the prefix of '{token}' is not declared (XTSE0280)") })?;
            Ok((namespace, local.to_owned()))
        };
        let mut output = if result.format.is_empty() {
            self.output.clone()
        } else {
            let name = name_of(&result.format)?;
            self.named
                .get(&name)
                .cloned()
                .ok_or_else(|| TransformError { message: format!("there is no xsl:output named '{}' (XTDE1460)", result.format) })?
        };
        let default = result.namespaces.iter().find(|(p, _)| p.is_empty()).map(|(_, ns)| ns.as_str()).unwrap_or_default();
        for (name, value) in &result.params {
            if name == "use-character-maps" {
                for token in value.split_whitespace() {
                    output.use_maps.push(name_of(token)?);
                }
            } else {
                set_parameter(&mut output, "xsl:result-document", name, value.clone(), default, &resolve)?;
            }
        }
        output.character_map = self.characters(&output.use_maps)?;
        Ok(output)
    }

    /// Add what the maps `names` write to `into`: the maps each uses first, then its own characters over them.
    fn expand_maps(&self, names: &[MapName], into: &mut BTreeMap<char, String>, above: &mut Vec<MapName>) -> Result<(), TransformError> {
        for name in names {
            let written = &name.1;
            if above.contains(name) || above.len() >= 64 {
                return Err(TransformError { message: format!("the character map {written} uses itself (XTSE1600)") });
            }
            let map = self.maps.get(name).ok_or_else(|| TransformError { message: format!("there is no character map {written} (XTSE1590)") })?;
            above.push(name.clone());
            self.expand_maps(&map.uses, into, above)?;
            above.pop();
            into.extend(map.characters.iter().cloned());
        }
        Ok(())
    }
}

fn yes_no(value: &str, name: &str) -> Result<bool, TransformError> {
    match value.trim() {
        "yes" | "true" | "1" => Ok(true),
        "no" | "false" | "0" => Ok(false),
        other => Err(TransformError { message: format!("xsl:output {name}=\"{other}\" is not yes or no (XTSE0020)") }),
    }
}

/// The namespace of a prefix at an element of the stylesheet (`""` for none; `None` when it is not declared).
fn namespace_of(xot: &Xot, node: xot::Node, prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return Some(String::new());
    }
    if prefix == "xml" {
        return Some("http://www.w3.org/XML/1998/namespace".to_owned());
    }
    let id = xot.prefix(prefix)?;
    xot.namespace_for_prefix(node, id).map(|ns| xot.namespace_str(ns).to_owned())
}

/// What the top-level declarations of a stylesheet's modules ask, given in ascending import precedence with their precedence (a
/// module that cannot be read asks nothing: the engine says why).
pub fn declared<'a>(modules: impl IntoIterator<Item = (&'a str, u32)>) -> Result<Declared, TransformError> {
    let mut out = Declared::default();
    for (xslt, precedence) in modules {
        read_declarations(xslt, precedence, &mut out)?;
    }
    out.output.character_map = out.characters(&out.output.use_maps)?;
    Ok(out)
}

fn read_declarations(xslt: &str, precedence: u32, out: &mut Declared) -> Result<(), TransformError> {
    let mut xot = Xot::new();
    let Ok(root) = xot.parse(xslt) else { return Ok(()) };
    let Ok(top) = xot.document_element(root) else { return Ok(()) };
    for node in xot.children(top).collect::<Vec<_>>() {
        if is_xslt(&xot, node, "output") {
            let output = match attribute(&xot, node, "name") {
                Some(name) => out.named.entry(expanded(&xot, node, name.trim())?).or_default(),
                None => &mut out.output,
            };
            read_output(&xot, node, output)?;
            output.use_maps.extend(names(&xot, node, "use-character-maps")?);
        } else if is_xslt(&xot, node, "character-map") {
            read_character_map(&xot, node, precedence, out)?;
        } else if is_xslt(&xot, node, "strip-space") || is_xslt(&xot, node, "preserve-space") {
            let strip = is_xslt(&xot, node, "strip-space");
            let elements = attribute(&xot, node, "elements").unwrap_or_default();
            for token in elements.split_whitespace() {
                let test = if token == "*" {
                    NameTest::Any
                } else if let Some((ns, local)) = token.strip_prefix("Q{").and_then(|rest| rest.split_once('}')) {
                    if local == "*" { NameTest::Namespace(ns.to_owned()) } else { NameTest::Name(ns.to_owned(), local.to_owned()) }
                } else if let Some(prefix) = token.strip_suffix(":*") {
                    let ns = namespace_of(&xot, node, prefix)
                        .ok_or_else(|| TransformError { message: format!("the prefix of '{token}' is not declared (XTSE0280)") })?;
                    NameTest::Namespace(ns)
                } else if let Some(local) = token.strip_prefix("*:") {
                    NameTest::Local(local.to_owned())
                } else {
                    let (prefix, local) = token.split_once(':').unwrap_or(("", token));
                    // (An unprefixed name is in no namespace, XSLT 3.0 §4.3, whatever the default namespace.)
                    let ns = if prefix.is_empty() {
                        String::new()
                    } else {
                        namespace_of(&xot, node, prefix)
                            .ok_or_else(|| TransformError { message: format!("the prefix of '{token}' is not declared (XTSE0280)") })?
                    };
                    NameTest::Name(ns, local.to_owned())
                };
                out.space.push((precedence, strip, test));
            }
        }
    }
    Ok(())
}

fn read_output(xot: &Xot, node: xot::Node, output: &mut Output) -> Result<(), TransformError> {
    let default = xot.prefix("").and_then(|p| xot.namespace_for_prefix(node, p)).map(|n| xot.namespace_str(n).to_owned()).unwrap_or_default();
    let resolve = |prefix: &str| namespace_of(xot, node, prefix);
    for (name, value) in xot.attributes(node).iter() {
        let (local, namespace) = xot.name_ns_str(name);
        if namespace.is_empty() {
            set_parameter(output, "xsl:output", local, value.clone(), &default, &resolve)?;
        }
    }
    Ok(())
}

/// One serialization parameter, as an attribute of `element` gives it. `resolve` finds the namespace of a prefix there, `default`
/// is its default namespace.
fn set_parameter(
    output: &mut Output,
    element: &str,
    local: &str,
    value: String,
    default: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Result<(), TransformError> {
    match local {
        "method" => {
            output.method = Some(match value.trim() {
                "xml" => Method::Xml,
                "html" => Method::Html,
                "xhtml" => Method::Xhtml,
                "text" => Method::Text,
                other => {
                    return Err(TransformError {
                        message: format!("{element} method=\"{other}\" is not implemented by XmlCraft's XSLT engine (xml, html, xhtml and text are)"),
                    });
                }
            });
        }
        "indent" => output.indent = Some(yes_no(&value, local)?),
        "omit-xml-declaration" => output.omit_xml_declaration = Some(yes_no(&value, local)?),
        "include-content-type" => output.include_content_type = Some(yes_no(&value, local)?),
        "standalone" => {
            output.standalone = match value.trim() {
                "omit" => None,
                other => Some(yes_no(other, local)?),
            }
        }
        "encoding" => {
            let e = value.trim().to_ascii_lowercase();
            if !matches!(e.as_str(), "utf-8" | "utf8" | "utf-16" | "iso-8859-1" | "latin1" | "us-ascii" | "ascii") {
                return Err(TransformError {
                    message: format!(
                        "{element} encoding=\"{value}\" is not implemented by XmlCraft's XSLT engine (UTF-8, UTF-16, ISO-8859-1 and US-ASCII are)"
                    ),
                });
            }
            output.encoding = Some(value.trim().to_owned());
        }
        // (Empty identifiers ask for no document type declaration.)
        "doctype-public" => output.doctype_public = Some(value).filter(|v| !v.is_empty()),
        "doctype-system" => output.doctype_system = Some(value).filter(|v| !v.is_empty()),
        "media-type" => output.media_type = Some(value),
        "version" => output.version = Some(value),
        "item-separator" => output.item_separator = Some(value),
        "cdata-section-elements" => {
            for token in value.split_whitespace() {
                let (prefix, local) = token.split_once(':').unwrap_or(("", token));
                // (An unprefixed name is in the default namespace here, XSLT 3.0 §26.1.)
                let ns = if prefix.is_empty() {
                    default.to_owned()
                } else {
                    resolve(prefix).ok_or_else(|| TransformError { message: format!("the prefix of '{token}' is not declared (XTSE0280)") })?
                };
                output.cdata_section_elements.push((ns, local.to_owned()));
            }
        }
        // Without effect on a result that is returned as text, or for the methods implemented.
        "byte-order-mark" | "escape-uri-attributes" | "html-version" | "undeclare-prefixes" | "name" | "use-character-maps" => {}
        "normalization-form" if matches!(value.trim(), "none") => {}
        other => {
            return Err(TransformError { message: format!("{element} {other}=\"{value}\" is not implemented by XmlCraft's XSLT engine") });
        }
    }
    Ok(())
}

impl Declared {
    /// Strip the white-space text nodes of the document `root` that the declarations ask to strip (XSLT 3.0 §4.3): those whose
    /// parent element matches a strip-space test better than a preserve-space one (the later one when they are equally good), unless
    /// an `xml:space="preserve"` is in effect.
    pub fn strip(&self, xot: &mut Xot, root: xot::Node) {
        if !self.space.iter().any(|(_, strip, _)| *strip) {
            return;
        }
        let xml_space = xot.add_name_ns("space", xot.xml_namespace());
        let mut remove = Vec::new();
        for node in xot.descendants(root) {
            let Some(text) = xot.text_str(node) else { continue };
            if !text.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r')) {
                continue;
            }
            let Some(parent) = xot.parent(node) else { continue };
            let Some(element) = xot.element(parent) else { continue };
            let preserved = xot.ancestors(parent).find_map(|a| xot.get_attribute(a, xml_space)).is_some_and(|v| v.trim() == "preserve");
            if preserved {
                continue;
            }
            let (local, namespace) = xot.name_ns_str(element.name());
            // (The higher import precedence, then the better test, then the later declaration.)
            let mut best: Option<((u32, i32), bool)> = None;
            for (precedence, strip, test) in &self.space {
                let rank = (*precedence, test.priority());
                if test.matches(namespace, local) && best.is_none_or(|(b, _)| rank >= b) {
                    best = Some((rank, *strip));
                }
            }
            if best.is_some_and(|(_, strip)| strip) {
                remove.push(node);
            }
        }
        for node in remove {
            let _ = xot.remove(node);
        }
    }
}

/// The result of a transformation written out as the output definition asks (Serialization 3.1): the result sequence made into a
/// document (sequence normalization, §2), then written with the method.
pub fn serialize(sequence: &Sequence, xot: &mut Xot, output: &Output, max: usize) -> Result<(String, Method), TransformError> {
    serialize_with(sequence, xot, output, max, None).map(|written| (written.text, written.method))
}

/// What [`serialize_with`] wrote, and from what.
pub struct Written {
    pub text: String,
    pub method: Method,
    /// The document the text is written from.
    pub document: xot::Node,
    /// Whether a character map replaced characters, so that the text is not the document's.
    pub mapped_characters: bool,
}

/// [`serialize`], telling `hook` what is copied and merged when the result sequence is made into a document.
pub fn serialize_with(
    sequence: &Sequence,
    xot: &mut Xot,
    output: &Output,
    max: usize,
    hook: Option<&mut dyn Hook>,
) -> Result<Written, TransformError> {
    let fail = |message: String| TransformError { message };
    let separator = output.item_separator.as_deref().unwrap_or(" ");
    // A function item cannot be serialized as XML, HTML or text (SENR0001); the engine's normalization says so too.
    let document = match hook {
        Some(hook) => sequence.normalize_tracked(separator, xot, hook),
        None => sequence.normalize(separator, xot),
    }
    .map_err(|e| fail(format!("the result cannot be serialized: {}", e.message())))?;
    // The constructed elements get prefixes for namespaces nothing declared, and no declaration twice.
    for child in xot.children(document).collect::<Vec<_>>() {
        if xot.is_element(child) {
            crate::declare_missing_prefixes(xot, child);
            xot.deduplicate_namespaces(child);
        }
    }
    xee_interpreter::xml::undeclare_default_namespaces(xot, document);
    let mapped = map_characters(xot, document, output);
    let first = xot.children(document).find(|c| xot.is_element(*c));
    let text_before = xot.children(document).take_while(|c| Some(*c) != first).any(|c| xot.text_str(c).is_some_and(|t| !t.trim().is_empty()));
    let method = output.method.unwrap_or_else(|| {
        let html = first.and_then(|e| xot.element(e)).is_some_and(|e| {
            let (local, namespace) = xot.name_ns_str(e.name());
            namespace.is_empty() && local.eq_ignore_ascii_case("html")
        });
        if html && !text_before { Method::Html } else { Method::Xml }
    });
    let encoding = output.encoding.clone().unwrap_or_else(|| "UTF-8".to_owned());
    let text = match method {
        Method::Text => xot.string_value(document),
        Method::Xml | Method::Xhtml => {
            if method == Method::Xhtml && output.include_content_type != Some(false) {
                add_content_type(xot, document, output, &encoding, true);
            }
            let declaration = (output.omit_xml_declaration != Some(true))
                .then(|| xot::output::xml::Declaration { encoding: Some(encoding.clone()), standalone: output.standalone });
            let doctype = match (&output.doctype_public, &output.doctype_system) {
                (Some(public), Some(system)) => Some(xot::output::xml::DocType::Public { public: public.clone(), system: system.clone() }),
                (None, Some(system)) => Some(xot::output::xml::DocType::System { system: system.clone() }),
                // (A public identifier without a system one is ignored, Serialization 3.1 §5.)
                _ => None,
            };
            let cdata_section_elements = output
                .cdata_section_elements
                .iter()
                .map(|(ns, local)| {
                    let ns = xot.add_namespace(ns);
                    xot.add_name_ns(local, ns)
                })
                .collect();
            let indentation = (output.indent == Some(true) || (method == Method::Xhtml && output.indent.is_none()))
                .then(|| xot::output::Indentation { suppress: Vec::new() });
            let parameters = xot::output::xml::Parameters { indentation, cdata_section_elements, declaration, doctype, ..Default::default() };
            let mut text = xot.serialize_xml_string(parameters, document).map_err(|e| fail(format!("the result cannot be serialized: {e}")))?;
            // (Before the character maps' strings are put in: those are written as they are.)
            text = xee_interpreter::xml::keep_white_space(text);
            if output.omit_xml_declaration != Some(true) && !text.starts_with("<?xml") {
                text.insert_str(0, &format!("<?xml version=\"1.0\" encoding=\"{encoding}\"?>\n"));
            }
            text
        }
        Method::Html => {
            if output.include_content_type != Some(false) {
                add_content_type(xot, document, output, &encoding, false);
            }
            let indentation = (output.indent != Some(false)).then(|| xot::output::Indentation { suppress: Vec::new() });
            let cdata_section_elements = Vec::new();
            let only_elements = xot.children(document).all(|c| xot.is_element(c));
            let mut text = if only_elements {
                xot.html5()
                    .serialize_string(xot::output::html5::Parameters { indentation, cdata_section_elements }, document)
                    .map_err(|e| fail(format!("the result cannot be serialized: {e}")))?
            } else {
                // (The HTML5 writer takes text only inside an element: text, comments and processing instructions at the top are
                // written here, each element by the writer.)
                let pieces: Vec<Result<xot::Node, String>> = xot
                    .children(document)
                    .filter_map(|child| match xot.value(child) {
                        xot::Value::Element(_) => Some(Ok(child)),
                        xot::Value::Text(t) => Some(Err(t.get().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))),
                        xot::Value::Comment(c) => Some(Err(format!("<!--{}-->", c.get()))),
                        xot::Value::ProcessingInstruction(pi) => {
                            let target = xot.local_name_str(pi.target());
                            Some(Err(match pi.data() {
                                Some(data) => format!("<?{target} {data}>"),
                                None => format!("<?{target}>"),
                            }))
                        }
                        _ => None,
                    })
                    .collect();
                let mut out = String::new();
                for piece in pieces {
                    match piece {
                        Ok(element) => {
                            let parameters = xot::output::html5::Parameters {
                                indentation: indentation.as_ref().map(|_| xot::output::Indentation { suppress: Vec::new() }),
                                cdata_section_elements: Vec::new(),
                            };
                            let written = xot.html5().serialize_string(parameters, element);
                            out.push_str(&written.map_err(|e| fail(format!("the result cannot be serialized: {e}")))?);
                        }
                        Err(text) => out.push_str(&text),
                    }
                }
                out
            };
            let doctype = match (&output.doctype_public, &output.doctype_system) {
                (Some(public), Some(system)) => Some(format!("<!DOCTYPE html PUBLIC \"{public}\" \"{system}\">\n")),
                (Some(public), None) => Some(format!("<!DOCTYPE html PUBLIC \"{public}\">\n")),
                (None, Some(system)) => Some(format!("<!DOCTYPE html SYSTEM \"{system}\">\n")),
                (None, None) => None,
            };
            if let Some(doctype) = doctype {
                // (The HTML5 serializer writes `<!DOCTYPE html>` of its own; the one asked for replaces it.)
                if let Some(rest) = text.strip_prefix("<!DOCTYPE html>") {
                    text = rest.trim_start_matches('\n').to_owned();
                }
                text.insert_str(0, &doctype);
            }
            text
        }
    };
    let mapped_characters = !mapped.is_empty();
    let text = encode(unmap(text, &mapped, max)?, &encoding, method)?;
    if text.len() > max {
        return Err(fail(format!("the result is larger than the {} MB that are written out", max / (1024 * 1024))));
    }
    Ok(Written { text, method, document, mapped_characters })
}

/// Put a stand-in for each mapped character in the text and attributes of the result (XSLT 3.0 §26.1, not in CDATA sections), so
/// that the writer leaves it alone; [`unmap`] puts the map's string in its place. Which stand-in is for which string.
fn map_characters(xot: &mut Xot, document: xot::Node, output: &Output) -> HashMap<char, String> {
    if output.character_map.is_empty() {
        return HashMap::new();
    }
    let nodes: Vec<xot::Node> = xot.descendants(document).collect();
    // (A stand-in is a character the result does not have.)
    let mut taken = HashSet::new();
    for node in &nodes {
        let mut note = |text: &str| taken.extend(text.chars().filter(|c| u32::from(*c) >= PLACEHOLDERS));
        if let Some(text) = xot.text_str(*node) {
            note(text);
        }
        if xot.is_element(*node) {
            for value in xot.attributes(*node).values() {
                note(value);
            }
        }
    }
    let mut free = (PLACEHOLDERS..=0x10FFFD).filter_map(char::from_u32).filter(|c| !taken.contains(c));
    let mut stand_in = HashMap::new();
    let mut strings = HashMap::new();
    for (character, string) in &output.character_map {
        if let Some(placeholder) = free.next() {
            stand_in.insert(*character, placeholder);
            strings.insert(placeholder, string.clone());
        }
    }
    let replace = |text: &str| -> Option<String> {
        text.chars().any(|c| stand_in.contains_key(&c)).then(|| text.chars().map(|c| *stand_in.get(&c).unwrap_or(&c)).collect())
    };
    let cdata: HashSet<(&str, &str)> = output.cdata_section_elements.iter().map(|(ns, local)| (ns.as_str(), local.as_str())).collect();
    for node in nodes {
        let in_cdata = xot.parent(node).and_then(|p| xot.element(p)).is_some_and(|e| {
            let (local, namespace) = xot.name_ns_str(e.name());
            cdata.contains(&(namespace, local))
        });
        if let Some(new) = xot.text_str(node).filter(|_| !in_cdata).and_then(replace) {
            if let Some(text) = xot.text_mut(node) {
                text.set(new);
            }
        } else if xot.is_element(node) {
            let changed: Vec<(xot::NameId, String)> =
                xot.attributes(node).iter().filter_map(|(name, value)| replace(value).map(|new| (name, new))).collect();
            for (name, value) in changed {
                xot.set_attribute(node, name, value);
            }
        }
    }
    strings
}

/// The written result with each stand-in replaced by its string.
fn unmap(text: String, mapped: &HashMap<char, String>, max: usize) -> Result<String, TransformError> {
    if mapped.is_empty() || !text.chars().any(|c| mapped.contains_key(&c)) {
        return Ok(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match mapped.get(&c) {
            Some(string) => out.push_str(string),
            None => out.push(c),
        }
        if out.len() > max {
            return Err(TransformError { message: format!("the result is larger than the {} MB that are written out", max / (1024 * 1024)) });
        }
    }
    Ok(out)
}

/// The meta element that says the content type (Serialization 3.1 §7.4.4): the first child of `head`, replacing one there was.
fn add_content_type(xot: &mut Xot, document: xot::Node, output: &Output, encoding: &str, xhtml: bool) {
    let xhtml_ns = "http://www.w3.org/1999/xhtml";
    let Some(html) = xot.children(document).find(|c| xot.is_element(*c)) else { return };
    let is = |xot: &Xot, node: xot::Node, name: &str| {
        xot.element(node).is_some_and(|e| {
            let (local, namespace) = xot.name_ns_str(e.name());
            local.eq_ignore_ascii_case(name) && (namespace.is_empty() || (xhtml && namespace == xhtml_ns))
        })
    };
    if !is(xot, html, "html") {
        return;
    }
    let Some(head) = xot.children(html).find(|c| is(xot, *c, "head")) else { return };
    let http_equiv = xot.add_name("http-equiv");
    let old: Vec<xot::Node> = xot
        .children(head)
        .filter(|c| is(xot, *c, "meta") && xot.get_attribute(*c, http_equiv).is_some_and(|v| v.eq_ignore_ascii_case("content-type")))
        .collect();
    for node in old {
        let _ = xot.remove(node);
    }
    let namespace = xot.element(head).map(|e| xot.name_ns_str(e.name()).1.to_owned()).unwrap_or_default();
    let ns = xot.add_namespace(&namespace);
    let meta_name = xot.add_name_ns("meta", ns);
    let meta = xot.new_element(meta_name);
    let content = xot.add_name("content");
    let media = output.media_type.clone().unwrap_or_else(|| "text/html".to_owned());
    xot.set_attribute(meta, http_equiv, "Content-Type");
    xot.set_attribute(meta, content, format!("{media}; charset={encoding}"));
    let _ = match xot.first_child(head) {
        Some(first) => xot.insert_before(first, meta),
        None => xot.append(head, meta),
    };
}

/// The text with each character the encoding cannot represent written as a character reference (for the text method, an error,
/// SERE0008).
fn encode(text: String, encoding: &str, method: Method) -> Result<String, TransformError> {
    let max = match encoding.to_ascii_lowercase().as_str() {
        "iso-8859-1" | "latin1" => 0xFF,
        "us-ascii" | "ascii" => 0x7F,
        _ => return Ok(text),
    };
    if text.chars().all(|c| (c as u32) <= max) {
        return Ok(text);
    }
    if method == Method::Text {
        return Err(TransformError { message: format!("the result has a character the encoding {encoding} cannot represent (SERE0008)") });
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if (c as u32) <= max {
            out.push(c);
        } else {
            out.push_str(&format!("&#x{:X};", c as u32));
        }
    }
    Ok(out)
}
