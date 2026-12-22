//! XSLT 3.0 declarations and instructions that need tables: stylesheet functions, `xsl:key`, `xsl:for-each-group`, `xsl:number` and
//! attribute sets. Their mistakes are errors with the specification's code, never a crash.

use xmlcraft_query::transform;

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const DOC: &str = "<doc><item n=\"3\" g=\"x\">c</item><item n=\"1\" g=\"y\">a</item><item n=\"2\" g=\"x\">b</item></doc>";

fn sheet(version: &str, body: &str) -> String {
    format!(
        "<xsl:stylesheet version=\"{version}\" xmlns:xsl=\"{XSL}\" xmlns:f=\"urn:f\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" \
         exclude-result-prefixes=\"f xs\"><xsl:output omit-xml-declaration=\"yes\"/>{body}</xsl:stylesheet>"
    )
}

fn run_on(doc: &str, version: &str, body: &str) -> String {
    match transform(doc, &sheet(version, body)) {
        Ok(t) => t.text,
        Err(e) => format!("ERROR {}", e.message),
    }
}

/// The content of the root template, on `DOC`.
fn root(body: &str) -> String {
    run_on(DOC, "3.0", &format!("<xsl:template match=\"/\">{body}</xsl:template>"))
}

fn with(declarations: &str, body: &str) -> String {
    run_on(DOC, "3.0", &format!("{declarations}<xsl:template match=\"/\">{body}</xsl:template>"))
}

#[test]
fn a_stylesheet_function_is_called_like_any_function() {
    let twice = r#"<xsl:function name="f:twice" as="xs:integer"><xsl:param name="n" as="xs:integer"/><xsl:sequence select="$n * 2"/></xsl:function>"#;
    assert_eq!(with(twice, r#"<r><xsl:value-of select="f:twice(21)"/></r>"#), "<r>42</r>");
    assert_eq!(with(twice, r#"<r><xsl:value-of select="for-each((1, 2, 3), f:twice#1)"/></r>"#), "<r>2 4 6</r>");
    assert_eq!(with(twice, r#"<r><xsl:value-of select="sum(//item/@n ! f:twice(xs:integer(.)))"/></r>"#), "<r>12</r>");
    assert_eq!(with(twice, r#"<r><xsl:value-of select="(1, 2) => sum() => f:twice()"/></r>"#), "<r>6</r>");
    // Arity chooses among functions of one name, and a function may call itself.
    let fac = r#"<xsl:function name="f:fac"><xsl:param name="n"/><xsl:sequence select="if ($n le 1) then 1 else $n * f:fac($n - 1)"/></xsl:function>
        <xsl:function name="f:fac"><xsl:param name="n"/><xsl:param name="plus"/><xsl:sequence select="f:fac($n) + $plus"/></xsl:function>"#;
    assert_eq!(with(fac, r#"<r><xsl:value-of select="f:fac(5), f:fac(5, 1)"/></r>"#), "<r>120 121</r>");
    // A function has no context item, and its result is converted to its type.
    let context = r#"<xsl:function name="f:no"><xsl:sequence select="."/></xsl:function>"#;
    assert!(with(context, r#"<r><xsl:value-of select="f:no()"/></r>"#).starts_with("ERROR"), "XPDY0002");
    let typed = r#"<xsl:function name="f:t" as="xs:integer"><xsl:sequence select="'x'"/></xsl:function>"#;
    assert!(with(typed, r#"<r><xsl:value-of select="f:t()"/></r>"#).starts_with("ERROR"), "XTTE0780");
    // Global variables are in scope.
    let global =
        r#"<xsl:variable name="k" select="10"/><xsl:function name="f:g"><xsl:param name="a"/><xsl:sequence select="$a + $k"/></xsl:function>"#;
    assert_eq!(with(global, r#"<r><xsl:value-of select="f:g(1)"/></r>"#), "<r>11</r>");
}

#[test]
fn a_key_finds_nodes_by_their_value() {
    let key = r#"<xsl:key name="g" match="item" use="@g"/>"#;
    assert_eq!(with(key, r#"<r><xsl:value-of select="key('g', 'x')"/></r>"#), "<r>c b</r>", "in document order");
    assert_eq!(with(key, r#"<r><xsl:value-of select="key('g', ('y', 'x'))"/></r>"#), "<r>c a b</r>", "each node once");
    assert_eq!(with(key, r#"<r><xsl:value-of select="count(key('g', for $i in 1 to 20000 return 'x'))"/></r>"#), "<r>2</r>");
    assert_eq!(with(key, r#"<r><xsl:value-of select="count(key('g', 'z'))"/></r>"#), "<r>0</r>");
    assert_eq!(with(key, r#"<r><xsl:value-of select="key('g', 'x', //item[3])"/></r>"#), "<r>b</r>", "in a subtree");
    // Muenchian grouping, the way of XSLT 1.0.
    let muenchian = r#"<xsl:key name="g" match="item" use="@g"/><xsl:template match="/">
        <r><xsl:for-each select="//item[generate-id() = generate-id(key('g', @g)[1])]"><g v="{@g}" n="{count(key('g', @g))}"/></xsl:for-each></r></xsl:template>"#;
    assert_eq!(run_on(DOC, "1.0", muenchian), r#"<r><g v="x" n="2"/><g v="y" n="1"/></r>"#);
    // A number is looked up as a number in 3.0 and as a string in 1.0.
    let numbers = r#"<xsl:key name="n" match="item" use="xs:integer(@n)"/>"#;
    assert_eq!(with(numbers, r#"<r><xsl:value-of select="key('n', 2), key('n', '2')"/></r>"#), "<r>b</r>");
    // A key may have several declarations, a composite value, and match attributes.
    let two = r#"<xsl:key name="k" match="item" use="@g"/><xsl:key name="k" match="item" use="@n"/>"#;
    assert_eq!(with(two, r#"<r><xsl:value-of select="key('k', ('y', '3'))"/></r>"#), "<r>c a</r>");
    let composite = r#"<xsl:key name="c" match="item" use="string(@g), string(@n)" composite="yes"/>"#;
    assert_eq!(with(composite, r#"<r><xsl:value-of select="key('c', ('x', '2'))"/></r>"#), "<r>b</r>");
    let attributes = r#"<xsl:key name="a" match="@g" use="."/>"#;
    assert_eq!(with(attributes, r#"<r><xsl:value-of select="count(key('a', 'x'))"/></r>"#), "<r>2</r>");
    let prefixed = r#"<xsl:key name="f:k" match="item" use="."/>"#;
    assert_eq!(with(prefixed, r#"<r><xsl:value-of select="key('f:k', 'a')/@n"/></r>"#), "<r>1</r>");
}

#[test]
fn what_is_wrong_with_a_key_is_said() {
    assert!(root(r#"<xsl:value-of select="key('none', 'x')"/>"#).contains("XTDE1260"));
    let circular = r#"<xsl:key name="k" match="item" use="key('k', .)"/>"#;
    assert!(with(circular, r#"<xsl:value-of select="key('k', 'a')"/>"#).contains("XTDE0640"));
    let both = r#"<xsl:key name="k" match="item" use="."><xsl:sequence select="1"/></xsl:key>"#;
    assert!(with(both, "").contains("XTSE1205"));
    let e = with(r#"<xsl:key name="k" match="item" use="." collation="urn:other"/>"#, "");
    assert!(e.contains("not implemented"), "{e}");
}

#[test]
fn groups_by_value_and_by_neighbour() {
    let by = r#"<r><xsl:for-each-group select="//item" group-by="@g"><g k="{current-grouping-key()}" p="{position()}/{last()}" n="{@n}"><xsl:value-of select="current-group()"/></g></xsl:for-each-group></r>"#;
    assert_eq!(root(by), r#"<r><g k="x" p="1/2" n="3">c b</g><g k="y" p="2/2" n="1">a</g></r>"#);
    let adjacent = r#"<r><xsl:for-each-group select="//item" group-adjacent="string(@g)"><g k="{current-grouping-key()}"><xsl:value-of select="current-group()"/></g></xsl:for-each-group></r>"#;
    assert_eq!(root(adjacent), r#"<r><g k="x">c</g><g k="y">a</g><g k="x">b</g></r>"#);
    // An item with several key values is in each of their groups.
    let several = r#"<r><xsl:for-each-group select="1 to 4" group-by="(. mod 2, 'all')"><g k="{current-grouping-key()}"><xsl:value-of select="current-group()"/></g></xsl:for-each-group></r>"#;
    assert_eq!(root(several), r#"<r><g k="1">1 3</g><g k="all">1 2 3 4</g><g k="0">2 4</g></r>"#);
    let composite = r#"<r><xsl:for-each-group select="//item" group-by="string(@g), 'z'" composite="yes"><g><xsl:value-of select="count(current-group()), current-grouping-key()"/></g></xsl:for-each-group></r>"#;
    assert_eq!(root(composite), "<r><g>2 x z</g><g>1 y z</g></r>");
    // Not one value for group-adjacent is an error.
    let none = r#"<xsl:for-each-group select="//item" group-adjacent="@none"/>"#;
    assert!(root(none).contains("XTTE1100"));
    let two = r#"<xsl:for-each-group select="//item" group-by="@g" group-adjacent="@g"/>"#;
    assert!(root(two).contains("XTSE1080"));
}

#[test]
fn groups_are_sorted_with_the_group_as_the_current_one() {
    let sorted = r#"<r><xsl:for-each-group select="//item" group-by="@g"><xsl:sort select="count(current-group())"/><g k="{current-grouping-key()}" p="{position()}"/></xsl:for-each-group></r>"#;
    assert_eq!(root(sorted), r#"<r><g k="y" p="1"/><g k="x" p="2"/></r>"#);
    let by_key = r#"<r><xsl:for-each-group select="//item" group-by="@g"><xsl:sort select="current-grouping-key()" order="descending"/><g k="{current-grouping-key()}"/></xsl:for-each-group></r>"#;
    assert_eq!(root(by_key), r#"<r><g k="y"/><g k="x"/></r>"#);
}

#[test]
fn groups_begin_or_end_at_a_pattern_and_nest() {
    let doc = "<b><h>1</h><p>a</p><p>b</p><h>2</h><p>c</p></b>";
    let starting = r#"<xsl:template match="b"><r><xsl:for-each-group select="*" group-starting-with="h"><s t="{.}"><xsl:copy-of select="current-group()[position() gt 1]"/></s></xsl:for-each-group></r></xsl:template>"#;
    assert_eq!(run_on(doc, "3.0", starting), r#"<r><s t="1"><p>a</p><p>b</p></s><s t="2"><p>c</p></s></r>"#);
    let ending = r#"<xsl:template match="b"><r><xsl:for-each-group select="*" group-ending-with="p"><s><xsl:value-of select="current-group()"/></s></xsl:for-each-group></r></xsl:template>"#;
    assert_eq!(run_on(doc, "3.0", ending), "<r><s>1 a</s><s>b</s><s>2 c</s></r>");
    // A grouping inside a grouping, and the outer group again after it.
    let nested = r#"<r><xsl:for-each-group select="1 to 6" group-by=". mod 2"><o><xsl:for-each-group select="current-group()" group-by=". mod 3"><i><xsl:value-of select="current-group()"/></i></xsl:for-each-group><xsl:value-of select="current-group()"/></o></xsl:for-each-group></r>"#;
    assert_eq!(root(nested), "<r><o><i>1</i><i>3</i><i>5</i>1 3 5</o><o><i>2</i><i>4</i><i>6</i>2 4 6</o></r>");
    assert_eq!(root(r#"<r><xsl:for-each-group select="()" group-by="."><g/></xsl:for-each-group></r>"#), "<r/>");
}

#[test]
fn numbers_written_from_a_value_and_a_format() {
    let value = |attributes: &str| root(&format!("<r><xsl:number {attributes}/></r>"));
    assert_eq!(value(r#"value="7""#), "<r>7</r>");
    assert_eq!(value(r#"value="7" format="001""#), "<r>007</r>");
    assert_eq!(value(r#"value="4" format="i""#), "<r>iv</r>");
    assert_eq!(value(r#"value="4" format="I.""#), "<r>IV.</r>");
    assert_eq!(value(r#"value="28" format="a)""#), "<r>ab)</r>");
    assert_eq!(value(r#"value="1234567" grouping-separator="," grouping-size="3""#), "<r>1,234,567</r>");
    assert_eq!(value(r#"value="1, 2, 3" format="(1.a.i)""#), "<r>(1.b.iii)</r>");
    assert_eq!(value(r#"value="1, 2, 3""#), "<r>1.2.3</r>");
    assert_eq!(value(r#"value="2.5""#), "<r>3</r>");
    assert_eq!(value(r#"value="21" ordinal="yes""#), "<r>21st</r>");
    assert_eq!(value(r#"value="3" start-at="5""#), "<r>7</r>");
    assert_eq!(value(r#"value="7" format="--""#), "<r>--7--</r>");
    assert!(value(r#"value="-1""#).contains("XTDE0980"));
    assert!(value(r#"value="'x'""#).contains("XTDE0980"));
    assert!(value(r#"value="1" count="item""#).contains("XTSE0975"));
    let old = run_on(DOC, "1.0", r#"<xsl:template match="/"><r><xsl:number value="'x'"/></r></xsl:template>"#);
    assert_eq!(old, "<r>NaN</r>");
}

#[test]
fn nodes_are_numbered_by_their_place() {
    let doc = "<book><ch><sec/><sec/></ch><ch><sec/><note/><sec/></ch></book>";
    let numbered = |attributes: &str| {
        run_on(
            doc,
            "3.0",
            &format!(
                r#"<xsl:template match="/"><r><xsl:for-each select="//sec"><n><xsl:number {attributes}/></n></xsl:for-each></r></xsl:template>"#
            ),
        )
    };
    assert_eq!(numbered(""), "<r><n>1</n><n>2</n><n>1</n><n>2</n></r>", "among the siblings of its name");
    assert_eq!(numbered(r#"count="ch|sec" level="multiple" format="1.1""#), "<r><n>1.1</n><n>1.2</n><n>2.1</n><n>2.2</n></r>");
    assert_eq!(numbered(r#"level="any""#), "<r><n>1</n><n>2</n><n>3</n><n>4</n></r>");
    assert_eq!(numbered(r#"level="any" from="ch""#), "<r><n>1</n><n>2</n><n>1</n><n>2</n></r>");
    assert_eq!(numbered(r#"count="ch""#), "<r><n>1</n><n>1</n><n>2</n><n>2</n></r>");
    assert_eq!(numbered(r#"count="*" from="ch""#), "<r><n>1</n><n>2</n><n>1</n><n>3</n></r>");
    let select = run_on(doc, "3.0", r#"<xsl:template match="/"><r><xsl:number select="(//sec)[4]" level="any"/></r></xsl:template>"#);
    assert_eq!(select, "<r>4</r>");
    // Attributes are numbered from their element; a long document is numbered in one pass, not once for each node.
    let attributes = run_on(
        "<a n=\"0\"><b n=\"1\"/><b n=\"2\"/></a>",
        "3.0",
        r#"<xsl:template match="/"><r><xsl:for-each select="//@n"><xsl:number level="any" count="b|@n"/>;</xsl:for-each></r></xsl:template>"#,
    );
    assert_eq!(attributes, "<r>1;2;3;</r>");
    let long = format!("<a>{}</a>", "<b/>".repeat(20_000));
    let last = r#"<xsl:template match="/"><r><xsl:for-each select="//b"><xsl:variable name="n"><xsl:number level="any"/></xsl:variable><xsl:if test="position() = last()"><xsl:value-of select="$n"/></xsl:if></xsl:for-each></r></xsl:template>"#;
    assert_eq!(run_on(&long, "3.0", last), "<r>20000</r>");
    // Numbering in a template rule, where the node is the context item.
    let rule = r#"<xsl:template match="/"><r><xsl:apply-templates select="//sec"/></r></xsl:template><xsl:template match="sec"><xsl:number level="any"/>;</xsl:template>"#;
    assert_eq!(run_on(doc, "3.0", rule), "<r>1;2;3;4;</r>");
}

#[test]
fn attribute_sets_give_elements_their_attributes() {
    let sets = r#"<xsl:attribute-set name="base"><xsl:attribute name="a">1</xsl:attribute><xsl:attribute name="b">base</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="more" use-attribute-sets="base"><xsl:attribute name="b">more</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="base"><xsl:attribute name="c" select="3"/></xsl:attribute-set>"#;
    assert_eq!(with(sets, r#"<r xsl:use-attribute-sets="more"/>"#), r#"<r a="1" b="more" c="3"/>"#);
    assert_eq!(with(sets, r#"<xsl:element name="r" use-attribute-sets="base"/>"#), r#"<r a="1" b="base" c="3"/>"#);
    assert_eq!(
        with(sets, r#"<r xsl:use-attribute-sets="base" a="own"><xsl:attribute name="b">last</xsl:attribute></r>"#),
        r#"<r a="own" b="last" c="3"/>"#
    );
    let copied = r#"<xsl:for-each select="//item[1]"><xsl:copy use-attribute-sets="base"/></xsl:for-each>"#;
    assert_eq!(with(sets, copied), r#"<item a="1" b="base" c="3"/>"#);
    let text = r#"<r><xsl:for-each select="//item[1]/text()"><xsl:copy use-attribute-sets="base"/></xsl:for-each></r>"#;
    assert_eq!(with(sets, text), "<r>c</r>", "a text node takes no attributes");
    // The context of the element being built is that of the attributes.
    let context = r#"<xsl:attribute-set name="s"><xsl:attribute name="n" select="@n"/></xsl:attribute-set>"#;
    assert_eq!(
        with(context, r#"<r><xsl:for-each select="//item"><i xsl:use-attribute-sets="s"/></xsl:for-each></r>"#),
        r#"<r><i n="3"/><i n="1"/><i n="2"/></r>"#
    );
    assert!(with("", r#"<r xsl:use-attribute-sets="none"/>"#).contains("XTSE0710"));
    let cycle = r#"<xsl:attribute-set name="a" use-attribute-sets="b"/><xsl:attribute-set name="b" use-attribute-sets="a"/>"#;
    assert!(with(cycle, "").contains("XTSE0720"));
}

#[test]
fn a_function_needs_a_namespace_and_one_name_for_one_arity() {
    let bare = r#"<xsl:function name="f"/>"#;
    assert!(with(bare, "").contains("XTSE0740"));
    let twice = r#"<xsl:function name="f:f"/><xsl:function name="f:f"/>"#;
    assert!(with(twice, "").contains("XTSE0770"));
    let default = r#"<xsl:function name="f:f"><xsl:param name="a" select="1"/></xsl:function>"#;
    assert!(with(default, "").contains("XTSE0760"));
    // Endless recursion ends in an error.
    let endless = r#"<xsl:function name="f:e"><xsl:param name="n"/><xsl:sequence select="f:e($n + 1)"/></xsl:function>"#;
    assert!(with(endless, r#"<xsl:value-of select="f:e(1)"/>"#).starts_with("ERROR"));
}

proptest::proptest! {
    #[test]
    fn numbering_with_any_format_is_answered_without_a_crash(format in "[^<&\"{}]{0,30}", value in proptest::num::i64::ANY) {
        let _ = root(&format!(r#"<r><xsl:number value="{value}" format="{format}" grouping-separator="," grouping-size="2"/></r>"#));
    }
}

#[test]
fn a_result_element_with_xsl_version_is_a_whole_stylesheet() {
    let simplified = format!(
        r#"<table xsl:version="3.0" xmlns:xsl="{XSL}"><xsl:for-each-group select="doc/item" group-by="@g"><tr k="{{current-grouping-key()}}"><xsl:value-of select="current-group()"/></tr></xsl:for-each-group></table>"#
    );
    let t = transform(DOC, &simplified).expect("runs");
    assert_eq!(t.text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<table><tr k=\"x\">c b</tr><tr k=\"y\">a</tr></table>");
    let old = format!(r#"<r xsl:version="1.0" xmlns:xsl="{XSL}"><xsl:value-of select="doc/item/@n"/></r>"#);
    assert!(transform(DOC, &old).expect("runs").text.ends_with("<r>3</r>"), "the version chooses the 1.0 rules");
    let bad = format!(r#"<r xsl:version="one" xmlns:xsl="{XSL}"/>"#);
    assert!(transform(DOC, &bad).is_err());
    assert!(transform(DOC, "<r/>").is_err(), "no xsl:version: not a stylesheet");
}

#[test]
fn a_match_pattern_may_go_on_after_a_node_type_test() {
    // (A union, a predicate or a further step after `text()` and the like was a syntax error.)
    for (pattern, out) in [
        ("text() | @*", "(x)(x)(x)"),
        ("node() | @*", "x"),
        ("comment() | processing-instruction() | text()", "(x)(x)(x)"),
        ("text()[. = 'a']", "c(x)b"),
        ("element(item)/text()", "(x)(x)(x)"),
        ("element(item)[@g = 'x']", "xax"),
    ] {
        let rule = format!(r#"<xsl:template match="{pattern}">{}</xsl:template>"#, if pattern.contains("text") { "(x)" } else { "x" });
        assert_eq!(run_on(DOC, "3.0", &rule), out, "{pattern}");
    }
}

#[test]
fn a_top_level_element_of_another_namespace_is_data_not_an_error() {
    let data = r#"<f:table xmlns:f="urn:f"><f:row>one</f:row></f:table>"#;
    assert_eq!(with(data, "<r/>"), "<r/>");
    assert!(with("<table/>", "<r/>").starts_with("ERROR"), "XTSE0130: no namespace");
}
