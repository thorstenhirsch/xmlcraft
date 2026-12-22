//! The core of XSLT 3.0 on XmlCraft's engine: serialization (`xsl:output`), global variables and parameters, named templates and
//! parameters, `xsl:sort`, `current()`, white-space stripping and `xsl:message`. What is not implemented is an error that names it and
//! its line; hostile stylesheets end in an error, never a crash.

use xmlcraft_query::{Param, ParamValue, transform, transform_with};

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const DOC: &str = "<doc><item n=\"3\">c</item><item n=\"1\">a</item><item n=\"2\">B</item></doc>";

fn sheet(version: &str, body: &str) -> String {
    format!("<xsl:stylesheet version=\"{version}\" xmlns:xsl=\"{XSL}\">{body}</xsl:stylesheet>")
}

/// The result written without an XML declaration.
fn run(body: &str) -> String {
    let xslt = sheet("3.0", &format!("<xsl:output omit-xml-declaration=\"yes\"/>{body}"));
    match transform(DOC, &xslt) {
        Ok(t) => t.text,
        Err(e) => format!("ERROR {}", e.message),
    }
}

fn error(body: &str) -> String {
    let xslt = sheet("3.0", body);
    match transform(DOC, &xslt) {
        Ok(t) => panic!("a result: {}", t.text),
        Err(e) => e.message,
    }
}

#[test]
fn a_result_of_text_only_is_written_not_a_crash() {
    assert_eq!(run(r#"<xsl:template match="/">hello <xsl:value-of select="count(//item)"/></xsl:template>"#), "hello 3");
    let t = transform(DOC, &sheet("1.0", r#"<xsl:template match="/">x</xsl:template>"#)).expect("runs");
    assert_eq!(t.text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\nx", "the xml method by default, with its declaration");
    assert_eq!(run(r#"<xsl:template match="/"><xsl:sequence select="1, 2, 'a'"/></xsl:template>"#), "1 2 a", "atomic values with spaces");
    assert_eq!(run(r#"<xsl:template match="/"/>"#), "", "an empty result");
}

#[test]
fn what_is_not_implemented_is_named_with_its_line() {
    for (body, named) in [
        ("\n<xsl:character-map name=\"c\"/>", "xsl:character-map (line 2)"),
        ("<xsl:template match=\"/\">\n\n<xsl:iterate select=\"//item\"/></xsl:template>", "xsl:iterate (line 3)"),
        (
            "<xsl:template match=\"/\">\n<xsl:analyze-string select=\"'a'\" regex=\"a\"><xsl:matching-substring/></xsl:analyze-string></xsl:template>",
            "xsl:analyze-string (line 2)",
        ),
        ("<xsl:variable name=\"x\" select=\"/\"/>\n<xsl:template match=\"$x/a\"/>", "a match pattern that starts with a variable or a function"),
    ] {
        let e = error(body);
        assert!(e.contains(named) && e.contains("not implemented"), "{body}: {e}");
    }
    let e = transform(DOC, &sheet("3.0", r#"<xsl:output method="json"/><xsl:template match="/"/>"#)).expect_err("json");
    assert!(e.message.contains("method=\"json\" is not implemented"), "{e}");
}

#[test]
fn xsl_output_chooses_the_method_and_its_parameters() {
    let text =
        sheet("3.0", r#"<xsl:output method="text"/><xsl:template match="/"><r><xsl:value-of select="//item[1]"/> &amp; &lt;</r></xsl:template>"#);
    assert_eq!(transform(DOC, &text).expect("text").text, "c & <");
    let html = sheet("1.0", r#"<xsl:template match="/"><html><head><title>t</title></head><body><br/></body></html></xsl:template>"#);
    let out = transform(DOC, &html).expect("html").text;
    assert!(!out.starts_with("<?xml"), "html by default for an html result: {out}");
    assert!(out.contains("<br>") && !out.contains("<br/>"), "{out}");
    assert!(out.contains(r#"<meta http-equiv="Content-Type" content="text/html; charset=UTF-8">"#), "{out}");
    let doctype = sheet(
        "1.0",
        r#"<xsl:output method="xml" indent="yes" doctype-system="r.dtd" encoding="US-ASCII"/><xsl:template match="/"><r><a>é</a></r></xsl:template>"#,
    );
    let out = transform(DOC, &doctype).expect("xml").text;
    assert_eq!(out, "<?xml version=\"1.0\" encoding=\"US-ASCII\"?>\n<!DOCTYPE r SYSTEM \"r.dtd\">\n<r>\n  <a>&#xE9;</a>\n</r>\n");
    let ascii_text = sheet("1.0", r#"<xsl:output method="text" encoding="US-ASCII"/><xsl:template match="/">é</xsl:template>"#);
    assert!(transform(DOC, &ascii_text).expect_err("not representable").message.contains("SERE0008"));
    let xhtml = sheet(
        "3.0",
        r#"<xsl:output method="xhtml" omit-xml-declaration="yes" indent="no"/><xsl:template match="/"><html xmlns="http://www.w3.org/1999/xhtml"><head/></html></xsl:template>"#,
    );
    let out = transform(DOC, &xhtml).expect("xhtml").text;
    assert!(out.starts_with("<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><meta"), "{out}");
    let bad = sheet("1.0", r#"<xsl:output indent="maybe"/><xsl:template match="/"/>"#);
    assert!(transform(DOC, &bad).is_err());
}

#[test]
fn global_variables_and_parameters_in_any_order() {
    let body = r#"<xsl:variable name="a" select="$b + 1"/><xsl:template match="/"><r a="{$a}" p="{$p}" t="{$tree/x}"/></xsl:template>
        <xsl:param name="p" select="count(//item)"/><xsl:variable name="b" select="$p * 10"/><xsl:variable name="tree"><x>in a tree</x></xsl:variable>"#;
    assert_eq!(run(body), r#"<r a="31" p="3" t="in a tree"/>"#);
    let xslt = sheet("3.0", &format!("<xsl:output omit-xml-declaration=\"yes\"/>{body}"));
    let given = [Param { name: "p".into(), value: ParamValue::Number("7".into()) }];
    assert_eq!(transform_with(DOC, &xslt, &given).expect("runs").text, r#"<r a="71" p="7" t="in a tree"/>"#);
    // A circle is an error, also when it goes through a template.
    let e = error(
        r#"<xsl:variable name="a" select="$b"/><xsl:variable name="b" select="$a"/><xsl:template match="/"><r><xsl:value-of select="$a"/></r></xsl:template>"#,
    );
    assert!(e.contains("XTDE0640"), "{e}");
    let e = error(
        r#"<xsl:variable name="a"><xsl:apply-templates select="//item"/></xsl:variable><xsl:template match="item"><xsl:value-of select="$a"/></xsl:template><xsl:template match="/"><xsl:value-of select="$a"/></xsl:template>"#,
    );
    assert!(e.contains("XTDE0640"), "{e}");
    let e = error(r#"<xsl:variable name="a" select="1"/><xsl:variable name="a" select="2"/><xsl:template match="/"/>"#);
    assert!(e.contains("XTSE0630"), "{e}");
    let e = error(r#"<xsl:param name="p" required="yes"/><xsl:template match="/"/>"#);
    assert!(e.contains("XTDE0050"), "{e}");
    // An unused variable that fails is never evaluated.
    assert_eq!(run(r#"<xsl:variable name="bad" select="1 div 0"/><xsl:template match="/"><r/></xsl:template>"#), "<r/>");
}

#[test]
fn named_templates_and_parameters() {
    let body = r#"<xsl:template match="/"><r><xsl:call-template name="t"><xsl:with-param name="a" select="5"/></xsl:call-template>
          <xsl:apply-templates select="//item[1]"><xsl:with-param name="w" select="'given'"/><xsl:with-param name="deep" select="'tunnelled'" tunnel="yes"/></xsl:apply-templates></r></xsl:template>
        <xsl:template name="t"><xsl:param name="a"/><xsl:param name="b" select="$a * 2"/><t a="{$a}" b="{$b}"/></xsl:template>
        <xsl:template match="item"><xsl:param name="w" select="'default'"/><i w="{$w}"><xsl:apply-templates select="@n"/></i></xsl:template>
        <xsl:template match="@n"><xsl:param name="w" select="'not passed on'"/><xsl:param name="deep" tunnel="yes"/><n w="{$w}" deep="{$deep}"/></xsl:template>"#;
    assert_eq!(run(body), r#"<r><t a="5" b="10"/><i w="given"><n w="not passed on" deep="tunnelled"/></i></r>"#);
    let e = error(r#"<xsl:template match="/"><xsl:call-template name="nope"/></xsl:template>"#);
    assert!(e.contains("XTSE0650"), "{e}");
    let e = error(
        r#"<xsl:template match="/"><xsl:call-template name="t"/></xsl:template><xsl:template name="t"><xsl:param name="p" required="yes"/></xsl:template>"#,
    );
    assert!(e.contains("XTSE0690"), "{e}");
    let e = error(r#"<xsl:template name="t"/><xsl:template name="t"/><xsl:template match="/"/>"#);
    assert!(e.contains("XTSE0660"), "{e}");
    let e = error(
        r#"<xsl:template match="/"><xsl:call-template name="t"><xsl:with-param name="x" select="1"/></xsl:call-template></xsl:template><xsl:template name="t"/>"#,
    );
    assert!(e.contains("XTSE0680"), "{e}");
    // A typed parameter converts its value.
    assert_eq!(
        run(
            r#"<xsl:template match="/"><xsl:call-template name="t"><xsl:with-param name="n" select="'1'"/></xsl:call-template></xsl:template><xsl:template name="t"><xsl:param name="n" as="xs:string" xmlns:xs="http://www.w3.org/2001/XMLSchema"/><xsl:value-of select="$n"/></xsl:template>"#
        ),
        "1"
    );
}

#[test]
fn sort_orders_by_its_keys() {
    let each = |sorts: &str| {
        run(&format!(r#"<xsl:template match="/"><xsl:for-each select="//item">{sorts}<xsl:value-of select="."/></xsl:for-each></xsl:template>"#))
    };
    assert_eq!(each(r#"<xsl:sort select="@n" data-type="number"/>"#), "aBc");
    assert_eq!(each(r#"<xsl:sort select="@n" data-type="number" order="descending"/>"#), "cBa");
    assert_eq!(each(r#"<xsl:sort select="." lang="en" case-order="upper-first"/>"#), "aBc");
    assert_eq!(each(r#"<xsl:sort select="string-length(.)"/><xsl:sort select="@n" order="{'descending'}"/>"#), "cBa", "two keys and an AVT");
    assert_eq!(each(r#"<xsl:sort select="1"/>"#), "caB", "stable: equal keys keep their order");
    assert_eq!(each(r#"<xsl:sort><xsl:value-of select="@n"/></xsl:sort>"#), "aBc", "the key from content");
    let applied = run(
        r#"<xsl:template match="/"><xsl:apply-templates select="//item"><xsl:sort select="@n" order="descending"/></xsl:apply-templates></xsl:template><xsl:template match="item"><xsl:value-of select="position()"/><xsl:value-of select="."/></xsl:template>"#,
    );
    assert_eq!(applied, "1c2B3a", "apply-templates sorts, and position() is in sorted order");
    assert!(each(r#"<xsl:sort select="@n" order="sideways"/>"#).contains("XTDE0030"));
    // current() is the node of the instruction, inside a predicate too.
    assert_eq!(
        run(
            r#"<xsl:template match="/"><xsl:for-each select="//item"><xsl:value-of select="count(//item[@n &lt; current()/@n])"/></xsl:for-each></xsl:template>"#
        ),
        "201"
    );
}

#[test]
fn strip_space_and_preserve_space() {
    let doc = "<doc>\n  <a> <b/> </a>\n  <p> <b/> </p>\n  <q xml:space=\"preserve\"> <b/> </q>\n</doc>";
    let count = r#"<xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="count(//text())"/></xsl:template>"#;
    let with = |decls: &str| transform(doc, &sheet("3.0", &format!("{decls}{count}"))).expect("runs").text;
    assert_eq!(with(""), "10");
    assert_eq!(with(r#"<xsl:strip-space elements="*"/>"#), "2", "only under xml:space=preserve");
    assert_eq!(with(r#"<xsl:strip-space elements="*"/><xsl:preserve-space elements="p"/>"#), "4", "a name wins over *");
    assert_eq!(with(r#"<xsl:strip-space elements="a doc"/>"#), "4");
}

#[test]
fn messages_are_kept_for_the_caller_and_terminate_stops() {
    let body = r#"<xsl:template match="/"><xsl:message>one <xsl:value-of select="count(//item)"/></xsl:message><xsl:message select="'two'"/><r/></xsl:template>"#;
    let xslt = sheet("3.0", body);
    let t = transform(DOC, &xslt).expect("runs");
    assert_eq!((t.messages.as_slice(), t.messages_dropped), (["one 3".to_owned(), "two".to_owned()].as_slice(), 0));
    let stop = sheet(
        "3.0",
        r#"<xsl:template match="/"><xsl:message>before</xsl:message><xsl:message terminate="yes">stopped here</xsl:message><r/></xsl:template>"#,
    );
    let e = transform(DOC, &stop).expect_err("terminated").message;
    assert!(e.contains("XTMM9000") && e.contains("stopped here") && e.contains("before"), "{e}");
    let code = sheet("3.0", r#"<xsl:template match="/"><xsl:message terminate="yes" error-code="my-code"/></xsl:template>"#);
    assert!(transform(DOC, &code).expect_err("terminated").message.contains("my-code"));
    // Many messages are capped.
    let many = sheet("3.0", r#"<xsl:template match="/"><xsl:for-each select="1 to 5000"><xsl:message select="."/></xsl:for-each></xsl:template>"#);
    let t = transform(DOC, &many).expect("runs");
    assert_eq!((t.messages.len(), t.messages_dropped), (1000, 4000));
}

#[test]
fn endless_recursion_and_huge_results_end_in_an_error() {
    let call = error(
        r#"<xsl:template match="/"><xsl:call-template name="r"/></xsl:template><xsl:template name="r"><x><xsl:call-template name="r"/></x></xsl:template>"#,
    );
    assert!(call.contains("too deeply"), "{call}");
    let apply = error(r#"<xsl:template match="/"><xsl:apply-templates select="/"/></xsl:template><xsl:template match="/" mode="m"/>"#);
    assert!(apply.contains("too deeply"), "{apply}");
    let doubled = error(
        r#"<xsl:template match="/"><xsl:call-template name="d"><xsl:with-param name="s" select="'xxxxxxxx'"/></xsl:call-template></xsl:template>
           <xsl:template name="d"><xsl:param name="s"/><xsl:call-template name="d"><xsl:with-param name="s" select="concat($s, $s)"/></xsl:call-template></xsl:template>"#,
    );
    assert!(!doubled.is_empty());
}

#[test]
fn a_stylesheet_in_xslt_1_0_mode_takes_the_first_item() {
    let one = sheet(
        "1.0",
        r#"<xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="//item"/>|<xsl:value-of select="//item/@n"/></xsl:template>"#,
    );
    assert_eq!(transform(DOC, &one).expect("runs").text, "c|3");
    let three = sheet(
        "3.0",
        r#"<xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="//item"/>|<xsl:value-of select="//item/@n"/></xsl:template>"#,
    );
    assert_eq!(transform(DOC, &three).expect("runs").text, "c a B|3 1 2");
}

#[test]
fn modes_and_built_in_rules() {
    let body = r##"<xsl:mode name="m" on-no-match="shallow-skip"/><xsl:template match="/"><r><xsl:apply-templates mode="m"/>|<xsl:apply-templates/></r></xsl:template>
        <xsl:template match="item[@n='1']" mode="m"><xsl:apply-templates select="." mode="#default"/></xsl:template>"##;
    assert_eq!(run(body), "<r>a|caB</r>");
    let copy = r#"<xsl:mode on-no-match="shallow-copy"/><xsl:template match="item[@n='2']"/>"#;
    assert_eq!(run(copy), r#"<doc><item n="3">c</item><item n="1">a</item></doc>"#);
}

/// A name test on an element the run built in a namespace with no prefix in scope was a panic in the engine.
#[test]
fn a_built_element_in_a_namespace_matches_a_name_test() {
    let body = r#"<xsl:variable name="v"><xsl:element name="e" namespace="urn:n"/></xsl:variable>
        <xsl:template match="/" xmlns:n="urn:n"><r><xsl:value-of select="count($v/n:e)"/><xsl:apply-templates select="$v/*"/></r></xsl:template>
        <xsl:template match="n:e" xmlns:n="urn:n">!</xsl:template>"#;
    assert_eq!(run(body), "<r xmlns:n=\"urn:n\">1!</r>", "the namespaces in scope of a literal result element are copied");
}

/// A name test matches elements (and attributes on the attribute axis) only: `*` matched the document and text nodes.
#[test]
fn a_star_pattern_matches_elements_only() {
    let body = r#"<xsl:template match="/"><out><xsl:apply-templates/></out></xsl:template><xsl:template match="*"><xsl:copy><xsl:apply-templates/></xsl:copy></xsl:template><xsl:template match="text()">[<xsl:value-of select="."/>]</xsl:template>"#;
    assert_eq!(run(body), "<out><doc><item>[c]</item><item>[a]</item><item>[B]</item></doc></out>");
    let attributes = r#"<xsl:template match="/"><xsl:apply-templates select="//item[1]/@*"/></xsl:template><xsl:template match="@*">(<xsl:value-of select="name()"/>)</xsl:template><xsl:template match="*">element</xsl:template>"#;
    assert_eq!(run(attributes), "(n)");
}

/// A variable read in two predicates of one expression was "not defined" the second time.
#[test]
fn a_variable_is_read_in_several_parts_of_an_expression() {
    let body = r#"<xsl:param name="p" select="2"/><xsl:template match="/"><xsl:variable name="v" select="1"/><r><xsl:value-of select="count(//item[@n = $p] | //item[@n = $v]), count((//item[$v], //item[$v]))"/></r></xsl:template>"#;
    assert_eq!(run(body), "<r>2 2</r>");
}

/// Recursion over a long list is how XSLT 1.0 and many later stylesheets loop: a few thousand calls inside one another are not
/// "endless recursion" (`xsltproc` allows 3,000 by default).
#[test]
fn recursion_over_a_long_list_runs() {
    let items = format!("<doc>{}</doc>", "<i/>".repeat(3000));
    let siblings = sheet(
        "3.0",
        r#"<xsl:output method="text"/><xsl:template match="/"><xsl:apply-templates select="doc/i[1]"/></xsl:template>
<xsl:template match="i">.<xsl:apply-templates select="following-sibling::i[1]"/></xsl:template>"#,
    );
    assert_eq!(transform(&items, &siblings).expect("nested apply-templates").text.len(), 3000);
    let counted = sheet(
        "3.0",
        r#"<xsl:output method="text"/><xsl:template match="/"><xsl:call-template name="t"><xsl:with-param name="n" select="10000"/></xsl:call-template></xsl:template>
<xsl:template name="t"><xsl:param name="n"/><xsl:if test="$n gt 0">.<xsl:call-template name="t"><xsl:with-param name="n" select="$n - 1"/></xsl:call-template></xsl:if></xsl:template>"#,
    );
    assert_eq!(transform("<doc/>", &counted).expect("call-template").text.len(), 10_000);
    let chain: String = (0..1000).map(|i| format!("<xsl:variable name=\"v{i}\" select=\"$v{} + 1\"/>", i + 1)).collect();
    let globals = sheet(
        "3.0",
        &format!(
            r#"<xsl:output method="text"/>{chain}<xsl:variable name="v1000" select="0"/><xsl:template match="/"><xsl:value-of select="$v0"/></xsl:template>"#
        ),
    );
    assert_eq!(transform("<doc/>", &globals).expect("a chain of globals").text, "1000");
}

/// A sort key column holds one comparable kind of value, or the sort is refused before anything is sorted.
#[test]
fn sort_keys_of_different_kinds_are_an_error_not_an_order() {
    let sorted = |select: &str, key: &str| {
        let xslt = sheet(
            "3.0",
            &format!(
                r#"<xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="{select}"><xsl:sort select="{key}"/><xsl:value-of select="."/><xsl:text> </xsl:text></xsl:for-each></xsl:template>"#
            ),
        );
        transform(DOC, &xslt).map(|t| t.text).map_err(|e| e.message)
    };
    assert_eq!(sorted("(10, 2.5e0, 3, 1.5)", "."), Ok("1.5 2.5 3 10 ".to_owned()), "integers, decimals and doubles are numbers");
    assert_eq!(sorted("//item", "@n"), Ok("a B c ".to_owned()), "untyped values are strings");
    assert_eq!(sorted("//item", "if (@n = '1') then 'z' else string(@n)"), Ok("B c a ".to_owned()), "as strings");
    for (select, key) in [
        ("(1, 'a', 2)", "."),
        ("//item", "if (@n = '1') then 1 else @n"),
        ("//item", "if (@n = '1') then current-date() else @n"),
        ("//item", "QName('', string(.))"),
    ] {
        let e = sorted(select, key).expect_err("refused");
        assert!(e.contains("XTDE1030"), "{select} by {key}: {e}");
    }
}

#[test]
fn a_name_may_hold_combining_marks() {
    let out = run("<xsl:template match=\"/\"><xsl:element name=\"e\u{301}l\"/></xsl:template>");
    assert_eq!(out, "<e\u{301}l/>");
}

/// A named template does not stop the profiler from placing the template rules, and is counted itself.
#[test]
fn named_templates_are_profiled_beside_the_rules() {
    let xslt = sheet(
        "3.0",
        r#"<xsl:variable name="g" select="count(//item)"/>
<xsl:template name="first"><xsl:param name="n"/><xsl:if test="$n gt 0"><x/><xsl:call-template name="first"><xsl:with-param name="n" select="$n - 1"/></xsl:call-template></xsl:if></xsl:template>
<xsl:template match="/"><o><xsl:call-template name="first"><xsl:with-param name="n" select="2"/></xsl:call-template><xsl:apply-templates select="//item"/></o></xsl:template>
<xsl:template name="both" match="item"><xsl:value-of select="$g"/></xsl:template>
<xsl:template name="unused"><y/></xsl:template>"#,
    );
    let p = xmlcraft_query::xslt_profile(DOC, &xslt, &[], &xmlcraft_query::Limits::default());
    assert!(p.templates_placed);
    let seen: Vec<(&str, u64, Option<usize>)> =
        p.templates.iter().filter(|t| !t.template.builtin).map(|t| (t.template.label.as_str(), t.hits, t.line)).collect();
    assert_eq!(
        seen,
        [("name=\"first\"", 3, Some(2)), ("match=\"/\"", 1, Some(3)), ("match=\"item\" name=\"both\"", 3, Some(4)), ("name=\"unused\"", 0, Some(5)),]
    );
    for i in &p.instructions {
        let template = i.template.and_then(|t| p.templates.get(t)).map(|t| t.line);
        assert_eq!(template, Some(Some(i.line)), "{}: an instruction belongs to the template of its line", i.label);
    }
}

/// `use-when` and static variables are evaluated while the stylesheet is compiled: what they may build is bounded then too.
#[test]
fn static_expressions_are_bounded_while_the_stylesheet_is_compiled() {
    for body in [
        r#"<xsl:variable name="v" static="yes" select="count(for $i in 1 to 30000000 return $i)"/><xsl:template match="/"/>"#,
        r#"<xsl:template match="/"><a xsl:use-when="count(for $i in 1 to 30000000 return $i) gt 0"/></xsl:template>"#,
    ] {
        let e = error(body);
        assert!(e.contains("XPDY0130") && e.contains("cannot be used"), "{body}: {e}");
    }
}

#[test]
fn built_elements_keep_their_prefix_and_leave_a_default_namespace() {
    // `xsl:element` with a namespace declares it, with the prefix the name was written with.
    assert_eq!(
        run(r#"<xsl:template match="/"><xsl:element name="e" namespace="urn:x"><k/></xsl:element></xsl:template>"#),
        r#"<e xmlns="urn:x"><k xmlns=""/></e>"#
    );
    assert_eq!(run(r#"<xsl:template match="/"><xsl:element name="p:e" namespace="urn:x"/></xsl:template>"#), r#"<p:e xmlns:p="urn:x"/>"#);
    // An element in no namespace inside a default one says so; written without it, it would change namespaces.
    assert_eq!(
        run(r#"<xsl:template match="/"><a xmlns="urn:x"><xsl:element name="b" namespace=""/></a></xsl:template>"#),
        r#"<a xmlns="urn:x"><b xmlns=""/></a>"#
    );
}
