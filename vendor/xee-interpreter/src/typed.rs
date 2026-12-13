//! XmlCraft patch: typed values of nodes, for XML Schema 1.1 assertions.
//!
//! Upstream xee atomizes every node to its string value as `xs:untypedAtomic` (an untyped data model). An XSD 1.1 assertion sees the
//! data model of the validated tree (XSD 1.1 Part 1 §3.13.4.1), where atomizing an attribute of type `xs:integer` gives an
//! `xs:integer`. The embedder installs the typed values of the nodes of a document it built ([`install`]) for the duration of one
//! run; atomization (`fn:data`, comparisons, arithmetic, …) takes a node's typed value from there, and every other node stays
//! untyped. A node whose typed value is [`TypedValue::Absent`] (an element with element-only content) cannot be atomized (FOTY0012).
//! Nothing else changes: type annotations themselves (`instance of element(*, xs:integer)`) are not known to the engine.
//!
//! The table is thread-local: a run is single-threaded, and the guard [`install`] returns removes the table when it is dropped (also
//! when the run panics), so no other run on the thread sees it.

use std::cell::RefCell;
use std::rc::Rc;

use ahash::HashMap;
use xee_schema_type::Xs;

use crate::atomic::Atomic;
use crate::context::StaticContext;
use crate::error;

/// The typed value of a node.
#[derive(Debug, Clone)]
pub enum TypedValue {
    /// A sequence of atomic values (empty for an element with empty content or that is nilled).
    Atomics(Vec<Atomic>),
    /// No typed value: atomizing the node is the error FOTY0012.
    Absent,
}

thread_local! {
    static TYPED: RefCell<Option<HashMap<xot::Node, TypedValue>>> = const { RefCell::new(None) };
}

/// While it lives, the typed values given to [`install`] are those of their nodes on this thread.
#[must_use = "the typed values are removed when the guard is dropped"]
pub struct Installed {
    previous: Option<HashMap<xot::Node, TypedValue>>,
}

impl Drop for Installed {
    fn drop(&mut self) {
        let previous = self.previous.take();
        // `try_with`: during thread teardown the table may be gone already, and then there is nothing to restore.
        let _ = TYPED.try_with(|t| {
            if let Ok(mut table) = t.try_borrow_mut() {
                *table = previous;
            }
        });
    }
}

/// Make `values` the typed values of their nodes on this thread until the returned guard is dropped.
pub fn install(values: impl IntoIterator<Item = (xot::Node, TypedValue)>) -> Installed {
    let values: HashMap<xot::Node, TypedValue> = values.into_iter().collect();
    let previous = TYPED.with(|t| t.try_borrow_mut().ok().and_then(|mut table| table.replace(values)));
    Installed { previous }
}

/// Whether typed values are installed on this thread (an XML Schema 1.1 tree is being evaluated).
pub(crate) fn installed() -> bool {
    TYPED.try_with(|t| t.try_borrow().ok().is_some_and(|table| table.is_some())).unwrap_or(false)
}

/// The typed value installed for `node`, if any. `Err` for a node whose typed value is absent.
pub(crate) fn typed_value(node: xot::Node) -> Option<error::Result<Vec<Atomic>>> {
    TYPED
        .try_with(|t| {
            let table = t.try_borrow().ok()?;
            match table.as_ref()?.get(&node)? {
                TypedValue::Atomics(values) => Some(Ok(values.clone())),
                TypedValue::Absent => Some(Err(error::Error::FOTY0012)),
            }
        })
        .ok()
        .flatten()
}

/// An atomic value of the built-in type `type_local` (a local name in the XML Schema namespace) from its lexical form, as a cast from
/// `xs:untypedAtomic` makes it. `namespace` is the namespace of an `xs:QName` (whose lexical form is then its local part). `None`
/// for a type the engine has no atomic values of, and for a lexical form the cast does not take.
pub fn atomic_from_lexical(type_local: &str, lexical: &str, namespace: Option<&str>) -> Option<Atomic> {
    let xs = Xs::by_local_name(type_local)?;
    if xs == Xs::QName {
        let name = xot::xmlname::OwnedName::new(lexical.to_owned(), namespace.unwrap_or_default().to_owned(), String::new());
        return Some(Atomic::QName(Rc::new(name)));
    }
    if xs == Xs::UntypedAtomic {
        return Some(Atomic::Untyped(lexical.into()));
    }
    // Only the types `cast_to_schema_type` makes values of (it does not return for the others).
    let castable = matches!(
        xs,
        Xs::String
            | Xs::Float
            | Xs::Double
            | Xs::Decimal
            | Xs::Integer
            | Xs::Duration
            | Xs::YearMonthDuration
            | Xs::DayTimeDuration
            | Xs::DateTime
            | Xs::DateTimeStamp
            | Xs::Time
            | Xs::Date
            | Xs::GYearMonth
            | Xs::GYear
            | Xs::GMonthDay
            | Xs::GDay
            | Xs::GMonth
            | Xs::Boolean
            | Xs::Base64Binary
            | Xs::HexBinary
            | Xs::AnyURI
            | Xs::NormalizedString
            | Xs::Token
            | Xs::Language
            | Xs::NMTOKEN
            | Xs::Name
            | Xs::NCName
            | Xs::ID
            | Xs::IDREF
            | Xs::ENTITY
            | Xs::Long
            | Xs::Int
            | Xs::Short
            | Xs::Byte
            | Xs::UnsignedLong
            | Xs::UnsignedInt
            | Xs::UnsignedShort
            | Xs::UnsignedByte
            | Xs::NonPositiveInteger
            | Xs::NegativeInteger
            | Xs::NonNegativeInteger
            | Xs::PositiveInteger
    );
    if !castable {
        return None;
    }
    Atomic::Untyped(lexical.into()).cast_to_schema_type(xs, &StaticContext::default()).ok()
}
