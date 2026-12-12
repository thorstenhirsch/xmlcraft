//! The built-in types of XSD 1.1 (Part 2): the types it adds, the `explicitTimezone` facet, and the lexical spaces it changes. A type is
//! of the version of the built-in types it is made from, and XSD 1.0 is what it always was.

use std::sync::Arc;

use xmlcraft_datatypes::{
    FacetSpec, NoNamespaces, Setting, SimpleType, Temporal, TemporalKind, Variety, ViolationKind, XsdVersion, list_of, restrict, union_of,
};

fn v10(name: &str) -> Arc<SimpleType> {
    SimpleType::builtin_in(name, XsdVersion::V1_0).unwrap_or_else(|| panic!("no XSD 1.0 type {name}"))
}

fn v11(name: &str) -> Arc<SimpleType> {
    SimpleType::builtin_in(name, XsdVersion::V1_1).unwrap_or_else(|| panic!("no XSD 1.1 type {name}"))
}

fn ok(t: &SimpleType, lexical: &str) -> bool {
    t.validate(lexical, &NoNamespaces).is_ok()
}

fn timezone(value: &str, fixed: bool) -> FacetSpec {
    FacetSpec { explicit_timezone: Some(Setting { value: value.to_owned(), fixed }), ..FacetSpec::default() }
}

const ADDED: [&str; 5] = ["anyAtomicType", "dateTimeStamp", "dayTimeDuration", "error", "yearMonthDuration"];

#[test]
fn xsd_1_1_has_five_more_built_in_types_and_1_0_has_none_of_them() {
    let old = SimpleType::builtin_names_in(XsdVersion::V1_0);
    let new = SimpleType::builtin_names_in(XsdVersion::V1_1);
    assert_eq!(old, SimpleType::builtin_names());
    for name in ADDED {
        assert!(!old.contains(&name) && SimpleType::builtin(name).is_none(), "{name} is not XSD 1.0");
        assert!(new.contains(&name), "{name} is XSD 1.1");
    }
    assert_eq!(new.len(), old.len() + ADDED.len());
    assert!(new.iter().all(|n| v11(n).version() == XsdVersion::V1_1));
    assert!(old.iter().all(|n| v10(n).version() == XsdVersion::V1_0));
}

#[test]
fn the_primitive_types_of_1_1_are_restrictions_of_any_atomic_type() {
    let base_name = |t: &SimpleType| t.base().and_then(|b| b.name()).map(|n| n.local.clone());
    assert_eq!(base_name(&v11("decimal")).as_deref(), Some("anyAtomicType"));
    assert_eq!(base_name(&v11("anyAtomicType")).as_deref(), Some("anySimpleType"));
    assert_eq!(base_name(&v10("decimal")).as_deref(), Some("anySimpleType"));
    // Its values are any string, as anySimpleType's.
    assert!(ok(&v11("anyAtomicType"), "anything at all"));
    assert!(matches!(v11("anyAtomicType").variety(), Variety::Atomic(_)));
}

#[test]
fn no_value_is_valid_for_xs_error() {
    let error = v11("error");
    assert!(matches!(error.variety(), Variety::Union(members) if members.is_empty()));
    for lexical in ["", "0", "error", "anything"] {
        let violation = error.validate(lexical, &NoNamespaces).expect_err("xs:error has no values");
        assert_eq!(violation.kind, ViolationKind::Union);
        assert!(violation.message.contains("has no values"), "{}", violation.message);
    }
}

#[test]
fn a_date_time_stamp_has_a_time_zone_offset() {
    let stamp = v11("dateTimeStamp");
    assert!(ok(&stamp, "2026-12-12T10:00:00Z"));
    assert!(ok(&stamp, "2026-12-12T10:00:00+01:00"));
    let violation = stamp.validate("2026-12-12T10:00:00", &NoNamespaces).expect_err("no offset");
    assert_eq!((violation.kind, violation.kind.code()), (ViolationKind::ExplicitTimezone, "cvc-explicitTimezone-valid"));
    assert!(stamp.facets().fixed.explicit_timezone, "the facet is fixed (Part 2 §3.4.28)");
    // It is fixed: a restriction may not make the offset optional, and may say again that it is required.
    assert!(restrict(&stamp, None, &timezone("optional", false), &NoNamespaces).is_err());
    assert!(restrict(&stamp, None, &timezone("required", false), &NoNamespaces).is_ok());
}

#[test]
fn the_two_kinds_of_duration_hold_only_their_own_fields() {
    let months = v11("yearMonthDuration");
    let time = v11("dayTimeDuration");
    for (lexical, as_months, as_time) in [
        ("P1Y2M", true, false),
        ("-P3M", true, false),
        ("P1D", false, true),
        ("PT1H30M", false, true),
        ("P1DT2S", false, true),
        ("P1Y1D", false, false),
        ("P1MT1H", false, false),
        ("PT", false, false),
    ] {
        assert_eq!(ok(&months, lexical), as_months, "yearMonthDuration {lexical}");
        assert_eq!(ok(&time, lexical), as_time, "dayTimeDuration {lexical}");
    }
}

#[test]
fn explicit_timezone_requires_prohibits_or_allows_the_offset() {
    let date = v11("date");
    let required = restrict(&date, None, &timezone("required", false), &NoNamespaces).expect("a facet of date");
    let prohibited = restrict(&date, None, &timezone("prohibited", false), &NoNamespaces).expect("a facet of date");
    let optional = restrict(&date, None, &timezone(" optional ", false), &NoNamespaces).expect("a facet of date");
    assert!(ok(&required, "2026-12-12Z") && !ok(&required, "2026-12-12"));
    assert!(ok(&prohibited, "2026-12-12") && !ok(&prohibited, "2026-12-12-05:00"));
    assert!(ok(&optional, "2026-12-12") && ok(&optional, "2026-12-12Z"));
    // A base that requires or prohibits keeps it so; one that allows may be narrowed; a fixed one stays.
    assert!(restrict(&required, None, &timezone("optional", false), &NoNamespaces).is_err());
    assert!(restrict(&prohibited, None, &timezone("required", false), &NoNamespaces).is_err());
    assert!(restrict(&optional, None, &timezone("required", false), &NoNamespaces).is_ok());
    let fixed = restrict(&date, None, &timezone("optional", true), &NoNamespaces).expect("a facet of date");
    // Said again without `fixed`, it stays fixed.
    let again = restrict(&fixed, None, &timezone("optional", false), &NoNamespaces).expect("the same value");
    assert!(again.facets().fixed.explicit_timezone);
    assert!(restrict(&again, None, &timezone("required", false), &NoNamespaces).is_err());
    let errors = restrict(&fixed, None, &timezone("prohibited", false), &NoNamespaces).expect_err("fixed");
    assert!(errors.iter().any(|e| e.contains("fixes")), "{errors:?}");
}

#[test]
fn explicit_timezone_is_for_the_dates_and_times_of_1_1_only() {
    for name in ["dateTime", "time", "date", "gYearMonth", "gYear", "gMonthDay", "gDay", "gMonth"] {
        assert!(restrict(&v11(name), None, &timezone("required", false), &NoNamespaces).is_ok(), "{name}");
    }
    let errors = |base: &Arc<SimpleType>, value: &str| restrict(base, None, &timezone(value, false), &NoNamespaces).expect_err("refused");
    assert!(errors(&v11("decimal"), "required").iter().any(|e| e.contains("does not apply")));
    assert!(errors(&v11("duration"), "required").iter().any(|e| e.contains("does not apply")));
    assert!(errors(&v11("date"), "sometimes").iter().any(|e| e.contains("is not required, prohibited or optional")));
    assert!(errors(&v10("date"), "required").iter().any(|e| e.contains("XML Schema 1.1")));
}

#[test]
fn a_type_made_from_1_1_types_is_1_1() {
    let date = v11("date");
    let restricted = restrict(&date, None, &FacetSpec::default(), &NoNamespaces).expect("no facets");
    let list = list_of(&date, None).expect("a list of dates");
    let union = union_of(&[v10("string"), date.clone()], None).expect("a union");
    assert_eq!([restricted.version(), list.version(), union.version()], [XsdVersion::V1_1; 3]);
    // So a list of 1.1 dates reads the year 0000.
    assert!(ok(&list, "0000-01-01 2026-12-12"));
    assert!(!ok(&list_of(&v10("date"), None).expect("a list"), "0000-01-01 2026-12-12"));
    assert_eq!(list_of(&v10("date"), None).expect("a list").version(), XsdVersion::V1_0);
}

#[test]
fn plus_inf_is_a_float_and_a_double_in_1_1_only() {
    for name in ["float", "double"] {
        assert!(ok(&v11(name), "+INF"), "{name}");
        assert!(!ok(&v10(name), "+INF"), "{name}");
        let value = v11(name).validate("+INF", &NoNamespaces).expect("+INF");
        assert_eq!(value.canonical(), "INF");
        for other in ["INF", "-INF", "NaN", "1.5E2"] {
            assert!(ok(&v10(name), other) && ok(&v11(name), other), "{name} {other}");
        }
        assert!(!ok(&v11(name), "+NaN") && !ok(&v11(name), "+inf"), "{name}");
    }
}

#[test]
fn the_year_0000_is_1_bce_in_1_1_and_not_a_year_in_1_0() {
    for (name, lexical) in [("date", "0000-01-01"), ("dateTime", "0000-01-01T00:00:00"), ("gYear", "0000"), ("gYearMonth", "0000-12")] {
        assert!(!ok(&v10(name), lexical), "{name} {lexical} in 1.0");
        assert!(ok(&v11(name), lexical), "{name} {lexical} in 1.1");
        assert!(ok(&v11(name), &format!("-{lexical}")), "{name} -{lexical} in 1.1");
    }
    let read = |lexical: &str, version| Temporal::parse_in(TemporalKind::Date, lexical, version).expect("a date");
    // 1 BCE is 0000 in 1.1 and -0001 in 1.0; 2 BCE is -0001 and -0002. Each writes its own canonical form.
    let one_bce = read("0000-03-01", XsdVersion::V1_1);
    assert!(one_bce.equals(&read("-0001-03-01", XsdVersion::V1_0)));
    assert!(one_bce.equals(&read("-0000-03-01", XsdVersion::V1_1)));
    assert!(read("-0001-03-01", XsdVersion::V1_1).equals(&read("-0002-03-01", XsdVersion::V1_0)));
    assert_eq!(one_bce.canonical(), "0000-03-01");
    assert_eq!(read("-0000-03-01", XsdVersion::V1_1).canonical(), "0000-03-01");
    assert_eq!(read("-0001-03-01", XsdVersion::V1_0).canonical(), "-0001-03-01");
    assert_eq!(read("-0001-03-01", XsdVersion::V1_1).canonical(), "-0001-03-01");
    // Year 0 is a leap year (as 1 BCE is in the proleptic Gregorian calendar), and 1 CE is the year after it.
    assert!(ok(&v11("date"), "0000-02-29"));
    assert!(!ok(&v11("date"), "0001-02-29"));
    assert!(read("0000-12-31", XsdVersion::V1_1).compare(&read("0001-01-01", XsdVersion::V1_1)) == Some(std::cmp::Ordering::Less));
    assert!(Temporal::parse(TemporalKind::Date, "0000-01-01").is_none());
}

#[test]
fn an_any_uri_is_any_string_in_1_1() {
    for lexical in ["%zz", "a#b#c", "1http://x", "a b"] {
        assert!(ok(&v11("anyURI"), lexical), "{lexical}");
    }
    for lexical in ["%zz", "a#b#c"] {
        assert!(!ok(&v10("anyURI"), lexical), "{lexical}");
    }
    // A control character is not one XML allows as it stands: refused in both.
    for lexical in ["a\u{0}b", "a\u{7}b", "a\u{85}b"] {
        assert!(!ok(&v11("anyURI"), lexical) && !ok(&v10("anyURI"), lexical), "{lexical:?}");
    }
}

#[test]
fn the_version_that_read_a_date_is_not_part_of_its_equality_or_hash() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let hash = |t: &Temporal| {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    };
    let old = Temporal::parse_in(TemporalKind::Date, "2026-12-12Z", XsdVersion::V1_0).expect("a date");
    let new = Temporal::parse_in(TemporalKind::Date, "2026-12-12Z", XsdVersion::V1_1).expect("a date");
    assert_eq!(old, new);
    assert_eq!(hash(&old), hash(&new));
    // 2 BCE as each version writes it.
    let old = Temporal::parse_in(TemporalKind::Date, "-0002-01-01", XsdVersion::V1_0).expect("a date");
    let new = Temporal::parse_in(TemporalKind::Date, "-0001-01-01", XsdVersion::V1_1).expect("a date");
    assert_eq!(old, new);
    assert_eq!(hash(&old), hash(&new));
}
