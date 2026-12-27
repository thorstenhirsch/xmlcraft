//! Quick fixes for what a DTD, an XML Schema or a RELAX NG schema finds wrong: a name that is not declared or not allowed where it is (the close names
//! that are), an attribute that is not declared (rename or remove it), a value that is not one of the enumeration or the fixed value
//! (the allowed ones, closest first) and a required element that is missing (put it in, with what it requires, where the content model
//! wants it). Only what the grammar allows at the place is offered, a handful of choices at most, and every one is a small edit that
//! keeps the document's indentation and line endings. What the grammar cannot decide has no fix.

use std::ops::Range;
use std::sync::Arc;

use rowan::{NodeOrToken, TextRange, TextSize};
use xmlcraft_complete::{
    Choices, ElementChoice, Rules, choices_at, element_snippet, insertions, names_at, rng_choices_at, rng_element_snippet, text_values,
    xsd_choices_at, xsd_element_snippet,
};
use xmlcraft_dtd::{SubsetLoader, doctype_parts};
use xmlcraft_grammar::Grammar;
use xmlcraft_resolve::Resolver;
use xmlcraft_syntax::{Code, Diagnostic, Parse, SyntaxKind, SyntaxNode, SyntaxToken, decode_references, parse};
use xmlcraft_text::Edit;
use xmlcraft_validate::{load_hinted, root_namespace, schema_hints};
use xmlcraft_xsd::SchemaLoader;
use xmlcraft_xsd::schema::Schema;

use crate::analysis::MAX_ANALYSED_BYTES;
use crate::quickfix::QuickFix;
use crate::xsd_schemas::implicit_hints;

/// The most fixes offered for one problem.
pub const MAX_CHOICES: usize = 5;
/// The longest name compared letter by letter, and the longest value shown in a title.
const MAX_COMPARED: usize = 64;
const MAX_SHOWN: usize = 40;

/// The grammar of a document, held on its own.
#[derive(Clone, Debug)]
pub enum OwnedRules {
    Dtd(Arc<Grammar>),
    Xsd(Arc<Schema>),
    RelaxNg(Arc<xmlcraft_relaxng::Schema>),
}

impl OwnedRules {
    pub fn rules(&self) -> Rules<'_> {
        match self {
            OwnedRules::Dtd(grammar) => Rules::Dtd(grammar),
            OwnedRules::Xsd(schema) => Rules::Xsd(schema),
            OwnedRules::RelaxNg(schema) => Rules::RelaxNg(schema),
        }
    }
}

/// The RELAX NG schema `text` (a document at `location`) names with `xml-model`, for the problems it finds.
pub fn relaxng_rules(text: &str, location: &str, resolver: &Resolver) -> Option<OwnedRules> {
    if text.len() > MAX_ANALYSED_BYTES {
        return None;
    }
    let root = parse(text).syntax();
    let named = crate::relaxng::named(&root, text).into_iter().next()?;
    crate::relaxng::schema(&named.href, named.compact, location, resolver).ok().map(|schema| OwnedRules::RelaxNg(Arc::new(schema)))
}

/// What the grammar `rules` allows at `offset`.
fn choices(root: &SyntaxNode, offset: usize, rules: Rules<'_>) -> Choices {
    match rules {
        Rules::Dtd(grammar) => choices_at(root, offset, grammar),
        Rules::Xsd(schema) => xsd_choices_at(root, offset, schema),
        Rules::RelaxNg(schema) => rng_choices_at(root, offset, schema),
    }
}

/// The grammar `text` (a document at `location`) is judged by, read as validation reads it: the DTD of its DOCTYPE, else the XML Schema
/// it names, else the one known for the namespace of its root element. `loader` reads the external parts of the DTD, `schemas` the
/// schema documents.
pub fn rules_of(text: &str, location: &str, loader: &mut dyn SubsetLoader, schemas: &mut dyn SchemaLoader) -> Option<OwnedRules> {
    if text.len() > MAX_ANALYSED_BYTES {
        return None;
    }
    crate::validation::install_schema_xpath();
    let root = parse(text).syntax();
    if let Some(parts) = doctype_parts(&root) {
        let doctype = text.get(parts.range.clone())?;
        return crate::schema::read(doctype, parts.range.start, location, loader).map(|g| OwnedRules::Dtd(Arc::new(g)));
    }
    let mut hints = schema_hints(&root);
    if hints.is_empty() {
        hints = root_namespace(&root).map(|ns| implicit_hints(&ns))?;
    }
    load_hinted(hints, location, schemas).ok().map(|loaded| OwnedRules::Xsd(Arc::new(loaded.assembly.schema)))
}

/// One text, read once, whose validity problems get their fixes.
pub struct ValidityFixer {
    text: String,
    parsed: Parse,
    /// One level of indentation, and the line ending of new lines.
    indent: String,
    eol: &'static str,
}

impl ValidityFixer {
    /// For `text`, whose new lines end with `eol` and are indented by `indent` a level. None for a text too large to be read.
    pub fn new(text: String, indent: &str, eol: &'static str) -> Option<Self> {
        if text.len() > MAX_ANALYSED_BYTES {
            return None;
        }
        let parsed = parse(&text);
        Some(Self { text, parsed, indent: indent.to_owned(), eol })
    }

    /// The fixes of `diagnostic`, a validity problem of this text judged by `rules`; the likely one first.
    pub fn fixes(&self, rules: Rules<'_>, diagnostic: &Diagnostic) -> Vec<QuickFix> {
        crate::guard(|| self.fixes_unguarded(rules, diagnostic)).unwrap_or_else(|message| {
            log::error!("a quick fix failed: {message}");
            Vec::new()
        })
    }

    fn fixes_unguarded(&self, rules: Rules<'_>, diagnostic: &Diagnostic) -> Vec<QuickFix> {
        let span = &diagnostic.span;
        let mut fixes = Vec::new();
        match diagnostic.code {
            Code::CvcChildNotAllowed | Code::VcChildNotAllowed => {
                if let Some(element) = self.element_named(span) {
                    self.renames(rules, &element, &mut fixes);
                    if let Some(parent) = element.parent().filter(|p| p.kind() == SyntaxKind::Element) {
                        self.insert(rules, &parent, Some(&element), &mut fixes);
                    }
                }
            }
            Code::CvcNotDeclared | Code::CvcWildcardNotDeclared | Code::VcElementNotDeclared | Code::VcRootElement => {
                if let Some(element) = self.element_named(span) {
                    self.renames(rules, &element, &mut fixes);
                }
            }
            Code::CvcContentIncomplete | Code::VcContentIncomplete => {
                if let Some(parent) = self.element_ending_at(span) {
                    self.insert(rules, &parent, None, &mut fixes);
                }
            }
            Code::CvcAttributeNotAllowed | Code::CvcAttributeNotDeclared | Code::VcAttributeNotDeclared => {
                if let Some(attribute) = self.attribute_spanning(span) {
                    self.attribute_names(rules, &attribute, &mut fixes);
                }
            }
            Code::CvcInvalidValue | Code::CvcFixedValue | Code::VcAttributeValue | Code::VcFixedAttribute => {
                let fixed =
                    matches!(diagnostic.code, Code::CvcFixedValue | Code::VcFixedAttribute).then(|| diagnostic.args.get(1).cloned()).flatten();
                if let Some(attribute) = self.attribute_spanning(span) {
                    self.attribute_value(rules, &attribute, fixed, &mut fixes);
                } else if let Some(element) = self.element_named(span) {
                    self.element_value(rules, &element, fixed, &mut fixes);
                }
            }
            Code::CvcAttributeRequired | Code::VcRequiredAttribute => {
                if let Some(element) = self.element_named(span) {
                    self.missing_attributes(rules, &element, &mut fixes);
                }
            }
            // RELAX NG says what a problem is about beside its message.
            Code::RelaxNgValidity => match diagnostic.args.get(1).map(String::as_str) {
                Some("element") => {
                    if let Some(element) = self.element_named(span) {
                        self.renames(rules, &element, &mut fixes);
                        if let Some(parent) = element.parent().filter(|p| p.kind() == SyntaxKind::Element) {
                            self.insert(rules, &parent, Some(&element), &mut fixes);
                        }
                    }
                }
                Some("incomplete") => {
                    if let Some(parent) = self.element_ending_at(span) {
                        self.insert(rules, &parent, None, &mut fixes);
                    }
                }
                Some("attribute") => {
                    if let Some(attribute) = self.attribute_spanning(span) {
                        self.attribute_names(rules, &attribute, &mut fixes);
                    }
                }
                Some("value") => {
                    if let Some(attribute) = self.attribute_spanning(span) {
                        self.attribute_value(rules, &attribute, None, &mut fixes);
                    }
                }
                Some("missing-attribute") => {
                    if let Some(element) = self.element_named(span) {
                        self.missing_attributes(rules, &element, &mut fixes);
                    }
                }
                Some("text") => {
                    if let Some(element) = self.element_holding(span) {
                        self.element_value(rules, &element, None, &mut fixes);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        fixes.truncate(MAX_CHOICES);
        fixes
    }

    // --- where the problem is ----------------------------------------------------------------------------------------------

    /// The innermost node that holds `span`.
    fn node_at(&self, span: &Range<usize>) -> Option<SyntaxNode> {
        let root = self.parsed.syntax();
        let start = TextSize::from(u32::try_from(span.start).ok()?);
        let end = TextSize::from(u32::try_from(span.end).ok()?);
        if start > end || end > root.text_range().end() {
            return None;
        }
        match root.covering_element(TextRange::new(start, end)) {
            NodeOrToken::Node(node) => Some(node),
            NodeOrToken::Token(token) => token.parent(),
        }
    }

    /// The element whose name, in its start tag, is at `span`.
    fn element_named(&self, span: &Range<usize>) -> Option<SyntaxNode> {
        let tag = self.node_at(span).filter(|n| n.kind() == SyntaxKind::StartTag)?;
        name_token(&tag).filter(|name| range_of_token(name) == *span)?;
        tag.parent()
    }

    /// The element whose content is not complete: the problem is at its end tag, or, when it has none, at its name.
    fn element_ending_at(&self, span: &Range<usize>) -> Option<SyntaxNode> {
        match self.node_at(span).filter(|n| n.kind() == SyntaxKind::EndTag && range_of(n) == *span) {
            Some(end) => end.parent(),
            None => self.element_named(span),
        }
    }

    fn attribute_spanning(&self, span: &Range<usize>) -> Option<SyntaxNode> {
        self.node_at(span).filter(|n| n.kind() == SyntaxKind::Attribute && range_of(n) == *span)
    }

    /// The element whose content `span` is in (or whose end tag it is).
    fn element_holding(&self, span: &Range<usize>) -> Option<SyntaxNode> {
        self.node_at(span)?.ancestors().find(|n| n.kind() == SyntaxKind::Element)
    }

    /// Add each attribute the element cannot do without and does not have, with a value where the grammar gives one.
    fn missing_attributes(&self, rules: Rules<'_>, element: &SyntaxNode, fixes: &mut Vec<QuickFix>) {
        let Some(start) = child(element, SyntaxKind::StartTag) else { return };
        let Some(name) = name_token(&start) else { return };
        let root = self.parsed.syntax();
        // In the start tag, right after the name.
        let found = choices(&root, range_of_token(&name).end, rules);
        let Some(at) = found.attribute_at else { return };
        for attribute in found.attributes.iter().filter(|a| a.mandatory && !a.used && a.declare.is_none()).take(MAX_CHOICES) {
            let value = attribute.values.first().map(|v| escape_attribute(v, '"')).unwrap_or_default();
            let text = format!(" {}=\"{value}\"", attribute.name);
            fixes.push(QuickFix {
                title: format!("Add the attribute {}", attribute.name),
                // In the value when there is none to give, else after it.
                caret: Some(at + text.len() - usize::from(value.is_empty())),
                edits: vec![Edit::insert(at, text)],
            });
        }
    }

    // --- names -------------------------------------------------------------------------------------------------------------

    /// Rename the element (both tags) to a name close to its own that may be where it is.
    fn renames(&self, rules: Rules<'_>, element: &SyntaxNode, fixes: &mut Vec<QuickFix>) {
        let Some(start) = child(element, SyntaxKind::StartTag).and_then(|tag| name_token(&tag)) else { return };
        let written = start.text().to_owned();
        for new in closest(&written, names_at(element, rules)) {
            let at = range_of_token(&start);
            let mut edits = vec![Edit::replace(at.clone(), new.clone())];
            if let Some(end) = child(element, SyntaxKind::EndTag).and_then(|tag| name_token(&tag)) {
                edits.push(Edit::replace(range_of_token(&end), new.clone()));
            }
            fixes.push(QuickFix { title: format!("Rename <{written}> to <{new}>"), edits, caret: Some(at.start + new.len()) });
        }
    }

    /// Rename the attribute to a close name the element declares and does not have, or remove it.
    fn attribute_names(&self, rules: Rules<'_>, attribute: &SyntaxNode, fixes: &mut Vec<QuickFix>) {
        let Some(name) = name_token(attribute) else { return };
        let written = name.text().to_owned();
        let at = range_of(attribute);
        let root = self.parsed.syntax();
        let choices = choices(&root, at.start, rules);
        let free: Vec<_> = choices.attributes.iter().filter(|a| !a.used && a.declare.is_none()).collect();
        let value = child(attribute, SyntaxKind::AttrValue).and_then(|v| quoted(&v.text().to_string()).map(|(_, inner)| decode_references(inner)));
        let mut names = closest(&written, free.iter().map(|a| a.name.clone()).collect());
        // A name that takes the value the attribute has comes first.
        names.sort_by_key(|n| {
            free.iter().find(|a| a.name == *n).is_some_and(|a| !a.values.is_empty() && value.as_ref().is_some_and(|v| !a.values.contains(v)))
        });
        for new in names.into_iter().take(MAX_CHOICES - 1) {
            let token = range_of_token(&name);
            fixes.push(QuickFix {
                title: format!("Rename the attribute {written} to {new}"),
                caret: Some(token.start + new.len()),
                edits: vec![Edit::replace(token, new)],
            });
        }
        let from = self.text.get(..at.start).map_or(at.start, |before| before.trim_end_matches([' ', '\t', '\r', '\n']).len());
        fixes.push(QuickFix { title: format!("Remove the attribute {written}"), edits: vec![Edit::delete(from..at.end)], caret: Some(from) });
    }

    // --- values ------------------------------------------------------------------------------------------------------------

    fn attribute_value(&self, rules: Rules<'_>, attribute: &SyntaxNode, fixed: Option<String>, fixes: &mut Vec<QuickFix>) {
        let Some(name) = name_token(attribute) else { return };
        let Some(node) = child(attribute, SyntaxKind::AttrValue) else { return };
        let text = node.text().to_string();
        let Some((quote, inner)) = quoted(&text) else { return };
        let allowed = match fixed {
            Some(value) => vec![value],
            None => {
                let root = self.parsed.syntax();
                let offset = range_of(attribute).start;
                choices(&root, offset, rules).attributes.into_iter().find(|a| a.name == name.text()).map(|a| a.values).unwrap_or_default()
            }
        };
        let at = range_of(&node);
        let range = at.start + 1..at.start + 1 + inner.len();
        for value in values_by_closeness(&decode_references(inner), allowed) {
            let written = escape_attribute(&value, quote);
            fixes.push(QuickFix {
                title: format!("Change the value to \"{}\"", shown(&value)),
                caret: Some(range.start + written.len()),
                edits: vec![Edit::replace(range.clone(), written)],
            });
        }
    }

    fn element_value(&self, rules: Rules<'_>, element: &SyntaxNode, fixed: Option<String>, fixes: &mut Vec<QuickFix>) {
        let allowed = match fixed {
            Some(value) => vec![value],
            None => text_values(element, rules),
        };
        if allowed.is_empty() {
            return;
        }
        let Some(start) = child(element, SyntaxKind::StartTag) else { return };
        // Only content that is text: a comment, a CDATA section or an element in it would be lost.
        if element.children().any(|c| !matches!(c.kind(), SyntaxKind::StartTag | SyntaxKind::EndTag)) {
            return;
        }
        let empty_tag = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::SlashGt);
        let (range, close) = match (&empty_tag, child(element, SyntaxKind::EndTag)) {
            (Some(slash), _) => {
                let Some(name) = name_token(&start) else { return };
                let slash = range_of_token(slash);
                let from = self.text.get(..slash.start).map_or(slash.start, |before| before.trim_end_matches([' ', '\t', '\r', '\n']).len());
                (from..slash.end, Some(name.text().to_owned()))
            }
            (None, Some(end)) => (range_of(&start).end..range_of(&end).start, None),
            (None, None) => return,
        };
        let Some(content) = self.text.get(range.clone()) else { return };
        let current = if close.is_some() { String::new() } else { decode_references(content) };
        for value in values_by_closeness(&current, allowed) {
            let written = escape_text(&value);
            let (text, caret) = match &close {
                Some(name) => (format!(">{written}</{name}>"), range.start + 1 + written.len()),
                None => (written.clone(), range.start + written.len()),
            };
            fixes.push(QuickFix {
                title: format!("Change the value to \"{}\"", shown(&value)),
                caret: Some(caret),
                edits: vec![Edit::replace(range.clone(), text)],
            });
        }
    }

    // --- missing elements --------------------------------------------------------------------------------------------------

    /// Put in what the content of `parent` lacks: before its child `before`, or at its end.
    fn insert(&self, rules: Rules<'_>, parent: &SyntaxNode, before: Option<&SyntaxNode>, fixes: &mut Vec<QuickFix>) {
        let missing = insertions(parent, before, rules);
        for way in &missing.ways {
            let snippets: Vec<String> = way
                .iter()
                .map(|choice| match rules {
                    Rules::Dtd(grammar) => element_snippet(grammar, &choice.name, true).text,
                    Rules::Xsd(schema) => xsd_element_snippet(schema, &missing.scope, choice, true).text,
                    Rules::RelaxNg(schema) => rng_element_snippet(schema, &missing.scope, choice, true).text,
                })
                .collect();
            let Some((range, text)) = self.placement(parent, before, &snippets) else { return };
            // The caret in the first value that is to be given, else in the first element that is empty.
            let caret = text.find("=\"\"").map(|at| at + 2).or_else(|| text.find("></").map(|at| at + 1)).unwrap_or(text.len());
            let place = before.and_then(|b| child(b, SyntaxKind::StartTag)).and_then(|t| name_token(&t));
            let title = match place {
                Some(name) => format!("Insert {} before <{}>", listed(way), name.text()),
                None => format!("Insert {}", listed(way)),
            };
            fixes.push(QuickFix { title, caret: Some(range.start + caret), edits: vec![Edit::replace(range, text)] });
        }
    }

    /// What is written, and in place of what, to put the elements `snippets` in `parent`: on lines of their own where the document
    /// writes its elements so, else in the line.
    fn placement(&self, parent: &SyntaxNode, before: Option<&SyntaxNode>, snippets: &[String]) -> Option<(Range<usize>, String)> {
        let eol = self.eol;
        let lines = |base: &str| -> Vec<String> { snippets.iter().map(|s| reflow(s, base, &self.indent, eol)).collect() };
        if let Some(child) = before {
            let at = range_of(child).start;
            let text = match self.own_line_indent(at) {
                Some(indent) => format!("{}{eol}{indent}", lines(indent).join(&format!("{eol}{indent}"))),
                None => snippets.concat(),
            };
            return Some((at..at, text));
        }
        let start = child(parent, SyntaxKind::StartTag)?;
        let many_lines = self.text.trim_end().contains(['\n', '\r']);
        // The content on lines of its own, one level in from the element, whose end tag follows on its own line.
        let block = |indent: &str| {
            let inner = format!("{indent}{}", self.indent);
            format!("{eol}{inner}{}{eol}{indent}", lines(&inner).join(&format!("{eol}{inner}")))
        };
        let outer = self.own_line_indent(range_of(&start).start).filter(|_| many_lines);
        if let Some(slash) = start.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::SlashGt) {
            let slash = range_of_token(&slash);
            let from = self.text.get(..slash.start)?.trim_end_matches([' ', '\t', '\r', '\n']).len();
            let name = name_token(&start)?.text().to_owned();
            let inner = outer.map_or_else(|| snippets.concat(), block);
            return Some((from..slash.end, format!(">{inner}</{name}>")));
        }
        let end = range_of(&child(parent, SyntaxKind::EndTag)?).start;
        if let Some(end_indent) = self.own_line_indent(end) {
            // As the last child is indented, else one level more than the end tag.
            let last = parent.children().filter(|c| c.kind() == SyntaxKind::Element).last();
            let inner = last
                .and_then(|c| self.own_line_indent(range_of(&c).start))
                .filter(|i| i.len() > end_indent.len() && i.starts_with(end_indent))
                .map_or_else(|| format!("{end_indent}{}", self.indent), str::to_owned);
            let at = end - end_indent.len();
            let text = lines(&inner).iter().map(|l| format!("{inner}{l}{eol}")).collect();
            return Some((at..at, text));
        }
        let content = range_of(&start).end..end;
        match outer {
            Some(indent) if self.text.get(content.clone())?.trim().is_empty() => Some((content, block(indent))),
            _ => Some((end..end, snippets.concat())),
        }
    }

    /// The white space before `at` on its line, when there is nothing else before it there.
    fn own_line_indent(&self, at: usize) -> Option<&str> {
        let before = self.text.get(..at)?;
        let start = before.rfind(['\n', '\r']).map_or(0, |i| i + 1);
        let line = before.get(start..)?;
        let line = line.strip_prefix('\u{feff}').unwrap_or(line);
        line.chars().all(|c| c == ' ' || c == '\t').then_some(line)
    }
}

fn range_of(node: &SyntaxNode) -> Range<usize> {
    usize::from(node.text_range().start())..usize::from(node.text_range().end())
}

fn range_of_token(token: &SyntaxToken) -> Range<usize> {
    usize::from(token.text_range().start())..usize::from(token.text_range().end())
}

fn child(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    node.children().find(|c| c.kind() == kind)
}

fn name_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    node.children_with_tokens().filter_map(|c| c.into_token()).find(|t| t.kind() == SyntaxKind::Name)
}

/// The quote and the inside of a quoted value.
fn quoted(value: &str) -> Option<(char, &str)> {
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = value.get(1..)?.strip_suffix(quote)?;
    Some((quote, inner))
}

fn escape_attribute(value: &str, quote: char) -> String {
    let value = value.replace('&', "&amp;").replace('<', "&lt;").replace('\t', "&#9;").replace('\n', "&#10;").replace('\r', "&#13;");
    if quote == '"' { value.replace('"', "&quot;") } else { value.replace('\'', "&apos;") }
}

fn escape_text(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace("]]>", "]]&gt;").replace('\r', "&#13;")
}

/// A value as a title shows it: on one line, and not too long.
fn shown(value: &str) -> String {
    let mut out: String = value.chars().take(MAX_SHOWN).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if value.chars().nth(MAX_SHOWN).is_some() {
        out.push('…');
    }
    out
}

/// "<a>", "<a> and <b>", "<a>, <b> and <c>", "<a>, <b>, <c> and 2 more".
fn listed(way: &[ElementChoice]) -> String {
    const NAMED: usize = 3;
    let mut names: Vec<String> = way.iter().take(NAMED).map(|c| format!("<{}>", c.name)).collect();
    if way.len() > NAMED {
        names.push(format!("{} more", way.len() - NAMED));
    }
    match names.pop() {
        Some(last) if names.is_empty() => last,
        Some(last) => format!("{} and {last}", names.join(", ")),
        None => String::new(),
    }
}

/// `values` other than the present one, each once, the ones closest to it first (in the order given when they are equally far, and
/// when there is nothing to be close to).
fn values_by_closeness(present: &str, values: Vec<String>) -> Vec<String> {
    let start = |s: &str| -> Vec<char> { s.chars().take(MAX_COMPARED).flat_map(char::to_lowercase).collect() };
    let wanted = start(present.trim());
    let mut ranked: Vec<(usize, String)> = Vec::new();
    for value in values {
        if value != present && !ranked.iter().any(|(_, v)| *v == value) {
            ranked.push((if wanted.is_empty() { 0 } else { distance(&wanted, &start(&value)) }, value));
        }
    }
    ranked.sort_by_key(|(d, _)| *d);
    ranked.into_iter().take(MAX_CHOICES).map(|(_, v)| v).collect()
}

/// The names of `candidates` close enough to `written` to have been meant by it, the closest first.
fn closest(written: &str, candidates: Vec<String>) -> Vec<String> {
    let mut ranked: Vec<(usize, String)> = Vec::new();
    for name in candidates {
        if name != written
            && !ranked.iter().any(|(_, n)| *n == name)
            && let Some(far) = closeness(written, &name)
        {
            ranked.push((far, name));
        }
    }
    ranked.sort_by_key(|(far, _)| *far);
    ranked.into_iter().take(MAX_CHOICES).map(|(_, n)| n).collect()
}

/// How far the name `candidate` is from `written`, if it is close: a letter or two that differ (more in a long name), another case or
/// prefix, or one name the beginning of the other. The smaller, the closer.
fn closeness(written: &str, candidate: &str) -> Option<usize> {
    let local = |name: &str| -> Vec<char> {
        let name = name.rsplit(':').next().unwrap_or(name);
        name.chars().take(MAX_COMPARED + 1).flat_map(char::to_lowercase).collect()
    };
    let (a, b) = (local(written), local(candidate));
    if a.len() > MAX_COMPARED || b.len() > MAX_COMPARED {
        return (a == b).then_some(0);
    }
    let allowed = (a.len().max(b.len()) + 2) / 4;
    let apart = distance(&a, &b);
    if apart <= allowed { Some(apart) } else { (a.len().min(b.len()) >= 3 && (a.starts_with(&b) || b.starts_with(&a))).then_some(allowed + 1) }
}

/// The edit distance of two short runs of characters, where swapping two neighbours is one step.
fn distance(a: &[char], b: &[char]) -> usize {
    let width = b.len() + 1;
    let mut before_last: Vec<usize> = vec![0; width];
    let mut last: Vec<usize> = (0..width).collect();
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![i + 1; width];
        for (j, y) in b.iter().enumerate() {
            let get = |row: &[usize], at: usize| row.get(at).copied().unwrap_or(usize::MAX / 2);
            let mut best = (get(&last, j) + usize::from(x != y)).min(get(&last, j + 1) + 1).min(get(&row, j) + 1);
            if i > 0 && j > 0 && a.get(i - 1) == Some(y) && b.get(j - 1) == Some(x) {
                best = best.min(get(&before_last, j - 1) + 1);
            }
            if let Some(cell) = row.get_mut(j + 1) {
                *cell = best;
            }
        }
        before_last = std::mem::replace(&mut last, row);
    }
    last.last().copied().unwrap_or(0)
}

/// A snippet of tags, one element to a line, the elements inside another one level further in than it (the lines after the first
/// begin with `base`). An element with nothing in it stays on one line.
fn reflow(snippet: &str, base: &str, unit: &str, eol: &str) -> String {
    let mut pieces = Vec::new();
    let mut rest = snippet;
    while let Some(at) = rest.find("><") {
        let (piece, tail) = rest.split_at(at + 1);
        pieces.push(piece);
        rest = tail;
    }
    pieces.push(rest);
    let mut out = String::new();
    let mut depth = 0usize;
    let mut open_before = false;
    for (i, piece) in pieces.iter().enumerate() {
        let closing = piece.starts_with("</");
        if closing {
            depth = depth.saturating_sub(1);
        }
        if i > 0 && !(closing && open_before) {
            out.push_str(eol);
            out.push_str(base);
            out.push_str(&unit.repeat(depth));
        }
        out.push_str(piece);
        open_before = !closing && !piece.ends_with("/>") && !piece.contains("</");
        if open_before {
            depth += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use xmlcraft_dtd::{LoadRequest, Loaded};
    use xmlcraft_xsd::{LoadRequest as SchemaRequest, Loaded as SchemaLoaded};

    use super::*;
    use crate::validation::{Verdict, validate};

    struct NoFiles;

    impl SubsetLoader for NoFiles {
        fn load(&mut self, request: &LoadRequest<'_>) -> Result<Loaded, String> {
            Err(format!("no file {}", request.system))
        }
    }

    /// The one schema of the tests, under whatever name it is asked for.
    struct Schemas(String);

    impl SchemaLoader for Schemas {
        fn load(&mut self, request: &SchemaRequest<'_>) -> Result<SchemaLoaded, String> {
            Ok(SchemaLoaded { location: format!("mem:{}", request.location.unwrap_or_default()), text: self.0.clone() })
        }
    }

    const ORDER: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="Colour">
    <xs:restriction base="xs:string">
      <xs:enumeration value="green"/><xs:enumeration value="red"/><xs:enumeration value="blue"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="customer" type="xs:string"/>
        <xs:element name="item" maxOccurs="unbounded">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="name" type="xs:string"/>
              <xs:element name="colour" type="Colour" minOccurs="0"/>
            </xs:sequence>
            <xs:attribute name="sku" type="xs:string" use="required"/>
            <xs:attribute name="finish" type="Colour"/>
            <xs:attribute name="unit" type="xs:string" fixed="each"/>
          </xs:complexType>
        </xs:element>
        <xs:element name="note" type="xs:string" minOccurs="0"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

    /// `text` with the schema named on its root element `<order>`.
    fn order(body: &str) -> String {
        format!("<order xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"o.xsd\">{body}</order>")
    }

    fn apply(text: &str, fix: &QuickFix) -> String {
        let mut out = text.to_owned();
        for edit in fix.edits.iter().rev() {
            assert!(out.get(edit.range.clone()).is_some(), "{edit:?}");
            out.replace_range(edit.range.clone(), &edit.text);
        }
        assert!(fix.caret.is_none_or(|c| out.is_char_boundary(c)), "caret {:?} in {out:?}", fix.caret);
        out
    }

    /// Every fix of every validity problem of `text`.
    fn fixes_with(text: &str, schema: &str, indent: &str, eol: &'static str) -> Vec<QuickFix> {
        let location = "/d/doc.xml";
        let validation = validate(text, 0, location, &mut NoFiles, &mut Schemas(schema.to_owned()));
        let Some(rules) = rules_of(text, location, &mut NoFiles, &mut Schemas(schema.to_owned())) else { return Vec::new() };
        let fixer = ValidityFixer::new(text.to_owned(), indent, eol).expect("a fixer");
        let mut all: Vec<QuickFix> = Vec::new();
        for diagnostic in validation.in_document() {
            for fix in fixer.fixes(rules.rules(), diagnostic) {
                if !all.contains(&fix) {
                    all.push(fix);
                }
            }
        }
        all
    }

    fn fixes(text: &str) -> Vec<QuickFix> {
        fixes_with(text, ORDER, "  ", "\n")
    }

    fn titles(fixes: &[QuickFix]) -> Vec<&str> {
        fixes.iter().map(|f| f.title.as_str()).collect()
    }

    fn valid(text: &str, schema: &str) -> bool {
        validate(text, 0, "/d/doc.xml", &mut NoFiles, &mut Schemas(schema.to_owned())).verdict == Verdict::Valid
    }

    #[test]
    fn a_required_attribute_that_is_missing_is_added_with_a_listed_value_where_there_is_one() {
        // With an XML Schema: there is no value to give, so the caret waits in the quotes.
        let text = order("<customer>Ann</customer><item><name>n</name></item>");
        let found = fixes(&text);
        assert_eq!(titles(&found), ["Add the attribute sku"]);
        let after = apply(&text, &found[0]);
        assert!(after.contains("<item sku=\"\"><name>"), "{after}");
        assert_eq!(&after[found[0].caret.expect("a caret") - 5..][..6], "sku=\"\"", "the caret is between the quotes");
        // With a DTD: the first value of the enumeration.
        let text = "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r kind (p|q) #REQUIRED>]>\n<r/>";
        let found = fixes(text);
        assert_eq!(titles(&found), ["Add the attribute kind"]);
        let after = apply(text, &found[0]);
        assert!(after.ends_with("<r kind=\"p\"/>") && valid(&after, ORDER), "{after}");
    }

    #[test]
    fn a_misspelled_element_is_renamed_in_both_tags_to_a_name_that_may_be_there() {
        let text = order("<custmer>Ann</custmer><item sku=\"1\"><name>n</name></item>");
        let found = fixes(&text);
        assert_eq!(titles(&found), ["Rename <custmer> to <customer>"], "not item, which may not come first");
        let after = apply(&text, &found[0]);
        assert!(after.contains("<customer>Ann</customer>") && valid(&after, ORDER), "{after}");
    }

    #[test]
    fn a_required_element_is_put_before_the_one_that_came_too_soon_with_what_it_requires() {
        let text = order("\r\n\t<item sku=\"1\">\r\n\t\t<name>n</name>\r\n\t</item>\r\n");
        let found = fixes_with(&text, ORDER, "\t", "\r\n");
        assert_eq!(titles(&found), ["Insert <customer> before <item>"]);
        let after = apply(&text, &found[0]);
        assert_eq!(after, order("\r\n\t<customer></customer>\r\n\t<item sku=\"1\">\r\n\t\t<name>n</name>\r\n\t</item>\r\n"));
        assert!(valid(&after, ORDER));
        assert_eq!(&after[found[0].caret.expect("a caret")..][..2], "</", "the caret is in the new element");
    }

    #[test]
    fn what_is_missing_at_the_end_is_put_in_on_lines_of_its_own() {
        let text = order("\n  <customer>Ann</customer>\n");
        let found = fixes(&text);
        assert_eq!(titles(&found), ["Insert <item>"]);
        let after = apply(&text, &found[0]);
        assert_eq!(after, order("\n  <customer>Ann</customer>\n  <item sku=\"\">\n    <name></name>\n  </item>\n"));
        assert!(valid(&after, ORDER), "{after}");
        assert_eq!(&after[found[0].caret.expect("a caret") - 1..][..2], "\"\"", "in the required attribute");
        // In one line, it stays in the line; an element written as an empty tag gets an end tag.
        let text = order("<customer>Ann</customer>");
        assert_eq!(apply(&text, &fixes(&text)[0]), order("<customer>Ann</customer><item sku=\"\"><name></name></item>"));
        let text = order("<customer>Ann</customer>\n  <item sku=\"1\" />\n");
        let after = apply(&text, &fixes(&text)[0]);
        assert_eq!(after, order("<customer>Ann</customer>\n  <item sku=\"1\">\n    <name></name>\n  </item>\n"));
    }

    #[test]
    fn a_count_of_many_is_offered_one_at_a_time_and_a_count_of_millions_is_left_alone() {
        let schema = |min: &str| {
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="list"><xs:complexType><xs:sequence>
<xs:element name="item" type="xs:string" minOccurs="{min}" maxOccurs="2000000"/><xs:element name="tail" type="xs:string"/>
</xs:sequence></xs:complexType></xs:element></xs:schema>"#
            )
        };
        let text = "<list xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"o.xsd\"><tail/></list>";
        // Counted and not unrolled, one is put in where it is wanted.
        let found = fixes_with(text, &schema("1"), "  ", "\n");
        assert_eq!(titles(&found), ["Insert <item> before <tail>"]);
        // A million of them are not.
        assert_eq!(titles(&fixes_with(text, &schema("1000000"), "  ", "\n")), Vec::<String>::new());
    }

    #[test]
    fn an_element_that_is_already_there_in_the_wrong_place_is_not_put_in_again() {
        let text = order("<item sku=\"1\"><name>n</name></item><customer>Ann</customer>");
        assert!(fixes(&text).iter().all(|f| !f.title.starts_with("Insert <customer>")), "{:?}", titles(&fixes(&text)));
    }

    #[test]
    fn a_choice_offers_each_way() {
        let dtd = "<!DOCTYPE r [<!ELEMENT r (a, (b | c))><!ELEMENT a EMPTY><!ELEMENT b EMPTY><!ELEMENT c EMPTY>]>\n<r><a/></r>";
        let found = fixes(dtd);
        assert_eq!(titles(&found), ["Insert <b>", "Insert <c>"]);
        assert!(found.iter().all(|f| valid(&apply(dtd, f), ORDER)));
    }

    #[test]
    fn an_attribute_that_is_not_declared_is_renamed_or_removed() {
        for (text, names) in [
            (order("<customer>a</customer><item sku=\"1\" finsh=\"red\"><name>n</name></item>"), ("finsh", "finish")),
            (
                "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r finish CDATA #IMPLIED other CDATA #IMPLIED>]>\n<r finsh='red'/>".to_owned(),
                ("finsh", "finish"),
            ),
        ] {
            let found = fixes(&text);
            let (wrong, right) = names;
            assert_eq!(titles(&found), [format!("Rename the attribute {wrong} to {right}"), format!("Remove the attribute {wrong}")]);
            for fix in &found {
                assert!(valid(&apply(&text, fix), ORDER), "{}", apply(&text, fix));
            }
            assert!(!apply(&text, &found[1]).contains(wrong) && !apply(&text, &found[1]).contains("  "), "with its space");
        }
    }

    #[test]
    fn a_value_that_is_not_allowed_is_changed_to_one_that_is_the_closest_first() {
        let text = order("<customer>a</customer><item sku=\"1\" finish='gren' unit=\"all\"><name>n</name><colour>Blu</colour></item>");
        let found = fixes(&text);
        let all = titles(&found);
        assert_eq!(
            all,
            [
                "Change the value to \"green\"",
                "Change the value to \"red\"",
                "Change the value to \"blue\"",
                "Change the value to \"each\"",
                "Change the value to \"blue\"",
                "Change the value to \"red\"",
                "Change the value to \"green\""
            ]
        );
        assert!(apply(&text, &found[0]).contains("finish='green'"));
        assert!(apply(&text, &found[3]).contains("unit=\"each\""));
        assert!(apply(&text, &found[4]).contains("<colour>blue</colour>"));
        // An empty tag gets its value and an end tag; a comment in the content is not thrown away.
        let text = order("<customer>a</customer><item sku=\"1\"><name>n</name><colour /></item>");
        let found = fixes(&text);
        assert!(apply(&text, &found[0]).contains("<colour>green</colour>"), "{}", apply(&text, &found[0]));
        let text = order("<customer>a</customer><item sku=\"1\"><name>n</name><colour><!-- which? -->x</colour></item>");
        assert!(fixes(&text).is_empty());
    }

    #[test]
    fn a_dtd_offers_its_names_and_values() {
        let text = "<!DOCTYPE r [\n<!ELEMENT r (first, last)>\n<!ELEMENT first (#PCDATA)>\n<!ELEMENT last (#PCDATA)>\n\
                    <!ATTLIST r kind (small | large) #FIXED \"small\" size (s | m) #IMPLIED>\n]>\n<r kind=\"large\" size=\"x\">\n  <frist/>\n</r>\n";
        let found = fixes(text);
        let all = titles(&found);
        for expected in ["Change the value to \"small\"", "Change the value to \"s\"", "Change the value to \"m\"", "Rename <frist> to <first>"] {
            assert!(all.contains(&expected), "{expected} in {all:?}");
        }
        let text = "<!DOCTYPE r [<!ELEMENT r (first, last)><!ELEMENT first (#PCDATA)><!ELEMENT last (#PCDATA)>]>\n<r>\n  <last/>\n</r>\n";
        let found = fixes(text);
        assert_eq!(titles(&found), ["Insert <first> before <last>"]);
        assert!(valid(&apply(text, &found[0]), ORDER), "{}", apply(text, &found[0]));
    }

    #[test]
    fn thousands_of_names_and_values_give_a_handful_of_choices_and_odd_places_none() {
        let mut names = String::new();
        let mut values = String::new();
        for i in 0..3000 {
            let _ = write!(names, "<!ELEMENT item{i} EMPTY>");
            let _ = write!(values, "|v{i}");
        }
        let choice: Vec<String> = (0..3000).map(|i| format!("item{i}")).collect();
        let text = format!("<!DOCTYPE r [<!ELEMENT r ({})>{names}<!ATTLIST r a (x{values}) #IMPLIED>]>\n<r a=\"v\"><itemx/></r>", choice.join("|"));
        let found = fixes(&text);
        assert!(!found.is_empty() && found.len() <= 3 * MAX_CHOICES, "{}", found.len());
        // A diagnostic about somewhere else, or nowhere, finds nothing and does not panic.
        let fixer = ValidityFixer::new("<a é=\"1\"/>".to_owned(), "  ", "\n").expect("a fixer");
        let grammar = Grammar::new(xmlcraft_grammar::SchemaKind::Dtd);
        for code in [Code::VcChildNotAllowed, Code::VcContentIncomplete, Code::VcAttributeNotDeclared, Code::VcAttributeValue] {
            for span in [0..0, 0..1, 4..5, 1..2, 9..99, 1000..1001, usize::MAX - 1..usize::MAX] {
                assert!(fixer.fixes(Rules::Dtd(&grammar), &Diagnostic::new(code, span, Vec::new())).is_empty());
            }
        }
    }

    #[test]
    fn a_snippet_is_put_on_lines_with_the_elements_inside_further_in() {
        assert_eq!(
            reflow("<a x=\"\"><b></b><c/><d><e></e></d></a>", "  ", "\t", "\n"),
            "<a x=\"\">\n  \t<b></b>\n  \t<c/>\n  \t<d>\n  \t\t<e></e>\n  \t</d>\n  </a>"
        );
        assert_eq!(reflow("<a><b>fixed</b></a>", "", "  ", "\r\n"), "<a>\r\n  <b>fixed</b>\r\n</a>");
    }

    #[test]
    fn names_are_close_when_a_letter_or_two_differ() {
        for (written, candidate) in [("adress", "address"), ("Name", "name"), ("nmae", "name"), ("desc", "description"), ("ns:titel", "title")] {
            assert!(closeness(written, candidate).is_some(), "{written} {candidate}");
        }
        for (written, candidate) in [("item", "customer"), ("a", "b"), ("id", "sku")] {
            assert!(closeness(written, candidate).is_none(), "{written} {candidate}");
        }
    }
}
