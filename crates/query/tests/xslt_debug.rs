//! The XSLT debugger: template rules as stops with the node they were applied to, breakpoints at places in the stylesheet, stepping,
//! the state at a stop, and sessions that end when asked.

use std::time::Duration;

use xmlcraft_query::debug::{Action, DebugState, Debugger, EventKind, Session, Settings, Status};
use xmlcraft_query::{Limits, Param, ParamValue, Phase};

const WAIT: Duration = Duration::from_secs(10);

const SHOP: &str = "<shop><item><price>20</price><name>a</name></item><item><price>5</price><name>b</name></item><item><price>30</price><name>c</name></item></shop>";

const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:param name="min" select="10"/>
  <xsl:template match="/"><out><xsl:apply-templates select="shop/item[price &gt; $min]"/></out></xsl:template>
  <xsl:template match="item">
    <x><xsl:value-of select="name"/></x>
  </xsl:template>
</xsl:stylesheet>"#;

fn start(settings: Settings) -> Session {
    Debugger::start_xslt(SHOP, SHEET, &[], settings).expect("compiles")
}

fn at_text(state: &DebugState) -> String {
    state.at.as_ref().map(|a| a.text.clone()).unwrap_or_default()
}

fn run_through(session: &Session, action: Action) -> (Vec<DebugState>, DebugState) {
    let mut stops = Vec::new();
    let mut state = session.wait(WAIT);
    while state.status == Status::Paused {
        assert!(stops.len() < 2000, "too many stops");
        stops.push(state.clone());
        assert!(session.step(action));
        state = session.wait(WAIT);
    }
    (stops, state)
}

#[test]
fn a_breakpoint_on_a_template_stops_there_with_the_node_it_matched() {
    let at = SHEET.find("<xsl:template match=\"item\"").expect("there");
    let session = start(Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() });
    let mut matched = Vec::new();
    let (stops, end) = run_through(&session, Action::Continue);
    for s in &stops {
        assert_eq!(at_text(s), "template match=\"item\"");
        let a = s.at.as_ref().expect("at");
        assert_eq!(a.kind, EventKind::Enter);
        assert!(SHEET[a.span.clone()].starts_with("<xsl:template match=\"item\">"), "its start tag");
        let rule = s.templates.first().expect("the rule");
        assert_eq!(rule.label, "match=\"item\"");
        let node = rule.node.as_ref().expect("a node");
        matched.push((node.path.clone().unwrap_or_default(), rule.position, rule.last));
        assert!(node.span.is_some(), "a node of the document, placed in its text");
        assert_eq!(s.context.as_ref().map(|c| c.item.path.clone()), Some(node.path.clone()), "the context is the matched node");
        assert_eq!(s.templates.len(), 2, "inside the rule for the document");
        assert_eq!(s.templates[1].label, "match=\"/\"");
        assert_eq!(s.call_stack.len(), 3, "two rules and the transformation");
        assert!(s.call_stack[0].function.starts_with("template match=\"item\" on /shop[1]/item["), "{}", s.call_stack[0].function);
        assert_eq!(s.breakpoints.len(), 1);
        assert!(s.variables.iter().any(|v| v.name == "$min" && v.items.first().is_some_and(|i| i.text == "10")), "the parameter");
    }
    assert_eq!(matched, [("/shop[1]/item[1]".to_owned(), Some(1), Some(2)), ("/shop[1]/item[3]".to_owned(), Some(2), Some(2))]);
    assert_eq!(end.status, Status::Finished);
    let result = end.result.expect("a result").expect("runs");
    assert_eq!(result.items.first().map(|i| i.text.as_str()), Some("<out><x>a</x><x>c</x></out>"));
}

#[test]
fn a_breakpoint_in_an_expression_stops_at_its_part_with_the_output_so_far() {
    let at = SHEET.find("select=\"name\"").expect("there") + 8;
    let session = start(Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() });
    let first = session.wait(WAIT);
    assert_eq!(first.status, Status::Paused);
    let a = first.at.as_ref().expect("at");
    assert_eq!((&SHEET[a.span.clone()], a.text.as_str()), ("name", "name"));
    assert!(first.partial.iter().any(|i| i.text.contains("<x")) || first.partial.is_empty(), "built nodes, if any, are shown");
    assert!(session.step(Action::Continue));
    let second = session.wait(WAIT);
    assert_eq!(second.status, Status::Paused);
    assert!(second.partial_count >= 1, "the first item's <x> is built: {:?}", second.partial);
    session.stop();
    let end = session.wait(WAIT);
    assert_eq!(end.status, Status::Stopped);
}

#[test]
fn stepping_into_visits_rules_and_parts_and_over_a_rule_skips_its_body() {
    let session = start(Settings::default());
    let (stops, end) = run_through(&session, Action::Into);
    assert_eq!(end.status, Status::Finished);
    let texts: Vec<String> = stops.iter().map(at_text).collect();
    assert_eq!(texts.first().map(String::as_str), Some("template match=\"/\""), "the first rule first: {texts:?}");
    assert_eq!(texts.iter().filter(|t| *t == "template match=\"item\"").count(), 2);
    assert_eq!(texts.iter().filter(|t| *t == "name").count(), 2, "{texts:?}");
    for s in &stops {
        let a = s.at.as_ref().expect("at");
        assert!(a.span.end <= SHEET.len());
    }
    // Over the item rule: the next stop is the next rule, not its `name`.
    let session = start(Settings {
        breakpoints: vec![SHEET.find("<xsl:template match=\"item\"").expect("there")],
        stop_at_start: false,
        ..Settings::default()
    });
    let first = session.wait(WAIT);
    assert_eq!(at_text(&first), "template match=\"item\"");
    assert!(session.step(Action::Over));
    let next = session.wait(WAIT);
    assert_eq!(at_text(&next), "template match=\"item\"", "the next item's rule");
    assert_eq!(next.templates.first().and_then(|t| t.position), Some(2));
}

#[test]
fn parameters_and_errors() {
    let given = [Param { name: "min".into(), value: ParamValue::Number("25".into()) }];
    let session = Debugger::start_xslt(SHOP, SHEET, &given, Settings { stop_at_start: false, ..Settings::default() }).expect("compiles");
    let end = session.wait(WAIT);
    assert_eq!(end.result.expect("ended").expect("runs").items.first().map(|i| i.text.clone()), Some("<out><x>c</x></out>".to_owned()));
    let e = Debugger::start_xslt(SHOP, "<nope", &[], Settings::default()).err().expect("refused");
    assert_eq!(e.phase, Phase::Compile);
    let session = Debugger::start_xslt("<shop>", SHEET, &[], Settings::default()).expect("the stylesheet compiles");
    let end = session.wait(WAIT);
    assert_eq!(end.result.expect("ended").expect_err("unreadable").phase, Phase::Document);
}

#[test]
fn a_runaway_or_self_applying_stylesheet_ends_without_hanging() {
    let runaway = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:template match="/"><xsl:value-of select="string-join(for $i in 1 to 10000000 return string($i))"/></xsl:template>
</xsl:stylesheet>"#;
    let limits = Limits { max_instructions: 10_000, ..Limits::default() };
    let session = Debugger::start_xslt("<r/>", runaway, &[], Settings { stop_at_start: false, limits, ..Settings::default() }).expect("compiles");
    let end = session.wait(WAIT);
    assert_eq!(end.status, Status::Stopped);
    assert!(end.result.expect("ended").expect_err("stopped").message.contains("limit"));
    let recursive = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:template match="/"><xsl:apply-templates select="r"/></xsl:template>
  <xsl:template match="r"><xsl:apply-templates select="."/></xsl:template>
</xsl:stylesheet>"#;
    let session = Debugger::start_xslt("<r/>", recursive, &[], Settings { stop_at_start: false, ..Settings::default() }).expect("compiles");
    let end = session.wait(WAIT);
    assert_eq!(end.status, Status::Finished);
    assert!(end.result.expect("ended").is_err(), "too deep is an error");
    // A paused session that is dropped ends.
    let session = start(Settings::default());
    assert_eq!(session.wait(WAIT).status, Status::Paused);
    drop(session);
}

const LOOP: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:template match="/">
    <list>
      <xsl:for-each select="shop/item">
        <xsl:variable name="p" select="price * 2"/>
        <xsl:if test="$p &gt; 20">
          <li><xsl:value-of select="name"/></li>
        </xsl:if>
      </xsl:for-each>
    </list>
  </xsl:template>
</xsl:stylesheet>"#;

fn line_of(text: &str, needle: &str) -> usize {
    text.find(needle).map(|i| text[..i].rfind('\n').map_or(0, |n| n + 1)).expect("there")
}

#[test]
fn instructions_are_stops_of_their_own_at_their_start_tags() {
    let session = Debugger::start_xslt(SHOP, LOOP, &[], Settings::default()).expect("compiles");
    let (stops, end) = run_through(&session, Action::Into);
    assert_eq!(end.status, Status::Finished);
    let instructions: Vec<String> = stops
        .iter()
        .filter_map(|s| s.at.as_ref())
        .filter(|a| a.kind == EventKind::Enter && (a.text.starts_with("xsl:") || a.text.starts_with('<')))
        .map(|a| a.text.clone())
        .collect();
    assert_eq!(instructions.iter().filter(|t| *t == "<li>").count(), 2, "items a and c: {instructions:?}");
    assert_eq!(instructions.iter().filter(|t| t.as_str() == "xsl:if test=\"$p > 20\"").count(), 3);
    assert_eq!(instructions.first().map(String::as_str), Some("<list>"));
    for s in &stops {
        let a = s.at.as_ref().expect("at");
        if a.text == "xsl:for-each select=\"shop/item\"" {
            assert!(LOOP[a.span.clone()].starts_with("<xsl:for-each select=\"shop/item\">"), "its start tag");
            assert_eq!(a.depth, 2, "inside <list>");
        }
    }
}

#[test]
fn stepping_over_an_instruction_skips_its_body_and_out_leaves_it() {
    let session = Debugger::start_xslt(SHOP, LOOP, &[], Settings::default()).expect("compiles");
    // Into the rule, <list>, then the for-each.
    let mut state = session.wait(WAIT);
    while state.status == Status::Paused && at_text(&state) != "xsl:for-each select=\"shop/item\"" {
        assert!(session.step(Action::Into));
        state = session.wait(WAIT);
    }
    assert_eq!(state.status, Status::Paused, "stops at the for-each");
    assert!(session.step(Action::Over));
    let after = session.wait(WAIT);
    // Over the for-each: its body is skipped; the next stop is at its level or above (the end of <list>, or the end).
    if let Some(a) = after.at.as_ref() {
        assert!(a.depth <= 2, "not inside the loop: {a:?}");
    }
    let session = Debugger::start_xslt(SHOP, LOOP, &[], Settings::default()).expect("compiles");
    let mut state = session.wait(WAIT);
    while state.status == Status::Paused && at_text(&state) != "<li>" {
        assert!(session.step(Action::Into));
        state = session.wait(WAIT);
    }
    assert_eq!(state.at.as_ref().map(|a| a.depth), Some(4));
    assert!(session.step(Action::Out));
    let out = session.wait(WAIT);
    let a = out.at.as_ref().expect("a stop");
    assert!(a.depth < 4 && a.kind == EventKind::Exit, "it stops where an instruction around it ends: {a:?}");
}

#[test]
fn a_breakpoint_on_an_instruction_line_stops_there_with_its_variables() {
    let at = line_of(LOOP, "<li>");
    let session =
        Debugger::start_xslt(SHOP, LOOP, &[], Settings { breakpoints: vec![at], stop_at_start: false, ..Settings::default() }).expect("compiles");
    let (stops, end) = run_through(&session, Action::Continue);
    assert_eq!(end.status, Status::Finished);
    assert_eq!(stops.len(), 2, "once per item over 20");
    let first = &stops[0];
    assert_eq!(at_text(first), "<li>");
    assert!(first.breakpoints.iter().any(|b| LOOP[b.clone()].starts_with("<li>")), "{:?}", first.breakpoints);
    let p = first.variables.iter().find(|v| v.name == "$p").expect("the variable is in scope");
    assert_eq!(p.items.first().map(|i| i.text.as_str()), Some("40"));
    assert_eq!(first.context.as_ref().and_then(|c| c.position), Some(1), "the loop's item");
    assert_eq!(stops[1].variables.iter().find(|v| v.name == "$p").and_then(|v| v.items.first()).map(|i| i.text.as_str()), Some("60"));
}

#[test]
fn a_rule_that_applies_itself_deeply_is_followed_without_growing_without_bound() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="3.0">
  <xsl:template match="/"><xsl:apply-templates select="*"/></xsl:template>
  <xsl:template match="*"><d><xsl:apply-templates select="*"/></d></xsl:template>
</xsl:stylesheet>"#;
    let xml = format!("{}{}", "<a>".repeat(3000), "</a>".repeat(3000));
    let session = Debugger::start_xslt(&xml, sheet, &[], Settings { stop_at_start: false, ..Settings::default() }).expect("compiles");
    let end = session.wait(Duration::from_secs(120));
    assert!(matches!(end.status, Status::Finished | Status::Stopped), "{:?}", end.status);
    assert!(end.result.is_some());
}

/// Stylesheet functions, keys, attribute sets, grouping and numbering run under the debugger and give what they give without it.
#[test]
fn a_stylesheet_with_functions_keys_and_groups_is_stepped_through() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:f="urn:f" version="3.0" exclude-result-prefixes="f">
  <xsl:key name="k" match="item" use="name"/>
  <xsl:attribute-set name="s"><xsl:attribute name="v" select="1"/></xsl:attribute-set>
  <xsl:function name="f:double"><xsl:param name="n"/><xsl:sequence select="$n * 2"/></xsl:function>
  <xsl:template match="/">
    <out xsl:use-attribute-sets="s">
      <xsl:for-each-group select="shop/item" group-by="price &gt; 10">
        <g n="{f:double(count(current-group()))}"><xsl:number value="position()" format="i"/></g>
      </xsl:for-each-group>
      <xsl:value-of select="key('k', 'b')/price"/>
    </out>
  </xsl:template>
</xsl:stylesheet>"#;
    let expected = "<out xmlns:f=\"urn:f\" v=\"1\"><g n=\"4\">i</g><g n=\"2\">ii</g>5</out>";
    let session = Debugger::start_xslt(SHOP, sheet, &[], Settings::default()).expect("compiles");
    let (stops, end) = run_through(&session, Action::Into);
    assert_eq!(end.status, Status::Finished);
    let result = end.result.expect("a result").expect("runs");
    let text = result.items.first().map(|i| i.text.clone()).unwrap_or_default();
    assert!(text.ends_with(&expected[expected.find("v=").unwrap_or(0)..]), "{text}");
    let entered: Vec<&str> = stops.iter().filter_map(|s| s.at.as_ref()).filter(|a| a.kind == EventKind::Enter).map(|a| a.text.as_str()).collect();
    assert!(entered.contains(&"xsl:for-each-group select=\"shop/item\""), "{entered:?}");
    assert_eq!(entered.iter().filter(|t| t.starts_with("xsl:number")).count(), 2, "{entered:?}");
}
