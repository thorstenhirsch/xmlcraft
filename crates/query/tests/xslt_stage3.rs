//! XSLT 3.0: the instructions of the third stage.

use xmlcraft_query::transform;

fn sheet(body: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#
    )
}

/// The result of `body` as the content of the template for `/`, over `xml`.
fn run_on(xml: &str, body: &str) -> Result<String, String> {
    transform(xml, &sheet(&format!(r#"<xsl:template match="/"><o>{body}</o></xsl:template>"#))).map(|t| t.text).map_err(|e| e.message)
}

fn run(body: &str) -> String {
    match run_on("<r/>", body) {
        Ok(text) => text,
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn analyze_string_runs_its_content_for_each_piece() {
    let body = r#"<xsl:analyze-string select="'a12b3'" regex="([0-9])([0-9]?)">
        <xsl:matching-substring><m a="{regex-group(1)}" b="{regex-group(2)}" all="{regex-group(0)}" at="{position()}/{last()}" none="{regex-group(9)}"/></xsl:matching-substring>
        <xsl:non-matching-substring><t g="{regex-group(1)}"><xsl:value-of select="."/></t></xsl:non-matching-substring>
    </xsl:analyze-string>"#;
    assert_eq!(run(body), r#"<o><t g="">a</t><m a="1" b="2" all="12" at="2/4" none=""/><t g="">b</t><m a="3" b="" all="3" at="4/4" none=""/></o>"#);
    // one of the two parts is enough, and `{}` in the regex is an attribute value template
    let digits = r#"<xsl:variable name="n" select="2"/><xsl:analyze-string select="'x123'" regex="[0-9]{{{$n}}}">
        <xsl:matching-substring><d><xsl:value-of select="."/></d></xsl:matching-substring></xsl:analyze-string>"#;
    assert_eq!(run(digits), "<o><d>12</d></o>");
}

#[test]
fn analyze_strings_nest_and_templates_see_the_groups() {
    let main = sheet(
        r#"<xsl:template match="/"><o><xsl:analyze-string select="'k=v;a=b'" regex="(\w)=(\w)">
            <xsl:matching-substring>
                <xsl:analyze-string select="." regex="="><xsl:matching-substring><eq/></xsl:matching-substring></xsl:analyze-string>
                <xsl:call-template name="pair"/>
            </xsl:matching-substring>
        </xsl:analyze-string></o></xsl:template>
        <xsl:template name="pair"><p k="{regex-group(1)}" v="{regex-group(2)}"/></xsl:template>"#,
    );
    assert_eq!(transform("<r/>", &main).unwrap().text, r#"<o><eq/><p k="k" v="v"/><eq/><p k="a" v="b"/></o>"#);
}

#[test]
fn analyze_string_errors() {
    let part = "<xsl:matching-substring/>";
    for (body, code) in [
        (r#"<xsl:analyze-string select="'a'" regex="a"/>"#.to_string(), "XTSE1130"),
        (format!(r#"<xsl:analyze-string select="'a'" regex="(">{part}</xsl:analyze-string>"#), "FORX0002"),
        (format!(r#"<xsl:analyze-string select="'a'" regex="a" flags="z">{part}</xsl:analyze-string>"#), "FORX0001"),
        (format!(r#"<xsl:analyze-string select="'a'" regex="a*">{part}</xsl:analyze-string>"#), "FORX0003"),
    ] {
        let error = run_on("<r/>", &body).unwrap_err();
        assert!(error.contains(code), "{body}: {error}");
    }
}

#[test]
fn iterate_carries_parameters_from_item_to_item() {
    let sum = r#"<xsl:iterate select="1 to 5">
        <xsl:param name="total" select="0"/>
        <xsl:param name="seen" select="$total" as="xs:integer" xmlns:xs="http://www.w3.org/2001/XMLSchema"/>
        <xsl:on-completion><end total="{$total}" seen="{$seen}"/></xsl:on-completion>
        <n at="{position()}/{last()}" before="{$total}"/>
        <xsl:next-iteration><xsl:with-param name="total" select="$total + ."/></xsl:next-iteration>
    </xsl:iterate>"#;
    assert_eq!(
        run(sum),
        r#"<o><n at="1/5" before="0"/><n at="2/5" before="1"/><n at="3/5" before="3"/><n at="4/5" before="6"/><n at="5/5" before="10"/><end total="15" seen="0"/></o>"#
    );
}

#[test]
fn break_stops_the_loop_and_on_completion_does_not_run() {
    let body = r#"<xsl:variable name="limit" select="3"/>
    <xsl:iterate select="1 to 100000">
        <xsl:on-completion>not reached</xsl:on-completion>
        <xsl:choose>
            <xsl:when test=". ge $limit"><xsl:break><stop at="{.}"/></xsl:break></xsl:when>
            <xsl:otherwise><k><xsl:value-of select="."/></k></xsl:otherwise>
        </xsl:choose>
    </xsl:iterate>
    <after/>"#;
    assert_eq!(run(body), r#"<o><k>1</k><k>2</k><stop at="3"/><after/></o>"#);
    // nested loops: each break ends its own
    let nested = r#"<xsl:iterate select="1 to 3">
        <xsl:variable name="outer" select="."/>
        <xsl:iterate select="1 to 9">
            <xsl:choose>
                <xsl:when test=". gt $outer"><xsl:break/></xsl:when>
                <xsl:otherwise><xsl:value-of select="concat($outer, ':', ., ' ')"/></xsl:otherwise>
            </xsl:choose>
        </xsl:iterate>
    </xsl:iterate>"#;
    assert_eq!(run(nested), "<o>1:1 2:1 2:2 3:1 3:2 3:3 </o>");
    // an empty input runs on-completion with the first values
    let empty = r#"<xsl:iterate select="()"><xsl:param name="p" select="'first'"/><xsl:on-completion select="$p"/>x</xsl:iterate>"#;
    assert_eq!(run(empty), "<o>first</o>");
}

#[test]
fn iterate_errors() {
    for (body, code) in [
        ("<xsl:break/>", "XTSE3120"),
        (r#"<xsl:iterate select="1"><xsl:if test="1"><xsl:break/></xsl:if><after/></xsl:iterate>"#, "XTSE3120"),
        (r#"<xsl:iterate select="1"><xsl:break/><after/></xsl:iterate>"#, "XTSE3120"),
        (r#"<xsl:iterate select="1"><e><xsl:break/></e></xsl:iterate>"#, "XTSE3120"),
        (r#"<xsl:iterate select="1"><xsl:for-each select="1"><xsl:next-iteration/></xsl:for-each></xsl:iterate>"#, "XTSE3120"),
        (r#"<xsl:iterate select="1"><xsl:next-iteration><xsl:with-param name="p" select="1"/></xsl:next-iteration></xsl:iterate>"#, "XTSE3130"),
    ] {
        let error = run_on("<r/>", body).unwrap_err();
        assert!(error.contains(code), "{body}: {error}");
    }
}

#[test]
fn try_catches_dynamic_errors_by_code() {
    let errors = r#"xmlns:err="http://www.w3.org/2005/xqt-errors""#;
    // content, select, and the variables of the error
    let body = format!(
        r#"<xsl:try><a><xsl:value-of select="1 div 0"/></a>
            <xsl:catch errors="err:FOAR0001" {errors}><caught code="{{local-name-from-QName($err:code)}}"/></xsl:catch>
        </xsl:try>
        <xsl:try select="'fine'"><xsl:catch select="'not used'"/></xsl:try>"#
    );
    assert_eq!(run(&body), r#"<o><caught xmlns:err="http://www.w3.org/2005/xqt-errors" code="FOAR0001"/>fine</o>"#);
    // the first clause that names the code; `*:local`, `prefix:*`, `Q{}` and several names
    let body = format!(
        r#"<xsl:try select="xs:integer('x')" xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xsl:catch errors="err:FOAR0001" {errors}>one</xsl:catch>
            <xsl:catch errors="Q{{urn:x}}y *:FORG0001">two</xsl:catch>
            <xsl:catch>three</xsl:catch>
        </xsl:try>
        <xsl:try select="1 div 0"><xsl:catch errors="err:*" {errors} select="' four'"/></xsl:try>"#
    );
    assert_eq!(run(&body), "<o>two four</o>");
    // an error nothing names goes on, with its code
    let error = run_on("<r/>", &format!(r#"<xsl:try select="1 div 0"><xsl:catch errors="err:FORG0001" {errors}/></xsl:try>"#)).unwrap_err();
    assert!(error.contains("FOAR0001"), "{error}");
}

#[test]
fn after_a_catch_the_run_is_as_it_was_before() {
    // The error is three templates, a loop, a grouping and a match deep; all of that is left behind.
    let main = sheet(
        r#"<xsl:template match="/"><o>
            <xsl:variable name="before" select="'kept'"/>
            <xsl:try><xsl:call-template name="deep"><xsl:with-param name="p" select="1"/></xsl:call-template>
                <xsl:catch><c v="{$before}" m="{$err:description ne ''}" xmlns:err="http://www.w3.org/2005/xqt-errors"/></xsl:catch>
            </xsl:try>
            <xsl:try select="$bad"><xsl:catch>g</xsl:catch></xsl:try>
            <xsl:try select="$bad"><xsl:catch>h</xsl:catch></xsl:try>
            <xsl:apply-templates select="r/a"/>
            <g n="{regex-group(0)}" k="{count(current-group())}"/>
        </o></xsl:template>
        <xsl:variable name="bad" select="1 idiv 0"/>
        <xsl:template name="deep"><xsl:param name="p"/>
            <xsl:for-each-group select="1, 2" group-by=".">
                <xsl:iterate select="1">
                    <xsl:analyze-string select="'z'" regex="z"><xsl:matching-substring>
                        <xsl:message terminate="yes">stop</xsl:message>
                    </xsl:matching-substring></xsl:analyze-string>
                </xsl:iterate>
            </xsl:for-each-group>
        </xsl:template>
        <xsl:template match="a"><a/></xsl:template>"#,
    );
    assert_eq!(
        transform("<r><a/></r>", &main).unwrap().text,
        r#"<o><c xmlns:err="http://www.w3.org/2005/xqt-errors" v="kept" m="true"/>gh<a/><g n="" k="0"/></o>"#
    );
}

#[test]
fn what_try_does_not_catch() {
    // A limit of the engine is not an error of the stylesheet, and runaway recursion ends the run.
    let main = sheet(
        r#"<xsl:template match="/"><o><xsl:try><xsl:call-template name="again"/><xsl:catch>caught</xsl:catch></xsl:try></o></xsl:template>
        <xsl:template name="again"><e><xsl:call-template name="again"/></e></xsl:template>"#,
    );
    let error = transform("<r/>", &main).unwrap_err().message;
    assert!(error.contains("deep"), "{error}");
}

#[test]
fn character_maps_write_strings_for_characters() {
    let main = sheet(
        r#"<xsl:output use-character-maps="jsp extra"/>
        <xsl:character-map name="jsp" use-character-maps="base">
            <xsl:output-character character="«" string="&lt;%"/>
            <xsl:output-character character="»" string="%&gt;"/>
        </xsl:character-map>
        <xsl:character-map name="base"><xsl:output-character character="«" string="overridden"/><xsl:output-character character="~" string="&amp;nbsp;"/></xsl:character-map>
        <xsl:character-map name="extra"><xsl:output-character character="&lt;" string="LT"/></xsl:character-map>
        <xsl:template match="/"><o a="x~y«"><xsl:text>« i &lt; 2 » &amp;</xsl:text></o></xsl:template>"#,
    );
    // (The strings are written as they are; what no map names is escaped as ever.)
    assert_eq!(transform("<r/>", &main).unwrap().text, r#"<o a="x&nbsp;y<%"><% i LT 2 %> &amp;</o>"#);
}

#[test]
fn character_map_errors() {
    for (declarations, code) in [
        (r#"<xsl:output use-character-maps="none"/>"#, "XTSE1590"),
        (r#"<xsl:output use-character-maps="m"/><xsl:character-map name="m" use-character-maps="m"/>"#, "XTSE1600"),
        (r#"<xsl:character-map name="m"/><xsl:character-map name="m"/>"#, "XTSE1580"),
        (r#"<xsl:character-map name="m"><xsl:output-character character="ab" string="x"/></xsl:character-map>"#, "XTSE0020"),
    ] {
        let error = transform("<r/>", &sheet(&format!(r#"{declarations}<xsl:template match="/"><o/></xsl:template>"#))).unwrap_err().message;
        assert!(error.contains(code), "{declarations}: {error}");
    }
}

#[test]
fn an_instruction_that_lacks_a_child_is_an_error_not_the_end_of_the_template() {
    // These gave a result that stopped before the instruction.
    for (body, named) in [("<a/><xsl:choose/><b/>", "'xsl:choose'"), ("<a/><xsl:merge/><b/>", "'xsl:merge'")] {
        let error = run_on("<r/>", body).unwrap_err();
        assert!(error.contains(named) && error.contains("lacks a child element"), "{body}: {error}");
    }
    // What is wrong deep inside is named itself, not the template around it.
    let error = run_on("<r/>", "<a><b><xsl:nothing/></b></a>").unwrap_err();
    assert!(error.contains("'xsl:nothing'"), "{error}");
    // xsl:fallback says what to do without the parent; with it, nothing.
    assert_eq!(run("<a><xsl:fallback>no</xsl:fallback></a>"), "<o><a/></o>");
}

#[test]
fn result_documents_are_returned_with_their_addresses_and_written_nowhere() {
    let main = sheet(
        r#"<xsl:output name="plain" method="text"/>
        <xsl:template match="/"><index>
            <xsl:for-each select="1 to 2">
                <xsl:result-document href="part{.}.xml"><part n="{.}"/></xsl:result-document>
            </xsl:for-each>
            <xsl:result-document href="notes.txt" format="plain">a &lt; <b>b</b></xsl:result-document>
            <xsl:result-document href="page.html" method="html"><html><br/></html></xsl:result-document>
        </index></xsl:template>"#,
    );
    let done = transform("<r/>", &main).unwrap();
    assert_eq!(done.text, "<index/>");
    let made: Vec<(&str, &str)> = done.documents.iter().map(|d| (d.href.as_str(), d.text.as_str())).collect();
    assert_eq!(
        made,
        [
            ("part1.xml", r#"<part n="1"/>"#),
            ("part2.xml", r#"<part n="2"/>"#),
            ("notes.txt", "a < b"),
            ("page.html", "<!DOCTYPE html><html><br></html>\n"),
        ]
    );
}

#[test]
fn a_result_document_without_an_address_is_the_principal_result_and_two_may_not_share_one() {
    let text = transform(
        "<r/>",
        &sheet(r#"<xsl:template match="/"><xsl:result-document method="text">only <b>text</b></xsl:result-document></xsl:template>"#),
    )
    .unwrap();
    assert_eq!((text.text.as_str(), text.documents.len()), ("only text", 0));
    let twice = r#"<xsl:result-document href="a"><a/></xsl:result-document><xsl:result-document href="a"><a/></xsl:result-document>"#;
    assert!(run_on("<r/>", twice).unwrap_err().contains("XTDE1490"));
    let unknown = r#"<xsl:result-document href="a" format="none"/>"#;
    assert!(run_on("<r/>", unknown).unwrap_err().contains("XTDE1460"));
    // Nothing but result documents: there is no principal result.
    let only =
        transform("<r/>", &sheet(r#"<xsl:template match="/"><xsl:result-document href="a"><a/></xsl:result-document></xsl:template>"#)).unwrap();
    assert_eq!((only.text.as_str(), only.documents.len()), ("", 1));
    // What xsl:try catches takes back what its content wrote.
    let caught = run(
        r#"<xsl:try><xsl:result-document href="gone"><a/></xsl:result-document><xsl:value-of select="1 idiv 0"/><xsl:catch>c</xsl:catch></xsl:try><xsl:result-document href="gone"><b/></xsl:result-document>"#,
    );
    assert_eq!(caught, "<o>c</o>");
}

#[test]
fn copy_of_and_snapshot_copy_and_use_when_knows_the_processor() {
    let xml = r#"<r a="1"><s b="2"><t>x</t></s><u/></r>"#;
    let body = r#"<xsl:variable name="c" select="copy-of(r/s)"/>
        <xsl:variable name="s" select="snapshot(r/s/t)"/>
        <p parent="{exists($c/..)}" same="{$c is r/s}"><xsl:sequence select="$c"/></p>
        <q in="{name($s/..)}" b="{$s/../@b}" root="{name($s/../..)}" a="{$s/../../@a}" beside="{count($s/../../u)}"><xsl:sequence select="$s"/></q>
        <w a="{snapshot(r/@a)}" of="{name(snapshot(r/@a)/..)}"/>
        <f xsl:use-when="function-available('snapshot') and system-property('xsl:version') = '3.0' and element-available('xsl:try')"/>
        <g xsl:use-when="function-available('nothing')"/>
        <h v="{for-each('xsl:version', system-property#1)}"/>"#;
    let expected = concat!(
        r#"<o><p parent="false" same="false"><s b="2"><t>x</t></s></p>"#,
        r#"<q in="s" b="2" root="r" a="1" beside="0"><t>x</t></q>"#,
        r#"<w a="1" of="r"/><f/><h v="3.0"/></o>"#
    );
    assert_eq!(run_on(xml, body).unwrap(), expected);
}

#[test]
fn perform_sort_and_document() {
    let body = r#"<xsl:variable name="sorted"><xsl:perform-sort select="3, 1, 2"><xsl:sort select="." data-type="number"/></xsl:perform-sort></xsl:variable>
        <s><xsl:value-of select="$sorted"/></s>
        <xsl:variable name="d" as="document-node()"><xsl:document><x/></xsl:document></xsl:variable>
        <d k="{$d instance of document-node()}" n="{name($d/*)}"/>"#;
    assert_eq!(run(body), r#"<o><s>1 2 3</s><d k="true" n="x"/></o>"#);
    assert!(run_on("<r/>", r#"<xsl:perform-sort select="1"/>"#).unwrap_err().contains("xsl:perform-sort"));
}
