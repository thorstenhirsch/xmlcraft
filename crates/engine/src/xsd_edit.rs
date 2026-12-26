//! Changing an XML Schema by its parts, for the schema diagram and `xsd_edit`: how often something occurs, whether an attribute is
//! required, a new element or attribute, removing, moving, and the kind of a compositor. Each change is a minimal edit of the text:
//! what was not changed keeps its bytes, and a new line is indented as its neighbours are and ends as the document's lines do.
//!
//! What is changed is named by a place: an offset in the start tag of the element of the schema that declares or uses it.

use std::ops::Range;

use xmlcraft_syntax::{SyntaxKind, SyntaxNode, decode_references, is_ncname, parse};
use xmlcraft_text::Edit;
use xmlcraft_text::eol::LineEndings;

const XSD_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema";

/// The largest schema that is changed this way.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

/// The most elements around one that are looked through for a namespace declaration.
const MAX_DEPTH: usize = 512;

/// The model of a content: in this order, one of, or in any order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compositor {
    Sequence,
    Choice,
    All,
}

impl Compositor {
    pub const KINDS: [Compositor; 3] = [Compositor::Sequence, Compositor::Choice, Compositor::All];

    pub fn name(self) -> &'static str {
        match self {
            Compositor::Sequence => "sequence",
            Compositor::Choice => "choice",
            Compositor::All => "all",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::KINDS.into_iter().find(|k| k.name() == name)
    }
}

/// A change to what is at a place of a schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// How often an element, a group reference, a compositor or a wildcard occurs (`max` none: any number of times).
    Occurs { min: u32, max: Option<u32> },
    /// Whether an attribute must be written.
    Required(bool),
    /// A new element, of type string, at the end of the content of an element, a type, a group or a compositor, or of the schema.
    AddElement { name: String },
    /// A new complex type of the schema, with an empty sequence.
    AddType { name: String },
    /// A sequence or a choice inside a sequence or a choice.
    AddCompositor(Compositor),
    /// Another type of an element or attribute: a built-in one or one of the schema, by its expanded name.
    SetType { namespace: Option<String>, name: String },
    /// A new attribute, of type string, of an element, a type or an attribute group, or of the schema.
    AddAttribute { name: String },
    /// Take a particle or an attribute away.
    Remove,
    /// Change places with the one after it, or before it.
    Move { down: bool },
    /// A sequence, a choice or an all instead.
    Compositor(Compositor),
}

/// The edits of a change, and where (in the text they make) the name of the start tag of what is to be looked at next is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    pub edits: Vec<Edit>,
    pub select: Range<usize>,
}

/// Why a change is not made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    TooLarge,
    NotWellFormed,
    /// Nothing of a schema is there, or nothing this change is about.
    NotHere,
    /// The change is about a use inside another component, and this is a component of its own.
    Global,
    /// There is nothing to change.
    Unchanged,
    /// The content belongs to the named type.
    NamedType(String),
    /// The content belongs to what a `ref` names.
    Reference(String),
    /// The content belongs to a named group.
    Group(String),
    /// The type has a value and no elements.
    SimpleContent,
    NotAName,
    Taken,
    BadOccurs,
    /// What an `all` may not be or hold.
    All,
    /// An attribute with a default is optional.
    Default,
    NoSibling,
    /// The type is written inside the element or attribute.
    OwnType,
    /// No prefix stands for the namespace of the type here.
    NoPrefix(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::TooLarge => f.write_str("the schema is too large to be changed this way"),
            Refusal::NotWellFormed => f.write_str("the schema is not well-formed XML: correct it first"),
            Refusal::NotHere => f.write_str("this cannot be done with what is at this place"),
            Refusal::Global => f.write_str("this is a component of its own: it has no number of occurrences and is not removed or moved here"),
            Refusal::Unchanged => f.write_str("it is so already"),
            Refusal::NamedType(name) => write!(f, "the content is that of the type {name}: change the type"),
            Refusal::Reference(name) => write!(f, "this refers to {name}: change the declaration it refers to"),
            Refusal::Group(name) => write!(f, "the content is that of the group {name}: change the group"),
            Refusal::SimpleContent => f.write_str("the type holds a value and no elements"),
            Refusal::NotAName => f.write_str("that is not a name"),
            Refusal::Taken => f.write_str("there is one with that name already"),
            Refusal::BadOccurs => f.write_str("the least number is more than the most, or nothing is left"),
            Refusal::All => f.write_str("an all holds only elements, is the whole content and occurs at most once"),
            Refusal::Default => f.write_str("an attribute with a default is optional"),
            Refusal::NoSibling => f.write_str("there is nothing to change places with"),
            Refusal::OwnType => f.write_str("it has a type of its own, written inside it"),
            Refusal::NoPrefix(namespace) => write!(f, "no prefix stands for the namespace {namespace} here: declare one first"),
        }
    }
}

/// What can be done with what is at a place, for controls that offer it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    /// How often it occurs, when that can be changed.
    pub occurs: Option<(u32, Option<u32>)>,
    /// Whether it is required, when it is an attribute.
    pub required: Option<bool>,
    pub add_element: bool,
    pub add_attribute: bool,
    pub remove: bool,
    pub up: bool,
    pub down: bool,
    /// What kind of compositor it is.
    pub compositor: Option<Compositor>,
    /// Whether a compositor can be put into it.
    pub add_compositor: bool,
    /// Its type can be changed; what is written now, if anything is.
    pub type_of: Option<Option<String>>,
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

fn child(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    node.children().find(|c| c.kind() == kind)
}

fn elements(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(|c| c.kind() == SyntaxKind::Element)
}

/// The name token of a start or end tag, as written and where.
fn tag_name(element: &SyntaxNode, tag: SyntaxKind) -> Option<(String, Range<usize>)> {
    let tag = child(element, tag)?;
    let token = tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
    Some((token.text().to_owned(), usize::from(token.text_range().start())..usize::from(token.text_range().end())))
}

/// An attribute of a start tag: all of it, what is between its quotes, and what that says.
struct Written {
    name: String,
    all: Range<usize>,
    inner: Range<usize>,
    value: String,
}

fn attributes(element: &SyntaxNode) -> Vec<Written> {
    let Some(tag) = child(element, SyntaxKind::StartTag) else { return Vec::new() };
    tag.children()
        .filter(|c| c.kind() == SyntaxKind::Attribute)
        .filter_map(|attribute| {
            let name = attribute.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)?;
            let quoted = child(&attribute, SyntaxKind::AttrValue)?;
            let value = range_of(&quoted);
            // (The document has no errors: a value is in its quotes.)
            let inner = value.start.saturating_add(1)..value.end.saturating_sub(1).max(value.start.saturating_add(1));
            let written = quoted.text().to_string();
            let between = written.get(1..written.len().saturating_sub(1)).unwrap_or_default();
            Some(Written { name: name.text().to_owned(), all: range_of(&attribute), inner, value: decode_references(between) })
        })
        .collect()
}

fn attribute(element: &SyntaxNode, name: &str) -> Option<Written> {
    attributes(element).into_iter().find(|a| a.name == name)
}

fn value_of(element: &SyntaxNode, name: &str) -> Option<String> {
    attribute(element, name).map(|a| a.value.trim().to_owned())
}

/// The namespace `prefix` stands for at `element`.
fn namespace(element: &SyntaxNode, prefix: &str) -> Option<String> {
    let declaration = if prefix.is_empty() { "xmlns".to_owned() } else { format!("xmlns:{prefix}") };
    element.ancestors().take(MAX_DEPTH).filter(|a| a.kind() == SyntaxKind::Element).find_map(|a| value_of(&a, &declaration))
}

/// The local name of `element` if it is of XML Schema.
fn schema_name(element: &SyntaxNode) -> Option<String> {
    let (name, _) = tag_name(element, SyntaxKind::StartTag)?;
    let (prefix, local) = name.rsplit_once(':').unwrap_or(("", name.as_str()));
    (namespace(element, prefix).as_deref() == Some(XSD_NAMESPACE)).then(|| local.to_owned())
}

/// The child of `element` that is of XML Schema and has one of `names`.
fn part(element: &SyntaxNode, names: &[&str]) -> Option<SyntaxNode> {
    elements(element).find(|c| schema_name(c).is_some_and(|n| names.contains(&n.as_str())))
}

fn parent_of(element: &SyntaxNode) -> Option<SyntaxNode> {
    element.parent().filter(|p| p.kind() == SyntaxKind::Element)
}

const COMPOSITORS: [&str; 3] = ["sequence", "choice", "all"];
const PARTICLES: [&str; 6] = ["element", "group", "sequence", "choice", "all", "any"];
const ATTRIBUTES: [&str; 2] = ["attribute", "attributeGroup"];

/// The text being changed, and how it writes new lines.
struct Text<'t> {
    text: &'t str,
    eol: &'static str,
    /// One step of indentation.
    unit: String,
    /// The document is on one line, and stays so.
    one_line: bool,
}

/// An element to be written: its start tag without `<` and `>`, and what it holds.
struct New {
    tag: String,
    name: String,
    children: Vec<New>,
}

impl New {
    fn leaf(name: String, attributes: &str) -> Self {
        Self { tag: format!("{name}{attributes}"), name, children: Vec::new() }
    }

    fn around(name: String, inner: New) -> Self {
        Self { tag: name.clone(), name, children: vec![inner] }
    }

    /// The offset of the name of the innermost element, from the start of `written`.
    fn innermost(&self) -> &New {
        self.children.first().map_or(self, New::innermost)
    }
}

impl<'t> Text<'t> {
    fn new(text: &'t str, root: &SyntaxNode) -> Self {
        let eol = LineEndings::count(text).dominant().as_str();
        let one_line = !text.contains(['\n', '\r']);
        let mut this = Self { text, eol, unit: "  ".to_owned(), one_line };
        // As the first child of the root that has a line of its own is indented, past the root.
        let base = this.indent(range_of(root).start);
        let step = elements(root)
            .filter(|c| this.own_line(range_of(c).start))
            .find_map(|c| this.indent(range_of(&c).start).strip_prefix(&base).filter(|s| !s.is_empty()).map(str::to_owned));
        if let Some(step) = step {
            this.unit = step;
        }
        this
    }

    fn line_start(&self, at: usize) -> usize {
        self.text.get(..at).and_then(|before| before.rfind(['\n', '\r'])).map_or(0, |i| i.saturating_add(1))
    }

    /// Whether only white space is before `at` on its line.
    fn own_line(&self, at: usize) -> bool {
        self.text.get(self.line_start(at)..at).is_some_and(|before| before.trim().is_empty())
    }

    /// The white space the line of `at` starts with.
    fn indent(&self, at: usize) -> String {
        let line = self.text.get(self.line_start(at)..).unwrap_or_default();
        line.chars().take_while(|&c| c == ' ' || c == '\t').collect()
    }

    /// `new` written with its first line at `indent` (which is not written).
    fn written(&self, new: &New, indent: &str, out: &mut String) {
        out.push('<');
        out.push_str(&new.tag);
        if new.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        let inner = format!("{indent}{}", self.unit);
        for child in &new.children {
            self.break_to(&inner, out);
            self.written(child, &inner, out);
        }
        self.break_to(indent, out);
        out.push_str("</");
        out.push_str(&new.name);
        out.push('>');
    }

    fn break_to(&self, indent: &str, out: &mut String) {
        if !self.one_line {
            out.push_str(self.eol);
            out.push_str(indent);
        }
    }

    /// Where the name of the innermost element of `new` is in `written`.
    fn name_in(written: &str, new: &New) -> Range<usize> {
        let inner = new.innermost();
        let at = written.rfind(&format!("<{}", inner.tag)).map_or(0, |i| i.saturating_add(1));
        at..at.saturating_add(inner.name.len())
    }

    /// `new` as a child of `parent`: before `next`, or as the last.
    fn add(&self, parent: &SyntaxNode, next: Option<&SyntaxNode>, new: &New) -> Option<Made> {
        let outer = range_of(parent).start;
        let indent = self.indent(outer);
        let child_indent = elements(parent)
            .filter(|c| self.own_line(range_of(c).start))
            .last()
            .map_or_else(|| format!("{indent}{}", self.unit), |c| self.indent(range_of(&c).start));
        let mut block = String::new();
        self.written(new, &child_indent, &mut block);
        let name = Self::name_in(&block, new);
        let (at, before, after, replaced) = if let Some(next) = next {
            let start = range_of(next).start;
            if self.own_line(start) && !self.one_line {
                let line = self.line_start(start);
                (line, child_indent.clone(), self.eol.to_owned(), 0)
            } else {
                let mut after = String::new();
                self.break_to(&child_indent, &mut after);
                (start, String::new(), after, 0)
            }
        } else if let Some(end) = child(parent, SyntaxKind::EndTag) {
            let start = range_of(&end).start;
            if self.own_line(start) && !self.one_line {
                (self.line_start(start), child_indent.clone(), self.eol.to_owned(), 0)
            } else {
                let (mut before, mut after) = (String::new(), String::new());
                self.break_to(&child_indent, &mut before);
                self.break_to(&indent, &mut after);
                (start, before, after, 0)
            }
        } else {
            // `<x …/>`: the element is opened for its first child.
            let tag = child(parent, SyntaxKind::StartTag)?;
            let close = tag.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::SlashGt)?;
            let close = usize::from(close.text_range().start());
            let from = self.text.get(..close)?.trim_end().len();
            let (name, _) = tag_name(parent, SyntaxKind::StartTag)?;
            let (mut before, mut after) = (">".to_owned(), String::new());
            self.break_to(&child_indent, &mut before);
            self.break_to(&indent, &mut after);
            after.push_str(&format!("</{name}>"));
            (from, before, after, range_of(&tag).end.saturating_sub(from))
        };
        let select = at.saturating_add(before.len()).saturating_add(name.start)..at.saturating_add(before.len()).saturating_add(name.end);
        let text = format!("{before}{block}{after}");
        Some(Made { edits: vec![Edit { range: at..at.saturating_add(replaced), text }], select })
    }

    /// The range that takes `element` away: its whole lines when nothing else is on them.
    fn lines_of(&self, element: &SyntaxNode) -> Range<usize> {
        let range = range_of(element);
        let rest = self.text.get(range.end..).unwrap_or_default();
        let blank = rest.len().saturating_sub(rest.trim_start_matches([' ', '\t']).len());
        let after = range.end.saturating_add(blank);
        let ending = ["\r\n", "\n", "\r"].into_iter().find(|e| self.text.get(after..).is_some_and(|r| r.starts_with(e)));
        match ending {
            Some(ending) if self.own_line(range.start) => self.line_start(range.start)..after.saturating_add(ending.len()),
            _ => range,
        }
    }

    /// Set the attribute `name` of `element` to `value`, or take it away.
    fn set(&self, element: &SyntaxNode, name: &str, value: Option<&str>) -> Option<Edit> {
        match (attribute(element, name), value) {
            (Some(written), Some(value)) => Some(Edit { range: written.inner, text: value.to_owned() }),
            (Some(written), None) => {
                let from = self.text.get(..written.all.start)?.trim_end().len();
                Some(Edit::delete(from..written.all.end))
            }
            (None, Some(value)) => {
                let after = attributes(element).last().map(|a| a.all.end).or_else(|| tag_name(element, SyntaxKind::StartTag).map(|n| n.1.end))?;
                Some(Edit::insert(after, format!(" {name}=\"{value}\"")))
            }
            (None, None) => None,
        }
    }
}

/// How often the particle `element` occurs as written; what cannot be read is the default, one.
fn occurs(element: &SyntaxNode) -> (u32, Option<u32>) {
    let min = value_of(element, "minOccurs").and_then(|v| v.parse().ok()).unwrap_or(1);
    let max = match value_of(element, "maxOccurs") {
        Some(v) if v == "unbounded" => None,
        Some(v) => Some(v.parse().unwrap_or(1)),
        None => Some(1),
    };
    (min, max)
}

/// The element of the schema at `at`, with its local name and its parent's.
struct Target {
    element: SyntaxNode,
    local: String,
    parent: Option<(SyntaxNode, String)>,
}

impl Target {
    fn parent_name(&self) -> &str {
        self.parent.as_ref().map_or("", |(_, name)| name)
    }

    /// A component of its own: a child of the schema (or of what redefines it).
    fn global(&self) -> bool {
        matches!(self.parent_name(), "schema" | "redefine" | "override")
    }

    /// A particle that says how often it occurs: not a definition, and not the compositor of a named group.
    fn particle(&self) -> bool {
        PARTICLES.contains(&self.local.as_str()) && !self.global() && !matches!(self.parent_name(), "group" | "") && self.parent.is_some()
    }

    /// Those it can change places with, in the order they are written.
    fn siblings(&self) -> Vec<SyntaxNode> {
        let Some((parent, parent_name)) = &self.parent else { return Vec::new() };
        let names: &[&str] = if ATTRIBUTES.contains(&self.local.as_str()) {
            if self.global() { &[] } else { &ATTRIBUTES }
        } else if PARTICLES.contains(&self.local.as_str()) && COMPOSITORS.contains(&parent_name.as_str()) {
            &PARTICLES
        } else {
            &[]
        };
        elements(parent).filter(|c| schema_name(c).is_some_and(|n| names.contains(&n.as_str()))).collect()
    }
}

/// The innermost element whose start tag holds `at`.
fn element_at(root: &SyntaxNode, at: usize) -> Option<SyntaxNode> {
    let mut element = root.clone();
    for _ in 0..MAX_DEPTH {
        let next = elements(&element).find(|c| range_of(c).contains(&at));
        match next {
            Some(next) => element = next,
            None => break,
        }
    }
    child(&element, SyntaxKind::StartTag).filter(|tag| range_of(tag).contains(&at)).map(|_| element)
}

fn target(root: &SyntaxNode, at: usize) -> Result<Target, Refusal> {
    let element = element_at(root, at).ok_or(Refusal::NotHere)?;
    let local = schema_name(&element).ok_or(Refusal::NotHere)?;
    let parent = parent_of(&element).and_then(|p| schema_name(&p).map(|n| (p, n)));
    Ok(Target { element, local, parent })
}

/// Where new elements or attributes go: into `parent`, before `next` if there is one, in new elements of the names `around` when
/// the parent has not got them yet.
struct Holder {
    parent: SyntaxNode,
    next: Option<SyntaxNode>,
    around: Vec<&'static str>,
}

impl Holder {
    fn into(parent: SyntaxNode, next: Option<SyntaxNode>) -> Self {
        Self { parent, next, around: Vec::new() }
    }
}

/// The type or derivation whose content and attributes `complex_type` says.
fn says(complex_type: SyntaxNode, attributes: bool) -> Result<SyntaxNode, Refusal> {
    let derived = |content: SyntaxNode| part(&content, &["extension", "restriction"]).ok_or(Refusal::NotHere);
    if let Some(simple) = part(&complex_type, &["simpleContent"]) {
        return if attributes { derived(simple) } else { Err(Refusal::SimpleContent) };
    }
    match part(&complex_type, &["complexContent"]) {
        Some(complex) => derived(complex),
        None => Ok(complex_type),
    }
}

/// Where an element goes in the type or derivation `holder`.
fn element_holder(holder: SyntaxNode) -> Result<Holder, Refusal> {
    if let Some(compositor) = part(&holder, &COMPOSITORS) {
        return Ok(Holder::into(compositor, None));
    }
    if let Some(group) = part(&holder, &["group"]) {
        return Err(Refusal::Group(value_of(&group, "ref").unwrap_or_default()));
    }
    let next = part(&holder, &["attribute", "attributeGroup", "anyAttribute", "assert", "assertion"]);
    Ok(Holder { parent: holder, next, around: vec!["sequence"] })
}

fn attribute_holder(holder: SyntaxNode) -> Holder {
    let next = part(&holder, &["anyAttribute", "assert", "assertion"]);
    Holder::into(holder, next)
}

fn holder_of(target: &Target, attributes: bool) -> Result<Holder, Refusal> {
    let element = target.element.clone();
    let in_type = |type_: SyntaxNode| {
        let holder = says(type_, attributes)?;
        if attributes { Ok(attribute_holder(holder)) } else { element_holder(holder) }
    };
    match target.local.as_str() {
        "schema" if target.parent.is_none() => Ok(Holder::into(element, None)),
        "sequence" | "choice" | "all" if !attributes => Ok(Holder::into(element, None)),
        "complexType" => in_type(element),
        "extension" | "restriction" if matches!(target.parent_name(), "complexContent" | "simpleContent") => {
            if attributes {
                Ok(attribute_holder(element))
            } else if target.parent_name() == "complexContent" {
                element_holder(element)
            } else {
                Err(Refusal::SimpleContent)
            }
        }
        "group" if !attributes && target.global() => part(&element, &COMPOSITORS).map(|c| Holder::into(c, None)).ok_or(Refusal::NotHere),
        "attributeGroup" if attributes && target.global() => Ok(attribute_holder(element)),
        "element" => {
            if let Some(to) = value_of(&element, "ref") {
                return Err(Refusal::Reference(to));
            }
            if let Some(type_) = part(&element, &["complexType"]) {
                return in_type(type_);
            }
            if part(&element, &["simpleType"]).is_some() {
                return Err(Refusal::SimpleContent);
            }
            if let Some(type_) = value_of(&element, "type") {
                // A built-in type holds a value (`anyType`, which holds anything, is left as it is written too).
                let prefix = type_.rsplit_once(':').map_or("", |(p, _)| p);
                let built_in = namespace(&element, prefix).as_deref() == Some(XSD_NAMESPACE) && !type_.ends_with("anyType");
                return Err(if built_in { Refusal::SimpleContent } else { Refusal::NamedType(type_) });
            }
            if let Some(head) = value_of(&element, "substitutionGroup") {
                return Err(Refusal::Reference(head));
            }
            let next = part(&element, &["alternative", "unique", "key", "keyref"]);
            let around = if attributes { vec!["complexType"] } else { vec!["complexType", "sequence"] };
            Ok(Holder { parent: element, next, around })
        }
        _ => Err(Refusal::NotHere),
    }
}

fn add(source: &Text<'_>, target: &Target, name: &str, attributes: bool) -> Result<Made, Refusal> {
    if !is_ncname(name) {
        return Err(Refusal::NotAName);
    }
    let (written, _) = tag_name(&target.element, SyntaxKind::StartTag).ok_or(Refusal::NotHere)?;
    let prefix = written.rsplit_once(':').map_or_else(String::new, |(p, _)| format!("{p}:"));
    let what = if attributes { "attribute" } else { "element" };
    let mut new = New::leaf(format!("{prefix}{what}"), &format!(" name=\"{name}\" type=\"{prefix}string\""));
    let Holder { parent, next, around } = holder_of(target, attributes)?;
    // Attributes are told apart by name, and so are the components of the schema.
    let global = target.local == "schema";
    if (attributes || global) && has_named(&parent, &[what], name) {
        return Err(Refusal::Taken);
    }
    for wrapper in around.iter().rev() {
        new = New::around(format!("{prefix}{wrapper}"), new);
    }
    source.add(&parent, next.as_ref(), &new).ok_or(Refusal::NotHere)
}

/// Whether a child of `parent` of one of `kinds` is named `name`.
fn has_named(parent: &SyntaxNode, kinds: &[&str], name: &str) -> bool {
    elements(parent).any(|c| schema_name(&c).is_some_and(|n| kinds.contains(&n.as_str())) && value_of(&c, "name").as_deref() == Some(name))
}

/// The prefix of `element`'s name, with its colon.
fn prefix_of(element: &SyntaxNode) -> Result<String, Refusal> {
    let (written, _) = tag_name(element, SyntaxKind::StartTag).ok_or(Refusal::NotHere)?;
    Ok(written.rsplit_once(':').map_or_else(String::new, |(p, _)| format!("{p}:")))
}

fn add_type(source: &Text<'_>, target: &Target, name: &str) -> Result<Made, Refusal> {
    if target.local != "schema" || target.parent.is_some() {
        return Err(Refusal::NotHere);
    }
    if !is_ncname(name) {
        return Err(Refusal::NotAName);
    }
    if has_named(&target.element, &["complexType", "simpleType"], name) {
        return Err(Refusal::Taken);
    }
    let prefix = prefix_of(&target.element)?;
    let tag = format!("{prefix}complexType");
    let type_ = New { tag: format!("{tag} name=\"{name}\""), name: tag, children: vec![New::leaf(format!("{prefix}sequence"), "")] };
    let mut made = source.add(&target.element, None, &type_).ok_or(Refusal::NotHere)?;
    // What is looked at is the type, not the sequence in it.
    let written = made.edits.first().map_or("", |e| e.text.as_str());
    let sequence = written.find(&format!("<{prefix}sequence")).unwrap_or_default();
    let type_at = written.find(&format!("<{prefix}complexType")).unwrap_or_default();
    let start = made.select.start.saturating_sub(sequence.saturating_add(1)).saturating_add(type_at.saturating_add(1));
    made.select = start..start.saturating_add(type_.name.len());
    Ok(made)
}

fn add_compositor(source: &Text<'_>, target: &Target, kind: Compositor) -> Result<Made, Refusal> {
    if !matches!(target.local.as_str(), "sequence" | "choice") {
        return Err(if target.local == "all" { Refusal::All } else { Refusal::NotHere });
    }
    if kind == Compositor::All {
        return Err(Refusal::All);
    }
    let new = New::leaf(format!("{}{}", prefix_of(&target.element)?, kind.name()), "");
    source.add(&target.element, None, &new).ok_or(Refusal::NotHere)
}

/// The type attribute that names `name` of `namespace` where `element` is.
fn written_type(element: &SyntaxNode, namespace_name: Option<&str>, name: &str) -> Result<String, Refusal> {
    // The prefixes declared around the element, the nearest first, then no prefix.
    let declared = element
        .ancestors()
        .take(MAX_DEPTH)
        .filter(|a| a.kind() == SyntaxKind::Element)
        .flat_map(|a| attributes(&a))
        .filter_map(|a| a.name.strip_prefix("xmlns:").map(str::to_owned));
    let wanted = namespace_name.unwrap_or_default();
    for prefix in std::iter::once(String::new()).chain(declared) {
        if namespace(element, &prefix).unwrap_or_default() == wanted {
            return Ok(if prefix.is_empty() { name.to_owned() } else { format!("{prefix}:{name}") });
        }
    }
    Err(Refusal::NoPrefix(wanted.to_owned()))
}

/// What `type` of `element` says, when it can be changed.
fn type_of(target: &Target) -> Result<Option<String>, Refusal> {
    if !matches!(target.local.as_str(), "element" | "attribute") {
        return Err(Refusal::NotHere);
    }
    if let Some(to) = value_of(&target.element, "ref") {
        return Err(Refusal::Reference(to));
    }
    if part(&target.element, &["simpleType", "complexType"]).is_some() {
        return Err(Refusal::OwnType);
    }
    Ok(value_of(&target.element, "type"))
}

fn change_type(source: &Text<'_>, target: &Target, namespace_name: Option<&str>, name: &str) -> Result<Vec<Edit>, Refusal> {
    if !is_ncname(name) {
        return Err(Refusal::NotAName);
    }
    let now = type_of(target)?;
    let new = written_type(&target.element, namespace_name, name)?;
    if now.as_deref() == Some(new.as_str()) {
        return Err(Refusal::Unchanged);
    }
    Ok(source.set(&target.element, "type", Some(&new)).into_iter().collect())
}

fn change_occurs(source: &Text<'_>, target: &Target, min: u32, max: Option<u32>) -> Result<Vec<Edit>, Refusal> {
    if !target.particle() {
        return Err(if target.global() { Refusal::Global } else { Refusal::NotHere });
    }
    if max.is_some_and(|max| max == 0 || max < min) {
        return Err(Refusal::BadOccurs);
    }
    if target.local == "all" && (max != Some(1) || min > 1) {
        return Err(Refusal::All);
    }
    let (now_min, now_max) = occurs(&target.element);
    let (min_text, max_text) = (min.to_string(), max.map_or_else(|| "unbounded".to_owned(), |m| m.to_string()));
    let mut edits = Vec::new();
    if now_min != min {
        edits.extend(source.set(&target.element, "minOccurs", (min != 1).then_some(&min_text)));
    }
    if now_max != max {
        edits.extend(source.set(&target.element, "maxOccurs", (max != Some(1)).then_some(&max_text)));
    }
    // Two attributes added at one place are one insertion, the least first.
    if let [first, second] = edits.as_slice()
        && first.range.is_empty()
        && first.range == second.range
    {
        let text = format!("{}{}", first.text, second.text);
        edits = vec![Edit::insert(first.range.start, text)];
    }
    if edits.is_empty() { Err(Refusal::Unchanged) } else { Ok(edits) }
}

fn change_compositor(target: &Target, to: Compositor) -> Result<Vec<Edit>, Refusal> {
    let from = Compositor::from_name(&target.local).ok_or(Refusal::NotHere)?;
    if from == to {
        return Err(Refusal::Unchanged);
    }
    if to == Compositor::All {
        let inside = |c: &SyntaxNode| matches!(schema_name(c).as_deref(), Some("element" | "annotation"));
        let (min, max) = occurs(&target.element);
        if COMPOSITORS.contains(&target.parent_name()) || !elements(&target.element).all(|c| inside(&c)) || max != Some(1) || min > 1 {
            return Err(Refusal::All);
        }
    }
    let mut edits = Vec::new();
    for tag in [SyntaxKind::StartTag, SyntaxKind::EndTag] {
        let Some((written, range)) = tag_name(&target.element, tag) else { continue };
        let local = written.len().saturating_sub(from.name().len());
        edits.push(Edit { range: range.start.saturating_add(local)..range.end, text: to.name().to_owned() });
    }
    Ok(edits)
}

fn move_one(source: &Text<'_>, target: &Target, down: bool) -> Result<Made, Refusal> {
    let siblings = target.siblings();
    let here = siblings.iter().position(|s| *s == target.element).ok_or(Refusal::NoSibling)?;
    let other = if down { here.checked_add(1) } else { here.checked_sub(1) }.and_then(|i| siblings.get(i)).ok_or(Refusal::NoSibling)?;
    let (moved, other) = (range_of(&target.element), range_of(other));
    let (first, second) = if down { (moved.clone(), other.clone()) } else { (other.clone(), moved.clone()) };
    let text = |range: &Range<usize>| source.text.get(range.clone()).map(str::to_owned).ok_or(Refusal::NotHere);
    let edits = vec![Edit { range: first.clone(), text: text(&second)? }, Edit { range: second.clone(), text: text(&first)? }];
    let start = if down { first.start.saturating_add(second.len()).saturating_add(second.start.saturating_sub(first.end)) } else { first.start };
    let (_, name) = tag_name(&target.element, SyntaxKind::StartTag).ok_or(Refusal::NotHere)?;
    let select = start.saturating_add(name.start.saturating_sub(moved.start))..start.saturating_add(name.end.saturating_sub(moved.start));
    Ok(Made { edits, select })
}

fn make(source: &Text<'_>, target: &Target, change: &Change) -> Result<Made, Refusal> {
    let name = |element: &SyntaxNode| tag_name(element, SyntaxKind::StartTag).map(|(_, range)| range).ok_or(Refusal::NotHere);
    // (Attributes are written after the name, so the name of what they are changed on stays where it is.)
    let here = |edits: Vec<Edit>| Ok(Made { edits, select: name(&target.element)? });
    match change {
        Change::Occurs { min, max } => here(change_occurs(source, target, *min, *max)?),
        Change::Required(required) => {
            if target.local != "attribute" || target.global() {
                return Err(if target.global() { Refusal::Global } else { Refusal::NotHere });
            }
            let now = value_of(&target.element, "use");
            if *required == (now.as_deref() == Some("required")) {
                return Err(Refusal::Unchanged);
            }
            if *required && attribute(&target.element, "default").is_some() {
                return Err(Refusal::Default);
            }
            here(source.set(&target.element, "use", required.then_some("required")).into_iter().collect())
        }
        Change::AddElement { name } => add(source, target, name, false),
        Change::AddType { name } => add_type(source, target, name),
        Change::AddCompositor(kind) => add_compositor(source, target, *kind),
        Change::SetType { namespace, name } => here(change_type(source, target, namespace.as_deref(), name)?),
        Change::AddAttribute { name } => add(source, target, name, true),
        Change::Remove => {
            let removable =
                PARTICLES.contains(&target.local.as_str()) || matches!(target.local.as_str(), "attribute" | "attributeGroup" | "anyAttribute");
            if target.global() {
                return Err(Refusal::Global);
            }
            let (parent, parent_name) = target.parent.as_ref().ok_or(Refusal::NotHere)?;
            // A named group is not left without its compositor.
            if !removable || parent_name == "group" {
                return Err(Refusal::NotHere);
            }
            // (The parent starts before what is removed, so its name stays where it is.)
            Ok(Made { edits: vec![Edit::delete(source.lines_of(&target.element))], select: name(parent)? })
        }
        Change::Move { down } => move_one(source, target, *down),
        Change::Compositor(to) => {
            let edits = change_compositor(target, *to)?;
            // The name gets the length of the new kind.
            let old = name(&target.element)?;
            let end = old.end.saturating_sub(target.local.len()).saturating_add(to.name().len());
            Ok(Made { edits, select: old.start..end })
        }
    }
}

fn read(text: &str) -> Result<SyntaxNode, Refusal> {
    if text.len() > MAX_BYTES {
        return Err(Refusal::TooLarge);
    }
    let parsed = parse(text);
    if parsed.has_errors() {
        return Err(Refusal::NotWellFormed);
    }
    parsed.syntax().children().find(|c| c.kind() == SyntaxKind::Element).ok_or(Refusal::NotHere)
}

/// The edits of `change` to what is at `at` of the schema `text`.
pub fn change(text: &str, at: usize, change: &Change) -> Result<Made, Refusal> {
    let root = read(text)?;
    let found = target(&root, at)?;
    make(&Text::new(text, &root), &found, change)
}

/// What can be done with what is at `at`.
pub fn offers(text: &str, at: usize) -> Result<Offers, Refusal> {
    let root = read(text)?;
    let found = target(&root, at)?;
    let source = Text::new(text, &root);
    let can = |change: Change| make(&source, &found, &change).is_ok();
    // A name nothing is likely to have, to ask whether one can be added at all.
    let probe = || "probe.probe".to_owned();
    Ok(Offers {
        occurs: found.particle().then(|| occurs(&found.element)),
        required: (found.local == "attribute" && !found.global()).then(|| value_of(&found.element, "use").as_deref() == Some("required")),
        add_element: can(Change::AddElement { name: probe() }),
        add_attribute: can(Change::AddAttribute { name: probe() }),
        remove: can(Change::Remove),
        up: can(Change::Move { down: false }),
        down: can(Change::Move { down: true }),
        compositor: Compositor::from_name(&found.local),
        add_compositor: can(Change::AddCompositor(Compositor::Sequence)),
        type_of: type_of(&found).ok(),
    })
}

/// Where the root of the schema `text` is, to add a component of it.
pub fn schema_root(text: &str) -> Option<usize> {
    let root = read(text).ok()?;
    (schema_name(&root).as_deref() == Some("schema")).then(|| range_of(&root).start)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const NS: &str = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";

    fn applied(text: &str, made: &Made) -> String {
        let mut edits = made.edits.clone();
        edits.sort_by_key(|e| (e.range.start, e.range.end));
        let mut out = text.to_owned();
        for edit in edits.iter().rev() {
            out.replace_range(edit.range.clone(), &edit.text);
        }
        out
    }

    /// The text after the change at the first `marker`, and the name the change says to look at.
    fn run(text: &str, marker: &str, what: Change) -> Result<(String, String), Refusal> {
        let made = change(text, text.find(marker).expect("the marker") + 1, &what)?;
        let out = applied(text, &made);
        assert!(!parse(&out).has_errors(), "{out}");
        let seen = out.get(made.select.clone()).expect("a range of the new text").to_owned();
        Ok((out, seen))
    }

    fn schema(body: &str) -> String {
        format!("<xs:schema {NS}>\n{body}\n</xs:schema>\n")
    }

    fn occurs_to(min: u32, max: Option<u32>) -> Change {
        Change::Occurs { min, max }
    }

    fn element(name: &str) -> Change {
        Change::AddElement { name: name.to_owned() }
    }

    fn attribute_named(name: &str) -> Change {
        Change::AddAttribute { name: name.to_owned() }
    }

    #[test]
    fn how_often_something_occurs_is_written_with_no_more_than_it_needs() {
        let text = schema(
            "  <xs:complexType name=\"T\">\n    <xs:sequence>\n      <xs:element name=\"a\" type=\"xs:string\"/>\n    </xs:sequence>\n  </xs:complexType>",
        );
        let (out, seen) = run(&text, "<xs:element", occurs_to(0, None)).expect("changes");
        assert_eq!(out, text.replace("type=\"xs:string\"", "type=\"xs:string\" minOccurs=\"0\" maxOccurs=\"unbounded\""));
        assert_eq!(seen, "xs:element");
        // Back to once: both attributes are taken away again.
        let (back, _) = run(&out, "<xs:element", occurs_to(1, Some(1))).expect("changes");
        assert_eq!(back, text);
        // One changed, one added, one taken away; a value that is so already is left as it is written.
        let (next, _) = run(&out, "<xs:element", occurs_to(1, Some(5))).expect("changes");
        assert_eq!(next, text.replace("type=\"xs:string\"", "type=\"xs:string\" maxOccurs=\"5\""));
        assert_eq!(run(&text, "<xs:element", occurs_to(1, Some(1))), Err(Refusal::Unchanged));
        assert_eq!(run(&text, "<xs:element", occurs_to(2, Some(1))), Err(Refusal::BadOccurs));
        assert_eq!(run(&text, "<xs:complexType", occurs_to(0, Some(1))), Err(Refusal::Global));
        let group = schema("  <xs:group name=\"g\"><xs:sequence/></xs:group>");
        assert_eq!(run(&group, "<xs:sequence", occurs_to(0, Some(1))), Err(Refusal::NotHere));
    }

    #[test]
    fn a_new_element_goes_where_the_content_is_and_is_indented_like_its_neighbours() {
        let text = format!(
            "<xs:schema {NS}>\r\n\t<xs:complexType name=\"T\">\r\n\t\t<xs:sequence>\r\n\t\t\t<xs:element name=\"a\" type=\"xs:string\"/>\r\n\t\t</xs:sequence>\r\n\t</xs:complexType>\r\n</xs:schema>"
        );
        let (out, seen) = run(&text, "<xs:sequence", element("b")).expect("adds");
        assert_eq!(out, text.replace("\r\n\t\t</xs:sequence>", "\r\n\t\t\t<xs:element name=\"b\" type=\"xs:string\"/>\r\n\t\t</xs:sequence>"));
        assert_eq!(seen, "xs:element");
        assert_eq!(run(&text, "<xs:complexType", element("b")).expect("adds").0, out, "the type stands for its compositor");

        // An element with nothing: its type and sequence are written around the new one.
        let bare = schema("  <xs:element name=\"order\"/>");
        let (out, _) = run(&bare, "<xs:element", element("line")).expect("adds");
        let expected = "  <xs:element name=\"order\">\n    <xs:complexType>\n      <xs:sequence>\n        <xs:element name=\"line\" type=\"xs:string\"/>\n      </xs:sequence>\n    </xs:complexType>\n  </xs:element>";
        assert_eq!(out, schema(expected));

        // A type with only attributes: the sequence comes before them.
        let typed = schema("  <xs:complexType name=\"T\">\n    <xs:attribute name=\"id\"/>\n  </xs:complexType>");
        let (out, _) = run(&typed, "<xs:complexType", element("x")).expect("adds");
        assert_eq!(
            out,
            typed.replace(
                "    <xs:attribute",
                "    <xs:sequence>\n      <xs:element name=\"x\" type=\"xs:string\"/>\n    </xs:sequence>\n    <xs:attribute"
            )
        );

        // What an extension adds goes into the extension.
        let extended = schema(
            "  <xs:complexType name=\"T\">\n    <xs:complexContent>\n      <xs:extension base=\"B\"/>\n    </xs:complexContent>\n  </xs:complexType>",
        );
        let (out, _) = run(&extended, "<xs:complexType", element("x")).expect("adds");
        assert!(out.contains("<xs:extension base=\"B\">\n        <xs:sequence>\n          <xs:element name=\"x\" type=\"xs:string\"/>\n        </xs:sequence>\n      </xs:extension>"), "{out}");
    }

    #[test]
    fn content_that_belongs_elsewhere_is_not_changed_from_here() {
        let text = schema(
            "  <xs:element name=\"a\" type=\"T\"/>\n  <xs:element name=\"s\" type=\"xs:string\"/>\n  <xs:element name=\"b\"><xs:complexType><xs:sequence><xs:element ref=\"a\"/></xs:sequence></xs:complexType></xs:element>",
        );
        assert_eq!(run(&text, "<xs:element name=\"a\"", element("x")), Err(Refusal::NamedType("T".into())));
        assert_eq!(run(&text, "<xs:element name=\"s\"", element("x")), Err(Refusal::SimpleContent));
        assert_eq!(run(&text, "<xs:element ref", element("x")), Err(Refusal::Reference("a".into())));
        assert_eq!(run(&text, "<xs:sequence", element("a b")), Err(Refusal::NotAName));
        assert_eq!(change(&text, 0, &Change::Remove), Err(Refusal::NotHere));
        assert_eq!(change("<a><b></a>", 1, &Change::Remove), Err(Refusal::NotWellFormed));
        assert_eq!(change("<a/>", 1, &Change::Remove), Err(Refusal::NotHere), "not a schema");
    }

    #[test]
    fn attributes_are_added_in_their_place_once_and_made_required() {
        let text = schema("  <xs:complexType name=\"T\">\n    <xs:sequence/>\n    <xs:anyAttribute/>\n  </xs:complexType>");
        let (out, seen) = run(&text, "<xs:complexType", attribute_named("id")).expect("adds");
        assert_eq!(out, text.replace("    <xs:anyAttribute", "    <xs:attribute name=\"id\" type=\"xs:string\"/>\n    <xs:anyAttribute"));
        assert_eq!(seen, "xs:attribute");
        assert_eq!(run(&out, "<xs:complexType", attribute_named("id")), Err(Refusal::Taken));
        let (required, _) = run(&out, "<xs:attribute", Change::Required(true)).expect("changes");
        assert_eq!(required, out.replace("type=\"xs:string\"", "type=\"xs:string\" use=\"required\""));
        assert_eq!(run(&required, "<xs:attribute", Change::Required(false)).expect("changes").0, out);
        let defaulted = out.replace("type=\"xs:string\"", "default=\"1\"");
        assert_eq!(run(&defaulted, "<xs:attribute", Change::Required(true)), Err(Refusal::Default));
    }

    #[test]
    fn removing_takes_the_line_and_moving_changes_places() {
        let text = schema(
            "  <xs:complexType name=\"T\">\n    <xs:choice>\n      <xs:element name=\"a\"/>\n      <!-- kept -->\n      <xs:element name=\"bee\"><xs:annotation/></xs:element>\n    </xs:choice>\n  </xs:complexType>",
        );
        let (out, seen) = run(&text, "<xs:element name=\"a\"", Change::Remove).expect("removes");
        assert_eq!(out, text.replace("      <xs:element name=\"a\"/>\n", ""));
        assert_eq!(seen, "xs:choice");
        let (down, _) = run(&text, "<xs:element name=\"a\"", Change::Move { down: true }).expect("moves");
        let swapped = text
            .replace("<xs:element name=\"a\"/>", "@")
            .replace("<xs:element name=\"bee\"><xs:annotation/></xs:element>", "<xs:element name=\"a\"/>")
            .replace('@', "<xs:element name=\"bee\"><xs:annotation/></xs:element>");
        assert_eq!(down, swapped);
        let made = change(&text, text.find("<xs:element name=\"a\"").expect("there"), &Change::Move { down: true }).expect("moves");
        assert!(applied(&text, &made).get(made.select.start..).expect("in").starts_with("xs:element name=\"a\""));
        assert_eq!(run(&down, "<xs:element name=\"a\"", Change::Move { down: false }).expect("moves").0, text);
        assert_eq!(run(&text, "<xs:element name=\"a\"", Change::Move { down: false }), Err(Refusal::NoSibling));
        assert_eq!(run(&text, "<xs:complexType", Change::Remove), Err(Refusal::Global));
    }

    #[test]
    fn a_compositor_changes_its_kind_and_an_all_keeps_its_rules() {
        let text =
            schema("  <xs:complexType name=\"T\">\n    <xs:sequence>\n      <xs:element name=\"a\"/>\n    </xs:sequence>\n  </xs:complexType>");
        let (out, seen) = run(&text, "<xs:sequence", Change::Compositor(Compositor::All)).expect("changes");
        assert_eq!(out, text.replace("xs:sequence", "xs:all"));
        assert_eq!(seen, "xs:all");
        assert_eq!(run(&out, "<xs:all", occurs_to(0, None)), Err(Refusal::All));
        let nested = text.replace("<xs:element name=\"a\"/>", "<xs:choice/>");
        assert_eq!(run(&nested, "<xs:sequence", Change::Compositor(Compositor::All)), Err(Refusal::All));
        assert_eq!(run(&nested, "<xs:choice", Change::Compositor(Compositor::All)), Err(Refusal::All));
        assert!(run(&nested, "<xs:choice", Change::Compositor(Compositor::Sequence)).is_ok());
    }

    fn typed(namespace: Option<&str>, name: &str) -> Change {
        Change::SetType { namespace: namespace.map(str::to_owned), name: name.to_owned() }
    }

    #[test]
    fn a_type_is_changed_and_written_with_the_prefix_that_stands_for_it() {
        let text = "<schema xmlns=\"http://www.w3.org/2001/XMLSchema\" xmlns:o=\"urn:o\" targetNamespace=\"urn:o\">\n  <element name=\"a\" type=\"string\"/>\n  <element name=\"b\"/>\n</schema>\n".to_owned();
        let (out, _) = run(&text, "<element name=\"a\"", typed(Some(XSD_NAMESPACE), "int")).expect("changes");
        assert_eq!(out, text.replace("type=\"string\"", "type=\"int\""));
        let (out, _) = run(&text, "<element name=\"b\"", typed(Some("urn:o"), "T")).expect("changes");
        assert_eq!(out, text.replace("name=\"b\"", "name=\"b\" type=\"o:T\""));
        assert_eq!(run(&text, "<element name=\"a\"", typed(Some("urn:other"), "T")), Err(Refusal::NoPrefix("urn:other".into())));
        assert_eq!(run(&text, "<element name=\"a\"", typed(None, "T")), Err(Refusal::NoPrefix(String::new())), "the default is XML Schema");
        assert_eq!(run(&text, "<element name=\"a\"", typed(Some(XSD_NAMESPACE), "string")), Err(Refusal::Unchanged));
        let own = schema("  <xs:element name=\"a\"><xs:simpleType/></xs:element>");
        assert_eq!(run(&own, "<xs:element", typed(Some(XSD_NAMESPACE), "int")), Err(Refusal::OwnType));
    }

    #[test]
    fn components_are_added_to_the_schema_and_compositors_inside_one_another() {
        let text = schema("  <xs:element name=\"a\"/>\n  <xs:complexType name=\"T\">\n    <xs:sequence/>\n  </xs:complexType>");
        let (out, seen) = run(&text, "<xs:schema", element("b")).expect("adds");
        assert_eq!(out, text.replace("\n</xs:schema>", "\n  <xs:element name=\"b\" type=\"xs:string\"/>\n</xs:schema>"));
        assert_eq!(seen, "xs:element");
        assert_eq!(run(&text, "<xs:schema", element("a")), Err(Refusal::Taken));
        assert_eq!(run(&text, "<xs:schema", Change::AddType { name: "T".into() }), Err(Refusal::Taken));
        let (out, seen) = run(&text, "<xs:schema", Change::AddType { name: "U".into() }).expect("adds");
        let new = "\n  <xs:complexType name=\"U\">\n    <xs:sequence/>\n  </xs:complexType>\n</xs:schema>";
        assert_eq!(out, text.replace("\n</xs:schema>", new));
        assert_eq!(seen, "xs:complexType");
        let made = change(&text, schema_root(&text).expect("a schema"), &Change::AddType { name: "U".into() }).expect("adds");
        assert!(applied(&text, &made).get(made.select.start..).expect("in").starts_with("xs:complexType name=\"U\""));
        let (out, _) = run(&text, "<xs:sequence", Change::AddCompositor(Compositor::Choice)).expect("adds");
        assert_eq!(out, text.replace("    <xs:sequence/>", "    <xs:sequence>\n      <xs:choice/>\n    </xs:sequence>"));
        assert_eq!(run(&text, "<xs:sequence", Change::AddCompositor(Compositor::All)), Err(Refusal::All));
    }

    #[test]
    fn a_schema_on_one_line_stays_on_one_line() {
        let text = format!("<xs:schema {NS}><xs:complexType name=\"T\"><xs:sequence/></xs:complexType></xs:schema>");
        let (out, _) = run(&text, "<xs:sequence", element("a")).expect("adds");
        assert_eq!(out, text.replace("<xs:sequence/>", "<xs:sequence><xs:element name=\"a\" type=\"xs:string\"/></xs:sequence>"));
    }

    #[test]
    fn what_is_offered_is_what_works() {
        let text = schema(
            "  <xs:complexType name=\"T\">\n    <xs:sequence>\n      <xs:element name=\"a\" type=\"xs:string\"/>\n      <xs:element name=\"b\"/>\n    </xs:sequence>\n    <xs:attribute name=\"id\"/>\n  </xs:complexType>",
        );
        let at = |marker: &str| offers(&text, text.find(marker).expect("there") + 1).expect("offers");
        let first = at("<xs:element name=\"a\"");
        let string = Some(Some("xs:string".to_owned()));
        assert_eq!(first, Offers { occurs: Some((1, Some(1))), remove: true, down: true, type_of: string, ..Offers::default() });
        let second = at("<xs:element name=\"b\"");
        let untyped = Offers { add_element: true, add_attribute: true, remove: true, up: true, type_of: Some(None), ..Offers::default() };
        assert_eq!(second, Offers { occurs: Some((1, Some(1))), ..untyped });
        let type_ = at("<xs:complexType");
        assert_eq!(type_, Offers { add_element: true, add_attribute: true, ..Offers::default() });
        let sequence = at("<xs:sequence");
        let held = Offers { add_element: true, remove: true, compositor: Some(Compositor::Sequence), add_compositor: true, ..Offers::default() };
        assert_eq!(sequence, Offers { occurs: Some((1, Some(1))), ..held });
        assert_eq!(at("<xs:attribute"), Offers { required: Some(false), remove: true, type_of: Some(None), ..Offers::default() });
    }

    proptest! {
        /// Whatever is asked for wherever, it is refused or the text stays well-formed and the place to look at is a name in it.
        #[test]
        fn any_change_anywhere_is_refused_or_keeps_the_text_well_formed(at in 0usize..700, which in 0usize..12, down in any::<bool>()) {
            let text = schema("  <xs:element name=\"o\">\n    <xs:complexType>\n      <xs:sequence>\n        <xs:element name=\"é\" type=\"xs:int\" minOccurs=\"0\"/>\n        <xs:choice maxOccurs=\"unbounded\"><xs:any/><xs:group ref=\"g\"/></xs:choice>\n      </xs:sequence>\n      <xs:attribute name=\"v\" use='required'/>\n    </xs:complexType>\n  </xs:element>\n  <xs:group name=\"g\"><xs:all/></xs:group>\n  <xs:complexType name=\"S\"><xs:simpleContent><xs:extension base=\"xs:int\"/></xs:simpleContent></xs:complexType>");
            let what = match which {
                0 => occurs_to(0, None),
                1 => occurs_to(1, Some(1)),
                2 => Change::Required(down),
                3 => element("new"),
                4 => attribute_named("new"),
                5 => Change::Remove,
                6 => Change::Move { down },
                7 => Change::Compositor(Compositor::All),
                8 => Change::Compositor(Compositor::Choice),
                9 => Change::AddType { name: "new".into() },
                10 => Change::AddCompositor(Compositor::Choice),
                _ => typed(Some(XSD_NAMESPACE), "int"),
            };
            if let Ok(made) = change(&text, at, &what) {
                let out = applied(&text, &made);
                prop_assert!(!parse(&out).has_errors(), "{out}");
                prop_assert!(out.get(made.select).is_some_and(|name| name.starts_with("xs:")), "{out}");
            }
        }
    }
}
