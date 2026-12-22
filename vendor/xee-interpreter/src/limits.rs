//! XmlCraft patch: limits on what one run may build, for expressions from untrusted sources (XSD 1.1 assertions run while a document
//! is validated, also as it is typed).
//!
//! Instructions are bounded by the embedder's [`crate::interpreter::hook::Hook`] (a step budget) and recursion by the frame limit, but
//! one instruction can build a value much larger than its inputs: `concat($s, $s)` doubles a string, `($s, $s)` a sequence,
//! `string-join` of a sequence of a million references to one long string makes a string a million times longer, and squaring an
//! integer doubles its digits. Repeated a few dozen times that is more memory than any machine has, and an allocation that fails ends
//! the process. While limits are installed ([`install`]), the operations that can grow a value that way check the size of their
//! result *before* they build it, and fail with XPDY0130 (an implementation-dependent limit was exceeded) when it would be over.
//! Without limits (the default) nothing changes.

use std::cell::Cell;

use crate::error;

/// The largest values one run may build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most bytes of one string.
    pub max_string_bytes: usize,
    /// The most items of one sequence (or members of one array).
    pub max_items: usize,
    /// The most bits of one integer.
    pub max_integer_bits: usize,
}

thread_local! {
    static LIMITS: Cell<Option<Limits>> = const { Cell::new(None) };
}

/// While it lives, the limits given to [`install`] hold on this thread.
#[must_use = "the limits are removed when the guard is dropped"]
pub struct Installed {
    previous: Option<Limits>,
}

impl Drop for Installed {
    fn drop(&mut self) {
        let previous = self.previous;
        let _ = LIMITS.try_with(|l| l.set(previous));
    }
}

/// Make `limits` hold on this thread until the returned guard is dropped.
pub fn install(limits: Limits) -> Installed {
    let previous = LIMITS.try_with(|l| l.replace(Some(limits))).ok().flatten();
    Installed { previous }
}

fn current() -> Option<Limits> {
    LIMITS.try_with(Cell::get).ok().flatten()
}

/// A string of `bytes` bytes is about to be built.
pub(crate) fn string(bytes: usize) -> error::Result<()> {
    match current() {
        Some(l) if bytes > l.max_string_bytes => Err(error::Error::XPDY0130),
        _ => Ok(()),
    }
}

/// A sequence (or array) of `items` items is about to be built.
pub(crate) fn items(items: usize) -> error::Result<()> {
    match current() {
        Some(l) if items > l.max_items => Err(error::Error::XPDY0130),
        _ => Ok(()),
    }
}

/// An integer of about `bits` bits is about to be built.
pub(crate) fn integer_bits(bits: usize) -> error::Result<()> {
    match current() {
        Some(l) if bits > l.max_integer_bits => Err(error::Error::XPDY0130),
        _ => Ok(()),
    }
}

/// The number of bits of an integer's magnitude.
pub(crate) fn bits(n: &ibig::IBig) -> usize {
    use ibig::ops::UnsignedAbs;
    n.unsigned_abs().bit_len()
}

/// A guess at the size of the serialization of `arg` (`fn:serialize`), checked against the string limit before it is serialized: the
/// string values of the atomic values, and for each node its names and text with a little for the markup; the members of arrays and
/// the entries of maps are counted too. The walk stops as soon as the guess is over the limit, so it costs no more than the limit.
pub(crate) fn serialized(arg: &crate::sequence::Sequence, xot: &xot::Xot) -> error::Result<()> {
    use crate::function::Function;
    use crate::sequence::Item;
    let Some(limits) = current() else { return Ok(()) };
    let max = limits.max_string_bytes;
    let mut total = 0usize;
    let mut add = |n: usize| -> error::Result<()> {
        total = total.saturating_add(n);
        if total > max {
            Err(error::Error::XPDY0130)
        } else {
            Ok(())
        }
    };
    let mut stack: Vec<Item> = arg.iter().collect();
    while let Some(item) = stack.pop() {
        match item {
            Item::Atomic(a) => add(a.string_value().len().saturating_add(1))?,
            Item::Node(node) => {
                for n in xot.descendants(node) {
                    let text = xot.text_str(n).map_or(0, str::len);
                    add(text.saturating_add(16))?;
                    for (_, value) in xot.attributes(n).iter() {
                        add(value.len().saturating_add(16))?;
                    }
                }
            }
            Item::Function(Function::Array(array)) => {
                add(array.len())?;
                for member in array.iter() {
                    stack.extend(member.iter());
                }
            }
            Item::Function(Function::Map(map)) => {
                add(map.len())?;
                for (key, value) in map.entries() {
                    add(key.string_value().len())?;
                    stack.extend(value.iter());
                }
            }
            Item::Function(_) => add(16)?,
        }
        if stack.len() > limits.max_items.saturating_mul(4) {
            return Err(error::Error::XPDY0130);
        }
    }
    Ok(())
}

/// Whether `pattern` (an XPath regular expression) repeats a group that itself holds an unbounded repetition (`*`, `+`, `{n,}`), as
/// `(a+)+`, `(\w+\s?)*` or `(.*x){12}` do: the shape on which a backtracking engine can take exponential time. Escapes and character
/// classes are skipped; a pattern this scanner misreads is taken as nested (the cost is a "not checked", never a wrong answer).
pub fn nested_repetition(pattern: &str) -> bool {
    // For each open group: whether what is in it so far holds an unbounded repetition.
    let mut groups: Vec<bool> = vec![false];
    // Whether the atom just read is a group holding an unbounded repetition.
    let mut last_atom_holds = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let escaped = chars.next();
                if matches!(escaped, Some('p' | 'P')) && chars.peek() == Some(&'{') {
                    for n in chars.by_ref() {
                        if n == '}' {
                            break;
                        }
                    }
                }
                last_atom_holds = false;
            }
            '[' => {
                let mut depth = 1usize;
                while let Some(n) = chars.next() {
                    match n {
                        '\\' => {
                            chars.next();
                        }
                        '[' => depth = depth.saturating_add(1),
                        ']' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                last_atom_holds = false;
            }
            '(' => {
                groups.push(false);
                last_atom_holds = false;
            }
            ')' => {
                let inner = if groups.len() > 1 { groups.pop().unwrap_or(true) } else { true };
                if inner {
                    if let Some(outer) = groups.last_mut() {
                        *outer = true;
                    }
                }
                last_atom_holds = inner;
            }
            '*' | '+' | '?' | '{' => {
                let (repeats, unbounded) = match c {
                    '*' | '+' => (true, true),
                    '?' => (false, false),
                    _ => {
                        let mut body = String::new();
                        for n in chars.by_ref() {
                            if n == '}' {
                                break;
                            }
                            body.push(n);
                        }
                        match body.split_once(',') {
                            Some((_, "")) => (true, true),
                            Some((_, max)) => (max.trim().parse::<u64>().map_or(true, |m| m > 1), false),
                            None => (body.trim().parse::<u64>().map_or(true, |m| m > 1), false),
                        }
                    }
                };
                if repeats && last_atom_holds {
                    return true;
                }
                if unbounded {
                    if let Some(current) = groups.last_mut() {
                        *current = true;
                    }
                }
                // A reluctant quantifier's `?` follows; it repeats nothing.
                if chars.peek() == Some(&'?') {
                    chars.next();
                }
                last_atom_holds = false;
            }
            _ => last_atom_holds = false,
        }
    }
    false
}


/// The limits in force on this thread, if any.
pub fn installed() -> Option<Limits> {
    current()
}

// XmlCraft patch: a budget for the nodes one run constructs (XSLT and XQuery node constructors, copies), for transformations from
// untrusted stylesheets: a template that copies its input twice at every level of a recursion doubles the tree each time.

thread_local! {
    // (nodes built so far, the most nodes, text bytes built so far, the most text bytes)
    static BUILT: Cell<Option<(usize, usize, usize, usize)>> = const { Cell::new(None) };
}

/// While it lives, a run on this thread may construct at most the nodes and text given to [`install_build`].
#[must_use = "the budget is removed when the guard is dropped"]
pub struct BuildInstalled {
    previous: Option<(usize, usize, usize, usize)>,
}

impl Drop for BuildInstalled {
    fn drop(&mut self) {
        let previous = self.previous;
        let _ = BUILT.try_with(|b| b.set(previous));
    }
}

/// Allow at most `max_nodes` constructed nodes and `max_text_bytes` bytes of constructed text, attribute, comment and
/// processing-instruction values on this thread until the returned guard is dropped.
pub fn install_build(max_nodes: usize, max_text_bytes: usize) -> BuildInstalled {
    let previous = BUILT.try_with(|b| b.replace(Some((0, max_nodes, 0, max_text_bytes)))).ok().flatten();
    BuildInstalled { previous }
}

/// `nodes` nodes with `bytes` bytes of text are about to be constructed (XPDY0130 past the installed budget).
pub(crate) fn built(nodes: usize, bytes: usize) -> error::Result<()> {
    let Ok(Some((n, max_n, b, max_b))) = BUILT.try_with(Cell::get) else { return Ok(()) };
    let n = n.saturating_add(nodes);
    let b = b.saturating_add(bytes);
    let _ = BUILT.try_with(|c| c.set(Some((n, max_n, b, max_b))));
    if n > max_n || b > max_b {
        Err(error::Error::XPDY0130)
    } else {
        Ok(())
    }
}

/// A deep copy of `node` is about to be made by the embedder: count it against the installed budget.
pub fn count_copy(xot: &xot::Xot, node: xot::Node) -> error::Result<()> {
    crate::interpreter::copy_budget(xot, node)
}

/// Whether a build budget is installed (copies are then counted node by node).
pub(crate) fn build_budget() -> bool {
    matches!(BUILT.try_with(Cell::get), Ok(Some(_)))
}
