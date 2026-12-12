//! Simple types: the built-in ones and the machinery to check a lexical representation against any of them.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use xmlcraft_pattern::Pattern;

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

    /// Check a lexical representation and give the value it stands for. A violation says what is wrong with it.
    pub fn validate(&self, lexical: &str, ns: &dyn NamespaceContext) -> Result<Value, Violation> {
        match &self.variety {
            Variety::Atomic(primitive) => self.validate_atomic(*primitive, lexical, ns),
            Variety::List(item) => self.validate_list(item, lexical, ns),
            Variety::Union(members) => self.validate_union(members, lexical, ns),
        }
    }

    fn validate_atomic(&self, primitive: Primitive, lexical: &str, ns: &dyn NamespaceContext) -> Result<Value, Violation> {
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

    fn validate_list(&self, item: &Arc<SimpleType>, lexical: &str, ns: &dyn NamespaceContext) -> Result<Value, Violation> {
        let normalised = Whitespace::Collapse.apply(lexical);
        let steps = self.steps();
        for step in steps.iter().rev() {
            step.facets.check_patterns(&normalised).map_err(|v| step.lexical_if_builtin(&normalised, v))?;
        }
        let mut values = Vec::new();
        for (i, part) in normalised.split(' ').filter(|p| !p.is_empty()).enumerate() {
            values.push(item.validate(part, ns).map_err(|v| Violation::new(v.kind, format!("item {}: {}", i + 1, v.message)))?);
        }
        let value = Value::List(values);
        for step in steps.iter().rev() {
            step.facets.check_value(&value)?;
        }
        Ok(value)
    }

    fn validate_union(&self, members: &[Arc<SimpleType>], lexical: &str, ns: &dyn NamespaceContext) -> Result<Value, Violation> {
        let steps = self.steps();
        for step in steps.iter().rev() {
            step.facets.check_patterns(lexical)?;
        }
        let mut reasons = Vec::new();
        let mut found = None;
        for member in members {
            match member.validate(lexical, ns) {
                Ok(value) => {
                    found = Some(value);
                    break;
                }
                Err(v) => reasons.push(format!("{}: {}", member.describe(), v.message)),
            }
        }
        let Some(value) = found else {
            if members.is_empty() {
                // `xs:error` (XSD 1.1): a union of nothing, which no value is valid for.
                return Err(Violation::new(ViolationKind::Union, format!("'{lexical}' is not valid: {} has no values", self.describe())));
            }
            return Err(Violation::new(ViolationKind::Union, format!("'{lexical}' is valid for none of the member types ({})", reasons.join("; "))));
        };
        for step in steps.iter().rev() {
            step.facets.check_value(&value)?;
        }
        Ok(value)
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
