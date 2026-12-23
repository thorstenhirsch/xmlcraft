//! Identity constraints during validation: `unique`, `key` and `keyref` (XML Schema Part 1, 3.11.4). An element that declares a
//! constraint is its context. While the document is read, the nodes its selector reaches become *rows*, and the nodes the fields
//! reach below a row become the values of the row; when the context element ends, the rows are checked against each other (and a
//! keyref against the keys its context and the elements below it have made).

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;

use xmlcraft_datatypes::{NamespaceContext, Value, XsdVersion};
use xmlcraft_syntax::Code;
use xmlcraft_xsd::model::{IdentityKind, QName};
use xmlcraft_xsd::schema::{ConstraintId, IdentityConstraint, ValueConstraint};

use crate::findings::ENTRY_BYTES;
use crate::xsd_validator::{Content, Frame, XsdAttribute, XsdValidator};

/// A constraint of the element being read, with the nodes its selector reached. A row that is complete is settled at once (in the
/// order the nodes started, a row waiting for those that started before it), so what is kept of a document is its keys, not its rows.
pub(crate) struct Run {
    constraint: ConstraintId,
    /// The rows not yet settled, in the order their nodes started.
    rows: VecDeque<Row>,
    /// How many rows have been settled: the number of the first of `rows`.
    settled: usize,
    /// Key and unique: the tuples of the rows so far, and the problems of the rows, in their order.
    seen: HashSet<String>,
    problems: Vec<Problem>,
    /// Keyref: what waits for the keys of the context to be all known, in the order of the rows.
    waiting: Vec<Waiting>,
}

impl Run {
    fn new(constraint: ConstraintId) -> Self {
        Self { constraint, rows: VecDeque::new(), settled: 0, seen: HashSet::new(), problems: Vec::new(), waiting: Vec::new() }
    }

    fn row_mut(&mut self, row: usize) -> Option<&mut Row> {
        self.rows.get_mut(row.checked_sub(self.settled)?)
    }

    fn row(&self, row: usize) -> Option<&Row> {
        self.rows.get(row.checked_sub(self.settled)?)
    }
}

enum Waiting {
    /// A field of the row selected more than one node.
    Multiple(Range<usize>),
    /// A tuple that no key known so far has.
    Reference { range: Range<usize>, key: String, shown: String },
}

/// A node the selector reached, and the values its fields found.
struct Row {
    /// How deep the node is (the index of its frame).
    depth: usize,
    /// Where its name is written, for the problems found in the row.
    range: Range<usize>,
    fields: Vec<Field>,
    /// The node has ended.
    done: bool,
    /// A value was too long to be kept, so the row is not judged.
    unknown: bool,
}

impl Row {
    /// What the row costs in the tables, about.
    fn bytes(&self) -> usize {
        self.fields.iter().fold(ENTRY_BYTES, |n, f| n.saturating_add(ENTRY_BYTES + f.value.as_ref().map_or(0, |(k, s)| k.len() + s.len())))
    }
}

#[derive(Clone, Default)]
struct Field {
    /// How many nodes the field selected.
    count: usize,
    /// The value of the one node: the key that equality is looked up by, and its canonical form for messages.
    value: Option<(String, String)>,
}

/// A row of a run of a frame: (the index of the frame, the run, the number of the row).
pub(crate) type RowRef = (usize, usize, usize);

/// What a field found in an element.
enum Found {
    Value(String, String),
    /// No value: nilled, not valid, or not assessed.
    Absent,
    /// A value too long to be kept: the row cannot be judged.
    Unknown,
    /// The element has a complex type, and a field needs a simple value.
    NotSimple,
}

/// The primitive type of a value, so that `1` as a string and `1` as a number are not equal.
fn class(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "string",
        Value::AnyUri(_) => "anyURI",
        Value::Boolean(_) => "boolean",
        Value::Decimal(_) => "decimal",
        Value::Float(_) => "float",
        Value::Double(_) => "double",
        Value::Duration(_) => "duration",
        Value::Temporal(_) => "temporal",
        Value::HexBinary(_) => "hexBinary",
        Value::Base64Binary(_) => "base64Binary",
        Value::QName(_) => "QName",
        Value::Notation(_) => "NOTATION",
        Value::List(_) => "list",
    }
}

/// The key a value is compared by, and its canonical form. In XSD 1.1 a list of one item is the same as that item (Structures §3.11.4,
/// after clause 4.3); in XSD 1.0 a list and an atomic value are never equal.
fn key_of(value: &Value, version: XsdVersion) -> (String, String) {
    if version == XsdVersion::V1_1
        && let Value::List(items) = value
        && let [item] = items.as_slice()
    {
        return key_of(item, version);
    }
    (format!("{}|{}", class(value), value.canonical()), value.canonical())
}

impl<'s> XsdValidator<'s> {
    /// The element just opened may declare constraints (it is their context), be reached by the selectors of the constraints of the
    /// elements it is in, and be reached by the fields of the rows they made.
    pub(crate) fn identity_start(&mut self, range: &Range<usize>, attributes: &[XsdAttribute<'_>], ns: &dyn NamespaceContext) {
        let schema = self.schema;
        let Some(top) = self.stack.len().checked_sub(1) else { return };
        if let Some(frame) = self.stack.get_mut(top) {
            for &id in frame.constraints {
                if schema.constraints.get(id.0).is_some_and(|c| c.paths.is_some()) {
                    frame.runs.push(Run::new(id));
                }
            }
        }
        // The selectors of the constraints of this element and of those it is in.
        let mut selected: Vec<(usize, usize)> = Vec::new();
        for index in 0..=top {
            let Some(frame) = self.stack.get(index) else { continue };
            if frame.runs.is_empty() {
                continue;
            }
            let chain = self.chain(index + 1, top);
            for (r, run) in frame.runs.iter().enumerate() {
                let Some(paths) = schema.constraints.get(run.constraint.0).and_then(|c| c.paths.as_ref()) else { continue };
                if paths.selector.alternatives.iter().any(|a| a.matches_elements(&chain)) {
                    selected.push((index, r));
                }
            }
        }
        for (index, r) in selected {
            let Some(constraint) = self.stack.get(index).and_then(|f| f.runs.get(r)).map(|run| run.constraint) else { continue };
            let fields = schema.constraints.get(constraint.0).and_then(|c| c.paths.as_ref()).map_or(0, |p| p.fields.len());
            let row = Row { depth: top, range: range.clone(), fields: vec![Field::default(); fields], done: false, unknown: false };
            if !self.keep(row.bytes(), range) {
                self.partial.insert(constraint);
                continue;
            }
            let Some(run) = self.stack.get_mut(index).and_then(|f| f.runs.get_mut(r)) else { continue };
            run.rows.push_back(row);
            self.open_rows.push((index, r, run.settled + run.rows.len() - 1));
        }
        // The fields of the rows that are open: this element may be a value of one, or have an attribute that is.
        let open: Vec<RowRef> = self.open_rows.clone();
        for row_ref in open {
            self.fields_at(row_ref, top, attributes, ns);
        }
    }

    /// The names of the elements from the frame `from` to the frame `to`.
    fn chain(&self, from: usize, to: usize) -> Vec<&QName> {
        (from..=to).filter_map(|i| self.stack.get(i)).map(|f| &f.name).collect()
    }

    fn fields_at(&mut self, row_ref: RowRef, top: usize, attributes: &[XsdAttribute<'_>], ns: &dyn NamespaceContext) {
        let schema = self.schema;
        let (frame_index, run_index, row_index) = row_ref;
        let Some(row_depth) = self.stack.get(frame_index).and_then(|f| f.runs.get(run_index)).and_then(|r| r.row(row_index)).map(|r| r.depth) else {
            return;
        };
        let Some(constraint) = self.stack.get(frame_index).and_then(|f| f.runs.get(run_index)).and_then(|r| schema.constraints.get(r.constraint.0))
        else {
            return;
        };
        let Some(paths) = constraint.paths.as_ref() else { return };
        let chain = self.chain(row_depth + 1, top);
        let defaulted = self.defaulted_attributes(top, attributes);
        // What this node gives each field: whether it is a value of it, and which attributes are.
        let mut element_fields: Vec<usize> = Vec::new();
        let mut attribute_hits: Vec<(usize, usize)> = Vec::new();
        let mut default_hits: Vec<(usize, usize)> = Vec::new();
        for (f, field) in paths.fields.iter().enumerate() {
            let here = field.alternatives.iter().filter(|a| a.matches_elements(&chain));
            let mut as_element = false;
            let mut hit_attributes: HashSet<usize> = HashSet::new();
            let mut hit_defaults: HashSet<usize> = HashSet::new();
            for alternative in here {
                match &alternative.attribute {
                    None => as_element = true,
                    Some(test) => {
                        for (a, attribute) in attributes.iter().enumerate() {
                            if test.matches(&attribute.name) {
                                hit_attributes.insert(a);
                            }
                        }
                        for (d, (name, _)) in defaulted.iter().enumerate() {
                            if test.matches(name) {
                                hit_defaults.insert(d);
                            }
                        }
                    }
                }
            }
            if as_element {
                element_fields.push(f);
            }
            attribute_hits.extend(hit_attributes.into_iter().map(|a| (f, a)));
            default_hits.extend(hit_defaults.into_iter().map(|d| (f, d)));
        }
        attribute_hits.sort_unstable();
        default_hits.sort_unstable();
        // The values of the attributes.
        let mut values: Vec<(usize, Option<(String, String)>)> = Vec::new();
        for &(f, a) in &attribute_hits {
            let Some(attribute) = attributes.get(a) else { continue };
            values.push((f, self.attribute_key(top, attribute, ns)));
        }
        for &(f, d) in &default_hits {
            let Some((_, constraint)) = defaulted.get(d) else { continue };
            values.push((f, Some(key_of(&constraint.value, schema.version))));
        }
        let Some(row) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)).and_then(|r| r.row_mut(row_index)) else {
            return;
        };
        for (f, value) in values {
            if let Some(field) = row.fields.get_mut(f) {
                field.count += 1;
                if field.count == 1 {
                    field.value = value;
                }
            }
        }
        for &f in &element_fields {
            if let Some(field) = row.fields.get_mut(f) {
                field.count += 1;
            }
        }
        if let Some(frame) = self.stack.get_mut(top) {
            frame.targets.extend(element_fields.into_iter().map(|f| (row_ref, f)));
        }
    }

    /// The attributes the element does not have that take a default or fixed value: they are there for the fields as well.
    fn defaulted_attributes(&self, top: usize, written: &[XsdAttribute<'_>]) -> Vec<(&'s QName, &'s ValueConstraint)> {
        let schema = self.schema;
        let Some((uses, _)) = self.stack.get(top).and_then(|f| f.uses) else { return Vec::new() };
        uses.iter()
            .filter_map(|u| {
                let decl = schema.attribute(u.attribute)?;
                let constraint = u.value_constraint.as_ref().or(decl.value_constraint.as_ref())?;
                (!written.iter().any(|a| a.name == decl.name)).then_some((&decl.name, constraint))
            })
            .collect()
    }

    /// The value an attribute gives a field, by its declared type; an attribute that is not declared has a string.
    fn attribute_key(&self, top: usize, attribute: &XsdAttribute<'_>, ns: &dyn NamespaceContext) -> Option<(String, String)> {
        let schema = self.schema;
        let frame = self.stack.get(top)?;
        let declared = frame.uses.and_then(|(uses, wildcard)| {
            let used = uses.iter().find_map(|u| schema.attribute(u.attribute).filter(|d| d.name == attribute.name));
            used.or_else(|| {
                let allowed: bool = wildcard.is_some_and(|w| schema.attribute_wildcard_allows(w, &attribute.name));
                if allowed { schema.attribute_by_name(&attribute.name).and_then(|id| schema.attribute(id)) } else { None }
            })
        });
        match declared {
            Some(decl) => decl.type_.validate(attribute.value, ns).ok().map(|v| key_of(&v, schema.version)),
            None => Some(key_of(&Value::String(attribute.value.to_owned()), schema.version)),
        }
    }

    /// What the open element gives a field that selected it.
    fn found(&self, frame: &Frame<'s>, ns: &dyn NamespaceContext) -> Found {
        match &frame.content {
            _ if frame.nil => Found::Absent,
            _ if frame.capped => Found::Unknown,
            Content::Simple(ty) => {
                if frame.unknown_text || frame.reported {
                    return Found::Absent;
                }
                if frame.text.is_empty()
                    && let Some(c) = frame.constraint
                {
                    let (key, shown) = key_of(&c.value, self.schema.version);
                    return Found::Value(key, shown);
                }
                match ty.validate(&frame.text, ns) {
                    Ok(value) => {
                        let (key, shown) = key_of(&value, self.schema.version);
                        Found::Value(key, shown)
                    }
                    Err(_) => Found::Absent,
                }
            }
            Content::Empty | Content::Elements { .. } => Found::NotSimple,
            Content::Skip | Content::Lax => Found::Absent,
        }
    }

    /// The open element ends: it gives the fields that selected it their value, and the rows that are about it are complete.
    pub(crate) fn identity_node_end(&mut self, ns: &dyn NamespaceContext) {
        let Some(top) = self.stack.len().checked_sub(1) else { return };
        let Some(frame) = self.stack.get(top) else { return };
        if !frame.targets.is_empty() {
            let found = self.found(frame, ns);
            let targets = frame.targets.clone();
            let shown = frame.shown.clone();
            let range = frame.range.clone();
            for ((frame_index, run_index, row_index), f) in targets {
                let Some(run) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)) else { continue };
                let constraint = run.constraint;
                let Some(row) = run.row_mut(row_index) else { continue };
                if matches!(found, Found::Unknown) {
                    row.unknown = true;
                    self.partial.insert(constraint);
                    continue;
                }
                let Some(field) = row.fields.get_mut(f) else { continue };
                match &found {
                    Found::Value(key, display) => {
                        if field.count == 1 {
                            field.value = Some((key.clone(), display.clone()));
                        }
                    }
                    Found::Absent | Found::Unknown => {}
                    Found::NotSimple => {
                        let name = self.schema.constraints.get(constraint.0).map(|c| c.name.to_string()).unwrap_or_default();
                        let declared = self.of_constraint(constraint);
                        self.report_at(Code::CvcFieldNotSimple, range.clone(), &[&name, &shown], declared);
                    }
                }
            }
        }
        // The rows about this node are complete.
        while let Some(&(frame_index, run_index, row_index)) = self.open_rows.last() {
            let Some(row) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)).and_then(|r| r.row_mut(row_index)) else {
                self.open_rows.pop();
                continue;
            };
            if row.depth != top {
                break;
            }
            row.done = true;
            self.open_rows.pop();
            self.settle(frame_index, run_index);
        }
    }

    /// Settle the rows of a run that are complete, from the first: each is checked and its keys kept, then it is dropped.
    fn settle(&mut self, frame_index: usize, run_index: usize) {
        loop {
            let Some(run) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)) else { return };
            if !run.rows.front().is_some_and(|r| r.done) {
                return;
            }
            let Some(row) = run.rows.pop_front() else { return };
            run.settled += 1;
            self.release(row.bytes());
            if !row.unknown {
                self.settle_row(frame_index, run_index, row);
            }
        }
    }

    fn settle_row(&mut self, frame_index: usize, run_index: usize, row: Row) {
        let schema = self.schema;
        let Some(id) = self.stack.get(frame_index).and_then(|f| f.runs.get(run_index)).map(|r| r.constraint) else { return };
        let Some(constraint) = schema.constraints.get(id.0) else { return };
        if constraint.kind == IdentityKind::Keyref {
            if row.fields.iter().any(|f| f.count > 1) {
                if let Some(run) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)) {
                    run.waiting.push(Waiting::Multiple(row.range));
                }
                return;
            }
            let Some((key, shown)) = row_tuple(&row) else { return };
            // Keys only come to be known: one that is known now need not be looked for again.
            let known = self.stack.get(frame_index).is_some_and(|frame| {
                constraint.refer.is_some_and(|refer| {
                    frame.tables.get(&refer).is_some_and(|t| t.contains(&key))
                        || frame.runs.iter().any(|r| r.constraint == refer && r.seen.contains(&key))
                })
            });
            if known {
                return;
            }
            if !self.keep(ENTRY_BYTES + key.len() + shown.len(), &row.range) {
                return;
            }
            if let Some(run) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)) {
                run.waiting.push(Waiting::Reference { range: row.range, key, shown });
            }
            return;
        }
        let mut problems: Vec<Problem> = Vec::new();
        check_row(constraint, id, &row, &mut problems);
        match row_tuple(&row) {
            Some((key, shown)) => {
                let seen = self.stack.get(frame_index).and_then(|f| f.runs.get(run_index)).is_some_and(|r| r.seen.contains(&key));
                if seen {
                    problems.push((Code::CvcKeyDuplicate, row.range.clone(), vec![constraint.name.to_string(), shown], id));
                } else if self.keep(ENTRY_BYTES + key.len(), &row.range) {
                    if let Some(run) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)) {
                        run.seen.insert(key);
                    }
                } else {
                    self.partial.insert(id);
                }
            }
            None if constraint.kind == IdentityKind::Key && row.fields.iter().all(|f| f.count <= 1) => {
                let missing = row.fields.iter().position(|f| f.value.is_none()).map_or(1, |i| i + 1);
                problems.push((
                    Code::CvcKeyMissing,
                    row.range.clone(),
                    vec![constraint.name.to_string(), format!("a value for its field {missing}")],
                    id,
                ));
            }
            None => {}
        }
        let limit = self.limits.problems;
        let Some(run) = self.stack.get_mut(frame_index).and_then(|f| f.runs.get_mut(run_index)) else { return };
        // The rows come in the order of the text: past the most problems listed, the later ones are only counted.
        let room = limit.saturating_sub(run.problems.len());
        let dropped = problems.len().saturating_sub(room);
        run.problems.extend(problems.into_iter().take(room));
        self.left_out(dropped);
    }

    /// An element that declared constraints ends: what its rows found is said, the keyrefs are looked up, and the keys it made are
    /// known to the elements above.
    pub(crate) fn identity_context_end(&mut self, mut frame: Frame<'s>) {
        let schema = self.schema;
        let mut problems: Vec<Problem> = Vec::new();
        for run in &mut frame.runs {
            let Some(constraint) = schema.constraints.get(run.constraint.0) else { continue };
            if constraint.kind == IdentityKind::Keyref {
                continue;
            }
            problems.append(&mut run.problems);
            let seen = std::mem::take(&mut run.seen);
            if self.referred.contains(&run.constraint) {
                frame.tables.entry(run.constraint).or_default().extend(seen);
            } else {
                self.release(seen.iter().map(|k| ENTRY_BYTES + k.len()).sum());
            }
        }
        for run in &mut frame.runs {
            let Some(constraint) = schema.constraints.get(run.constraint.0) else { continue };
            if constraint.kind != IdentityKind::Keyref {
                continue;
            }
            let table = constraint.refer.and_then(|refer| frame.tables.get(&refer));
            // A key that was not kept may be the one looked for.
            let partial = constraint.refer.is_some_and(|refer| self.partial.contains(&refer));
            let mut released = 0usize;
            for waiting in run.waiting.drain(..) {
                match waiting {
                    Waiting::Multiple(range) => {
                        problems.push((
                            Code::CvcFieldMultiple,
                            range,
                            vec![constraint.name.to_string(), "more than one node".to_owned()],
                            run.constraint,
                        ));
                    }
                    Waiting::Reference { range, key, shown } => {
                        released += ENTRY_BYTES + key.len() + shown.len();
                        if !partial && !table.is_some_and(|t| t.contains(&key)) {
                            problems.push((Code::CvcKeyrefNoKey, range, vec![constraint.name.to_string(), shown], run.constraint));
                        }
                    }
                }
            }
            self.release(released);
        }
        for (code, range, args, constraint) in problems {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let declared = self.of_constraint(constraint);
            self.report_at(code, range, &args, declared);
        }
        // What the element knows of keys is known to the element it is in.
        let tables: HashMap<ConstraintId, HashSet<String>> = std::mem::take(&mut frame.tables);
        if let Some(parent) = self.stack.last_mut() {
            for (id, keys) in tables {
                parent.tables.entry(id).or_default().extend(keys);
            }
        }
    }
}

/// A problem of a constraint: its code, where it is, what the message says, and the constraint.
pub(crate) type Problem = (Code, Range<usize>, Vec<String>, ConstraintId);

/// A field that selected more than one node is a mistake of the row.
fn check_row(constraint: &IdentityConstraint, id: ConstraintId, row: &Row, problems: &mut Vec<Problem>) {
    if row.fields.iter().any(|f| f.count > 1) {
        problems.push((Code::CvcFieldMultiple, row.range.clone(), vec![constraint.name.to_string(), "more than one node".to_owned()], id));
    }
}

/// The values of the fields of a row as one key and one text, when every field found exactly one value.
fn row_tuple(row: &Row) -> Option<(String, String)> {
    let mut keys = Vec::with_capacity(row.fields.len());
    let mut shown = Vec::with_capacity(row.fields.len());
    for field in &row.fields {
        if field.count != 1 {
            return None;
        }
        let (key, display) = field.value.as_ref()?;
        keys.push(key.as_str());
        shown.push(display.as_str());
    }
    if keys.is_empty() {
        return None;
    }
    Some((keys.join("\u{1}"), shown.join(", ")))
}
