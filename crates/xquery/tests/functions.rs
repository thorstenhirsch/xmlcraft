//! XPath and XQuery Functions 3.1 that XmlCraft adds to the vendored engine, run from XQuery: `format-number` with the decimal
//! formats of the prolog, and the others of the same patch. Hostile input is an error, never a panic.

use xmlcraft_xquery::{Options, Serialization, evaluate};

fn with(query: &str, options: Options) -> Result<String, String> {
    let options = Options { serialize: Some(Serialization::Text), ..options };
    evaluate(query, None, &options).map(|o| o.serialized.unwrap_or_default()).map_err(|e| e.code)
}

fn run(query: &str) -> Result<String, String> {
    with(query, Options::default())
}

#[test]
fn format_number_reads_the_decimal_formats_of_the_prolog() {
    let q = "declare decimal-format local:de decimal-separator = ',' grouping-separator = '.';
             declare default decimal-format NaN = 'nix';
             format-number(1234.5, '#.##0,00', 'local:de') || ' ' || format-number(xs:double('NaN'), '0')";
    assert_eq!(run(q).as_deref(), Ok("1.234,50 nix"));
    assert_eq!(run("format-number(12345.6, '#,###.00')").as_deref(), Ok("12,345.60"));
    assert_eq!(run("declare decimal-format d zero-digit = 'x'; 1"), Err("XQST0097".to_owned()));
    assert_eq!(run("declare decimal-format d digit = '.'; 1"), Err("XQST0098".to_owned()));
    assert_eq!(run("declare decimal-format d; declare decimal-format d; 1"), Err("XQST0111".to_owned()));
    assert_eq!(run("format-number(1, '0', 'nope')"), Err("FODF1280".to_owned()));
    assert_eq!(run("format-number(1, '#,,0')"), Err("FODF1310".to_owned()));
}

#[test]
fn text_resources_come_only_from_the_module_resolver() {
    use std::sync::Arc;
    use xmlcraft_xquery::{MemoryModules, Modules};
    let mut memory = MemoryModules::default();
    memory.resources.push(("/q/a.txt".into(), b"\xEF\xBB\xBFline 1\r\nline 2\rline 3\n".to_vec()));
    memory.resources.push(("/q/utf16.txt".into(), vec![0xFF, 0xFE, b'h', 0, b'i', 0]));
    memory.resources.push(("/q/bad.txt".into(), vec![b'a', 0x01, b'b']));
    memory.resources.push(("/q/latin1.txt".into(), vec![b'c', b'a', b'f', 0xE9]));
    memory.resources.push(("/q/d.json".into(), br#"{"a": [1, 2]}"#.to_vec()));
    memory.resources.push(("/q/bad.json".into(), b"{".to_vec()));
    let options = || Options { modules: Some(Modules(Arc::new(memory.clone()))), location: "/q/main.xq".into(), ..Options::default() };
    let q = |query: &str| with(query, options());
    assert_eq!(q("string-join(unparsed-text-lines('a.txt'), '|')").as_deref(), Ok("line 1|line 2|line 3"));
    assert_eq!(q("unparsed-text('utf16.txt')").as_deref(), Ok("hi"));
    assert_eq!(q("unparsed-text('latin1.txt', 'iso-8859-1')").as_deref(), Ok("café"));
    assert_eq!(q("unparsed-text('latin1.txt')"), Err("FOUT1190".to_owned()));
    assert_eq!(q("unparsed-text('a.txt', 'klingon')"), Err("FOUT1190".to_owned()));
    assert_eq!(q("unparsed-text('bad.txt')"), Err("FOUT1190".to_owned()));
    assert_eq!(q("unparsed-text('a.txt#frag')"), Err("FOUT1170".to_owned()));
    assert_eq!(q("unparsed-text('missing.txt')"), Err("FOUT1170".to_owned()));
    assert_eq!(
        q("unparsed-text-available('a.txt'), unparsed-text-available('missing.txt'), unparsed-text-available(())").as_deref(),
        Ok("true false false")
    );
    assert_eq!(q("sum(json-doc('d.json')?a?*)").as_deref(), Ok("3"));
    assert_eq!(q("json-doc('bad.json')"), Err("FOJS0001".to_owned()));
    // Without a resolver nothing is read.
    assert_eq!(run("unparsed-text('/etc/passwd')"), Err("FOUT1170".to_owned()));
    assert_eq!(run("json-doc('file:///etc/passwd')"), Err("FOUT1170".to_owned()));
}

#[test]
fn json_to_xml_and_back() {
    let q = r#"let $x := json-to-xml('{"a": [1, true, null, "x\"y"], "b": {"c": -1.5e3}}')
               return (serialize($x), xml-to-json($x))"#;
    let out = run(q).unwrap_or_else(|e| panic!("{e}"));
    assert!(out.contains(r#"<map xmlns="http://www.w3.org/2005/xpath-functions"><array key="a"><number>1</number><boolean>true</boolean><null/><string>x"y</string></array><map key="b"><number key="c">-1.5e3</number></map></map>"#), "{out}");
    assert!(out.ends_with(r#"{"a":[1,true,null,"x\"y"],"b":{"c":-1500}}"#), "{out}");
    assert_eq!(run(r#"json-to-xml('"a\u0000b"')/string()"#).as_deref(), Ok("a\u{FFFD}b"));
    assert_eq!(run(r#"json-to-xml('"a\\b\u0000"', map{'escape': true()})/*/@escaped/string()"#).as_deref(), Ok("true"));
    assert_eq!(run(r#"json-to-xml('"\u0001"', map{'fallback': function($s) { 'F' || $s }})/string()"#).as_deref(), Ok("F\\u0001"));
    assert_eq!(run(r#"count(json-to-xml('{"a":1,"a":2}')/*/*)"#).as_deref(), Ok("2"));
    assert_eq!(run(r#"count(json-to-xml('{"a":1,"a":2}', map{'duplicates': 'use-first'})/*/*)"#).as_deref(), Ok("1"));
    assert_eq!(run(r#"json-to-xml('{"a":1,"a":2}', map{'duplicates': 'reject'})"#), Err("FOJS0003".to_owned()));
    assert_eq!(run(r#"json-to-xml('1', map{'validate': true()})"#), Err("FOJS0004".to_owned()));
    assert_eq!(run(r#"json-to-xml('1', map{'duplicates': 'maybe'})"#), Err("FOJS0005".to_owned()));
    for bad in ["", "{", "[1,]", "01", "1.", "tru", "\"\\x\"", "{\"a\" 1}", "[1] 2"] {
        assert_eq!(run(&format!("json-to-xml('{bad}')")), Err("FOJS0001".to_owned()), "{bad}");
    }
    // Deep nesting is refused, never a stack overflow.
    let deep = "[".repeat(100_000);
    assert!(run(&format!("json-to-xml('{deep}')")).is_err());
    let deep_ok = format!("{}{}", "[".repeat(200), "]".repeat(200));
    assert!(run(&format!("count(json-to-xml('{deep_ok}')//*)")).is_ok());
    let fns = "declare default element namespace 'http://www.w3.org/2005/xpath-functions';";
    assert_eq!(run(&format!("{fns} xml-to-json(<string>a/b&#x9;</string>)")).as_deref(), Ok(r#""a\/b\t""#));
    assert_eq!(run(&format!(r#"{fns} xml-to-json(<string escaped="true">a\nb</string>)"#)).as_deref(), Ok(r#""a\nb""#));
    assert_eq!(run(&format!(r#"{fns} xml-to-json(<string escaped="true">a\qb</string>)"#)), Err("FOJS0007".to_owned()));
    for bad in [
        "<map><number>1</number></map>",
        r#"<map><number key="a">1</number><number key="a">2</number></map>"#,
        "<number>x</number>",
        "<boolean>yes</boolean>",
        "<null>1</null>",
        r#"<string foo="1">a</string>"#,
        "<array>text<number>1</number></array>",
    ] {
        assert_eq!(run(&format!("{fns} xml-to-json({bad})")), Err("FOJS0006".to_owned()), "{bad}");
    }
    assert_eq!(run("xml-to-json(<a/>)"), Err("FOJS0006".to_owned()));
    assert_eq!(run("xml-to-json(())").as_deref(), Ok(""));
}

#[test]
fn a_query_transforms_with_a_stylesheet() {
    let query = r#"transform(map{
        'stylesheet-text': '<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="item"><li><xsl:value-of select="."/></li></xsl:template></xsl:stylesheet>',
        'source-node': document { <item>a</item> }
    })?output/li/string()"#;
    let done = xmlcraft_xquery::evaluate(query, None, &xmlcraft_xquery::Options::default()).expect("runs");
    assert_eq!(done.result.items.first().map(|i| i.text.as_str()), Some("\"a\""));
}

#[test]
fn order_by_values_that_have_no_total_order_does_not_panic() {
    // A `float` or a `double` takes a `decimal` to its own type to compare, so these keys do not make a total order.
    let q = "let $a := (xs:float('1.0'), xs:decimal('1.00000000001'), xs:double('001'), xs:decimal('1.0'), xs:decimal('1.00'), \
             xs:decimal('101'), xs:double('001'))
             return count(for $x in ($a, reverse($a), $a) order by $x return $x)";
    assert_eq!(run(q).as_deref(), Ok("21"));
}

#[test]
fn tabs_and_line_breaks_that_a_reader_would_change_are_written_as_references() {
    for method in [Serialization::Xml, Serialization::Adaptive] {
        let options = Options { serialize: Some(method), ..Options::default() };
        let out = evaluate(r#"<a x="1&#xA;2&#x9;">b&#xD;</a>"#, None, &options).expect("runs").serialized.unwrap_or_default();
        assert_eq!(out, r#"<a x="1&#xA;2&#x9;">b&#xD;</a>"#, "{method:?}");
    }
}
