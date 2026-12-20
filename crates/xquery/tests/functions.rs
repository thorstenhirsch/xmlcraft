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
