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
