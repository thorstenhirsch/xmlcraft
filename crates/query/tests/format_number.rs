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

#[test]
fn format_integer_writes_digits_words_letters_and_roman_numerals() {
    for (expression, expected) in [
        ("format-integer(123, '0000')", "0123"),
        ("format-integer(1234567, '#,##0')", "1,234,567"),
        ("format-integer(1234567, '#,###,##0')", "1,234,567"),
        ("format-integer(-5, '00')", "-05"),
        ("format-integer(21, 'w')", "twenty-one"),
        ("format-integer(1234, 'W')", "ONE THOUSAND TWO HUNDRED AND THIRTY-FOUR"),
        ("format-integer(21, 'Ww;o')", "Twenty-First"),
        ("format-integer(12, '1;o')", "12th"),
        ("format-integer(22, '1;o')", "22nd"),
        ("format-integer(1999, 'I')", "MCMXCIX"),
        ("format-integer(28, 'a')", "ab"),
        ("format-integer(0, 'a')", "0"),
        ("format-integer(7, '\u{661}')", "\u{667}"),
        ("format-integer(7, 'x')", "7"),
        ("format-integer((), '1')", ""),
    ] {
        assert_eq!(ok(expression), expected, "{expression}");
    }
    for p in ["", "#0#", "1,,0", ",1", "1;x", "0\u{661}", "1a1"] {
        assert_eq!(run(&format!("format-integer(1, '{p}')")), Err("FODF1310".into()), "{p}");
    }
    assert_eq!(ok(&format!("format-integer(1, '{}')", "0".repeat(5000))).len(), 5000);
    let _ = run("format-integer(-99999999999999999999999999999999999999999999, 'w;o')");
}

#[test]
fn format_date_time_reads_its_picture() {
    for (expression, expected) in [
        ("format-date(xs:date('2002-12-31'), '[Y0001]-[M01]-[D01]')", "2002-12-31"),
        ("format-date(xs:date('2002-12-31'), '[M]-[D]-[Y]')", "12-31-2002"),
        ("format-date(xs:date('2002-12-31'), '[D1o] [MNn], [Y]')", "31st December, 2002"),
        ("format-date(xs:date('2002-12-31'), '[FNn], [D] [MNn,*-3] [Y01]')", "Tuesday, 31 Dec 02"),
        ("format-date(xs:date('2002-12-31'), '[Dwo] [MN]')", "thirty-first DECEMBER"),
        ("format-date(xs:date('2002-12-31'), '[YI]')", "MMII"),
        ("format-date(xs:date('2002-12-31'), '[[[Y]]]')", "[2002]"),
        ("format-date(xs:date('2002-12-31'), '[W]')", "1"),
        ("format-date(xs:date('2002-12-31'), '[d]')", "365"),
        ("format-time(xs:time('15:58:45.762'), '[h]:[m01] [PN]')", "3:58 PM"),
        ("format-time(xs:time('15:58:45.762'), '[H01]:[m01]:[s01].[f001]')", "15:58:45.762"),
        ("format-time(xs:time('09:00:00+05:30'), '[H01]:[m01] [Z]')", "09:00 +05:30"),
        ("format-time(xs:time('09:00:00Z'), '[Z0:00t]')", "Z"),
        ("format-time(xs:time('09:00:00-05:00'), '[z]')", "GMT-05:00"),
        ("format-dateTime(xs:dateTime('2002-12-31T15:58:45'), '[Y]-[M01]-[D01]T[H01]')", "2002-12-31T15"),
        ("format-date(xs:date('2002-12-31'), '[Y]', 'de', (), ())", "[Language: en]2002"),
        ("format-date(xs:date('2002-12-31'), '[Y]', (), 'AH', ())", "[Calendar: AD]2002"),
        ("format-date(xs:date('2002-12-31'), '[E]')", "AD"),
        ("format-time(xs:time('12:01:01.135'), \"[f00'0]\")", "13'5"),
        ("format-time(xs:time('12:01:01.189'), '[f\u{660}#,3-3]')", "\u{661}\u{668}\u{669}"),
        ("string-join(('-10:00', '-05:00', 'Z', '+05:30', '+13:00') ! format-time(xs:time('12:00:00' || .), '[ZZ]'), ' ')", "W R Z +05:30 +13:00"),
        ("string-join(('-05:00', 'Z', '+05:30') ! format-time(xs:time('12:00:00' || .), '[Z0]'), ' ')", "-5 +0 +5:30"),
        ("format-integer(123456789, '000,00,00')", "12345,67,89"),
    ] {
        assert_eq!(ok(expression), expected, "{expression}");
    }
    for (expression, code) in [
        ("format-date(xs:date('2002-12-31'), '[H]')", "FOFD1350"),
        ("format-time(xs:time('10:00:00'), '[Y]')", "FOFD1350"),
        ("format-date(xs:date('2002-12-31'), '[Q]')", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), '[Y')", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), ']')", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), '[Y,0]')", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), '[Y,3-2]')", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), '[Y]', (), 'XX', ())", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), '[Y,1000000000]')", "XPDY0130"),
        ("format-time(xs:time('12:01:01.123'), '[f#99]')", "FOFD1340"),
        ("format-date(xs:date('2002-12-31'), '[Y,99999999999999999999999]')", "XPDY0130"),
    ] {
        assert_eq!(run(expression), Err(code.into()), "{expression}");
    }
    assert_eq!(ok("format-date(xs:date('2002-12-31'), '[Y,1000]')").len(), 1000);
}

#[test]
fn nilled_default_language_and_collation_keys() {
    let doc = |e: &str| format!("parse-xml('<a xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><b xsi:nil=\"true\"/>t</a>')/{e}");
    assert_eq!(ok(&format!("string({})", doc("nilled(a/b)"))), "false", "untyped: never nilled");
    assert_eq!(ok(&format!("count({})", doc("nilled(a/text())"))), "0");
    assert_eq!(ok(&format!("{} instance of xs:boolean", doc("a/b/nilled()"))), "true");
    assert_eq!(ok("default-language()"), "en");
    assert_eq!(ok("default-language() instance of xs:language"), "true");
    assert_eq!(ok("collation-key('abc') eq collation-key('abc')"), "true");
    assert_eq!(ok("collation-key('abc') eq collation-key('abd')"), "false");
    assert_eq!(ok("collation-key('abc') lt collation-key('abd')"), "true");
    let ascii = "'http://www.w3.org/2005/xpath-functions/collation/html-ascii-case-insensitive'";
    assert_eq!(ok(&format!("collation-key('ABC', {ascii}) eq collation-key('abc', {ascii})")), "true");
    assert_eq!(run("collation-key('a', 'http://www.w3.org/2013/collation/UCA')"), Err("FOCH0004".into()));
    assert_eq!(run("collation-key('a', 'urn:no-such-collation')"), Err("FOCH0002".into()));
}
