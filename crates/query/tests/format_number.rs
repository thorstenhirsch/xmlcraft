//! `fn:format-number` (F&O 3.1 §4.7, an XmlCraft patch of the vendored engine): the examples of the specification, decimal formats,
//! and hostile pictures (errors, never a panic; output bounded by the picture and the number).

use xee_interpreter::context::{DecimalFormat, StaticContext};
use xot::Xot;
use xot::xmlname::OwnedName;

fn run_with(sc: StaticContext, expression: &str) -> Result<String, String> {
    let program = xee_xpath_compiler::parse(sc, expression).map_err(|e| e.error.code())?;
    let builder = program.dynamic_context_builder();
    let context = builder.build();
    let mut xot = Xot::new();
    let item = program.runnable(&context).one(&mut xot).map_err(|e| e.error.code())?;
    item.string_value(&xot).map_err(|e| e.code())
}

fn run(expression: &str) -> Result<String, String> {
    run_with(StaticContext::default(), expression)
}

fn ok(expression: &str) -> String {
    run(expression).unwrap_or_else(|e| panic!("{expression}: {e}"))
}

#[test]
fn the_examples_of_the_specification() {
    for (expression, expected) in [
        ("format-number(12345.6, '#,###.00')", "12,345.60"),
        ("format-number(12345678.9, '9,999.99')", "12,345,678.90"),
        ("format-number(123.9, '9999')", "0124"),
        ("format-number(0.4857, '###.###%')", "48.57%"),
        ("format-number(-6, '000')", "-006"),
        ("format-number(1234.5678, '#,##0.00')", "1,234.57"),
        ("format-number(1234.5678, '00.000e0')", "12.346e2"),
        ("format-number(0.234, '0.0e0')", "2.3e-1"),
        ("format-number(0.123, '#.e9')", "0.1e0"),
        ("format-number(0.23, '#')", "0"),
        ("format-number(0.1, '.9e9')", ".1e0"),
        ("format-number(-0.0e0, '0;(0)')", "(0)"),
        ("format-number(xs:double('NaN'), '0')", "NaN"),
        ("format-number(xs:double('INF'), '#%')", "Infinity%"),
        ("format-number(2.5, '0')", "2"),
        ("format-number(3.5, '0')", "4"),
        ("format-number(9.99, '0.0e0')", "10.0e0"),
        ("format-number(0.2, '#e0')", "0.2e0"),
        ("format-number((), '0')", "NaN"),
        ("format-number(1, '0e')", "1e"),
        ("format-number(1e300 * 1e10, '#')", "Infinity"),
        ("format-number(1234567, '#,##,###')", "12,34,567"),
        ("format-number(1234567, '#,###')", "1,234,567"),
    ] {
        assert_eq!(ok(expression), expected, "{expression}");
    }
}

#[test]
fn named_decimal_formats_come_from_the_static_context() {
    let mut sc = StaticContext::default();
    let props = |list: &[(&str, &str)]| list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    let de = DecimalFormat::from_properties(&props(&[("decimal-separator", ","), ("grouping-separator", ".")])).unwrap();
    sc.add_decimal_format(Some(OwnedName::new("de".into(), String::new(), String::new())), de);
    assert_eq!(run_with(sc, "format-number(1234.5, '#.##0,00', 'de')").as_deref(), Ok("1.234,50"));
    assert_eq!(run("format-number(1, '0', 'nope')"), Err("FODF1280".into()));
    assert_eq!(run("format-number(1, '0', 'x:y')"), Err("FODF1280".into()));
    assert_eq!(run("format-number(1, '0', '1')"), Err("FODF1280".into()));
    assert!(DecimalFormat::from_properties(&props(&[("zero-digit", "1")])).is_err());
    assert!(DecimalFormat::from_properties(&props(&[("digit", ".")])).is_err());
    assert!(DecimalFormat::from_properties(&props(&[("percent", "ab")])).is_err());
    let arabic = DecimalFormat::from_properties(&props(&[("zero-digit", "\u{660}")])).unwrap();
    let mut sc = StaticContext::default();
    sc.add_decimal_format(None, arabic);
    assert_eq!(run_with(sc, "format-number(12, '\u{660}\u{660}\u{660}')").as_deref(), Ok("\u{660}\u{661}\u{662}"));
}

#[test]
fn hostile_pictures_are_errors_never_panics() {
    for p in ["", "#.#.#", "##%%", "#,,#", "#,.#", "a#b#", "0#", "#.#0", "0;0;0", "%0e0", "0e#", "e", "#,"] {
        assert_eq!(run(&format!("format-number(1, '{p}')")), Err("FODF1310".into()), "{p}");
    }
    let long = "0".repeat(10_000);
    assert_eq!(ok(&format!("format-number(1, '{long}')")).len(), 10_000);
    for v in [
        "1.7976931348623157e308",
        "2.2250738585072014e-308",
        "5e-324",
        "-1e-300",
        "xs:float('3.4e38')",
        "12345678901234567890123456789",
        "0.0000000000000000000000000001",
    ] {
        for p in ["#,##0.###e0", "0.0e0", "#.#####", "#,##0.00%", "0.0e000", "\u{2030}#"] {
            let _ = run(&format!("format-number({v}, '{p}')"));
        }
    }
    assert_eq!(ok("format-number(1.7976931348623157e308, '#')").len(), 309);
}

#[test]
fn xslt_reads_its_decimal_formats() {
    let sheet = r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:f="urn:f">
      <xsl:decimal-format name="f:de" decimal-separator="," grouping-separator="."/>
      <xsl:decimal-format percent="p"/>
      <xsl:template match="/"><r><xsl:value-of select="format-number(1234.5, '#.##0,00', 'f:de'), format-number(0.5, '0p')"/></r></xsl:template>
    </xsl:stylesheet>"#;
    let out = xmlcraft_query::transform("<a/>", sheet).map(|t| t.text).map_err(|e| e.message);
    assert!(out.as_deref().is_ok_and(|t| t.contains("1.234,50 50p")), "{out:?}");
    let conflict = sheet.replace(r#"percent="p""#, r#"percent=",""#);
    assert!(xmlcraft_query::transform("<a/>", &conflict).is_err_and(|e| e.message.contains("XTSE1300")));
}
