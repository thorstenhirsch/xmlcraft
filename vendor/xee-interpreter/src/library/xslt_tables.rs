// XmlCraft patch: the run-time support of XmlCraft's XSLT compiler for what needs tables: `xsl:key` and `key()`,
// `xsl:for-each-group` with `current-group()` and `current-grouping-key()`, and `xsl:number`. Patterns are the ones the compiler put
// in `Declarations::patterns`; the functions of the stylesheet are those `xmlcraft-xslt-install` was given. Every argument is
// checked: a call with the wrong values is an error, never a panic.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ibig::IBig;
use xee_xpath_macros::xpath_fn;
use xot::{ValueType, Xot};

use crate::atomic::{self, MapKey};
use crate::error;
use crate::function::StaticFunctionDescription;
use crate::interpreter::Interpreter;
use crate::library::format_picture::format_integer_with;
use crate::library::xslt_runtime::{compiled, number_of, raise, strings};
use crate::sequence;
use crate::wrap_xpath_fn;

/// The most groupings inside one another.
const MAX_GROUPINGS: usize = 100_000;
/// The most (value, node) pairs one key's index holds.
const MAX_KEY_ENTRIES: usize = 8_000_000;

/// The tables of one run.
#[derive(Default)]
pub(crate) struct Tables {
    keys: Vec<KeyDecl>,
    /// (prefix, namespace) of the stylesheet, for a key name with a prefix.
    namespaces: Vec<(String, String)>,
    compat: bool,
    indexes: HashMap<(String, xot::Node), Rc<KeyIndex>>,
    building: HashSet<(String, xot::Node)>,
    groupings: Vec<Grouping>,
    /// For `xsl:number`: the number of each child of a parent among its siblings that match, by (parent, pattern, kind of node).
    siblings: HashMap<(xot::Node, usize, Option<Kind>), Rc<HashMap<xot::Node, usize>>>,
    /// For `xsl:number level="any"`: the number of every node of a tree, by (root, `count`, `from`, kind of node).
    anywhere: HashMap<(xot::Node, usize, usize, Option<Kind>), Rc<HashMap<xot::Node, usize>>>,
}

/// What the default `count` pattern compares: the kind of a node and its name.
type Kind = (ValueType, Option<xot::NameId>);

/// One `xsl:key` declaration.
struct KeyDecl {
    name: String,
    pattern: usize,
    value: usize,
    composite: bool,
}

/// The nodes of one document by the values of one key.
struct KeyIndex {
    /// The nodes with a value, in document order.
    nodes: Vec<xot::Node>,
    /// Value (several for a composite key) to places in `nodes`, ascending.
    by_value: HashMap<Vec<MapKey>, Vec<usize>>,
}

struct Grouping {
    groups: Vec<Group>,
    current: usize,
}

struct Group {
    key: sequence::Sequence,
    items: Vec<sequence::Item>,
}

fn integer(k: &IBig) -> error::Result<usize> {
    usize::try_from(k).map_err(|_| error::Error::XPTY0004)
}

/// The atoms of a value.
fn atoms(xot: &Xot, value: &sequence::Sequence) -> error::Result<Vec<atomic::Atomic>> {
    value.atomized(xot).collect()
}

/// An atom as a key: by its value (as a string in a stylesheet of version 1.0).
fn map_key(atom: atomic::Atomic, compat: bool) -> error::Result<MapKey> {
    if compat {
        MapKey::new(atomic::Atomic::from(atom.string_value()))
    } else {
        MapKey::new(atom)
    }
}

/// The keys under which a value is filed or looked up: one for each atom, or one of all of them (`composite`).
fn map_keys(xot: &Xot, value: &sequence::Sequence, composite: bool, compat: bool) -> error::Result<Vec<Vec<MapKey>>> {
    let atoms = atoms(xot, value)?;
    if composite {
        return Ok(vec![atoms.into_iter().map(|a| map_key(a, compat)).collect::<error::Result<_>>()?]);
    }
    atoms.into_iter().map(|a| Ok(vec![map_key(a, compat)?])).collect()
}

// The `xsl:key` declarations: `$specs` gives name (`{namespace}local` or `local`), pattern number, function number and composite
// (`yes` or `no`) for each; `$namespaces` prefix and namespace pairs.
#[xpath_fn("fn:xmlcraft-xslt-keys($specs as item()*, $namespaces as item()*, $compat as xs:boolean) as item()*")]
fn xmlcraft_xslt_keys(
    interpreter: &mut Interpreter,
    specs: &sequence::Sequence,
    namespaces: &sequence::Sequence,
    compat: bool,
) -> error::Result<sequence::Sequence> {
    let mut keys = Vec::new();
    for chunk in strings(specs)?.chunks(4) {
        let [name, pattern, value, composite] = chunk else { return Err(error::Error::XPTY0004) };
        keys.push(KeyDecl {
            name: name.clone(),
            pattern: pattern.parse().map_err(|_| error::Error::XPTY0004)?,
            value: value.parse().map_err(|_| error::Error::XPTY0004)?,
            composite: composite == "yes",
        });
    }
    let namespaces = strings(namespaces)?.chunks(2).filter_map(|c| Some((c.first()?.clone(), c.get(1)?.clone()))).collect();
    let tables = &mut interpreter.xslt.stage2;
    tables.keys = keys;
    tables.namespaces = namespaces;
    tables.compat = compat;
    Ok(sequence::Sequence::default())
}

/// A key name as written, as the declarations have it.
fn key_name(tables: &Tables, lexical: &str) -> error::Result<String> {
    let lexical = lexical.trim();
    if let Some(rest) = lexical.strip_prefix("Q{") {
        let (namespace, local) = rest.split_once('}').ok_or_else(|| raise("XTDE1260", format!("'{lexical}' is not a key name")))?;
        return Ok(if namespace.is_empty() { local.to_string() } else { format!("{{{namespace}}}{local}") });
    }
    match lexical.split_once(':') {
        None => Ok(lexical.to_string()),
        Some((prefix, local)) => tables
            .namespaces
            .iter()
            .find(|(p, _)| p == prefix)
            .map(|(_, namespace)| format!("{{{namespace}}}{local}"))
            .ok_or_else(|| raise("XTDE1260", format!("the prefix of the key name '{lexical}' is not declared"))),
    }
}

/// The index of the key `name` for the tree of `root`, built on first use.
fn key_index(interpreter: &mut Interpreter, name: &str, root: xot::Node) -> error::Result<Rc<KeyIndex>> {
    let tables = &mut interpreter.xslt.stage2;
    let slot = (name.to_string(), root);
    if let Some(index) = tables.indexes.get(&slot) {
        return Ok(index.clone());
    }
    let declarations: Vec<(usize, usize, bool)> =
        tables.keys.iter().filter(|k| k.name == name).map(|k| (k.pattern, k.value, k.composite)).collect();
    if declarations.is_empty() {
        return Err(raise("XTDE1260", format!("no xsl:key is named {name}")));
    }
    if !tables.building.insert(slot.clone()) {
        return Err(raise("XTDE0640", format!("the key {name} is used to define itself")));
    }
    let built = build_index(interpreter, &declarations, root);
    let tables = &mut interpreter.xslt.stage2;
    tables.building.remove(&slot);
    let index = Rc::new(built?);
    tables.indexes.insert(slot, index.clone());
    Ok(index)
}

fn build_index(interpreter: &mut Interpreter, declarations: &[(usize, usize, bool)], root: xot::Node) -> error::Result<KeyIndex> {
    // Every node of the tree in document order (an element's attributes after it).
    let xot = interpreter.xot();
    let mut all = Vec::new();
    for node in xot.descendants(root) {
        all.push(node);
        if xot.is_element(node) {
            all.extend(xot.attribute_nodes(node));
        }
    }
    let compat = interpreter.xslt.stage2.compat;
    let mut index = KeyIndex { nodes: Vec::new(), by_value: HashMap::new() };
    let mut entries = 0usize;
    for node in all {
        let item = sequence::Item::Node(node);
        let mut place = None;
        for &(pattern, value, composite) in declarations {
            if !interpreter.matches_declared_pattern(pattern, &item) {
                continue;
            }
            let function = compiled(interpreter, value)?;
            let one = atomic::Atomic::from(IBig::from(1));
            let result = interpreter.call_function_with_arguments(&function, &[item.clone().into(), one.clone().into(), one.into()])?;
            for key in map_keys(interpreter.xot(), &result, composite, compat)? {
                let at = *place.get_or_insert_with(|| {
                    index.nodes.push(node);
                    index.nodes.len().saturating_sub(1)
                });
                let places = index.by_value.entry(key).or_default();
                if places.last() != Some(&at) {
                    places.push(at);
                    entries = entries.saturating_add(1);
                    if entries > MAX_KEY_ENTRIES {
                        return Err(raise("XTDE1260", format!("the index of the key holds more than {MAX_KEY_ENTRIES} values")));
                    }
                }
            }
        }
    }
    Ok(index)
}

// `key($name, $value, $top)`: the nodes in the subtree of `$top` filed under `$value`, in document order.
#[xpath_fn("fn:xmlcraft-xslt-key($name as xs:string, $value as item()*, $top as node()) as item()*")]
fn xmlcraft_xslt_key(
    interpreter: &mut Interpreter,
    name: &str,
    value: &sequence::Sequence,
    top: xot::Node,
) -> error::Result<sequence::Sequence> {
    let name = key_name(&interpreter.xslt.stage2, name)?;
    let root = interpreter.xot().root(top);
    let index = key_index(interpreter, &name, root)?;
    let tables = &interpreter.xslt.stage2;
    let composite = tables.keys.iter().any(|k| k.name == name && k.composite);
    let mut places = Vec::new();
    // (Each value once: a value given many times would list its nodes as many times.)
    let mut asked = HashSet::new();
    for key in map_keys(interpreter.xot(), value, composite, tables.compat)? {
        if let Some(found) = index.by_value.get(&key) {
            if asked.insert(key) {
                places.extend_from_slice(found);
            }
        }
    }
    places.sort_unstable();
    places.dedup();
    let xot = interpreter.xot();
    let items: Vec<sequence::Item> = places
        .into_iter()
        .filter_map(|p| index.nodes.get(p).copied())
        .filter(|node| top == root || xot.ancestors(*node).any(|a| a == top))
        .map(sequence::Item::Node)
        .collect();
    Ok(items.into())
}

// ---- grouping ----

/// The rows the compiler builds for grouping by value: `[item, key]`.
fn rows(xot: &Xot, rows: &sequence::Sequence) -> error::Result<Vec<(sequence::Item, Vec<atomic::Atomic>)>> {
    rows.iter()
        .map(|row| {
            let array = row.to_array()?;
            let mut members = array.iter();
            let item = members.next().and_then(|m| m.iter().next()).ok_or(error::Error::XPTY0004)?;
            let key = members.next().ok_or(error::Error::XPTY0004)?;
            Ok((item, atoms(xot, key)?))
        })
        .collect()
}

fn sequence_of(atoms: Vec<atomic::Atomic>) -> sequence::Sequence {
    atoms.into_iter().map(sequence::Item::Atomic).collect::<Vec<_>>().into()
}

fn firsts(groups: &[Group]) -> sequence::Sequence {
    groups.iter().filter_map(|g| g.items.first().cloned()).collect::<Vec<_>>().into()
}

/// Make `groups` the current grouping and give the first item of each.
fn begin(interpreter: &mut Interpreter, groups: Vec<Group>) -> error::Result<sequence::Sequence> {
    let tables = &mut interpreter.xslt.stage2;
    if tables.groupings.len() >= MAX_GROUPINGS {
        return Err(error::Error::StackOverflow);
    }
    let out = firsts(&groups);
    tables.groupings.push(Grouping { groups, current: 0 });
    Ok(out)
}

// `group-by`: each row's item joins the group of each of its key values (of the whole key when `$composite`), groups in the order of
// their first appearance.
#[xpath_fn("fn:xmlcraft-xslt-group-by($rows as item()*, $composite as xs:boolean) as item()*")]
fn xmlcraft_xslt_group_by(interpreter: &mut Interpreter, rows_: &sequence::Sequence, composite: bool) -> error::Result<sequence::Sequence> {
    let mut groups: Vec<Group> = Vec::new();
    let mut found: HashMap<Vec<MapKey>, usize> = HashMap::new();
    for (item, key) in rows(interpreter.xot(), rows_)? {
        let keys: Vec<Vec<atomic::Atomic>> = if composite { vec![key] } else { key.into_iter().map(|a| vec![a]).collect() };
        let mut joined = HashSet::new();
        for key in keys {
            let same: Vec<MapKey> = key.iter().cloned().map(MapKey::new).collect::<error::Result<_>>()?;
            if !joined.insert(same.clone()) {
                continue;
            }
            let at = *found.entry(same).or_insert_with(|| {
                groups.push(Group { key: sequence_of(key), items: Vec::new() });
                groups.len().saturating_sub(1)
            });
            if let Some(group) = groups.get_mut(at) {
                group.items.push(item.clone());
            }
        }
    }
    begin(interpreter, groups)
}

// `group-adjacent`: items next to each other with the same key.
#[xpath_fn("fn:xmlcraft-xslt-group-adjacent($rows as item()*, $composite as xs:boolean) as item()*")]
fn xmlcraft_xslt_group_adjacent(
    interpreter: &mut Interpreter,
    rows_: &sequence::Sequence,
    composite: bool,
) -> error::Result<sequence::Sequence> {
    let mut groups: Vec<Group> = Vec::new();
    let mut last: Option<Vec<MapKey>> = None;
    for (item, key) in rows(interpreter.xot(), rows_)? {
        if !composite && key.len() != 1 {
            return Err(raise("XTTE1100", "the group-adjacent key of an item is not one value".to_string()));
        }
        let same: Vec<MapKey> = key.iter().cloned().map(MapKey::new).collect::<error::Result<_>>()?;
        match groups.last_mut() {
            Some(group) if last.as_ref() == Some(&same) => group.items.push(item),
            _ => groups.push(Group { key: sequence_of(key), items: vec![item] }),
        }
        last = Some(same);
    }
    begin(interpreter, groups)
}

// `group-starting-with` (a new group at each item matching pattern `$pattern`) and `group-ending-with` (`$ending`: a group ends
// after each item matching).
#[xpath_fn("fn:xmlcraft-xslt-group-pattern($items as item()*, $pattern as xs:integer, $ending as xs:boolean) as item()*")]
fn xmlcraft_xslt_group_pattern(
    interpreter: &mut Interpreter,
    items: &sequence::Sequence,
    pattern: IBig,
    ending: bool,
) -> error::Result<sequence::Sequence> {
    let pattern = integer(&pattern)?;
    let items: Vec<sequence::Item> = items.iter().collect();
    let mut groups: Vec<Group> = Vec::new();
    let mut ended = true;
    for item in items {
        let matches = interpreter.matches_declared_pattern(pattern, &item);
        let new = if ending { ended } else { matches || groups.is_empty() };
        ended = matches;
        match groups.last_mut() {
            Some(group) if !new => group.items.push(item),
            _ => groups.push(Group { key: sequence::Sequence::default(), items: vec![item] }),
        }
    }
    begin(interpreter, groups)
}

// The groups in the order of their sorted numbers (`$order`, from 1); their first items.
#[xpath_fn("fn:xmlcraft-xslt-group-order($order as item()*) as item()*")]
fn xmlcraft_xslt_group_order(interpreter: &mut Interpreter, order: &sequence::Sequence) -> error::Result<sequence::Sequence> {
    let order = atoms(interpreter.xot(), order)?;
    let grouping = interpreter.xslt.stage2.groupings.last_mut().ok_or(error::Error::XPTY0004)?;
    let mut old: Vec<Option<Group>> = std::mem::take(&mut grouping.groups).into_iter().map(Some).collect();
    for number in order {
        let at: usize = number.string_value().parse().map_err(|_| error::Error::XPTY0004)?;
        let group = old.get_mut(at.checked_sub(1).ok_or(error::Error::XPTY0004)?).and_then(Option::take);
        grouping.groups.push(group.ok_or(error::Error::XPTY0004)?);
    }
    Ok(firsts(&grouping.groups))
}

// The group number `$position` (from 1) is the current one.
#[xpath_fn("fn:xmlcraft-xslt-group-enter($position as xs:integer) as item()*")]
fn xmlcraft_xslt_group_enter(interpreter: &mut Interpreter, position: IBig) -> error::Result<sequence::Sequence> {
    let position = integer(&position)?;
    let grouping = interpreter.xslt.stage2.groupings.last_mut().ok_or(error::Error::XPTY0004)?;
    grouping.current = position.checked_sub(1).ok_or(error::Error::XPTY0004)?;
    Ok(sequence::Sequence::default())
}

// The grouping is done.
#[xpath_fn("fn:xmlcraft-xslt-group-end() as item()*")]
fn xmlcraft_xslt_group_end(interpreter: &mut Interpreter) -> error::Result<sequence::Sequence> {
    interpreter.xslt.stage2.groupings.pop();
    Ok(sequence::Sequence::default())
}

fn current_of<'t>(interpreter: &'t Interpreter<'_>) -> Option<&'t Group> {
    let grouping = interpreter.xslt.stage2.groupings.last()?;
    grouping.groups.get(grouping.current)
}

#[xpath_fn("fn:xmlcraft-xslt-current-group() as item()*")]
fn xmlcraft_xslt_current_group(interpreter: &mut Interpreter) -> sequence::Sequence {
    current_of(interpreter).map(|g| g.items.clone().into()).unwrap_or_default()
}

#[xpath_fn("fn:xmlcraft-xslt-current-grouping-key() as item()*")]
fn xmlcraft_xslt_current_grouping_key(interpreter: &mut Interpreter) -> sequence::Sequence {
    current_of(interpreter).map(|g| g.key.clone()).unwrap_or_default()
}

// ---- xsl:number ----

fn kind(xot: &Xot, node: xot::Node) -> Kind {
    (xot.value_type(node), xot.node_name(node))
}

/// Whether `node` is counted: by the pattern, or (none) being of the kind and name of the node numbered.
fn counted(interpreter: &mut Interpreter, node: xot::Node, pattern: Option<usize>, like: Kind) -> bool {
    match pattern {
        Some(k) => interpreter.matches_declared_pattern(k, &sequence::Item::Node(node)),
        None => kind(interpreter.xot(), node) == like,
    }
}

fn matched(interpreter: &mut Interpreter, node: xot::Node, pattern: Option<usize>) -> bool {
    pattern.is_some_and(|k| interpreter.matches_declared_pattern(k, &sequence::Item::Node(node)))
}

/// One more than the number of counted siblings before `node` (those of all the children of its parent are found once).
fn sibling_number(interpreter: &mut Interpreter, node: xot::Node, count: Option<usize>, like: Kind) -> usize {
    let xot = interpreter.xot();
    let Some(parent) = xot.parent(node).filter(|_| !xot.is_attribute_node(node)) else { return 1 };
    let slot = (parent, count.unwrap_or(usize::MAX), count.is_none().then_some(like));
    if let Some(numbers) = interpreter.xslt.stage2.siblings.get(&slot) {
        return numbers.get(&node).copied().unwrap_or(1);
    }
    let children: Vec<xot::Node> = interpreter.xot().children(parent).collect();
    let mut numbers = HashMap::new();
    let mut before = 0usize;
    for child in children {
        numbers.insert(child, before.saturating_add(1));
        if counted(interpreter, child, count, like) {
            before = before.saturating_add(1);
        }
    }
    let numbers = Rc::new(numbers);
    let out = numbers.get(&node).copied().unwrap_or(1);
    interpreter.xslt.stage2.siblings.insert(slot, numbers);
    out
}

/// The `level="any"` number of `node`: the counted nodes at or before it in document order, from the last one matching `from`
/// (that one included). The numbers of the whole tree are found in one pass, the first time.
fn number_anywhere(interpreter: &mut Interpreter, node: xot::Node, count: Option<usize>, from: Option<usize>, like: Kind) -> usize {
    let root = interpreter.xot().root(node);
    let slot = (root, count.unwrap_or(usize::MAX), from.unwrap_or(usize::MAX), count.is_none().then_some(like));
    if let Some(numbers) = interpreter.xslt.stage2.anywhere.get(&slot) {
        return numbers.get(&node).copied().unwrap_or(0);
    }
    let all: Vec<xot::Node> = interpreter.xot().descendants(root).collect();
    let mut numbers = HashMap::new();
    let mut running = 0usize;
    for n in all {
        if matched(interpreter, n, from) {
            running = 0;
        }
        if counted(interpreter, n, count, like) {
            running = running.saturating_add(1);
        }
        numbers.insert(n, running);
        // An element's attributes are numbered from it; they are not before anything.
        let attributes: Vec<xot::Node> =
            if interpreter.xot().is_element(n) { interpreter.xot().attribute_nodes(n).collect() } else { Vec::new() };
        for attribute in attributes {
            let before = if matched(interpreter, attribute, from) { 0 } else { running };
            let own = usize::from(counted(interpreter, attribute, count, like));
            numbers.insert(attribute, before.saturating_add(own));
        }
    }
    let numbers = Rc::new(numbers);
    let out = numbers.get(&node).copied().unwrap_or(0);
    interpreter.xslt.stage2.anywhere.insert(slot, numbers);
    out
}

// The numbers of `$node` (XSLT 3.0 §12): `$level` is single, multiple or any; `$count` and `$from` are pattern numbers (below zero:
// not given).
#[xpath_fn(
    "fn:xmlcraft-xslt-number-of($node as node(), $level as xs:string, $count as xs:integer, $from as xs:integer) as item()*"
)]
fn xmlcraft_xslt_number_of(
    interpreter: &mut Interpreter,
    node: xot::Node,
    level: &str,
    count: IBig,
    from: IBig,
) -> error::Result<sequence::Sequence> {
    let count = usize::try_from(&count).ok();
    let from = usize::try_from(&from).ok();
    let like = kind(interpreter.xot(), node);
    let mut numbers: Vec<usize> = Vec::new();
    match level {
        "any" => {
            let total = number_anywhere(interpreter, node, count, from, like);
            if total > 0 {
                numbers.push(total);
            }
        }
        _ => {
            let multiple = level == "multiple";
            let chain: Vec<xot::Node> = interpreter.xot().ancestors(node).collect();
            for n in chain {
                if counted(interpreter, n, count, like) {
                    numbers.push(sibling_number(interpreter, n, count, like));
                    if !multiple {
                        break;
                    }
                }
                // Nothing above the nearest node matching `from` is counted (that node itself is).
                if matched(interpreter, n, from) {
                    break;
                }
            }
            numbers.reverse();
        }
    }
    Ok(numbers.into_iter().map(|n| sequence::Item::Atomic(IBig::from(n).into())).collect::<Vec<_>>().into())
}

// The numbers of `xsl:number value="…"`: each rounded to an integer that is not negative (XTDE0980; a stylesheet of version 1.0
// writes NaN instead).
#[xpath_fn("fn:xmlcraft-xslt-number-values($value as item()*, $compat as xs:boolean) as item()*")]
fn xmlcraft_xslt_number_values(
    interpreter: &mut Interpreter,
    value: &sequence::Sequence,
    compat: bool,
) -> error::Result<sequence::Sequence> {
    let mut atoms = atoms(interpreter.xot(), value)?;
    if compat {
        atoms.truncate(1);
    }
    let mut out = Vec::new();
    for atom in atoms {
        let number = number_of(&atom);
        let rounded = (number + 0.5).floor();
        // (Beyond 2^53 a double is not the integer written; an exact integer keeps its digits.)
        let exact: Option<IBig> = atom.string_value().trim().parse().ok();
        let integer = match exact {
            Some(i) if i >= IBig::from(0) => i,
            _ if rounded.is_finite() && rounded >= 0.0 && rounded <= 9_007_199_254_740_992.0 => IBig::from(rounded as u64),
            _ if compat => return Ok(sequence::Item::Atomic(atomic::Atomic::from("NaN".to_string())).into()),
            _ => return Err(raise("XTDE0980", format!("xsl:number cannot number {}", atom.string_value()))),
        };
        out.push(sequence::Item::Atomic(integer.into()));
    }
    Ok(out.into())
}

/// The parts of a format string (XSLT 3.0 §12.4): what is before the first token, each token with what separates it from the one
/// before, and what is after the last.
fn format_tokens(format: &str) -> (String, Vec<(String, String)>, String) {
    let mut runs: Vec<(bool, String)> = Vec::new();
    for c in format.chars() {
        let token = c.is_alphanumeric();
        match runs.last_mut() {
            Some((kind, run)) if *kind == token => run.push(c),
            _ => runs.push((token, c.to_string())),
        }
    }
    if !runs.iter().any(|(token, _)| *token) {
        // Punctuation only: it is both before and after the number.
        return (format.to_string(), Vec::new(), format.to_string());
    }
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut tokens = Vec::new();
    let mut separator = String::new();
    for (token, run) in runs {
        if token {
            tokens.push((std::mem::take(&mut separator), run));
        } else if tokens.is_empty() {
            prefix = run;
        } else {
            separator = run;
        }
    }
    suffix.push_str(&separator);
    (prefix, tokens, suffix)
}

/// Digits in groups of `size` from the right.
fn grouped(digits: &str, separator: &str, size: usize) -> String {
    let count = digits.chars().count();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && count.saturating_sub(i) % size == 0 {
            out.push_str(separator);
        }
        out.push(c);
    }
    out
}

// The numbers written as the format string asks, with the grouping of digits and the ordinal form; `$start-at` shifts them
// (XSLT 3.0 §12.3).
#[xpath_fn(
    "fn:xmlcraft-xslt-number-format($numbers as item()*, $format as xs:string, $separator as xs:string, $size as xs:string, $ordinal as xs:string, $start as xs:string) as xs:string"
)]
fn xmlcraft_xslt_number_format(
    interpreter: &mut Interpreter,
    numbers: &sequence::Sequence,
    format: &str,
    separator: &str,
    size: &str,
    ordinal: &str,
    start: &str,
) -> error::Result<String> {
    let atoms = atoms(interpreter.xot(), numbers)?;
    if let [only] = atoms.as_slice() {
        if only.string_value() == "NaN" {
            return Ok("NaN".to_string());
        }
    }
    if format.len() > 10_000 {
        return Err(raise("XTDE0030", "the format of xsl:number is too long".to_string()));
    }
    let starts: Vec<IBig> = start
        .split_whitespace()
        .map(|s| s.parse().map_err(|_| raise("XTDE0030", format!("xsl:number start-at=\"{start}\" is not integers"))))
        .collect::<error::Result<_>>()?;
    let size: Option<usize> = size.trim().parse().ok().filter(|s| *s > 0);
    let (prefix, tokens, suffix) = format_tokens(format);
    let mut out = prefix;
    for (i, atom) in atoms.iter().enumerate() {
        let mut number: IBig = atom.string_value().parse().map_err(|_| error::Error::XPTY0004)?;
        if let Some(at) = starts.get(i).or_else(|| starts.last()) {
            number += at - IBig::from(1);
        }
        let (before, token) = match tokens.get(i).or_else(|| tokens.last()) {
            Some((before, token)) => (before.as_str(), token.as_str()),
            None => ("", "1"),
        };
        if i > 0 {
            // More numbers than tokens: the last separator again, or a full stop.
            out.push_str(if tokens.len() > 1 { before } else { "." });
        }
        let picture = if ordinal.is_empty() { token.to_string() } else { format!("{token};o") };
        let written = match format_integer_with(&number, &picture) {
            Ok(written) => written,
            Err(_) => number.to_string(),
        };
        match size {
            Some(size) if !separator.is_empty() && !written.is_empty() && written.chars().all(char::is_numeric) => {
                out.push_str(&grouped(&written, separator, size));
            }
            _ => out.push_str(&written),
        }
        if out.len() > 1_000_000 {
            return Err(raise("XTDE0030", "the text of xsl:number is too long".to_string()));
        }
    }
    out.push_str(&suffix);
    Ok(out)
}

pub(crate) fn static_function_descriptions() -> Vec<StaticFunctionDescription> {
    vec![
        wrap_xpath_fn!(xmlcraft_xslt_keys),
        wrap_xpath_fn!(xmlcraft_xslt_key),
        wrap_xpath_fn!(xmlcraft_xslt_group_by),
        wrap_xpath_fn!(xmlcraft_xslt_group_adjacent),
        wrap_xpath_fn!(xmlcraft_xslt_group_pattern),
        wrap_xpath_fn!(xmlcraft_xslt_group_order),
        wrap_xpath_fn!(xmlcraft_xslt_group_enter),
        wrap_xpath_fn!(xmlcraft_xslt_group_end),
        wrap_xpath_fn!(xmlcraft_xslt_current_group),
        wrap_xpath_fn!(xmlcraft_xslt_current_grouping_key),
        wrap_xpath_fn!(xmlcraft_xslt_number_of),
        wrap_xpath_fn!(xmlcraft_xslt_number_values),
        wrap_xpath_fn!(xmlcraft_xslt_number_format),
    ]
}
