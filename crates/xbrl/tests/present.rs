//! Labels and presentation trees, and the facts laid out by them.

use std::collections::HashMap;

use xmlcraft_xbrl::present::tables;
use xmlcraft_xbrl::read;
use xmlcraft_xbrl::taxonomy::{Loader, Taxonomy, load};

struct Files(HashMap<&'static str, String>);

impl Loader for Files {
    fn load(&mut self, location: &str, _: &str) -> Result<(String, String), String> {
        let key = location.rsplit('/').next().unwrap_or(location);
        self.0.get(key).map(|t| (format!("mem:{key}"), t.clone())).ok_or_else(|| format!("{location}: no such document"))
    }
}

const NS: &str = r#"xmlns:link="http://www.xbrl.org/2003/linkbase" xmlns:xlink="http://www.w3.org/1999/xlink""#;

fn schema() -> String {
    let concept = |name: &str, period: &str, extra: &str| {
        format!(
            r#"<xs:element name="{name}" id="eg_{name}" type="xbrli:monetaryItemType" substitutionGroup="xbrli:item" xbrli:periodType="{period}" {extra}/>"#
        )
    };
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xbrli="http://www.xbrl.org/2003/instance" {NS} targetNamespace="urn:eg">
  <xs:annotation><xs:appinfo>
    <link:linkbaseRef xlink:type="simple" xlink:href="lab.xml" xlink:role="http://www.xbrl.org/2003/role/labelLinkbaseRef"/>
    <link:linkbaseRef xlink:type="simple" xlink:href="pre.xml" xlink:role="http://www.xbrl.org/2003/role/presentationLinkbaseRef"/>
    <link:roleType roleURI="urn:eg/cash" id="cash"><link:definition>200 - Cash</link:definition><link:usedOn>link:presentationLink</link:usedOn></link:roleType>
    <link:roleType roleURI="urn:eg/sheet" id="sheet"><link:definition>100 - Balance sheet</link:definition><link:usedOn>link:presentationLink</link:usedOn></link:roleType>
  </xs:appinfo></xs:annotation>
  {}{}{}{}{}
</xs:schema>"#,
        concept("Statement", "duration", r#"abstract="true""#),
        concept("Assets", "instant", ""),
        concept("Land", "instant", ""),
        concept("Cash", "instant", ""),
        concept("Paid", "duration", ""),
    )
}

fn loc(name: &str) -> String {
    format!(r#"<link:loc xlink:type="locator" xlink:href="eg.xsd#eg_{name}" xlink:label="{name}"/>"#)
}

fn labels() -> String {
    let label = |concept: &str, id: &str, role: &str, lang: &str, text: &str| {
        format!(
            r#"<link:label xlink:type="resource" xlink:label="{id}" xlink:role="http://www.xbrl.org/2003/role/{role}" xml:lang="{lang}">{text}</link:label><link:labelArc xlink:type="arc" xlink:arcrole="http://www.xbrl.org/2003/arcrole/concept-label" xlink:from="{concept}" xlink:to="{id}"/>"#
        )
    };
    format!(
        r#"<link:linkbase {NS}><link:labelLink xlink:type="extended" xlink:role="http://www.xbrl.org/2003/role/link">{}{}{}{}{}{}{}{}
  <link:label xlink:type="resource" xlink:label="gone" xlink:role="http://www.xbrl.org/2003/role/label" xml:lang="en">Old name</link:label>
  <link:labelArc xlink:type="arc" xlink:arcrole="http://www.xbrl.org/2003/arcrole/concept-label" xlink:from="Land" xlink:to="gone"/>
  <link:labelArc xlink:type="arc" xlink:arcrole="http://www.xbrl.org/2003/arcrole/concept-label" xlink:from="Land" xlink:to="gone" use="prohibited" priority="1"/>
</link:labelLink></link:linkbase>"#,
        loc("Assets"),
        loc("Land"),
        loc("Cash"),
        label("Assets", "a_en", "label", "en", "Assets"),
        label("Assets", "a_de", "label", "de", "Vermögen"),
        label("Land", "l", "label", "en-GB", "Land"),
        label("Cash", "c", "label", "en", "Cash"),
        label("Cash", "cs", "periodStartLabel", "en", "Cash at the start"),
    )
}

fn presentation() -> String {
    let arc = |from: &str, to: &str, order: &str, extra: &str| {
        format!(
            r#"<link:presentationArc xlink:type="arc" xlink:arcrole="http://www.xbrl.org/2003/arcrole/parent-child" xlink:from="{from}" xlink:to="{to}" order="{order}" {extra}/>"#
        )
    };
    let preferred = |role: &str| format!(r#"preferredLabel="http://www.xbrl.org/2003/role/{role}""#);
    format!(
        r#"<link:linkbase {NS}>
<link:presentationLink xlink:type="extended" xlink:role="urn:eg/sheet">{}{}{}{}{}{}{}</link:presentationLink>
<link:presentationLink xlink:type="extended" xlink:role="urn:eg/cash">{}{}{}{}{}{}</link:presentationLink>
</link:linkbase>"#,
        loc("Statement"),
        loc("Assets"),
        loc("Land"),
        arc("Statement", "Assets", "2", ""),
        arc("Assets", "Land", "1", ""),
        // A cycle, and an arc that another one takes back.
        arc("Land", "Assets", "1", ""),
        arc("Statement", "Land", "1", r#"use="prohibited" priority="1""#) + &arc("Statement", "Land", "1", ""),
        loc("Statement"),
        loc("Cash"),
        loc("Paid"),
        arc("Statement", "Cash", "1", &preferred("periodStartLabel")),
        arc("Statement", "Paid", "2", ""),
        arc("Statement", "Cash", "3", &preferred("periodEndLabel")),
    )
}

fn taxonomy() -> Taxonomy {
    let mut files = Files(HashMap::from([("eg.xsd", schema()), ("lab.xml", labels()), ("pre.xml", presentation())]));
    let t = load(&["eg.xsd".to_owned()], "", &mut files);
    assert!(t.not_loaded.is_empty(), "{:?}", t.not_loaded);
    t
}

#[test]
fn a_concept_has_the_label_of_the_role_and_language_asked_for_or_the_nearest() {
    let t = taxonomy();
    assert_eq!(t.label("{urn:eg}Assets", None, "de"), Some("Vermögen"));
    assert_eq!(t.label("{urn:eg}Assets", None, "de-CH"), Some("Vermögen"));
    assert_eq!(t.label("{urn:eg}Assets", None, "fr"), Some("Assets"), "English when the language is not there");
    assert_eq!(t.label("{urn:eg}Land", None, "en"), Some("Land"), "a prohibited label is not one");
    let start = "http://www.xbrl.org/2003/role/periodStartLabel";
    assert_eq!(t.label("{urn:eg}Cash", Some(start), "en"), Some("Cash at the start"));
    assert_eq!(t.label("{urn:eg}Assets", Some(start), "en"), Some("Assets"), "the standard label when the role has none");
    assert_eq!(t.label("{urn:eg}Paid", None, "en"), None);
}

#[test]
fn presentation_trees_are_in_the_order_of_their_titles_and_arcs_without_cycles() {
    let t = taxonomy();
    type Listed<'a> = (Option<&'a str>, Vec<(usize, &'a str)>);
    let listed: Vec<Listed<'_>> = t
        .presentations
        .iter()
        .map(|p| (p.title.as_deref(), p.rows.iter().map(|r| (r.depth, r.concept.trim_start_matches("{urn:eg}"))).collect()))
        .collect();
    assert_eq!(
        listed,
        [
            (Some("100 - Balance sheet"), vec![(0, "Statement"), (1, "Assets"), (2, "Land")]),
            (Some("200 - Cash"), vec![(0, "Statement"), (1, "Cash"), (1, "Paid"), (1, "Cash")]),
        ]
    );
}

#[test]
fn facts_are_laid_out_by_period_with_opening_and_closing_balances_in_the_duration() {
    let instant = |id: &str, day: &str, extra: &str| {
        format!(
            r#"<xbrli:context id="{id}"><xbrli:entity><xbrli:identifier scheme="s">x</xbrli:identifier>{extra}</xbrli:entity><xbrli:period><xbrli:instant>{day}</xbrli:instant></xbrli:period></xbrli:context>"#
        )
    };
    let year = |id: &str, year: u32| {
        format!(
            r#"<xbrli:context id="{id}"><xbrli:entity><xbrli:identifier scheme="s">x</xbrli:identifier></xbrli:entity><xbrli:period><xbrli:startDate>{year}-01-01</xbrli:startDate><xbrli:endDate>{year}-12-31</xbrli:endDate></xbrli:period></xbrli:context>"#
        )
    };
    let fact = |name: &str, context: &str, value: &str| format!(r#"<eg:{name} contextRef="{context}" unitRef="u" decimals="0">{value}</eg:{name}>"#);
    let segment = r#"<xbrli:segment><d:member xmlns:d="urn:d" xmlns:xbrldi="http://xbrl.org/2006/xbrldi"/><xbrldi:explicitMember xmlns:xbrldi="http://xbrl.org/2006/xbrldi" dimension="eg:Axis">eg:Member</xbrldi:explicitMember></xbrli:segment>"#;
    let text = format!(
        r#"<xbrli:xbrl xmlns:xbrli="http://www.xbrl.org/2003/instance" {NS} xmlns:eg="urn:eg"><link:schemaRef xlink:type="simple" xlink:href="eg.xsd"/>
{}{}{}{}{}{}<xbrli:unit id="u"><xbrli:measure>xbrli:pure</xbrli:measure></xbrli:unit>{}{}{}{}{}{}{}{}</xbrli:xbrl>"#,
        instant("e24", "2024-12-31", ""),
        instant("e25", "2025-12-31", ""),
        instant("e23", "2023-12-31", ""),
        instant("part", "2025-12-31", segment),
        year("y24", 2024),
        year("y25", 2025),
        fact("Assets", "e25", "100"),
        fact("Assets", "e24", "90"),
        fact("Land", "part", "7"),
        fact("Cash", "e23", "1"),
        fact("Cash", "e24", "2"),
        fact("Cash", "e25", "3"),
        fact("Paid", "y25", "4"),
        fact("Paid", "y24", "5"),
    );
    let instance = read(&text).expect("reads");
    let t = taxonomy();
    let tables = tables(&instance, &t, "en");
    let value = |i: &Option<usize>| i.and_then(|i| instance.facts.get(i)).map(|f| f.value.as_str());
    type Row<'a> = (&'a str, Vec<Option<&'a str>>);
    let shown = |n: usize| {
        let table = &tables[n];
        let columns: Vec<&str> = table.columns.iter().map(|c| c.period.as_str()).collect();
        let rows: Vec<Row<'_>> = table.rows.iter().map(|r| (r.label.as_deref().unwrap_or("-"), r.values.iter().map(value).collect())).collect();
        (columns, rows, table.left_out)
    };
    let (columns, rows, left_out) = shown(0);
    assert_eq!(columns, ["2025-12-31", "2024-12-31"]);
    assert_eq!(rows, [("-", vec![None, None]), ("Assets", vec![Some("100"), Some("90")]), ("Land", vec![None, None])]);
    assert_eq!(left_out, 1, "the fact with a dimension");
    let (columns, rows, left_out) = shown(1);
    assert_eq!(columns, ["2025-01-01 – 2025-12-31", "2024-01-01 – 2024-12-31"]);
    assert_eq!(
        rows,
        [
            ("-", vec![None, None]),
            ("Cash at the start", vec![Some("2"), Some("1")]),
            ("-", vec![Some("4"), Some("5")]),
            ("Cash", vec![Some("3"), Some("2")]),
        ]
    );
    assert_eq!(left_out, 0);
}

#[test]
fn a_tree_of_many_parents_ends_at_the_bound() {
    // Each concept is under both of the two above it: the tree doubles at every level.
    let mut concepts = String::new();
    let mut locs = String::new();
    let mut arcs = String::new();
    for i in 0..40 {
        for side in ["a", "b"] {
            concepts.push_str(&format!(r#"<xs:element name="{side}{i}" id="eg_{side}{i}"/>"#));
            locs.push_str(&loc(&format!("{side}{i}")));
            if i > 0 {
                for above in ["a", "b"] {
                    arcs.push_str(&format!(r#"<link:presentationArc xlink:type="arc" xlink:arcrole="http://www.xbrl.org/2003/arcrole/parent-child" xlink:from="{above}{}" xlink:to="{side}{i}"/>"#, i - 1));
                }
            }
        }
    }
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" {NS} targetNamespace="urn:eg"><xs:annotation><xs:appinfo><link:presentationLink xlink:type="extended" xlink:role="urn:eg/wide">{locs}{arcs}</link:presentationLink></xs:appinfo></xs:annotation>{concepts}</xs:schema>"#
    );
    let t = load(&["eg.xsd".to_owned()], "", &mut Files(HashMap::from([("eg.xsd", schema)])));
    assert_eq!(t.presentations.iter().map(|p| p.rows.len()).sum::<usize>(), 100_000);
}
