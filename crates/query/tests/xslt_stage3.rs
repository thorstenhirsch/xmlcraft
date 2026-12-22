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
