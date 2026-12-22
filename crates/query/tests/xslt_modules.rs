//! Stylesheets in several modules (`xsl:include`, `xsl:import`, `xsl:apply-imports`, `xsl:next-match`), the files a stylesheet
//! reads (`document()`, `doc()`), and what goes with them.

use std::sync::Arc;

use xmlcraft_query::debug::{Debugger, Settings};
use xmlcraft_query::{Limits, Param, ParamValue, Sources, XsltFile, XsltFiles, declared_params_from, transform_from, xslt_profile_from};

const XSL: &str = r#"xmlns:xsl="http://www.w3.org/1999/XSL/Transform""#;

/// Files held in memory, by their location; a reference is relative to the folder of the module that writes it.
struct Memory(Vec<(&'static str, String)>);

impl XsltFiles for Memory {
    fn read(&self, href: &str, base: &str) -> Result<XsltFile, String> {
        let folder = base.rsplit_once('/').map_or("", |(folder, _)| folder);
        let mut parts: Vec<&str> = folder.split('/').filter(|p| !p.is_empty()).collect();
        for part in href.split('/') {
            match part {
                "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        let location = parts.join("/");
        let (_, text) = self.0.iter().find(|(l, _)| *l == location).ok_or_else(|| format!("no file {location}"))?;
        Ok(XsltFile { location, bytes: text.clone().into_bytes() })
    }
}

fn sheet(body: &str) -> String {
    format!(r#"<xsl:stylesheet version="3.0" {XSL}><xsl:output omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#)
}

/// A module without the output declaration of [`sheet`].
fn module(body: &str) -> String {
    format!(r#"<xsl:stylesheet version="3.0" {XSL}>{body}</xsl:stylesheet>"#)
}

fn sources(files: &[(&'static str, String)]) -> Sources {
    Sources { stylesheet: "s/main.xsl".to_owned(), document: "d/in.xml".to_owned(), files: Some(Arc::new(Memory(files.to_vec()))) }
}

fn run(xml: &str, main: &str, files: &[(&'static str, String)]) -> Result<String, String> {
    transform_from(xml, main, &[], &sources(files)).map(|t| t.text).map_err(|e| e.message)
}

fn ok(xml: &str, main: &str, files: &[(&'static str, String)]) -> String {
    match run(xml, main, files) {
        Ok(text) => text,
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn includes_and_imports_with_precedence() {
    let main = sheet(
        r#"<xsl:import href="base.xsl"/><xsl:include href="parts/inc.xsl"/>
           <xsl:variable name="who" select="'main'"/>
           <xsl:template match="/"><o who="{$who}"><xsl:apply-templates/><xsl:call-template name="t"/></o></xsl:template>"#,
    );
    let base = module(
        r#"<xsl:variable name="who" select="'base'"/>
           <xsl:variable name="only" select="'base-only'"/>
           <xsl:template match="item" priority="100"><base/></xsl:template>
           <xsl:template match="other"><base-other v="{$only}"/></xsl:template>
           <xsl:template name="t"><base-t/></xsl:template>"#,
    );
    let inc = module(r#"<xsl:template match="item"><inc who="{$who}"/></xsl:template><xsl:template name="t"><inc-t/></xsl:template>"#);
    // The including module's level wins over the imported one, whatever the priority; the imported one serves what nothing else
    // has.
    assert_eq!(
        ok("<r><item/><other/></r>", &main, &[("s/base.xsl", base), ("s/parts/inc.xsl", inc)]),
        r#"<o who="main"><inc who="main"/><base-other v="base-only"/><inc-t/></o>"#
    );
}

#[test]
fn a_later_import_wins_over_an_earlier_one() {
    let main = sheet(r#"<xsl:import href="a.xsl"/><xsl:import href="b.xsl"/><xsl:template match="/"><o><xsl:apply-templates/></o></xsl:template>"#);
    let a = module(r#"<xsl:template match="r"><a/></xsl:template>"#);
    let b = module(r#"<xsl:template match="r"><b/></xsl:template>"#);
    assert_eq!(ok("<r/>", &main, &[("s/a.xsl", a), ("s/b.xsl", b)]), "<o><b/></o>");
}

#[test]
fn apply_imports_and_next_match() {
    let main = sheet(
        r#"<xsl:import href="base.xsl"/>
           <xsl:template match="item" priority="2"><two><xsl:next-match><xsl:with-param name="p" select="'from two'"/></xsl:next-match></two></xsl:template>
           <xsl:template match="item" priority="1"><xsl:param name="p"/><one p="{$p}"><xsl:apply-imports/></one></xsl:template>
           <xsl:template match="text()[. = 'x']"><x><xsl:next-match/></x></xsl:template>"#,
    );
    let base = module(r#"<xsl:template match="item"><base n="{@n}" at="{position()}"><xsl:apply-templates/></base></xsl:template>"#);
    // Each next rule in turn, the imported one last, then the built-in rule for text.
    assert_eq!(
        ok("<r><item n=\"1\">x</item></r>", &main, &[("s/base.xsl", base)]),
        r#"<two><one p="from two"><base n="1" at="1"><x>x</x></base></one></two>"#
    );
}

#[test]
fn next_match_takes_each_rule_of_a_union_once() {
    let main = sheet(
        r#"<xsl:template match="item | *" priority="2"><u><xsl:next-match/></u></xsl:template>
           <xsl:template match="item" priority="1"><i/></xsl:template>"#,
    );
    assert_eq!(ok("<item/>", &main, &[]), "<u><i/></u>");
}

#[test]
fn documents_are_read_beside_the_module_and_the_source() {
    let main = sheet(
        r#"<xsl:include href="parts/inc.xsl"/>
           <xsl:template match="/"><o>
             <xsl:value-of select="document(r/@list)/list/x"/>
             <xsl:value-of select="count(document(('look.xml', 'look.xml'))) "/>
             <xsl:value-of select="document('look.xml')/l is doc('look.xml')/l"/>
             <xsl:call-template name="own"/>
             <has a="{doc-available('look.xml')}" b="{doc-available('none.xml')}"/>
           </o></xsl:template>"#,
    );
    let inc = module(
        r#"<xsl:template name="own"><xsl:value-of select="document('')/*/xsl:template/@name"/>,<xsl:value-of select="document('there.xml')/t"/></xsl:template>"#,
    );
    let files = [
        ("s/parts/inc.xsl", inc),
        ("s/look.xml", "<l/>".to_owned()),
        ("s/parts/there.xml", "<t>beside the module</t>".to_owned()),
        // (`@list` is relative to the source document.)
        ("d/list.xml", "<list><x>beside the source</x></list>".to_owned()),
    ];
    assert_eq!(ok(r#"<r list="list.xml"/>"#, &main, &files), r#"<o>beside the source1trueown,beside the module<has a="true" b="false"/></o>"#);
}

#[test]
fn a_document_read_is_stripped_like_the_source() {
    let main = sheet(r#"<xsl:strip-space elements="*"/><xsl:template match="/"><o n="{count(document('a.xml')/a/node())}"/></xsl:template>"#);
    assert_eq!(ok("<r/>", &main, &[("s/a.xml", "<a> <b/> </a>".to_owned())]), r#"<o n="1"/>"#);
}

#[test]
fn output_spaces_and_decimal_formats_come_from_every_module() {
    let main = module(
        r#"<xsl:import href="base.xsl"/><xsl:output omit-xml-declaration="yes"/>
           <xsl:preserve-space elements="keep"/>
           <xsl:decimal-format decimal-separator="," grouping-separator="."/>
           <xsl:template match="/"><o n="{count(r/drop/node())},{count(r/keep/node())}" m="{format-number(1234.5, '#.##0,0')}"/></xsl:template>"#,
    );
    let base = module(
        r#"<xsl:output method="xml" indent="no"/><xsl:strip-space elements="drop keep"/>
           <xsl:decimal-format decimal-separator="." grouping-separator="."/>"#,
    );
    assert_eq!(ok("<r><drop> </drop><keep> </keep></r>", &main, &[("s/base.xsl", base)]), r#"<o n="0,1" m="1.234,5"/>"#);
}

#[test]
fn parameters_of_imported_modules() {
    let main = sheet(r#"<xsl:import href="base.xsl"/><xsl:template match="/"><o><xsl:value-of select="$p"/></o></xsl:template>"#);
    let base = module(r#"<xsl:param name="p" select="'default'"/>"#);
    let sources = sources(&[("s/base.xsl", base)]);
    let given = [Param { name: "p".to_owned(), value: ParamValue::String("given".to_owned()) }];
    let done = transform_from("<r/>", &main, &given, &sources).expect("runs");
    assert_eq!(done.text, "<o>given</o>");
    let declared = declared_params_from(&main, &sources);
    assert_eq!(declared.len(), 1);
    assert_eq!(declared[0].name, "p");
}

#[test]
fn what_the_processor_says_it_has() {
    let main = sheet(
        r#"<xsl:function name="f:g" xmlns:f="urn:f"><xsl:param name="x"/><xsl:sequence select="$x"/></xsl:function>
           <xsl:template match="/"><o v="{system-property('xsl:version')}" w="{system-property('xsl:vendor')}"
             e="{element-available('xsl:next-match')},{element-available('xsl:iterate')}"
             f="{function-available('current-group')},{function-available('concat', 3)},{function-available('nope')}"/></xsl:template>"#,
    );
    assert_eq!(ok("<r/>", &main, &[]), r#"<o v="3.0" w="XmlCraft" e="true,false" f="true,true,false"/>"#);
}

#[test]
fn errors_name_the_module() {
    let main = sheet(r#"<xsl:include href="a.xsl"/>"#);
    let looped = module(r#"<xsl:include href="a.xsl"/>"#);
    let error = run("<r/>", &main, &[("s/a.xsl", looped)]).unwrap_err();
    assert!(error.contains("XTSE0180"), "{error}");

    let imports_itself = module(r#"<xsl:import href="a.xsl"/>"#);
    let error = run("<r/>", &sheet(r#"<xsl:import href="a.xsl"/>"#), &[("s/a.xsl", imports_itself)]).unwrap_err();
    assert!(error.contains("XTSE0210"), "{error}");

    let twice = module(r#"<xsl:template name="t"/>"#);
    let main = sheet(r#"<xsl:include href="a.xsl"/><xsl:template name="t"/>"#);
    let error = run("<r/>", &main, &[("s/a.xsl", twice)]).unwrap_err();
    assert!(error.contains("XTSE0660"), "{error}");

    let broken = module(r#"<xsl:template match="/"><xsl:value-of/></xsl:template><xsl:nonsense/>"#);
    let error = run("<r/>", &sheet(r#"<xsl:include href="a.xsl"/>"#), &[("s/a.xsl", broken)]).unwrap_err();
    assert!(error.contains("s/a.xsl"), "{error}");

    let error = run("<r/>", &sheet(r#"<xsl:include href="missing.xsl"/>"#), &[]).unwrap_err();
    assert!(error.contains("missing.xsl") && error.contains("XTSE0165"), "{error}");

    // Without a reader, nothing is read.
    let alone = transform_from("<r/>", &sheet(r#"<xsl:include href="a.xsl"/>"#), &[], &Sources::default()).unwrap_err();
    assert!(alone.message.contains("no other files are read here"), "{}", alone.message);
}

#[test]
fn the_profiler_and_the_debugger_read_the_modules() {
    let main = sheet(r#"<xsl:import href="base.xsl"/><xsl:template match="/"><o><xsl:apply-templates/></o></xsl:template>"#);
    let base = module(r#"<xsl:template match="r"><base/></xsl:template>"#);
    let sources = sources(&[("s/base.xsl", base)]);
    let profile = xslt_profile_from("<r/>", &main, &[], &sources, &Limits::default());
    assert_eq!(profile.output.as_deref(), Some("<o><base/></o>"), "{:?}", profile.profile.result);
    let session = Debugger::start_xslt_from("<r/>", &main, &[], &sources, Settings::default());
    assert!(session.is_ok());
}

#[test]
fn a_node_test_does_not_match_the_document_and_untyped_elements_are_untyped() {
    let main = sheet(
        r#"<xsl:template match="node()"><n><xsl:apply-templates/></n></xsl:template>
           <xsl:template match="element(*, xs:untyped)" priority="1" xmlns:xs="http://www.w3.org/2001/XMLSchema"><u><xsl:next-match/></u></xsl:template>"#,
    );
    assert_eq!(ok("<r/>", &main, &[]), r#"<u xmlns:xs="http://www.w3.org/2001/XMLSchema"><n/></u>"#);
}

#[test]
fn deep_copies_keep_their_prefixes_and_instructions_take_xml_space() {
    let main = sheet(r#"<xsl:template match="/"><o><xsl:copy-of select="*/*" xml:space="preserve"/></o></xsl:template>"#);
    assert_eq!(ok(r#"<r xmlns:p="urn:p"><p:a x="1"/></r>"#, &main, &[]), r#"<o><p:a xmlns:p="urn:p" x="1"/></o>"#);
}

#[test]
fn a_namespace_node_pattern_is_read() {
    // (It once reached an `unreachable!()` in the pattern parser.)
    let main = sheet(r#"<xsl:template match="namespace-node()"><ns/></xsl:template><xsl:template match="/"><o/></xsl:template>"#);
    assert_eq!(ok("<r/>", &main, &[]), "<o/>");
}

#[test]
fn next_match_reaches_the_other_branch_of_a_union() {
    // (With no priority each branch is a rule of its own; `b[@k]` is above `b`.)
    let rules = r#"<xsl:template match="b | b[@k]"><x/><xsl:next-match/></xsl:template>
        <xsl:template match="node()" priority="-5"><end/></xsl:template>
        <xsl:template match="/"><o><xsl:apply-templates select="//b"/></o></xsl:template>"#;
    assert_eq!(ok(r#"<a><b k="1"/></a>"#, &sheet(rules), &[]), "<o><x/><x/><end/></o>");
    // With a priority it is one rule.
    let one = rules.replace(r#"match="b | b[@k]""#, r#"match="b | b[@k]" priority="1""#);
    assert_eq!(ok(r#"<a><b k="1"/></a>"#, &sheet(&one), &[]), "<o><x/><end/></o>");
}

#[test]
fn there_is_no_current_rule_in_a_loop_a_function_or_a_variable() {
    for inside in [
        r#"<xsl:for-each select=".."><xsl:next-match/></xsl:for-each>"#,
        r#"<xsl:for-each-group select="." group-by="1"><xsl:apply-imports/></xsl:for-each-group>"#,
        r#"<xsl:copy select=".."><xsl:next-match/></xsl:copy>"#,
    ] {
        let main = sheet(&format!(r#"<xsl:template match="b">{inside}</xsl:template>"#));
        let error = run("<a><b/></a>", &main, &[]).unwrap_err();
        assert!(error.contains("XTDE0560"), "{inside}: {error}");
    }
}

#[test]
fn an_empty_reference_from_a_node_is_its_own_document() {
    let main = sheet(r#"<xsl:template match="/"><o><xsl:value-of select="count(document(r/e)//e)"/></o></xsl:template>"#);
    assert_eq!(ok("<r><e/></r>", &main, &[]), "<o>1</o>");
}

#[test]
fn xml_base_is_refused_only_where_it_would_move_what_is_read() {
    let reads = r#"<xsl:template match="/" xml:base="other/"><o><xsl:value-of select="count(document('a.xml'))"/></o></xsl:template>"#;
    let error = run("<r/>", &sheet(reads), &[("a.xml", "<a/>".to_string())]).unwrap_err();
    assert!(error.contains("xml:base"), "{error}");
    let without = r#"<xsl:template match="/" xml:base="other/"><o/></xsl:template>"#;
    assert_eq!(ok("<r/>", &sheet(without), &[]), "<o/>");
}
