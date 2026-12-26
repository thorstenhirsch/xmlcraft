//! A push validator: it is told the elements, the text and the rest of a document in order and checks them against a grammar made from a
//! DTD (the validity constraints of XML 1.0 for elements, content and attributes). It knows nothing about trees or files; a driver
//! feeds it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use xmlcraft_dtd::{ValueReader, check_value};
use xmlcraft_grammar::{AttributeDefault, AttributeType, Content, ElementDecl, EntityKind, Grammar, Name, Origin, State};
use xmlcraft_syntax::{Code, Diagnostic, is_xml_space};

use crate::declaration::Declaration;
use crate::findings::{ENTRY_BYTES, Findings, Tally};

/// How many names a message lists before it says there are more.
const LISTED: usize = 6;

/// An attribute of a start tag, as it was written.
pub struct Attribute<'a> {
    pub name: &'a str,
    /// The text between the quotes.
    pub value: &'a str,
    /// The whole attribute, for the problems found in it.
    pub range: Range<usize>,
}

struct Frame<'g> {
    name: String,
    decl: Option<&'g ElementDecl>,
    state: Option<State>,
    /// A child that does not fit was reported: what comes after is not checked against the model (one mistake, one problem).
    content_broken: bool,
    /// Something was reported about the text or the content of an EMPTY element.
    text_reported: bool,
    /// Part of the content is not known (an entity that could not be read), so the content cannot be called incomplete.
    opaque: bool,
}

/// Checks a document, event by event.
pub struct Validator<'g> {
    grammar: &'g Grammar,
    reader: ValueReader<'g>,
    standalone: bool,
    stack: Vec<Frame<'g>>,
    ids: HashMap<String, Range<usize>>,
    /// Each reference to an ID, where it is and where the attribute that holds it is declared.
    idrefs: Vec<(String, Range<usize>, Option<Declaration>)>,
    root_seen: bool,
    /// The problems found, and the bytes of tables kept.
    tally: Tally,
    /// Some IDs could not be kept: an IDREF that finds none says nothing.
    ids_partial: bool,
    not_nested_reported: bool,
}

/// The place of a declaration of the DTD (none for one that is not written where it is read, as from a parameter entity).
fn declared(origin: &Origin) -> Option<Declaration> {
    Declaration::new(origin.source, &origin.range)
}

fn list(names: &[String]) -> String {
    let shown: Vec<&str> = names.iter().take(LISTED).map(String::as_str).collect();
    let more = if names.len() > LISTED { ", …" } else { "" };
    format!("{}{more}", shown.join(", "))
}

impl<'g> Validator<'g> {
    /// A validator for documents with this grammar. `standalone` is the document's `standalone="yes"`.
    pub fn new(grammar: &'g Grammar, standalone: bool) -> Self {
        Self {
            grammar,
            reader: ValueReader::new(grammar),
            standalone,
            stack: Vec::new(),
            ids: HashMap::new(),
            idrefs: Vec::new(),
            root_seen: false,
            tally: Tally::default(),
            ids_partial: false,
            not_nested_reported: false,
        }
    }

    /// Keep the first `listed` problems only, and `tables` bytes of IDs and references (everything, by default): a document read in
    /// pieces must not grow with its length. What is left out for that is said.
    pub fn set_limits(&mut self, listed: usize, tables: usize) {
        self.tally.listed = listed;
        self.tally.tables = tables;
    }

    /// What is told from here on is the text of `entity` (none: the document's own).
    pub(crate) fn set_within(&mut self, entity: Option<String>) {
        self.tally.within = entity;
    }

    /// Report a problem that comes from no declaration of the DTD.
    fn report(&mut self, code: Code, range: Range<usize>, args: &[&str]) {
        self.report_at(code, range, args, None);
    }

    /// Report a problem with what is declared at `declared`.
    fn report_at(&mut self, code: Code, range: Range<usize>, args: &[&str], declared: Option<Declaration>) {
        self.tally.report(code, range, args, declared);
    }

    /// Room in the tables for an entry with `text` more bytes, which is then taken.
    fn keep(&mut self, text: &str, at: &Range<usize>) -> bool {
        match self.tally.keep(text.len().saturating_add(ENTRY_BYTES)) {
            Ok(()) => true,
            Err(first) => {
                if first {
                    let why = format!(
                        "it has more IDs and references than the {} MiB of tables that are kept while it is read in pieces, so not all of them are checked",
                        self.tally.tables >> 20
                    );
                    self.tally.note(Code::DtdLimit, at.clone(), &[&why], None);
                }
                false
            }
        }
    }

    /// Keep a reference to an ID that has not been met, to be looked up at the end.
    fn keep_idref(&mut self, id: &str, range: &Range<usize>, origin: &Origin) {
        if !self.ids.contains_key(id) && self.keep(id, range) {
            self.idrefs.push((id.to_owned(), range.clone(), declared(origin)));
        }
    }

    /// Whether the element being read is declared with this kind of content.
    fn content_of_top(&self) -> Option<&'g Content> {
        self.stack.last().and_then(|f| f.decl).map(|d| &d.content)
    }

    /// Elements nested deeper than a syntax tree nests them are not validated (a document read in pieces nests them all): what is in
    /// the open element cannot be judged, and it says nothing more.
    pub(crate) fn not_nested(&mut self, range: Range<usize>) {
        if let Some(top) = self.stack.last_mut() {
            top.content_broken = true;
            top.text_reported = true;
            top.opaque = true;
        }
        if !std::mem::replace(&mut self.not_nested_reported, true) {
            let max = xmlcraft_syntax::Limits::default().max_depth;
            let why = format!("what is nested more than {max} elements deep is not in the tree the document is validated from, so it is not checked");
            self.tally.note(Code::DtdLimit, range, &[&why], None);
        }
    }

    /// A start tag. `name_range` is where the element name is, `attributes` are those of the tag.
    pub fn start_element(&mut self, name: &str, name_range: Range<usize>, attributes: &[Attribute<'_>]) {
        let qname = Name::local(name);
        let decl = self.grammar.element(&qname);
        // An element that is not declared is said to be so; that it is not welcome in its parent is not said again.
        self.check_as_child(&qname, name, &name_range, decl.is_some() || self.grammar.incomplete);
        if self.stack.is_empty() {
            if !self.root_seen
                && let Some(root) = &self.grammar.root
                && *root != qname
            {
                self.report(Code::VcRootElement, name_range.clone(), &[name, &root.local]);
            }
            self.root_seen = true;
        }
        if decl.is_none() && !self.grammar.incomplete {
            self.report(Code::VcElementNotDeclared, name_range.clone(), &[name]);
        }
        let state = match decl.map(|d| &d.content) {
            Some(Content::Elements(content)) => Some(content.automaton.start()),
            _ => None,
        };
        self.stack.push(Frame { name: name.to_owned(), decl, state, content_broken: false, text_reported: false, opaque: false });
        if let Some(decl) = decl {
            self.attributes(decl, name, &name_range, attributes);
        }
    }

    /// The element `name` is a child of the element being read: does the content model of that one allow it here?
    fn check_as_child(&mut self, qname: &Name, name: &str, range: &Range<usize>, say: bool) {
        let Some(top) = self.stack.last_mut() else { return };
        let Some(decl) = top.decl else { return };
        let parent = top.name.clone();
        match &decl.content {
            Content::Empty => {
                if !top.text_reported {
                    top.text_reported = true;
                    self.report_at(Code::VcEmptyHasContent, range.clone(), &[&parent], declared(&decl.origin));
                }
            }
            Content::Any => {}
            Content::Mixed(names) => {
                if !names.contains(qname) && !top.content_broken {
                    top.content_broken = true;
                    if !say {
                        return;
                    }
                    let allowed: Vec<String> = names.iter().map(|n| n.local.clone()).collect();
                    let detail = if allowed.is_empty() {
                        format!("'{parent}' has text only")
                    } else {
                        format!("'{parent}' has text and the elements {}", list(&allowed))
                    };
                    self.report_at(Code::VcChildNotAllowed, range.clone(), &[name, &detail], declared(&decl.origin));
                }
            }
            Content::Elements(content) => {
                if top.content_broken || top.opaque {
                    return;
                }
                let Some(state) = top.state.take() else { return };
                match content.automaton.step(&state, qname) {
                    Some(step) => top.state = Some(step.state),
                    None => {
                        top.content_broken = true;
                        if !say {
                            top.state = Some(state);
                            return;
                        }
                        let expected: Vec<String> = content.automaton.expected(&state).iter().map(|e| e.term.to_string()).collect();
                        let detail = if expected.is_empty() {
                            format!("'{parent}' cannot have more elements")
                        } else {
                            format!("'{parent}' expects {}", list(&expected))
                        };
                        top.state = Some(state);
                        self.report_at(Code::VcChildNotAllowed, range.clone(), &[name, &detail], declared(&decl.origin));
                    }
                }
            }
        }
    }

    fn attributes(&mut self, decl: &'g ElementDecl, element: &str, name_range: &Range<usize>, attributes: &[Attribute<'_>]) {
        let mut given: HashSet<&str> = HashSet::new();
        for attribute in attributes {
            given.insert(attribute.name);
            let Some(attr_decl) = decl.attribute(&Name::local(attribute.name)) else {
                if !self.grammar.incomplete {
                    self.report_at(Code::VcAttributeNotDeclared, attribute.range.clone(), &[element, attribute.name], declared(&decl.origin));
                }
                continue;
            };
            let value = match self.reader.read(attribute.value, &attr_decl.ty) {
                Ok(value) => value,
                Err(problem) => {
                    let at = declared(&attr_decl.origin);
                    self.report_at(Code::VcAttributeValue, attribute.range.clone(), &[attribute.name, &problem.to_string()], at);
                    continue;
                }
            };
            if let Err(why) = check_value(&attr_decl.ty, &value) {
                self.report_at(Code::VcAttributeValue, attribute.range.clone(), &[attribute.name, &why], declared(&attr_decl.origin));
                continue;
            }
            // Namespaces in XML: the names that these types hold are names without a colon.
            if matches!(
                attr_decl.ty,
                AttributeType::Id | AttributeType::Idref | AttributeType::Idrefs | AttributeType::Entity | AttributeType::Entities
            ) && value.contains(':')
            {
                let why = "a name in a namespace-aware document has no colon";
                self.report_at(Code::VcAttributeValue, attribute.range.clone(), &[attribute.name, why], declared(&attr_decl.origin));
                continue;
            }
            self.standalone_attribute(&attr_decl.origin, attribute, &value, element);
            self.by_type(&attr_decl.ty, &value, attribute, &attr_decl.origin);
            if let AttributeDefault::Fixed(fixed) = &attr_decl.default {
                let wanted = self.reader.read(fixed, &attr_decl.ty).unwrap_or_else(|_| fixed.clone());
                if value != wanted {
                    self.report_at(Code::VcFixedAttribute, attribute.range.clone(), &[attribute.name, &wanted], declared(&attr_decl.origin));
                }
            }
        }
        for attr_decl in &decl.attributes {
            if given.contains(attr_decl.name.local.as_str()) {
                continue;
            }
            match &attr_decl.default {
                AttributeDefault::Required => {
                    let at = declared(&attr_decl.origin);
                    self.report_at(Code::VcRequiredAttribute, name_range.clone(), &[element, &attr_decl.name.local], at);
                }
                AttributeDefault::Default(_) | AttributeDefault::Fixed(_) if self.standalone && attr_decl.origin.source != 0 => {
                    let what = format!(
                        "the attribute '{}' of '{element}' gets a default value from a declaration outside the document",
                        attr_decl.name.local
                    );
                    self.report_at(Code::VcStandalone, name_range.clone(), &[&what], declared(&attr_decl.origin));
                }
                _ => {}
            }
        }
    }

    /// A tokenized type declared outside the document normalises a value that the document alone would leave as it is.
    fn standalone_attribute(&mut self, origin: &Origin, attribute: &Attribute<'_>, value: &str, element: &str) {
        if !self.standalone || origin.source == 0 {
            return;
        }
        let as_cdata = self.reader.read(attribute.value, &AttributeType::Cdata).unwrap_or_default();
        if as_cdata != value {
            let what = format!(
                "the value of the attribute '{}' of '{element}' is changed by a declaration of its type outside the document",
                attribute.name
            );
            self.report_at(Code::VcStandalone, attribute.range.clone(), &[&what], declared(origin));
        }
    }

    /// What the type of an attribute asks of its (legal, normalised) value: IDs are unique, IDREFs are looked up at the end, ENTITYs
    /// name unparsed entities.
    fn by_type(&mut self, ty: &AttributeType, value: &str, attribute: &Attribute<'_>, origin: &Origin) {
        match ty {
            AttributeType::Id => {
                if self.ids.contains_key(value) {
                    self.report_at(Code::VcDuplicateId, attribute.range.clone(), &[value], declared(origin));
                } else if self.keep(value, &attribute.range) {
                    self.ids.insert(value.to_owned(), attribute.range.clone());
                } else {
                    self.ids_partial = true;
                }
            }
            AttributeType::Idref => self.keep_idref(value, &attribute.range, origin),
            AttributeType::Idrefs => value.split(' ').for_each(|v| self.keep_idref(v, &attribute.range, origin)),
            AttributeType::Entity => self.unparsed_entity(value, attribute, origin),
            AttributeType::Entities => value.split(' ').for_each(|v| self.unparsed_entity(v, attribute, origin)),
            _ => {}
        }
    }

    fn unparsed_entity(&mut self, name: &str, attribute: &Attribute<'_>, origin: &Origin) {
        let unparsed = matches!(self.grammar.entity(name).map(|e| &e.kind), Some(EntityKind::Unparsed { .. }));
        if !unparsed && !self.grammar.incomplete {
            self.report_at(Code::VcEntityAttribute, attribute.range.clone(), &[name], declared(origin));
        }
    }

    /// Character data that a character reference stands for. A reference is never white space in the sense of element content, even a
    /// reference to a space.
    pub fn character_reference(&mut self, range: Range<usize>) {
        self.text(false, range);
    }

    /// A reference to an entity that is not declared. A validity constraint, when the DTD has parts that make that not a well-formedness
    /// error (a parameter-entity reference in the internal subset).
    pub fn undeclared_entity(&mut self, name: &str, range: Range<usize>) {
        self.other_content(range.clone());
        if !self.grammar.incomplete {
            self.report(Code::VcEntityNotDeclared, range, &[name]);
        }
    }

    /// Character data. In an element with element content only white space is allowed.
    pub fn characters(&mut self, text: &str, range: Range<usize>) {
        if text.is_empty() {
            return;
        }
        let blank = text.chars().all(is_xml_space);
        self.text(blank, range);
    }

    /// A CDATA section, which is character data whatever is in it.
    pub fn cdata(&mut self, range: Range<usize>) {
        self.text(false, range);
    }

    fn text(&mut self, blank: bool, range: Range<usize>) {
        let Some(top) = self.stack.last_mut() else { return };
        let Some(decl) = top.decl else { return };
        let name = top.name.clone();
        match &decl.content {
            Content::Empty => {
                if !top.text_reported {
                    top.text_reported = true;
                    self.report_at(Code::VcEmptyHasContent, range, &[&name], declared(&decl.origin));
                }
            }
            Content::Elements(_) => {
                if !blank {
                    if !top.text_reported {
                        top.text_reported = true;
                        self.report_at(Code::VcTextNotAllowed, range, &[&name], declared(&decl.origin));
                    }
                } else if self.standalone && decl.origin.source != 0 && !top.text_reported {
                    top.text_reported = true;
                    let what = format!("the element '{name}' has white space in its element content, declared outside the document");
                    self.report_at(Code::VcStandalone, range, &[&what], declared(&decl.origin));
                }
            }
            Content::Any | Content::Mixed(_) => {}
        }
    }

    /// A comment, a processing instruction or a reference: content, though neither text nor an element.
    pub fn other_content(&mut self, range: Range<usize>) {
        if let Some(Content::Empty) = self.content_of_top()
            && let Some(top) = self.stack.last_mut()
            && !top.text_reported
        {
            top.text_reported = true;
            let name = top.name.clone();
            let at = top.decl.and_then(|d| declared(&d.origin));
            self.report_at(Code::VcEmptyHasContent, range, &[&name], at);
        }
    }

    /// Content that cannot be read (an external entity): the element cannot be called incomplete for it, nor its content wrong.
    pub fn unknown_content(&mut self, range: Range<usize>) {
        self.other_content(range);
        if let Some(top) = self.stack.last_mut() {
            top.opaque = true;
        }
    }

    /// An end tag.
    pub fn end_element(&mut self, range: Range<usize>) {
        let Some(frame) = self.stack.pop() else { return };
        let Some(decl) = frame.decl else { return };
        if let (Content::Elements(content), Some(state)) = (&decl.content, &frame.state)
            && !frame.content_broken
            && !frame.opaque
            && !content.automaton.is_accepting(state)
        {
            let needed: Vec<String> = content.automaton.shortest_completion(state).unwrap_or_default().iter().map(|s| s.term.to_string()).collect();
            let detail =
                if needed.is_empty() { "its content does not match its declaration".to_owned() } else { format!("it still needs {}", list(&needed)) };
            self.report_at(Code::VcContentIncomplete, range, &[&frame.name, &detail], declared(&decl.origin));
        }
    }

    /// The end of the document: every IDREF must name an ID. Gives the problems found.
    pub fn finish(self) -> Vec<Diagnostic> {
        self.finish_linked().0
    }

    /// [`Self::finish`] with, for each problem, where the declaration it is about is (none when that is not known).
    pub fn finish_linked(self) -> (Vec<Diagnostic>, Vec<Option<Declaration>>) {
        self.finish_counted().into_lists()
    }

    /// [`Self::finish_linked`] with the problems counted, and the notes of what was not checked apart.
    pub fn finish_counted(mut self) -> Findings {
        let idrefs = std::mem::take(&mut self.idrefs);
        // With IDs that were not kept, a reference that finds none may well find one of them.
        let known = !self.ids_partial;
        for (value, range, at) in idrefs.into_iter().filter(|_| known) {
            if !self.ids.contains_key(&value) {
                self.report_at(Code::VcIdrefNotFound, range, &[&value], at);
            }
        }
        self.tally.finish()
    }
}
