//! The XSLT profiler: how often each template rule and each part of the stylesheet's expressions ran, what it cost, and where it is.

use proptest::prelude::*;
use xmlcraft_query::{Limits, Param, ParamValue, Phase, XsltProfile, xslt_profile};

const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:param name="min" select="1"/>
  <xsl:template match="/"><out><xsl:apply-templates select="shop/item[price &gt; $min]"/></out></xsl:template>
  <xsl:template match="item"><x><xsl:value-of select="name"/></x></xsl:template>
</xsl:stylesheet>"#;

fn shop(n: usize) -> String {
    let items: String = (1..=n).map(|i| format!("<item><price>{i}</price><name>n{i}</name></item>")).collect();
    format!("<shop>{items}</shop>")
}

fn template<'p>(p: &'p XsltProfile, label: &str) -> &'p xmlcraft_query::TemplateProfile {
    p.templates.iter().find(|t| t.template.label == label).unwrap_or_else(|| panic!("no template {label:?}"))
}

#[test]
fn templates_are_counted_where_they_are_and_the_self_costs_add_up_to_the_run() {
    let p = xslt_profile(&shop(10), SHEET, &[], &Limits::default());
    let result = p.profile.result.as_ref().expect("runs");
    assert_eq!(result.count, 1);
    assert_eq!(p.output.as_deref().map(|o| o.matches("<x>").count()), Some(9), "items 2 to 10");
    assert!(p.templates_placed);
    let root = template(&p, "match=\"/\"");
    let item = template(&p, "match=\"item\"");
    assert_eq!((root.hits, item.hits), (1, 9));
    assert_eq!(root.line, Some(3));
    let span = root.template.span.clone().expect("placed");
    assert!(SHEET[span].starts_with("<xsl:template match=\"/\">"), "the start tag");
    // The total of the outer rule holds the inner one's.
    assert!(root.total_instructions >= root.self_instructions + item.total_instructions);
    assert_eq!(item.total_instructions, item.self_instructions, "the item rule applies nothing");
    let own: u64 = p.templates.iter().map(|t| t.self_instructions).sum::<u64>() + p.outside_instructions;
    assert_eq!(own, p.profile.instructions, "every instruction is charged once");
    assert_eq!(p.templates.first().map(|t| t.template.label.as_str()), Some("match=\"/\""), "the stylesheet's rules first");
}

#[test]
fn the_parts_of_the_expressions_are_counted_at_their_places_in_the_stylesheet() {
    let p = xslt_profile(&shop(10), SHEET, &[], &Limits::default());
    let find = |text: &str| {
        p.profile
            .nodes
            .iter()
            .find(|n| SHEET.get(n.span.clone()) == Some(text))
            .unwrap_or_else(|| panic!("no part {text:?} in {:?}", p.profile.nodes.iter().map(|n| (&n.text, n.span.clone())).collect::<Vec<_>>()))
    };
    // (A path is its steps: the engine gives the whole path no place of its own.)
    let step = find("item[price &gt; $min]");
    assert_eq!(step.depth, 0);
    assert_eq!(step.text, "3: item[price &gt; $min]  (apply-templates/@select)");
    let predicate = find("price &gt; $min");
    assert_eq!(predicate.hits, 10, "tested on each item");
    assert_eq!(predicate.items, 9);
    assert_eq!(find("$min").text, "3: $min", "the parameter's reference, though the engine ran its value");
    assert_eq!(find("name").hits, 9, "once in each rule applied");
    for n in &p.profile.nodes {
        assert!(n.span.end <= SHEET.len() && SHEET.is_char_boundary(n.span.start) && SHEET.is_char_boundary(n.span.end));
    }
}

#[test]
fn parameters_are_run_with_their_values() {
    let given = [Param { name: "min".into(), value: ParamValue::Number("8".into()) }];
    let p = xslt_profile(&shop(10), SHEET, &given, &Limits::default());
    assert_eq!(template(&p, "match=\"item\"").hits, 2);
    let unknown = [Param { name: "nope".into(), value: ParamValue::Number("8".into()) }];
    let e = xslt_profile(&shop(1), SHEET, &unknown, &Limits::default()).profile.result.expect_err("not declared");
    assert_eq!(e.phase, Phase::Compile);
}

const RUNAWAY: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:template match="/"><xsl:value-of select="string-join(for $i in 1 to 10000000 return string($i))"/></xsl:template>
</xsl:stylesheet>"#;

#[test]
fn a_runaway_stylesheet_is_stopped_at_the_limits() {
    let p = xslt_profile("<r/>", RUNAWAY, &[], &Limits { max_instructions: 20_000, ..Limits::default() });
    assert!(p.profile.stopped, "{:?} {}", p.profile.result, p.profile.instructions);
    assert_eq!(p.profile.instructions, 20_000);
    assert!(p.profile.result.expect_err("stopped").message.contains("20000 instructions"));
    let started = std::time::Instant::now();
    let p = xslt_profile("<r/>", RUNAWAY, &[], &Limits { max_instructions: u64::MAX, max_millis: Some(50) });
    assert!(p.profile.stopped && started.elapsed().as_secs() < 20, "the time limit stops it");
    assert!(p.profile.result.expect_err("stopped").message.contains("ms"));
}

#[test]
fn a_rule_that_applies_itself_too_deeply_is_an_error_not_a_crash() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:template match="/"><xsl:apply-templates select="r"/></xsl:template>
  <xsl:template match="r"><xsl:apply-templates select="."/></xsl:template>
</xsl:stylesheet>"#;
    // (On a thread with a small stack, as a worker may have.)
    let p = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || xslt_profile("<r/>", sheet, &[], &Limits::default()))
        .expect("spawns")
        .join()
        .expect("no crash");
    assert!(p.profile.result.is_err());
    let r = template(&p, "match=\"r\"");
    assert!(r.hits > 10);
    assert!(r.total_instructions <= p.profile.instructions, "a rule inside itself is counted once");
}

#[test]
fn what_cannot_be_read_or_compiled_says_so() {
    assert_eq!(xslt_profile("<r/>", "<nope", &[], &Limits::default()).profile.result.expect_err("x").phase, Phase::Compile);
    let unsupported = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0"><xsl:template name="n"/></xsl:stylesheet>"#;
    assert_eq!(xslt_profile("<r/>", unsupported, &[], &Limits::default()).profile.result.expect_err("x").phase, Phase::Compile);
    assert_eq!(xslt_profile("<r>", SHEET, &[], &Limits::default()).profile.result.expect_err("x").phase, Phase::Document);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// Whatever the stylesheet, the profiler does not panic, its places are inside the stylesheet, and the self costs add up.
    #[test]
    fn any_stylesheet_profiles_without_panicking(select in "[a-z/@.()\\[\\]0-9 <>&;$=']{0,30}", n in 0usize..5) {
        let sheet = format!(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0"><xsl:template match="/"><o><xsl:value-of select="{select}"/><xsl:apply-templates select="//item"/></o></xsl:template><xsl:template match="item"><xsl:if test="{select}">y</xsl:if></xsl:template></xsl:stylesheet>"#
        );
        let p = xslt_profile(&shop(n), &sheet, &[], &Limits { max_instructions: 100_000, ..Limits::default() });
        for node in &p.profile.nodes {
            prop_assert!(node.span.end <= sheet.len());
            prop_assert!(sheet.is_char_boundary(node.span.start) && sheet.is_char_boundary(node.span.end));
        }
        if p.profile.result.is_ok() {
            let own: u64 = p.templates.iter().map(|t| t.self_instructions).sum::<u64>() + p.outside_instructions;
            prop_assert_eq!(own, p.profile.instructions);
        }
    }
}
