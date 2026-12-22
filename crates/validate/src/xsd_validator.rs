//! A push validator against an assembled XML Schema: it is told the elements, text and attributes of a document in order and checks
//! them against the schema (the validity constraints of XML Schema Part 1, "Schema Validity Assessment (Element)"): the element is
//! declared, its type (or the `xsi:type` it names) allows the attributes and the content it has, simple values are valid for their
//! types and the values that are fixed are as fixed, `xsi:nil` is used where the declaration allows it, and the IDs and ID references
//! of the document match. It knows nothing of trees or files; a driver feeds it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use xmlcraft_datatypes::{NamespaceContext, SimpleType, Value, XsdVersion, collapse};
use xmlcraft_grammar::Name;
use xmlcraft_syntax::{Code, Diagnostic, Severity, is_xml_space};
use xmlcraft_xsd::model::IdentityKind;
use xmlcraft_xsd::model::{ProcessContents, QName};
use xmlcraft_xsd::schema::{
    AttributeDecl, AttributeUse, ConstraintId, ContentType, ElementDecl, ElementId, NamespaceSet, Schema, TypeId, TypeKind, ValueConstraint, Wildcard,
};
use xmlcraft_xsd::xdm::{TreeAttribute, Typed, TypedAtomic, XPathExpression, XPathHost};
use xmlcraft_xsd::{ContentModel, ModelState, Symbol};

use crate::declaration::Declaration;
use crate::xsd_declarations::{of_element, of_origin};
use crate::xsd_identity::{RowRef, Run};
use crate::xsd_xpath::{MAX_COPIED_NODES, Recorder};

/// The namespace of `xsi:type`, `xsi:nil` and the other attributes the schema language gives every element.
pub const XSI_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// How many elements may be open at once.
pub const MAX_OPEN: usize = 10_000;

/// What a validator keeps of a document. A document validated from a syntax tree is bounded in size and keeps everything; one read in
/// pieces must not grow with its length, and what is left out for that is said (`cvc.not-checked`, an error), never passed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XsdLimits {
    /// The problems kept: the first ones in the order of the text (all of them are counted).
    pub problems: usize,
    /// The bytes of the keys, IDs and references kept for the identity constraints and for ID and IDREF.
    pub tables: usize,
    /// The bytes of the text of one element that are kept to be checked.
    pub text: usize,
    /// The nodes copied for the assertions of XSD 1.1, in all (see `xsd_xpath`).
    pub copied: usize,
}

impl Default for XsdLimits {
    fn default() -> Self {
        Self { problems: usize::MAX, tables: usize::MAX, text: usize::MAX, copied: MAX_COPIED_NODES }
    }
}

/// What an entry of a table costs besides its text.
pub(crate) const ENTRY_BYTES: usize = 64;

/// What validating found, when not all of it was kept.
#[derive(Debug, Default)]
pub struct XsdFound {
    /// The problems, the first ones in the order of the text when there were more than [`XsdLimits::problems`].
    pub diagnostics: Vec<Diagnostic>,
    /// For each of `diagnostics`, where the rule it is about is declared.
    pub declarations: Vec<Option<Declaration>>,
    /// Problems that say that something as a whole was not checked (each is said once or a few times): never left out.
    pub notes: Vec<(Diagnostic, Option<Declaration>)>,
    /// How many problems were found, kept or not (the notes included).
    pub problems: usize,
    /// How many of them are errors.
    pub errors: usize,
}

/// How many names a message lists before it says there are more.
const LISTED: usize = 6;

/// An attribute of a start tag, as it was written; the declarations of namespaces are not among them.
pub struct XsdAttribute<'a> {
    /// The expanded name (an attribute without a prefix is in no namespace).
    pub name: QName,
    /// The name as it was written, for messages.
    pub shown: &'a str,
    /// The value, with the references in it replaced.
    pub value: &'a str,
    /// The whole attribute, for the problems found in it.
    pub range: Range<usize>,
}

pub(crate) enum Content<'s> {
    /// Not checked: skipped by a wildcard, or inside something that was reported.
    Skip,
    /// No type: the elements in it are checked if they are declared (a wildcard that is lax lets in an element that is not).
    Lax,
    /// The type has no content (or the element is nilled).
    Empty,
    /// Text of a simple type.
    Simple(Arc<SimpleType>),
    Elements {
        model: Option<&'s ContentModel>,
        state: ModelState,
        mixed: bool,
    },
}

pub(crate) struct Frame<'s> {
    pub(crate) shown: String,
    /// The expanded name of the element, for the paths of identity constraints.
    pub(crate) name: QName,
    /// Where the name of the element is written.
    pub(crate) range: Range<usize>,
    pub(crate) content: Content<'s>,
    /// The identity constraints the declaration has: the element is their context.
    pub(crate) constraints: &'s [ConstraintId],
    /// The type that governs the element, when it has one.
    pub(crate) type_id: Option<TypeId>,
    /// The declaration of the element, when it has one.
    pub(crate) decl: Option<&'s ElementDecl>,
    /// The attribute uses and the wildcard of the type, to find the type of an attribute.
    pub(crate) uses: Option<(&'s [AttributeUse], Option<&'s Wildcard>)>,
    pub(crate) runs: Vec<Run>,
    /// The rows and fields this element is a value of.
    pub(crate) targets: Vec<(RowRef, usize)>,
    /// The keys of the key and unique constraints made in the element and below it.
    pub(crate) tables: HashMap<ConstraintId, HashSet<String>>,
    /// `xsi:nil="true"` on an element whose declaration allows it.
    pub(crate) nil: bool,
    /// The default or fixed value of the declaration.
    pub(crate) constraint: Option<&'s ValueConstraint>,
    /// The type that governs the element is not the one its declaration names (`xsi:type`, or a type alternative).
    retyped: bool,
    pub(crate) text: String,
    /// A reference to an entity was in the text, which is not known here, so the text is not checked.
    pub(crate) unknown_text: bool,
    /// The text was longer than is kept ([`XsdLimits::text`]), so it is not checked.
    pub(crate) capped: bool,
    /// What was wrong with the content has been said; nothing more is said of it.
    pub(crate) reported: bool,
    /// XSD 1.1: the assertions of the governing type, checked when the element ends.
    pub(crate) assertions: &'s [Arc<XPathExpression>],
    /// XSD 1.1: the element's node in the tree being recorded for assertions.
    pub(crate) node: Option<usize>,
    /// XSD 1.1: the typed values of the attributes as written (in their order; empty when not known).
    pub(crate) attribute_types: Vec<Typed>,
    /// XSD 1.1: the inheritable attributes in scope at the element (its own and its ancestors', the nearest of each name).
    pub(crate) inheritable: Rc<Vec<TreeAttribute>>,
    /// The number of the element in document order (from 1): the element an ID of its attributes, or of its children's content, is
    /// bound to in XSD 1.1.
    ordinal: usize,
}

/// XSD 1.1: an ID of the ID/IDREF table (Structures §3.17.5.2) and the element it is bound to.
struct Binding {
    /// The element that has the ID as an attribute or as the content of a child; none when only the content of the root element
    /// has it (its parent is outside the validation, so it binds to nothing).
    element: Option<usize>,
    /// Where the ID was first written.
    range: Range<usize>,
    /// Where the attribute or element that has it is declared.
    declared: Option<Declaration>,
}

/// What a child element is matched to.
enum Selected {
    Declared(ElementId),
    /// A wildcard took it, and it has this global declaration.
    ByWildcard(ElementId),
    /// Nothing declares it and it has an `xsi:type`, which is then its type.
    ByType {
        by_wildcard: bool,
    },
    Lax,
    Skip,
}

/// The declaration to check an element called `name` by when its place in `model` can no longer be told: Element Declarations
/// Consistent (Structures §3.8.6.3) gives the elements of one name in a content model one type. `None` when the model declares no
/// element of the name, or declarations of it that differ in what else is checked.
fn declared_in(schema: &Schema, model: &ContentModel, name: &QName) -> Option<ElementId> {
    let same_value = |a: Option<&ValueConstraint>, b: Option<&ValueConstraint>| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.fixed == b.fixed && a.lexical == b.lexical,
        _ => false,
    };
    let mut found: Option<(ElementId, &ElementDecl)> = None;
    for symbol in model.symbols() {
        let Symbol::Element(id) = symbol else { continue };
        let Some(decl) = schema.element(*id).filter(|decl| decl.name == *name) else { continue };
        let Some((_, first)) = found else {
            found = Some((*id, decl));
            continue;
        };
        let same = first.type_id == decl.type_id
            && first.nillable == decl.nillable
            && first.identity_constraints == decl.identity_constraints
            && same_value(first.value_constraint.as_ref(), decl.value_constraint.as_ref());
        if !same {
            return None;
        }
    }
    found.map(|(id, _)| id)
}

/// A validator for the elements of one document.
pub struct XsdValidator<'s> {
    pub(crate) schema: &'s Schema,
    pub(crate) stack: Vec<Frame<'s>>,
    /// The rows of identity constraints whose node is still open, innermost last.
    pub(crate) open_rows: Vec<RowRef>,
    /// XSD 1.0: the IDs, each where it was first written.
    ids: HashMap<String, Range<usize>>,
    /// XSD 1.1: the IDs, each with the element it is bound to.
    bindings: HashMap<String, Binding>,
    idrefs: Vec<(String, Range<usize>, Option<Declaration>)>,
    /// How many elements have started (the ordinal of the last one).
    started: usize,
    /// XSD 1.1: the unparsed entities the document's DTD declares, which an `ENTITY` value must name; none when that is not known (no
    /// DTD is not "not known": it declares none).
    unparsed_entities: Option<HashSet<String>>,
    diagnostics: Vec<Diagnostic>,
    /// Where the rule each of the `diagnostics` is about is declared, in the same order.
    declarations: Vec<Option<Declaration>>,
    limit_reported: bool,
    /// That the schema uses XSD 1.1 that is not checked has been said.
    unsupported_reported: bool,
    /// The XPath engine of the schema (XSD 1.1 assertions and type alternatives).
    pub(crate) xpath: Option<&'s dyn XPathHost>,
    /// The tree of the elements with assertions that are open, and of what is in them.
    pub(crate) recorder: Option<Recorder>,
    /// The nodes copied for assertions so far.
    pub(crate) copied: usize,
    /// That an XSD 1.1 expression could not be evaluated has been said (once per document).
    pub(crate) not_checked_reported: bool,
    /// The typed values of the attributes of the element being opened, until its frame is pushed.
    pending_attribute_types: Vec<Typed>,
    /// What is kept of the document.
    pub(crate) limits: XsdLimits,
    /// Problems that say that something was not checked, kept apart from those that may be left out.
    notes: Vec<(Diagnostic, Option<Declaration>)>,
    /// How many problems there were, and how many of them errors.
    problems: usize,
    errors: usize,
    /// The bytes of the tables kept (see [`XsdLimits::tables`]).
    tables_used: usize,
    tables_full_reported: bool,
    /// Identity constraints some of whose keys could not be kept: a keyref that does not find one of theirs says nothing.
    pub(crate) partial: HashSet<ConstraintId>,
    /// Some IDs could not be kept: an IDREF that finds none says nothing.
    ids_partial: bool,
    /// The keys and uniques that a keyref refers to: the others' keys are needed only where they are declared.
    pub(crate) referred: HashSet<ConstraintId>,
    /// An element that nests deeper than the tree does has been said to be not checked.
    not_nested_reported: bool,
}

impl<'s> XsdValidator<'s> {
    pub fn new(schema: &'s Schema) -> Self {
        Self {
            schema,
            stack: Vec::new(),
            open_rows: Vec::new(),
            ids: HashMap::new(),
            bindings: HashMap::new(),
            idrefs: Vec::new(),
            started: 0,
            unparsed_entities: None,
            diagnostics: Vec::new(),
            declarations: Vec::new(),
            limit_reported: false,
            unsupported_reported: false,
            xpath: schema.xpath.as_deref(),
            recorder: None,
            copied: 0,
            not_checked_reported: false,
            pending_attribute_types: Vec::new(),
            limits: XsdLimits::default(),
            notes: Vec::new(),
            problems: 0,
            errors: 0,
            tables_used: 0,
            tables_full_reported: false,
            partial: HashSet::new(),
            ids_partial: false,
            referred: schema.constraints.iter().filter(|c| c.kind == IdentityKind::Keyref).filter_map(|c| c.refer).collect(),
            not_nested_reported: false,
        }
    }

    /// Keep only `limits` of the document (everything, by default).
    pub fn set_limits(&mut self, limits: XsdLimits) {
        self.limits = limits;
    }

    /// The unparsed entities the document declares (XSD 1.1: an `ENTITY` value must name one); `None`, the default, when they are not
    /// known, and `ENTITY` values are then not checked.
    pub fn set_unparsed_entities(&mut self, names: Option<HashSet<String>>) {
        self.unparsed_entities = names;
    }

    /// A schema that uses what XSD 1.1 adds and is not supported yet cannot say a document is valid: that is said once, at the root
    /// element (whose name is at `range`), with what it uses.
    fn unchecked(&mut self, range: &Range<usize>) {
        if self.schema.unsupported.is_empty() || self.unsupported_reported {
            return;
        }
        self.unsupported_reported = true;
        let mut what: Vec<&str> = Vec::new();
        for (name, _) in &self.schema.unsupported {
            if !what.contains(&name.as_str()) {
                what.push(name);
            }
        }
        let more = what.len().saturating_sub(LISTED);
        let mut listed = what.iter().take(LISTED).copied().collect::<Vec<_>>().join(", ");
        if more > 0 {
            listed.push_str(&format!(" and {more} more"));
        }
        let declared = self.schema.unsupported.first().and_then(|(_, origin)| of_origin(origin));
        self.note(Code::CvcUnsupported11, range.clone(), &[&listed], declared);
    }

    /// Report a problem that comes from no declaration of the schema.
    pub(crate) fn report(&mut self, code: Code, range: Range<usize>, args: &[&str]) {
        self.report_at(code, range, args, None);
    }

    /// Report a problem with the rule that is declared at `declared`.
    pub(crate) fn report_at(&mut self, code: Code, range: Range<usize>, args: &[&str], declared: Option<Declaration>) {
        let diagnostic = self.counted(code, range, args);
        self.diagnostics.push(diagnostic);
        self.declarations.push(declared);
        if self.diagnostics.len() >= self.limits.problems.saturating_mul(2) {
            self.keep_the_first();
        }
    }

    fn counted(&mut self, code: Code, range: Range<usize>, args: &[&str]) -> Diagnostic {
        let diagnostic = Diagnostic::new(code, range, args.iter().map(|a| (*a).to_owned()).collect());
        self.problems = self.problems.saturating_add(1);
        if diagnostic.severity() == Severity::Error {
            self.errors = self.errors.saturating_add(1);
        }
        diagnostic
    }

    /// A problem that says something was not checked: it is never left out of a list that is too long.
    pub(crate) fn note(&mut self, code: Code, range: Range<usize>, args: &[&str], declared: Option<Declaration>) {
        if self.limits.problems == usize::MAX {
            return self.report_at(code, range, args, declared);
        }
        let diagnostic = self.counted(code, range, args);
        self.notes.push((diagnostic, declared));
    }

    /// Count a problem that is not kept at all.
    pub(crate) fn left_out(&mut self, errors: usize) {
        self.problems = self.problems.saturating_add(errors);
        self.errors = self.errors.saturating_add(errors);
    }

    /// Drop all but the first problems in the order of the text ([`XsdLimits::problems`] of them).
    fn keep_the_first(&mut self) {
        let mut all: Vec<(Diagnostic, Option<Declaration>)> = self.diagnostics.drain(..).zip(self.declarations.drain(..)).collect();
        // (Stable: problems at one place stay in the order they were found.)
        all.sort_by_key(|(d, _)| (d.span.start, d.span.end));
        all.truncate(self.limits.problems);
        (self.diagnostics, self.declarations) = all.into_iter().unzip();
    }

    /// Room in the tables for `bytes` more, which is then taken.
    pub(crate) fn keep(&mut self, bytes: usize, at: &Range<usize>) -> bool {
        let used = self.tables_used.saturating_add(bytes);
        if used > self.limits.tables {
            if !std::mem::replace(&mut self.tables_full_reported, true) {
                let why = format!(
                    "the document has more keys, IDs and references than the {} MiB of tables that are kept while it is read in pieces",
                    self.limits.tables >> 20
                );
                let what = "Part of the uniqueness of IDs and keys, and of the references to them,";
                self.note(Code::CvcNotChecked, at.clone(), &[what, &why], None);
            }
            return false;
        }
        self.tables_used = used;
        true
    }

    pub(crate) fn release(&mut self, bytes: usize) {
        self.tables_used = self.tables_used.saturating_sub(bytes);
    }

    /// Elements nested deeper than a syntax tree nests them are not validated (a document read in pieces nests them all): what is in
    /// the open element cannot be judged, and it says nothing more.
    pub(crate) fn not_nested(&mut self, range: Range<usize>) {
        if let Some(frame) = self.stack.last_mut() {
            frame.reported = true;
            frame.unknown_text = true;
        }
        if !std::mem::replace(&mut self.not_nested_reported, true) {
            let what = format!("What is nested more than {} elements deep", xmlcraft_syntax::Limits::default().max_depth);
            self.note(Code::CvcNotChecked, range, &[&what, "it is not in the tree the document is validated from"], None);
        }
    }

    fn push(&mut self, name: &QName, shown: &str, range: &Range<usize>, content: Content<'s>) {
        self.stack.push(Frame {
            shown: shown.to_owned(),
            name: name.clone(),
            range: range.clone(),
            content,
            constraints: &[],
            uses: None,
            type_id: None,
            decl: None,
            runs: Vec::new(),
            targets: Vec::new(),
            tables: HashMap::new(),
            nil: false,
            constraint: None,
            retyped: false,
            text: String::new(),
            unknown_text: false,
            capped: false,
            reported: false,
            assertions: &[],
            node: None,
            attribute_types: Vec::new(),
            inheritable: self.stack.last().map(|f| f.inheritable.clone()).unwrap_or_default(),
            ordinal: self.started,
        });
    }

    /// The start of an element. `range` is where its name is written, `ns` the namespace declarations in scope at the element.
    pub fn start_element(&mut self, name: &QName, shown: &str, range: Range<usize>, attributes: &[XsdAttribute<'_>], ns: &dyn NamespaceContext) {
        if self.stack.is_empty() {
            self.unchecked(&range);
        }
        self.started = self.started.saturating_add(1);
        self.open(name, shown, &range, attributes, ns);
        self.after_open(name, shown, attributes, ns);
        self.identity_start(&range, attributes, ns);
    }

    fn open(&mut self, name: &QName, shown: &str, range: &Range<usize>, attributes: &[XsdAttribute<'_>], ns: &dyn NamespaceContext) {
        let range = range.clone();
        if self.stack.len() >= MAX_OPEN {
            if !self.limit_reported {
                self.limit_reported = true;
                self.note(Code::CvcLimit, range.clone(), &[&format!("more than {MAX_OPEN} elements open at once")], None);
            }
            self.push(name, shown, &range, Content::Skip);
            return;
        }
        let xsi = |local: &str| attributes.iter().find(|a| a.name.namespace.as_deref() == Some(XSI_NAMESPACE) && a.name.local == local);
        let (id, by_wildcard) = match self.select(name, shown, &range, xsi("type").is_some()) {
            Selected::Declared(id) => (id, false),
            Selected::ByWildcard(id) => (id, true),
            Selected::ByType { by_wildcard } => {
                // Nothing declares the element, so any type may be its own.
                let Some(type_id) = xsi("type").and_then(|a| self.xsi_type(None, a, shown, ns)) else {
                    return self.push(name, shown, &range, Content::Skip);
                };
                if by_wildcard {
                    self.check_locally_declared_type(name, shown, &range, type_id);
                }
                return self.open_as(name, shown, &range, type_id, None, false, attributes, ns);
            }
            Selected::Lax => return self.push(name, shown, &range, Content::Lax),
            Selected::Skip => return self.push(name, shown, &range, Content::Skip),
        };
        let schema = self.schema;
        let Some(decl) = schema.element(id) else { return self.push(name, shown, &range, Content::Skip) };
        if decl.abstract_ {
            self.report_at(Code::CvcAbstractElement, range.clone(), &[shown], of_element(Some(decl)));
        }
        // XSD 1.1 conditional type assignment: the type table selects the type, which an `xsi:type` must then be derived from.
        let selected = match &decl.type_table {
            Some(table) => match self.select_type(table, decl.type_id, name, shown, &range, attributes, ns) {
                Some(t) => t,
                None => return self.push(name, shown, &range, Content::Skip),
            },
            None => decl.type_id,
        };
        if self.is_error_type(selected) {
            self.report_at(Code::CvcErrorType, range.clone(), &[shown], of_element(Some(decl)));
            return self.push(name, shown, &range, Content::Skip);
        }
        let type_id = match xsi("type") {
            Some(a) => match self.xsi_type(Some((selected, decl)), a, shown, ns) {
                Some(t) => t,
                // The type it names cannot be used; nothing is known of what the element should be, so nothing more is said of it.
                None => return self.push(name, shown, &range, Content::Skip),
            },
            None => selected,
        };
        let nil = match xsi("nil") {
            Some(a) => self.xsi_nil(decl, a, shown),
            None => false,
        };
        if by_wildcard {
            self.check_locally_declared_type(name, shown, &range, type_id);
        }
        self.open_as(name, shown, &range, type_id, Some(decl), nil, attributes, ns);
    }

    /// Open an element of the type `type_id`; `decl` is its declaration, when it has one.
    #[allow(clippy::too_many_arguments)]
    fn open_as(
        &mut self,
        name: &QName,
        shown: &str,
        range: &Range<usize>,
        type_id: TypeId,
        decl: Option<&'s ElementDecl>,
        nil: bool,
        attributes: &[XsdAttribute<'_>],
        ns: &dyn NamespaceContext,
    ) {
        let schema = self.schema;
        let range = range.clone();
        let Some(entry) = schema.type_entry(type_id) else { return self.push(name, shown, &range, Content::Skip) };
        let content = match &entry.kind {
            TypeKind::Simple(t) => {
                let types = self.attributes(shown, &range, &[], None, (type_id, decl), attributes, ns);
                self.pending_attribute_types = types;
                if nil { Content::Empty } else { Content::Simple(t.clone()) }
            }
            TypeKind::Complex(c) => {
                if c.abstract_ {
                    let type_name = entry.name.as_ref().map_or_else(|| "(anonymous type)".to_owned(), ToString::to_string);
                    let declared = self.of_content(Some(type_id), decl);
                    self.report_at(Code::CvcAbstractType, range.clone(), &[shown, &type_name], declared);
                }
                let types = self.attributes(shown, &range, &c.attributes, c.attribute_wildcard.as_ref(), (type_id, decl), attributes, ns);
                self.pending_attribute_types = types;
                if nil {
                    Content::Empty
                } else {
                    match &c.content {
                        ContentType::Empty => Content::Empty,
                        ContentType::Simple(t) => Content::Simple(t.clone()),
                        ContentType::ElementOnly(_) | ContentType::Mixed(_) => {
                            let model = schema.content_model(type_id);
                            let state = model.map(ContentModel::start);
                            let mixed = matches!(c.content, ContentType::Mixed(_));
                            match (model, state) {
                                (Some(model), Some(state)) => Content::Elements { model: Some(model), state, mixed },
                                // The model could not be compiled (that was reported with the schema): the content is not checked.
                                _ => Content::Skip,
                            }
                        }
                    }
                }
            }
        };
        self.push(name, shown, &range, content);
        if let Some(frame) = self.stack.last_mut() {
            frame.retyped = decl.is_some_and(|d| type_id != d.type_id);
            frame.nil = nil;
            frame.constraint = decl.and_then(|d| d.value_constraint.as_ref());
            frame.constraints = decl.map_or(&[], |d| &d.identity_constraints);
            frame.type_id = Some(type_id);
            frame.decl = decl;
            frame.uses = match &entry.kind {
                TypeKind::Complex(c) => Some((&c.attributes, c.attribute_wildcard.as_ref())),
                TypeKind::Simple(_) => None,
            };
            frame.assertions = match &entry.kind {
                TypeKind::Complex(c) => &c.assertions,
                TypeKind::Simple(_) => &[],
            };
            frame.attribute_types = std::mem::take(&mut self.pending_attribute_types);
        }
    }

    /// Match a child element to a declaration, as its parent's content model says.
    fn select(&mut self, name: &QName, shown: &str, range: &Range<usize>, has_type: bool) -> Selected {
        let schema = self.schema;
        let Some(parent) = self.stack.last_mut() else {
            // The root element has to be declared, or to say its type.
            return match schema.element_by_name(name) {
                Some(id) => Selected::Declared(id),
                None if has_type => Selected::ByType { by_wildcard: false },
                None => {
                    self.report(Code::CvcNotDeclared, range.clone(), &[shown]);
                    Selected::Skip
                }
            };
        };
        let parent_shown = parent.shown.clone();
        let (parent_type, parent_decl) = (parent.type_id, parent.decl);
        match &mut parent.content {
            Content::Skip => Selected::Skip,
            Content::Lax => {
                let undeclared = if has_type { Selected::ByType { by_wildcard: false } } else { Selected::Lax };
                schema.element_by_name(name).map_or(undeclared, Selected::Declared)
            }
            Content::Empty => {
                let first = !std::mem::replace(&mut parent.reported, true);
                let nil = parent.nil;
                if first {
                    if nil {
                        let why = format!("it contains the element '{shown}'");
                        self.report_at(Code::CvcNilContent, range.clone(), &[&parent_shown, &why], of_element(parent_decl));
                    } else {
                        let declared = self.of_content(parent_type, parent_decl);
                        self.report_at(Code::CvcChildNotAllowed, range.clone(), &[shown, &format!("'{parent_shown}' must be empty")], declared);
                    }
                }
                Selected::Skip
            }
            Content::Simple(_) => {
                if !std::mem::replace(&mut parent.reported, true) {
                    let declared = self.of_content(parent_type, parent_decl);
                    let why = format!("'{parent_shown}' has a simple type, so it contains text only");
                    self.report_at(Code::CvcChildNotAllowed, range.clone(), &[shown, &why], declared);
                }
                Selected::Skip
            }
            Content::Elements { model, state, .. } => {
                let Some(model) = *model else { return Selected::Skip };
                if parent.reported {
                    // The order of the children is no longer checked, but what each holds still is.
                    return declared_in(schema, model, name).map_or(Selected::Skip, Selected::Declared);
                }
                let step = model.step(state, &Name { namespace: name.namespace.clone(), local: name.local.clone() });
                match step {
                    Some((next, symbol)) => {
                        let gave_up = state.is_exact() && !next.is_exact();
                        *state = next;
                        if gave_up {
                            let why =
                                "its content model can have read the children so far in too many ways, so their counts are not checked from here on";
                            let declared = self.of_content(parent_type, parent_decl);
                            self.report_at(Code::XsdLimitReached, range.clone(), &[&parent_shown, why], declared);
                        }
                        match symbol {
                            Symbol::Element(id) => Selected::Declared(*id),
                            Symbol::Wildcard(w) => match (w.process_contents, schema.element_by_name(name)) {
                                (ProcessContents::Skip, _) => Selected::Skip,
                                (_, Some(id)) => Selected::ByWildcard(id),
                                // A wildcard, strict or lax, takes an element that says its own type by that type.
                                (_, None) if has_type => Selected::ByType { by_wildcard: true },
                                (ProcessContents::Lax, None) => Selected::Lax,
                                (ProcessContents::Strict, None) => {
                                    let declared = self.of_content(parent_type, parent_decl);
                                    self.report_at(Code::CvcWildcardNotDeclared, range.clone(), &[shown], declared);
                                    Selected::Skip
                                }
                            },
                        }
                    }
                    None => {
                        parent.reported = true;
                        let at = state.clone();
                        let expected = self.describe_expected(model, &at);
                        let declared = self.of_content(parent_type, parent_decl);
                        self.report_at(Code::CvcChildNotAllowed, range.clone(), &[shown, &expected], declared);
                        declared_in(schema, model, name).map_or(Selected::Skip, Selected::Declared)
                    }
                }
            }
        }
    }

    /// XSD 1.1 (Element Locally Valid (Complex Type) clause 5, Structures §3.4.4.2): an element a wildcard took, with a declaration of
    /// its own, must have a type its parent's type could have given an element of its name (the ·locally declared type·), or one
    /// derived from it.
    fn check_locally_declared_type(&mut self, name: &QName, shown: &str, range: &Range<usize>, governing: TypeId) {
        let schema = self.schema;
        if schema.version != XsdVersion::V1_1 {
            return;
        }
        let Some((parent, parent_decl)) = self.stack.last().and_then(|f| Some((f.type_id?, f.decl))) else { return };
        let Some(local) = schema.locally_declared_type(parent, name) else { return };
        if schema.substitutable(governing, local) {
            return;
        }
        let shown_type =
            |id: TypeId| schema.type_entry(id).and_then(|e| e.name.as_ref()).map_or_else(|| "(anonymous type)".to_owned(), ToString::to_string);
        let parent_shown = self.stack.last().map(|f| f.shown.clone()).unwrap_or_default();
        let why = format!(
            "its type '{}' is not derived from '{}', the type the content model of '{parent_shown}' declares for elements of this name",
            shown_type(governing),
            shown_type(local)
        );
        let declared = self.of_content(Some(parent), parent_decl);
        self.report_at(Code::CvcChildNotAllowed, range.clone(), &[shown, &why], declared);
    }

    fn describe(&self, symbol: &Symbol) -> String {
        let spaces = |list: &[Option<String>]| -> String {
            list.iter().map(|n| n.clone().unwrap_or_else(|| "no namespace".to_owned())).collect::<Vec<_>>().join(" or ")
        };
        match symbol {
            Symbol::Element(id) => self.schema.element(*id).map_or_else(String::new, |e| e.name.to_string()),
            Symbol::Wildcard(w) => {
                let mut out = match &w.constraint {
                    NamespaceSet::Any => "any element".to_owned(),
                    // In XSD 1.0 a set of namespaces left out is always `##other`; in 1.1 it is whatever `notNamespace` says.
                    NamespaceSet::Not(_) if self.schema.version == XsdVersion::V1_0 => "any element from another namespace".to_owned(),
                    NamespaceSet::Not(list) => format!("any element not from {}", spaces(list)),
                    NamespaceSet::List(list) => format!("any element from {}", spaces(list)),
                };
                // What `notQName` leaves out, the first few names of it.
                const SHOWN: usize = 3;
                let mut left_out: Vec<String> = w.not_names.iter().take(SHOWN).map(|n| format!("'{n}'")).collect();
                if w.not_names.len() > SHOWN {
                    left_out.push(format!("{} more", w.not_names.len() - SHOWN));
                }
                if w.not_defined {
                    left_out.push("the declared elements".to_owned());
                }
                if w.not_sibling {
                    left_out.push("the elements of this content model".to_owned());
                }
                if !left_out.is_empty() {
                    out.push_str(" except ");
                    out.push_str(&left_out.join(", "));
                }
                out
            }
        }
    }

    /// `xsi:type`: the type it names, if the element may have it.
    fn xsi_type(
        &mut self,
        declared: Option<(TypeId, &ElementDecl)>,
        attribute: &XsdAttribute<'_>,
        shown: &str,
        ns: &dyn NamespaceContext,
    ) -> Option<TypeId> {
        let value = collapse(attribute.value);
        let (prefix, local) = match value.split_once(':') {
            Some((prefix, local)) => (Some(prefix), local),
            None => (None, value.as_str()),
        };
        let namespace = ns.resolve(prefix);
        if let (Some(prefix), None) = (prefix, &namespace) {
            self.report(Code::CvcXsiType, attribute.range.clone(), &[shown, &format!("the prefix '{prefix}' is not declared")]);
            return None;
        }
        let name = QName { namespace, local: local.to_owned() };
        let Some(type_id) = self.schema.type_by_name(&name) else {
            self.report(Code::CvcXsiType, attribute.range.clone(), &[shown, &format!("there is no type '{name}'")]);
            return None;
        };
        if let Some((selected, decl)) = declared
            && !self.schema.xsi_type_allowed(type_id, selected, decl.block)
        {
            let why = format!("'{name}' is not derived from the type of the element, or the derivation is blocked");
            self.report_at(Code::CvcXsiType, attribute.range.clone(), &[shown, &why], of_element(Some(decl)));
            return None;
        }
        Some(type_id)
    }

    /// `xsi:nil`: whether the element is nilled. The declaration has to allow it, and fix no value.
    fn xsi_nil(&mut self, decl: &ElementDecl, attribute: &XsdAttribute<'_>, shown: &str) -> bool {
        // (Element Locally Valid (Element) 3.1: without {nillable} there is no `xsi:nil` at all, `false` either.)
        if !decl.nillable {
            self.report_at(Code::CvcNotNillable, attribute.range.clone(), &[shown], of_element(Some(decl)));
            return false;
        }
        let nil = match collapse(attribute.value).as_str() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => {
                let why = format!("'{}' is not true or false", attribute.value);
                self.report_at(Code::CvcBadNil, attribute.range.clone(), &[shown, &why], of_element(Some(decl)));
                return false;
            }
        };
        if !nil {
            return false;
        }
        if let Some(c) = decl.value_constraint.as_ref().filter(|c| c.fixed) {
            self.report_at(Code::CvcNilFixed, attribute.range.clone(), &[shown, &c.lexical], of_element(Some(decl)));
        }
        true
    }

    /// The attributes of an element against the uses its type has and the wildcard it allows; the typed value of each (in order).
    #[allow(clippy::too_many_arguments)]
    fn attributes(
        &mut self,
        shown: &str,
        name_range: &Range<usize>,
        uses: &'s [AttributeUse],
        wildcard: Option<&'s Wildcard>,
        owner: (TypeId, Option<&'s ElementDecl>),
        attributes: &[XsdAttribute<'_>],
        ns: &dyn NamespaceContext,
    ) -> Vec<Typed> {
        let schema = self.schema;
        let mut present = vec![false; uses.len()];
        let mut types = vec![Typed::Untyped; attributes.len()];
        for (at, attribute) in attributes.iter().enumerate() {
            if attribute.name.namespace.as_deref() == Some(XSI_NAMESPACE) {
                continue;
            }
            let typed = types.get_mut(at);
            let position = uses.iter().position(|u| schema.attribute(u.attribute).is_some_and(|d| d.name == attribute.name));
            if let Some(index) = position {
                if let Some(flag) = present.get_mut(index) {
                    *flag = true;
                }
                if let Some(u) = uses.get(index)
                    && let Some(decl) = schema.attribute(u.attribute)
                    && let Some(value) = self.attribute_value(attribute, decl, Some(u), ns)
                    && let Some(t) = typed
                {
                    *t = Typed::Atomics(value);
                }
                continue;
            }
            match wildcard.filter(|w| schema.attribute_wildcard_allows(w, &attribute.name)) {
                Some(w) => match (w.process_contents, schema.attribute_by_name(&attribute.name).and_then(|id| schema.attribute(id))) {
                    (ProcessContents::Skip, _) => {}
                    (_, Some(decl)) => {
                        if let Some(value) = self.attribute_value(attribute, decl, None, ns)
                            && let Some(t) = typed
                        {
                            *t = Typed::Atomics(value);
                        }
                    }
                    (ProcessContents::Lax, None) => {}
                    (ProcessContents::Strict, None) => {
                        let declared = self.of_content(Some(owner.0), owner.1);
                        self.report_at(Code::CvcAttributeNotDeclared, attribute.range.clone(), &[shown, attribute.shown], declared);
                    }
                },
                None => {
                    let declared = self.of_content(Some(owner.0), owner.1);
                    self.report_at(Code::CvcAttributeNotAllowed, attribute.range.clone(), &[shown, attribute.shown], declared);
                }
            }
        }
        for (u, here) in uses.iter().zip(&present) {
            if u.required
                && !here
                && let Some(decl) = schema.attribute(u.attribute)
            {
                let declared = u.origin.as_ref().and_then(of_origin).or_else(|| of_origin(&decl.origin));
                self.report_at(Code::CvcAttributeRequired, name_range.clone(), &[shown, &decl.name.to_string()], declared);
            }
            // An attribute that is not there but has a default or fixed value has it, an ID too.
            if !here
                && let Some(decl) = schema.attribute(u.attribute)
                && let Some(c) = u.value_constraint.as_ref().or(decl.value_constraint.as_ref())
            {
                if schema.version == XsdVersion::V1_1 {
                    let atoms = decl.type_.atomize(&c.value, &c.lexical, ns);
                    let what = format!("the attribute '{}' of '{shown}'", decl.name);
                    self.bind_ids(&atoms, Some(self.started), name_range, &what, of_origin(&decl.origin));
                } else {
                    self.track_ids(&decl.type_, &c.lexical, name_range, of_origin(&decl.origin));
                }
            }
        }
        types
    }

    /// Check the value of an attribute; its typed value when it is valid.
    fn attribute_value(
        &mut self,
        attribute: &XsdAttribute<'_>,
        decl: &AttributeDecl,
        used: Option<&AttributeUse>,
        ns: &dyn NamespaceContext,
    ) -> Option<Vec<TypedAtomic>> {
        let what = format!("the attribute '{}'", attribute.shown);
        match decl.type_.validate_with(attribute.value, ns, self.xpath.map(|x| x as &dyn xmlcraft_datatypes::AssertionHost)) {
            Err(violation) => {
                let declared = self.of_value(&decl.type_, attribute.value, ns, &violation, of_origin(&decl.origin));
                self.report_violation(&what, attribute.range.clone(), &violation, declared);
                None
            }
            Ok(value) => {
                let used_constraint = used.and_then(|u| u.value_constraint.as_ref());
                if let Some(fixed) = used_constraint.or(decl.value_constraint.as_ref()).filter(|c| c.fixed)
                    && !value.equals(&fixed.value)
                {
                    // Where the value is fixed: the use that fixes it, else the declaration.
                    let at_use = used.filter(|u| u.value_constraint.is_some()).and_then(|u| u.origin.as_ref()).and_then(of_origin);
                    let declared = at_use.or_else(|| of_origin(&decl.origin));
                    self.report_at(Code::CvcFixedValue, attribute.range.clone(), &[&what, &fixed.lexical], declared);
                }
                let atoms = decl.type_.atomize(&value, attribute.value, ns);
                if self.schema.version == XsdVersion::V1_1 {
                    // The attribute is of the element being opened.
                    self.bind_ids(&atoms, Some(self.started), &attribute.range, &what, of_origin(&decl.origin));
                } else {
                    self.track_ids(&decl.type_, attribute.value, &attribute.range, of_origin(&decl.origin));
                }
                Some(atoms)
            }
        }
    }

    /// A value that is not valid: a violation of a facet, or (XSD 1.1) an assertion that could not be evaluated, which is said as not
    /// checked.
    pub(crate) fn report_violation(
        &mut self,
        what: &str,
        range: Range<usize>,
        violation: &xmlcraft_datatypes::Violation,
        declared: Option<Declaration>,
    ) {
        if violation.kind == xmlcraft_datatypes::ViolationKind::NotChecked {
            self.report_at(Code::CvcNotChecked, range, &[&format!("The value of {what}"), &violation.message], declared);
        } else {
            self.report_at(Code::CvcInvalidValue, range, &[what, &format!("{}: {}", violation.kind.code(), violation.message)], declared);
        }
    }

    /// The IDs and the references to them in the content of the element that has just ended (its frame is popped): in XSD 1.1 an ID
    /// there identifies the element's parent.
    fn content_ids(&mut self, ty: &SimpleType, lexical: &str, atoms: &[TypedAtomic], at: &Range<usize>, what: &str, declared: Option<Declaration>) {
        if self.schema.version == XsdVersion::V1_1 {
            let parent = self.stack.last().map(|f| f.ordinal);
            self.bind_ids(atoms, parent, at, what, declared);
        } else {
            self.track_ids(ty, lexical, at, declared);
        }
    }

    /// XSD 1.1 (Structures §3.17.5.2): the IDs and IDREFs among the atomic values of an attribute or of an element's content, which may
    /// be a list or a union of them. Each ID is bound to `element`; an ID that two different elements have is a duplicate, while one
    /// element may have the same ID more than once (two ID attributes, a list, an attribute and a child). An `ENTITY` among them must
    /// name an unparsed entity (Datatypes 1.1 §3.4.11), when those are known; `what` is the value's owner, for that message.
    fn bind_ids(&mut self, atoms: &[TypedAtomic], element: Option<usize>, range: &Range<usize>, what: &str, declared: Option<Declaration>) {
        for atom in atoms {
            match atom.type_name {
                "ID" => {
                    if !self.bindings.contains_key(&atom.lexical) {
                        if self.keep(atom.lexical.len().saturating_add(ENTRY_BYTES), range) {
                            self.bindings.insert(atom.lexical.clone(), Binding { element, range: range.clone(), declared: declared.clone() });
                        } else {
                            self.ids_partial = true;
                        }
                        continue;
                    }
                    let Some(taken) = self.bindings.get_mut(&atom.lexical) else { continue };
                    match (taken.element, element) {
                        (Some(first), Some(this)) if first != this => {
                            self.report_at(Code::CvcDuplicateId, range.clone(), &[&atom.lexical], declared.clone());
                        }
                        (None, Some(_)) => taken.element = element,
                        _ => {}
                    }
                }
                // (A reference to an ID that is there already needs no more looking at.)
                "IDREF" if self.bindings.get(&atom.lexical).is_some_and(|b| b.element.is_some()) => {}
                "IDREF" => self.keep_idref(atom.lexical.clone(), range, declared.clone()),
                "ENTITY" if self.unparsed_entities.as_ref().is_some_and(|known| !known.contains(&atom.lexical)) => {
                    let why = format!("'{}' is not the name of an unparsed entity the DTD declares", atom.lexical);
                    self.report_at(Code::CvcInvalidValue, range.clone(), &[what, &why], declared.clone());
                }
                _ => {}
            }
        }
    }

    /// XSD 1.0: remember the IDs and the references to them.
    fn track_ids(&mut self, ty: &SimpleType, lexical: &str, range: &Range<usize>, declared: Option<Declaration>) {
        if ty.is_derived_from_builtin("ID") {
            let id = collapse(lexical);
            if self.ids.contains_key(&id) {
                self.report_at(Code::CvcDuplicateId, range.clone(), &[&id], declared);
            } else if self.keep(id.len().saturating_add(ENTRY_BYTES), range) {
                self.ids.insert(id, range.clone());
            } else {
                self.ids_partial = true;
            }
        } else if ty.is_derived_from_builtin("IDREF") {
            let id = collapse(lexical);
            if !self.ids.contains_key(&id) {
                self.keep_idref(id, range, declared);
            }
        } else if ty.is_derived_from_builtin("IDREFS") {
            for token in lexical.split(is_xml_space).filter(|t| !t.is_empty()) {
                if !self.ids.contains_key(token) {
                    self.keep_idref(token.to_owned(), range, declared.clone());
                }
            }
        }
    }

    /// Keep a reference to an ID that has not been met, to be looked up at the end.
    fn keep_idref(&mut self, id: String, range: &Range<usize>, declared: Option<Declaration>) {
        if self.keep(id.len().saturating_add(ENTRY_BYTES), range) {
            self.idrefs.push((id, range.clone(), declared));
        }
    }

    /// Text in the open element.
    pub fn characters(&mut self, text: &str, range: Range<usize>) {
        self.record_text(text);
        let Some(frame) = self.stack.last_mut() else { return };
        let (type_id, decl) = (frame.type_id, frame.decl);
        match &frame.content {
            Content::Skip | Content::Lax => {}
            Content::Simple(_) => self.keep_text(text, range),
            Content::Empty => {
                if !std::mem::replace(&mut frame.reported, true) {
                    let shown = frame.shown.clone();
                    if frame.nil {
                        self.report_at(Code::CvcNilContent, range, &[&shown, "it contains text"], of_element(decl));
                    } else {
                        let declared = self.of_content(type_id, decl);
                        self.report_at(Code::CvcTextNotAllowed, range, &[&shown, "its content must be empty"], declared);
                    }
                }
            }
            Content::Elements { mixed: false, .. } => {
                if !text.chars().all(is_xml_space) && !std::mem::replace(&mut frame.reported, true) {
                    let shown = frame.shown.clone();
                    let declared = self.of_content(type_id, decl);
                    self.report_at(Code::CvcTextNotAllowed, range, &[&shown, "it has element content only"], declared);
                }
            }
            // Kept when a fixed value has to be compared with it.
            Content::Elements { mixed: true, .. } => {
                if frame.constraint.is_some_and(|c| c.fixed) {
                    self.keep_text(text, range);
                }
            }
        }
    }

    /// Keep `text` of the open element, to be checked when it ends, as far as [`XsdLimits::text`] allows.
    fn keep_text(&mut self, text: &str, range: Range<usize>) {
        let Some(frame) = self.stack.last_mut() else { return };
        if frame.capped {
            return;
        }
        if frame.text.len().saturating_add(text.len()) <= self.limits.text {
            frame.text.push_str(text);
            return;
        }
        frame.text = String::new();
        frame.capped = true;
        frame.unknown_text = true;
        let what = format!("The value of the element '{}'", frame.shown);
        let why = format!("it is longer than the {} MiB of one element that are kept while the document is read in pieces", self.limits.text >> 20);
        self.note(Code::CvcNotChecked, range, &[&what, &why], None);
    }

    /// A reference to an entity in the open element: what it stands for is not known here.
    pub fn unknown_text(&mut self) {
        if let Some(frame) = self.stack.last_mut() {
            frame.unknown_text = true;
        }
    }

    /// The end of the open element; `close` is where its end tag is, and `ns` the declarations in scope at it.
    pub fn end_element(&mut self, close: Range<usize>, ns: &dyn NamespaceContext) {
        self.identity_node_end(ns);
        let Some(frame) = self.stack.pop() else { return };
        let typed = self.content_end(&frame, &close, ns);
        self.element_end(&frame, typed);
        self.identity_context_end(frame);
    }

    /// What the content of the element that ends has to be; the typed value of the element (XDM, for XSD 1.1 assertions).
    fn content_end(&mut self, frame: &Frame<'s>, close: &Range<usize>, ns: &dyn NamespaceContext) -> Typed {
        match &frame.content {
            Content::Skip | Content::Lax => Typed::Untyped,
            Content::Empty => Typed::Atomics(Vec::new()),
            Content::Simple(ty) => {
                if frame.unknown_text || frame.reported {
                    return Typed::Untyped;
                }
                // Element Locally Valid (Element) 5.1: an empty element takes the value of the declaration, which has to be valid for
                // the type the instance names. (For the declared type the schema was checked; a QName's prefix is the schema's.)
                if frame.retyped
                    && frame.text.is_empty()
                    && let Some(c) = frame.constraint
                    && !matches!(c.value, Value::QName(_) | Value::Notation(_))
                    && let Err(violation) = ty.validate_with(&c.lexical, ns, self.xpath.map(|x| x as &dyn xmlcraft_datatypes::AssertionHost))
                {
                    let what = format!("the value '{}' the element '{}' takes", c.lexical, frame.shown);
                    let declared = self.of_value(ty, &c.lexical, ns, &violation, of_element(frame.decl));
                    self.report_violation(&what, frame.range.clone(), &violation, declared);
                    return Typed::Untyped;
                }
                match self.simple_content(&frame.shown, &frame.text, ty, frame.decl, frame.constraint, &frame.range, ns) {
                    Some(value) => Typed::Atomics(value),
                    None => Typed::Untyped,
                }
            }
            Content::Elements { model, state, mixed } => {
                if let Some(model) = model
                    && !frame.reported
                    && !model.is_accepting(state)
                {
                    let expected = self.describe_expected(model, state);
                    let declared = self.of_content(frame.type_id, frame.decl);
                    self.report_at(Code::CvcContentIncomplete, close.clone(), &[&frame.shown, &expected], declared);
                }
                // Element Locally Valid (Element) 5.2.2: with a fixed value there are no element children, and the text of mixed
                // content is that value.
                if *mixed
                    && !frame.reported
                    && !frame.unknown_text
                    && let Some(c) = frame.constraint.filter(|c| c.fixed)
                {
                    let what = format!("the element '{}'", frame.shown);
                    let has_children = self.started > frame.ordinal;
                    if has_children || (!frame.text.is_empty() && frame.text != c.lexical) {
                        self.report_at(Code::CvcFixedValue, frame.range.clone(), &[&what, &c.lexical], of_element(frame.decl));
                    }
                }
                if *mixed { Typed::Untyped } else { Typed::Absent }
            }
        }
    }

    fn describe_expected(&self, model: &ContentModel, state: &ModelState) -> String {
        let next = model.expected(state);
        let mandatory: Vec<&_> = next.iter().filter(|n| n.mandatory).collect();
        let list: Vec<&_> = if mandatory.is_empty() { next.iter().collect() } else { mandatory };
        let mut names: Vec<String> = Vec::new();
        for n in list {
            let described = self.describe(n.symbol);
            if !names.contains(&described) {
                names.push(described);
            }
        }
        match names.len() {
            0 => "no more elements are allowed".to_owned(),
            1 => format!("expected '{}'", names.join("")),
            n => {
                let shown: Vec<String> = names.iter().take(LISTED).map(|n| format!("'{n}'")).collect();
                let more = if n > LISTED { format!(" or {} more", n - LISTED) } else { String::new() };
                format!("expected one of {}{more}", shown.join(", "))
            }
        }
    }

    /// The text of an element with a simple type (or simple content); problems are reported at `at`, the name of the element. The
    /// typed value when it is valid.
    #[allow(clippy::too_many_arguments)]
    fn simple_content(
        &mut self,
        shown: &str,
        text: &str,
        ty: &SimpleType,
        decl: Option<&ElementDecl>,
        constraint: Option<&ValueConstraint>,
        at: &Range<usize>,
        ns: &dyn NamespaceContext,
    ) -> Option<Vec<TypedAtomic>> {
        let what = format!("the element '{shown}'");
        // An element with no text takes the default or the fixed value of its declaration, which is an ID if its type says so (XSD 1.1
        // allows a value constraint on an ID).
        if text.is_empty()
            && let Some(c) = constraint
        {
            let atoms = ty.atomize(&c.value, &c.lexical, ns);
            self.content_ids(ty, &c.lexical, &atoms, at, &what, of_element(decl));
            return Some(atoms);
        }
        match ty.validate_with(text, ns, self.xpath.map(|x| x as &dyn xmlcraft_datatypes::AssertionHost)) {
            Err(violation) => {
                let declared = self.of_value(ty, text, ns, &violation, of_element(decl));
                self.report_violation(&what, at.clone(), &violation, declared);
                None
            }
            Ok(value) => {
                if let Some(fixed) = constraint.filter(|c| c.fixed)
                    && !value.equals(&fixed.value)
                {
                    self.report_at(Code::CvcFixedValue, at.clone(), &[&what, &fixed.lexical], of_element(decl));
                }
                let atoms = ty.atomize(&value, text, ns);
                self.content_ids(ty, text, &atoms, at, &what, of_element(decl));
                Some(atoms)
            }
        }
    }

    /// The end of the document: the references to IDs that nobody has.
    pub fn finish(self) -> Vec<Diagnostic> {
        self.finish_linked().0
    }

    /// [`Self::finish`] with, for each problem, where the rule it is about is declared (none when that is not known).
    pub fn finish_linked(self) -> (Vec<Diagnostic>, Vec<Option<Declaration>>) {
        let mut found = self.finish_counted();
        for (diagnostic, declared) in found.notes {
            found.diagnostics.push(diagnostic);
            found.declarations.push(declared);
        }
        (found.diagnostics, found.declarations)
    }

    /// [`Self::finish_linked`] with the problems counted, and the notes of what was not checked apart.
    pub fn finish_counted(mut self) -> XsdFound {
        type Missing = (String, Range<usize>, Option<Declaration>);
        let missing: Vec<Missing> = if self.schema.version == XsdVersion::V1_1 {
            // Validation Root Valid (ID/IDREF), §3.3.4.5: no ID or IDREF value is bound to no element.
            let bound = |id: &str| self.bindings.get(id).is_some_and(|b| b.element.is_some());
            let mut missing: Vec<Missing> = self.idrefs.iter().filter(|(id, ..)| !bound(id)).cloned().collect();
            let mut rootless: Vec<Missing> =
                self.bindings.iter().filter(|(_, b)| b.element.is_none()).map(|(id, b)| (id.clone(), b.range.clone(), b.declared.clone())).collect();
            // The map's order changes from run to run; the IDs of one list share their range.
            rootless.sort_by(|a, b| a.0.cmp(&b.0));
            missing.extend(rootless);
            missing.sort_by_key(|(_, range, _)| (range.start, range.end));
            missing
        } else {
            self.idrefs.iter().filter(|(id, ..)| !self.ids.contains_key(id)).cloned().collect()
        };
        // With IDs that were not kept, a reference that finds none may well find one of them.
        let known = !self.ids_partial;
        for (id, range, declared) in missing.into_iter().filter(|_| known) {
            self.report_at(Code::CvcIdrefNotFound, range, &[&id], declared);
        }
        if self.diagnostics.len() > self.limits.problems {
            self.keep_the_first();
        }
        XsdFound { diagnostics: self.diagnostics, declarations: self.declarations, notes: self.notes, problems: self.problems, errors: self.errors }
    }
}
