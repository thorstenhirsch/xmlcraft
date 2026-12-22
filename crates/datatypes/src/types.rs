//! Simple types: the built-in ones and the machinery to check a lexical representation against any of them.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use xmlcraft_pattern::Pattern;

use crate::assertion::{AssertionHost, Truth, TypedAtomic};
use crate::binary::{parse_base64, parse_hex};
use crate::decimal::Decimal;
use crate::duration::Duration;
use crate::error::{Violation, ViolationKind};
use crate::facets::ExplicitTimezone;
use crate::facets::{Facets, Fixed};
use crate::name::split_qname;
use crate::number::{parse_double, parse_float};
use crate::temporal::{Kind, Temporal};
use crate::uri::is_any_uri;
use crate::value::{QNameValue, Value};
use crate::version::XsdVersion;
use crate::whitespace::Whitespace;

/// The namespace of the built-in types.
pub const XSD_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema";

/// A name with its namespace.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExpandedName {
    pub namespace: Option<String>,
    pub local: String,
}

impl ExpandedName {
    pub fn new(namespace: Option<&str>, local: &str) -> Self {
        Self { namespace: namespace.map(str::to_owned), local: local.to_owned() }
    }

    /// A name in the namespace of the built-in types.
    pub fn xsd(local: &str) -> Self {
        Self::new(Some(XSD_NAMESPACE), local)
    }
}

impl std::fmt::Display for ExpandedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.namespace {
            Some(ns) => write!(f, "{{{ns}}}{}", self.local),
            None => f.write_str(&self.local),
        }
    }
}

/// The primitive types (and `anySimpleType`, whose values are any string).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Primitive {
    AnySimple,
    String,
    Boolean,
    Decimal,
    Float,
    Double,
    Duration,
    DateTime,
    Time,
    Date,
    GYearMonth,
    GYear,
    GMonthDay,
    GDay,
    GMonth,
    HexBinary,
    Base64Binary,
    AnyUri,
    QName,
    Notation,
}

impl Primitive {
    /// The name the primitive type has in the schema language.
    pub fn name(self) -> &'static str {
        match self {
            Self::AnySimple => "anySimpleType",
            Self::String => "string",
            Self::Boolean => "boolean",
            Self::Decimal => "decimal",
            Self::Float => "float",
            Self::Double => "double",
            Self::Duration => "duration",
            Self::DateTime => "dateTime",
            Self::Time => "time",
            Self::Date => "date",
            Self::GYearMonth => "gYearMonth",
            Self::GYear => "gYear",
            Self::GMonthDay => "gMonthDay",
            Self::GDay => "gDay",
            Self::GMonth => "gMonth",
            Self::HexBinary => "hexBinary",
            Self::Base64Binary => "base64Binary",
            Self::AnyUri => "anyURI",
            Self::QName => "QName",
            Self::Notation => "NOTATION",
        }
    }

    /// What the `whiteSpace` facet is for the type unless a restriction says otherwise.
    fn default_whitespace(self) -> Whitespace {
        match self {
            Self::AnySimple | Self::String => Whitespace::Preserve,
            _ => Whitespace::Collapse,
        }
    }

    fn all() -> [Primitive; 20] {
        [
            Self::AnySimple,
            Self::String,
            Self::Boolean,
            Self::Decimal,
            Self::Float,
            Self::Double,
            Self::Duration,
            Self::DateTime,
            Self::Time,
            Self::Date,
            Self::GYearMonth,
            Self::GYear,
            Self::GMonthDay,
            Self::GDay,
            Self::GMonth,
            Self::HexBinary,
            Self::Base64Binary,
            Self::AnyUri,
            Self::QName,
            Self::Notation,
        ]
    }
}

/// The namespaces in scope where a lexical representation is, for the types whose values have a qualified name.
pub trait NamespaceContext {
    /// The namespace a prefix stands for; `None` as the prefix asks for the default namespace. `None` is also the answer for a prefix
    /// that is not declared (a `QName` that uses it is not valid), and for no default namespace.
    fn resolve(&self, prefix: Option<&str>) -> Option<String>;

    /// Whether a prefix is declared at all (a default namespace that is not declared is fine).
    fn is_declared(&self, prefix: &str) -> bool {
        self.resolve(Some(prefix)).is_some()
    }

    /// The namespace declarations in scope, `(prefix, namespace)` with none for the default namespace, each prefix once (the innermost
    /// declaration), for a context that can list them (the XSD 1.1 assertions see them); empty for one that cannot.
    fn in_scope(&self) -> Vec<(Option<String>, String)> {
        Vec::new()
    }
}

/// A context in which no prefix is declared.
pub struct NoNamespaces;

impl NamespaceContext for NoNamespaces {
    fn resolve(&self, _: Option<&str>) -> Option<String> {
        None
    }
}

/// How a type came to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Derivation {
    /// The ur-type, a primitive type: derived from `anySimpleType`.
    Primitive,
    /// Restriction of the base type by facets.
    Restriction,
    /// A list of the item type.
    List,
    /// A union of the member types.
    Union,
}

/// What kind of values a type has.
#[derive(Clone, Debug)]
pub enum Variety {
    Atomic(Primitive),
    List(Arc<SimpleType>),
    Union(Vec<Arc<SimpleType>>),
}

/// A simple type.
#[derive(Clone, Debug)]
pub struct SimpleType {
    pub(crate) name: Option<ExpandedName>,
    pub(crate) variety: Variety,
    pub(crate) derivation: Derivation,
    pub(crate) base: Option<Arc<SimpleType>>,
    pub(crate) facets: Facets,
    /// The version of XML Schema whose lexical spaces the type has (that of the built-in types it is made from).
    pub(crate) version: XsdVersion,
}

impl SimpleType {
    /// The version of XML Schema whose built-in types this one is made from.
    pub fn version(&self) -> XsdVersion {
        self.version
    }

    pub fn name(&self) -> Option<&ExpandedName> {
        self.name.as_ref()
    }

    pub fn variety(&self) -> &Variety {
        &self.variety
    }

    pub fn derivation(&self) -> Derivation {
        self.derivation
    }

    /// The type this one is derived from (`None` for `anySimpleType`).
    pub fn base(&self) -> Option<&Arc<SimpleType>> {
        self.base.as_ref()
    }

    /// The facets this derivation step sets.
    pub fn facets(&self) -> &Facets {
        &self.facets
    }

    /// The primitive type of an atomic type's values.
    pub fn primitive(&self) -> Option<Primitive> {
        match &self.variety {
            Variety::Atomic(p) => Some(*p),
            _ => None,
        }
    }

    /// The item type of a list type.
    pub fn item_type(&self) -> Option<&Arc<SimpleType>> {
        match &self.variety {
            Variety::List(item) => Some(item),
            _ => None,
        }
    }

    /// The member types of a union type.
    pub fn member_types(&self) -> Option<&[Arc<SimpleType>]> {
        match &self.variety {
            Variety::Union(members) => Some(members),
            _ => None,
        }
    }

    /// The local name if this is a built-in type, or an ancestor of it that is, walking up the restrictions (`ID` for a type derived
    /// from `ID`).
    pub fn is_derived_from_builtin(&self, local: &str) -> bool {
        let mut at = Some(self);
        while let Some(t) = at {
            if t.name.as_ref().is_some_and(|n| n.namespace.as_deref() == Some(XSD_NAMESPACE) && n.local == local) {
                return true;
            }
            at = t.base.as_deref();
        }
        false
    }

    /// Whether `other` is this type or an ancestor of it.
    pub fn is_derived_from(&self, other: &SimpleType) -> bool {
        let mut at = Some(self);
        while let Some(t) = at {
            if std::ptr::eq(t, other) || (t.name.is_some() && t.name == other.name) {
                return true;
            }
            at = t.base.as_deref();
        }
        false
    }

    /// This step and the restrictions it is made of, most derived first, ending with the step that made the variety (a primitive type,
    /// or the list or union type).
    pub(crate) fn steps(&self) -> Vec<&SimpleType> {
        let mut out = vec![self];
        let mut at = self;
        while at.derivation == Derivation::Restriction {
            let Some(base) = at.base.as_deref() else { break };
            out.push(base);
            at = base;
        }
        out
    }

    /// The `whiteSpace` in effect: the last restriction that sets one, or the default of the variety.
    pub fn whitespace(&self) -> Whitespace {
        let steps = self.steps();
        steps.iter().find_map(|s| s.facets.white_space).unwrap_or(match &self.variety {
            Variety::Atomic(p) => p.default_whitespace(),
            Variety::List(_) => Whitespace::Collapse,
            Variety::Union(_) => Whitespace::Preserve,
        })
    }

    /// A name for messages.
    fn describe(&self) -> String {
        let mut at = Some(self);
        while let Some(t) = at {
            if let Some(name) = &t.name {
                return name.local.clone();
            }
            at = t.base.as_deref();
        }
        "value".to_owned()
    }

    /// Check a lexical representation and give the value it stands for. A violation says what is wrong with it. The `assertion` facets
    /// of XSD 1.1 are left out (they need an XPath engine): see [`Self::validate_with`].
    pub fn validate(&self, lexical: &str, ns: &dyn NamespaceContext) -> Result<Value, Violation> {
        self.check(lexical, ns, Assertions::Ignore)
    }

    /// [`Self::validate`] with the `assertion` facets checked by `host`. Without a host, a value of a type that has assertions (in
    /// any step, item or member type that is used) is a [`ViolationKind::NotChecked`] violation: it is not known to be valid.
    pub fn validate_with(&self, lexical: &str, ns: &dyn NamespaceContext, host: Option<&dyn AssertionHost>) -> Result<Value, Violation> {
        self.check(lexical, ns, Assertions::Check(host))
    }

    /// Which restriction step's facet rejects `lexical`, of the kind `violation` that [`Self::validate`] gave: the step whose own
    /// facets the value breaks, looked for in the order validation checks them (for a list, its item type's steps when an item is
    /// what is wrong). `None` when no one facet rejects it: the value is not in the lexical space, no member of a union takes it, or
    /// an assertion is what is wrong (see [`Self::only_assertion`]).
    ///
    /// This repeats part of the validation, so it is meant for a value that was already refused.
    pub fn rejecting_step(&self, lexical: &str, ns: &dyn NamespaceContext, violation: ViolationKind) -> Option<&SimpleType> {
        use ViolationKind as K;
        if matches!(violation, K::Lexical | K::Union | K::Assertion | K::NotChecked) {
            return None;
        }
        let steps = self.steps();
        let pattern_step = |text: &str| steps.iter().rev().find(|s| s.facets.check_patterns(text).is_err()).copied();
        let value_step = |value: &Value| steps.iter().rev().find(|s| s.facets.check_value(value).is_err_and(|v| v.kind == violation)).copied();
        match &self.variety {
            Variety::Atomic(primitive) => {
                let normalised = self.whitespace().apply(lexical);
                if violation == K::Pattern {
                    return pattern_step(&normalised);
                }
                value_step(&parse_primitive(*primitive, &normalised, ns, self.version)?)
            }
            Variety::List(item) => {
                let normalised = Whitespace::Collapse.apply(lexical);
                if let Some(step) = pattern_step(&normalised) {
                    return (violation == K::Pattern).then_some(step);
                }
                let mut values = Vec::new();
                for part in normalised.split(' ').filter(|p| !p.is_empty()) {
                    match item.check(part, ns, Assertions::Ignore) {
                        Ok(value) => values.push(value),
                        Err(_) => return item.rejecting_step(part, ns, violation),
                    }
                }
                value_step(&Value::List(values))
            }
            Variety::Union(members) => {
                if let Some(step) = pattern_step(lexical) {
                    return (violation == K::Pattern).then_some(step);
                }
                value_step(&members.iter().find_map(|m| m.check(lexical, ns, Assertions::Ignore).ok())?)
            }
        }
    }

    /// The `assertion` facet of the type and the types it restricts, when there is exactly one (so that a failed assertion is known to
    /// be that one).
    pub fn only_assertion(&self) -> Option<&crate::assertion::XPathExpression> {
        let mut all = self.steps().into_iter().flat_map(|s| s.facets.assertions.iter());
        let first = all.next()?;
        all.next().is_none().then_some(first.as_ref())
    }

    /// Whether the type, its bases, item type or member types have an `assertion` facet (the walk is bounded).
    pub fn has_assertions(&self) -> bool {
        const MOST: usize = 4096;
        let mut stack: Vec<&SimpleType> = vec![self];
        let mut seen = 0usize;
        while let Some(t) = stack.pop() {
            seen = seen.saturating_add(1);
            if seen > MOST {
                return true;
            }
            if !t.facets.assertions.is_empty() {
                return true;
            }
            match &t.variety {
                Variety::List(item) => stack.push(item),
                Variety::Union(members) => stack.extend(members.iter().map(Arc::as_ref)),
                Variety::Atomic(_) => {}
            }
            if t.derivation == Derivation::Restriction
                && let Some(base) = t.base.as_deref()
            {
                stack.push(base);
            }
        }
        false
    }

    fn check(&self, lexical: &str, ns: &dyn NamespaceContext, assertions: Assertions<'_>) -> Result<Value, Violation> {
        match &self.variety {
            Variety::Atomic(primitive) => self.validate_atomic(*primitive, lexical, ns, assertions),
            Variety::List(item) => self.validate_list(item, lexical, ns, assertions),
            Variety::Union(members) => self.validate_union(members, lexical, ns, assertions),
        }
    }

    /// The `assertion` facets of the steps (outermost base first), with `$value` the value as an XPath engine sees it.
    fn check_assertions(
        &self,
        steps: &[&SimpleType],
        value: &Value,
        normalised: &str,
        ns: &dyn NamespaceContext,
        assertions: Assertions<'_>,
    ) -> Result<(), Violation> {
        let Assertions::Check(host) = assertions else { return Ok(()) };
        let mut atomized: Option<Vec<TypedAtomic>> = None;
        for step in steps.iter().rev() {
            for assertion in &step.facets.assertions {
                let Some(host) = host else {
                    return Err(Violation::new(ViolationKind::NotChecked, format!("the assertion '{}' needs an XPath engine", assertion.test)));
                };
                let value = atomized.get_or_insert_with(|| self.atomize(value, normalised, ns));
                match host.assertion(assertion, value) {
                    Truth::True => {}
                    Truth::False => {
                        return Err(Violation::new(
                            ViolationKind::Assertion,
                            format!("the assertion '{}' is false for '{normalised}'", assertion.test),
                        ));
                    }
                    Truth::NotChecked(why) => {
                        return Err(Violation::new(ViolationKind::NotChecked, format!("the assertion '{}' was not checked: {why}", assertion.test)));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_atomic(
        &self,
        primitive: Primitive,
        lexical: &str,
        ns: &dyn NamespaceContext,
        assertions: Assertions<'_>,
    ) -> Result<Value, Violation> {
        let normalised = self.whitespace().apply(lexical);
        let steps = self.steps();
        for step in steps.iter().rev() {
            step.facets.check_patterns(&normalised).map_err(|v| step.lexical_if_builtin(&normalised, v))?;
        }
        // The lexical space is the primitive type's, of the version it comes from.
        let version = self.version;
        let value = parse_primitive(primitive, &normalised, ns, version)
            .ok_or_else(|| Violation::new(ViolationKind::Lexical, format!("'{normalised}' is not a valid {}", self.describe())))?;
        for step in steps.iter().rev() {
            step.facets.check_value(&value)?;
        }
        self.check_assertions(&steps, &value, &normalised, ns, assertions)?;
        Ok(value)
    }

    /// A pattern of a built-in type is what defines its lexical space (`integer` is `[\-+]?[0-9]+`): breaking it is not a lexical
    /// representation of that type, rather than a pattern facet a schema author wrote.
    fn lexical_if_builtin(&self, lexical: &str, violation: Violation) -> Violation {
        match &self.name {
            Some(name) if name.namespace.as_deref() == Some(XSD_NAMESPACE) => {
                Violation::new(ViolationKind::Lexical, format!("'{lexical}' is not a valid {}", name.local))
            }
            _ => violation,
        }
    }

    fn validate_list(
        &self,
        item: &Arc<SimpleType>,
        lexical: &str,
        ns: &dyn NamespaceContext,
        assertions: Assertions<'_>,
    ) -> Result<Value, Violation> {
        let normalised = Whitespace::Collapse.apply(lexical);
        let steps = self.steps();
        for step in steps.iter().rev() {
            step.facets.check_patterns(&normalised).map_err(|v| step.lexical_if_builtin(&normalised, v))?;
        }
        let mut values = Vec::new();
        for (i, part) in normalised.split(' ').filter(|p| !p.is_empty()).enumerate() {
            values.push(item.check(part, ns, assertions).map_err(|v| Violation::new(v.kind, format!("item {}: {}", i + 1, v.message)))?);
        }
        let value = Value::List(values);
        for step in steps.iter().rev() {
            step.facets.check_value(&value)?;
        }
        self.check_assertions(&steps, &value, &normalised, ns, assertions)?;
        Ok(value)
    }

    fn validate_union(
        &self,
        members: &[Arc<SimpleType>],
        lexical: &str,
        ns: &dyn NamespaceContext,
        assertions: Assertions<'_>,
    ) -> Result<Value, Violation> {
        let steps = self.steps();
        for step in steps.iter().rev() {
            step.facets.check_patterns(lexical)?;
        }
        let mut reasons = Vec::new();
        let mut found = None;
        // A member whose assertions could not be evaluated decides nothing: if no other member takes the value, it is not checked.
        let mut not_checked: Option<Violation> = None;
        for member in members {
            match member.check(lexical, ns, assertions) {
                Ok(value) => {
                    found = Some(value);
                    break;
                }
                Err(v) if v.kind == ViolationKind::NotChecked => {
                    not_checked.get_or_insert(v);
                }
                Err(v) => reasons.push(format!("{}: {}", member.describe(), v.message)),
            }
        }
        let Some(value) = found else {
            if let Some(v) = not_checked {
                return Err(v);
            }
            if members.is_empty() {
                // `xs:error` (XSD 1.1): a union of nothing, which no value is valid for.
                return Err(Violation::new(ViolationKind::Union, format!("'{lexical}' is not valid: {} has no values", self.describe())));
            }
            return Err(Violation::new(ViolationKind::Union, format!("'{lexical}' is valid for none of the member types ({})", reasons.join("; "))));
        };
        for step in steps.iter().rev() {
            step.facets.check_value(&value)?;
        }
        self.check_assertions(&steps, &value, lexical, ns, assertions)?;
        Ok(value)
    }

    /// The typed value of a valid lexical representation as an XPath engine sees it (XDM atomization): one atomic value of the nearest
    /// built-in type for an atomic type, one per item for a list, the member that takes it for a union. `value` is what
    /// [`Self::validate`] gave for `lexical`.
    pub fn atomize(&self, value: &Value, lexical: &str, ns: &dyn NamespaceContext) -> Vec<TypedAtomic> {
        self.atomize_bounded(value, lexical, ns, 0)
    }

    fn atomize_bounded(&self, value: &Value, lexical: &str, ns: &dyn NamespaceContext, depth: usize) -> Vec<TypedAtomic> {
        // Unions of unions nest at most as deep as the schema built them; this only keeps a malformed chain from recursing forever.
        const DEEPEST: usize = 64;
        if depth > DEEPEST {
            return vec![TypedAtomic::untyped(lexical)];
        }
        match &self.variety {
            Variety::Atomic(_) => {
                let normalised = self.whitespace().apply(lexical);
                let type_name = self.builtin_ancestor();
                match value {
                    Value::QName(q) | Value::Notation(q) => vec![TypedAtomic { type_name, lexical: q.local.clone(), namespace: q.namespace.clone() }],
                    _ => vec![TypedAtomic { type_name, lexical: normalised.into_owned(), namespace: None }],
                }
            }
            Variety::List(item) => {
                let normalised = Whitespace::Collapse.apply(lexical);
                let items: &[Value] = match value {
                    Value::List(items) => items,
                    _ => &[],
                };
                normalised
                    .split(' ')
                    .filter(|p| !p.is_empty())
                    .zip(items)
                    .flat_map(|(part, v)| item.atomize_bounded(v, part, ns, depth.saturating_add(1)))
                    .collect()
            }
            Variety::Union(members) => {
                for member in members {
                    if let Ok(v) = member.validate(lexical, ns) {
                        return member.atomize_bounded(&v, lexical, ns, depth.saturating_add(1));
                    }
                }
                vec![TypedAtomic::untyped(lexical)]
            }
        }
    }

    /// The local name of the nearest built-in type this one is derived from by restriction (itself if it is built-in); the primitive's
    /// name otherwise, and `untypedAtomic` for `anySimpleType` and `anyAtomicType`.
    fn builtin_ancestor(&self) -> &'static str {
        let mut at = self;
        for _ in 0..4096 {
            if let Some(name) = &at.name
                && name.namespace.as_deref() == Some(XSD_NAMESPACE)
                && let Some(local) = builtin_static_name(&name.local)
            {
                return local;
            }
            match at.base.as_deref() {
                Some(base) if at.derivation == Derivation::Restriction => at = base,
                _ => break,
            }
        }
        match &self.variety {
            Variety::Atomic(p) if *p != Primitive::AnySimple => p.name(),
            _ => "untypedAtomic",
        }
    }

    /// A built-in type of XSD 1.0 by its local name (`string`, `positiveInteger`, `anySimpleType`, …).
    pub fn builtin(local: &str) -> Option<Arc<SimpleType>> {
        Self::builtin_in(local, XsdVersion::V1_0)
    }

    /// The local names of the built-in types of XSD 1.0.
    pub fn builtin_names() -> Vec<&'static str> {
        Self::builtin_names_in(XsdVersion::V1_0)
    }

    /// A built-in type of `version` by its local name. XSD 1.1 has `anyAtomicType` (the base of the primitive types), `error` (no
    /// values), `dateTimeStamp`, `yearMonthDuration` and `dayTimeDuration` besides those of 1.0, and its lexical spaces differ (years
    /// are astronomical, `+INF` is a float, an `anyURI` is any string).
    pub fn builtin_in(local: &str, version: XsdVersion) -> Option<Arc<SimpleType>> {
        builtins(version).get(local).cloned()
    }

    /// The local names of the built-in types of `version`.
    pub fn builtin_names_in(version: XsdVersion) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = builtins(version).keys().copied().collect();
        names.sort_unstable();
        names
    }
}

fn parse_primitive(primitive: Primitive, text: &str, ns: &dyn NamespaceContext, version: XsdVersion) -> Option<Value> {
    let v11 = version == XsdVersion::V1_1;
    let temporal = |kind: Kind| Temporal::parse_in(kind, text, version).map(Value::Temporal);
    Some(match primitive {
        Primitive::AnySimple | Primitive::String => Value::String(text.to_owned()),
        Primitive::Boolean => Value::Boolean(match text {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return None,
        }),
        Primitive::Decimal => Value::Decimal(Decimal::parse(text)?),
        // XSD 1.1 adds `+INF` to the lexical spaces of float and double.
        Primitive::Float if v11 && text == "+INF" => Value::Float(f32::INFINITY),
        Primitive::Double if v11 && text == "+INF" => Value::Double(f64::INFINITY),
        Primitive::Float => Value::Float(parse_float(text)?),
        Primitive::Double => Value::Double(parse_double(text)?),
        Primitive::Duration => Value::Duration(Duration::parse(text)?),
        Primitive::DateTime => temporal(Kind::DateTime)?,
        Primitive::Time => temporal(Kind::Time)?,
        Primitive::Date => temporal(Kind::Date)?,
        Primitive::GYearMonth => temporal(Kind::GYearMonth)?,
        Primitive::GYear => temporal(Kind::GYear)?,
        Primitive::GMonthDay => temporal(Kind::GMonthDay)?,
        Primitive::GDay => temporal(Kind::GDay)?,
        Primitive::GMonth => temporal(Kind::GMonth)?,
        Primitive::HexBinary => Value::HexBinary(parse_hex(text)?),
        Primitive::Base64Binary => Value::Base64Binary(parse_base64(text)?),
        // In XSD 1.1 the lexical space of anyURI is every string of characters XML allows (a control character comes from a reference or
        // from a caller, not from text XML allows as it stands, and is refused as in 1.0).
        Primitive::AnyUri => (!text.chars().any(char::is_control) && (v11 || is_any_uri(text))).then(|| Value::AnyUri(text.to_owned()))?,
        Primitive::QName | Primitive::Notation => {
            let (prefix, local) = split_qname(text)?;
            let namespace = match prefix {
                Some(p) => Some(ns.resolve(Some(p))?),
                None => ns.resolve(None),
            };
            let name = QNameValue { namespace, local: local.to_owned() };
            if primitive == Primitive::QName { Value::QName(name) } else { Value::Notation(name) }
        }
    })
}

/// The built-in types of a version, made once.
fn builtins(version: XsdVersion) -> &'static HashMap<&'static str, Arc<SimpleType>> {
    static BUILTINS_1_0: OnceLock<HashMap<&'static str, Arc<SimpleType>>> = OnceLock::new();
    static BUILTINS_1_1: OnceLock<HashMap<&'static str, Arc<SimpleType>>> = OnceLock::new();
    match version {
        XsdVersion::V1_0 => BUILTINS_1_0.get_or_init(|| build_builtins(XsdVersion::V1_0)),
        XsdVersion::V1_1 => BUILTINS_1_1.get_or_init(|| build_builtins(XsdVersion::V1_1)),
    }
}

fn patterns(sources: &[&str]) -> Vec<Pattern> {
    // The patterns are the ones the specification gives for the built-in types; a test checks that every one of them is read.
    sources.iter().filter_map(|s| Pattern::new(s).ok()).collect()
}

fn decimal_bound(text: &str) -> Option<Value> {
    Decimal::parse(text).map(Value::Decimal)
}

fn build_builtins(version: XsdVersion) -> HashMap<&'static str, Arc<SimpleType>> {
    let mut all: HashMap<&'static str, Arc<SimpleType>> = HashMap::new();
    let any = Arc::new(SimpleType {
        name: Some(ExpandedName::xsd("anySimpleType")),
        variety: Variety::Atomic(Primitive::AnySimple),
        derivation: Derivation::Primitive,
        base: None,
        facets: Facets::default(),
        version,
    });
    all.insert("anySimpleType", any.clone());
    // XSD 1.1: `anyAtomicType` is between `anySimpleType` and the primitive types (its values are any string, as `anySimpleType`'s), and
    // `error` is a union of no types, which no value is valid for.
    let primitive_base = if version == XsdVersion::V1_1 {
        let atomic = Arc::new(SimpleType {
            name: Some(ExpandedName::xsd("anyAtomicType")),
            variety: Variety::Atomic(Primitive::AnySimple),
            derivation: Derivation::Restriction,
            base: Some(any.clone()),
            facets: Facets::default(),
            version,
        });
        all.insert("anyAtomicType", atomic.clone());
        let error = SimpleType {
            name: Some(ExpandedName::xsd("error")),
            variety: Variety::Union(Vec::new()),
            derivation: Derivation::Union,
            base: Some(any.clone()),
            facets: Facets::default(),
            version,
        };
        all.insert("error", Arc::new(error));
        atomic
    } else {
        any.clone()
    };
    for primitive in Primitive::all().into_iter().skip(1) {
        let t = SimpleType {
            name: Some(ExpandedName::xsd(primitive.name())),
            variety: Variety::Atomic(primitive),
            derivation: Derivation::Primitive,
            base: Some(primitive_base.clone()),
            facets: Facets::default(),
            version,
        };
        all.insert(primitive.name(), Arc::new(t));
    }
    // `base` names a type made before; the facets are what the specification defines for the derived type.
    let mut derive = |name: &'static str, base: &str, facets: Facets| {
        let Some(base) = all.get(base).cloned() else { return };
        let variety = base.variety.clone();
        let t = SimpleType { name: Some(ExpandedName::xsd(name)), variety, derivation: Derivation::Restriction, base: Some(base), facets, version };
        all.insert(name, Arc::new(t));
    };
    let ws = |w: Whitespace| Facets { white_space: Some(w), ..Facets::default() };
    let pattern = |sources: &[&str]| Facets { patterns: patterns(sources), ..Facets::default() };
    derive("normalizedString", "string", ws(Whitespace::Replace));
    derive("token", "normalizedString", ws(Whitespace::Collapse));
    derive("language", "token", pattern(&["[a-zA-Z]{1,8}(-[a-zA-Z0-9]{1,8})*"]));
    derive("NMTOKEN", "token", pattern(&["\\c+"]));
    derive("Name", "token", pattern(&["\\i\\c*"]));
    derive("NCName", "Name", pattern(&["[\\i-[:]][\\c-[:]]*"]));
    derive("ID", "NCName", Facets::default());
    derive("IDREF", "NCName", Facets::default());
    derive("ENTITY", "NCName", Facets::default());
    derive(
        "integer",
        "decimal",
        Facets {
            fraction_digits: Some(0),
            patterns: patterns(&["[\\-+]?[0-9]+"]),
            fixed: Fixed { fraction_digits: true, ..Fixed::default() },
            ..Facets::default()
        },
    );
    let range = |min: Option<&str>, max: Option<&str>| Facets {
        min_inclusive: min.and_then(decimal_bound),
        max_inclusive: max.and_then(decimal_bound),
        ..Facets::default()
    };
    derive("nonPositiveInteger", "integer", range(None, Some("0")));
    derive("negativeInteger", "nonPositiveInteger", range(None, Some("-1")));
    derive("long", "integer", range(Some("-9223372036854775808"), Some("9223372036854775807")));
    derive("int", "long", range(Some("-2147483648"), Some("2147483647")));
    derive("short", "int", range(Some("-32768"), Some("32767")));
    derive("byte", "short", range(Some("-128"), Some("127")));
    derive("nonNegativeInteger", "integer", range(Some("0"), None));
    derive("unsignedLong", "nonNegativeInteger", range(None, Some("18446744073709551615")));
    derive("unsignedInt", "unsignedLong", range(None, Some("4294967295")));
    derive("unsignedShort", "unsignedInt", range(None, Some("65535")));
    derive("unsignedByte", "unsignedShort", range(None, Some("255")));
    derive("positiveInteger", "nonNegativeInteger", range(Some("1"), None));
    if version == XsdVersion::V1_1 {
        // XSD 1.1 Part 2 §3.4.26–3.4.28.
        derive("yearMonthDuration", "duration", pattern(&["[^DT]*"]));
        derive("dayTimeDuration", "duration", pattern(&["[^YM]*(T.*)?"]));
        derive(
            "dateTimeStamp",
            "dateTime",
            Facets {
                explicit_timezone: Some(ExplicitTimezone::Required),
                fixed: Fixed { explicit_timezone: true, ..Fixed::default() },
                ..Facets::default()
            },
        );
    }
    // The list types: one item type, at least one item.
    for (name, item) in [("NMTOKENS", "NMTOKEN"), ("IDREFS", "IDREF"), ("ENTITIES", "ENTITY")] {
        let Some(item) = all.get(item).cloned() else { continue };
        let t = SimpleType {
            name: Some(ExpandedName::xsd(name)),
            variety: Variety::List(item),
            derivation: Derivation::List,
            base: all.get("anySimpleType").cloned(),
            facets: Facets { min_length: Some(1), ..Facets::default() },
            version,
        };
        all.insert(name, Arc::new(t));
    }
    all
}

/// Whether the `assertion` facets are checked, and by what.
#[derive(Clone, Copy)]
enum Assertions<'h> {
    Ignore,
    Check(Option<&'h dyn AssertionHost>),
}

/// The built-in atomic types an XPath engine knows by name, as `'static` names (`anySimpleType` and `anyAtomicType` are not values'
/// types: their values are untyped).
fn builtin_static_name(local: &str) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "string",
        "boolean",
        "decimal",
        "float",
        "double",
        "duration",
        "dateTime",
        "time",
        "date",
        "gYearMonth",
        "gYear",
        "gMonthDay",
        "gDay",
        "gMonth",
        "hexBinary",
        "base64Binary",
        "anyURI",
        "QName",
        "NOTATION",
        "normalizedString",
        "token",
        "language",
        "NMTOKEN",
        "Name",
        "NCName",
        "ID",
        "IDREF",
        "ENTITY",
        "integer",
        "nonPositiveInteger",
        "negativeInteger",
        "long",
        "int",
        "short",
        "byte",
        "nonNegativeInteger",
        "unsignedLong",
        "unsignedInt",
        "unsignedShort",
        "unsignedByte",
        "positiveInteger",
        "yearMonthDuration",
        "dayTimeDuration",
        "dateTimeStamp",
    ];
    NAMES.iter().find(|n| **n == local).copied()
}
