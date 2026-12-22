//! The Inline XBRL transformation rules: every name of the registries, what each kind of rule makes of a text and what it refuses,
//! and how the reader uses them.

use xmlcraft_xbrl::transform::{Refused, apply};

const V1: &str = "http://www.xbrl.org/inlineXBRL/transformation/2010-04-20";
const V2: &str = "http://www.xbrl.org/inlineXBRL/transformation/2011-07-31";
const V3: &str = "http://www.xbrl.org/inlineXBRL/transformation/2015-02-26";
const V4: &str = "http://www.xbrl.org/inlineXBRL/transformation/2020-02-12";
const V5: &str = "http://www.xbrl.org/inlineXBRL/transformation/2022-02-16";

const V5_NAMES: &str = "date-day-month date-day-month-year date-day-monthname-bg date-day-monthname-cs date-day-monthname-cy \
date-day-monthname-da date-day-monthname-de date-day-monthname-el date-day-monthname-en date-day-monthname-es date-day-monthname-et \
date-day-monthname-fi date-day-monthname-fr date-day-monthname-hr date-day-monthname-it date-day-monthname-lv date-day-monthname-nl \
date-day-monthname-no date-day-monthname-pl date-day-monthname-pt date-day-monthname-ro date-day-monthname-sk date-day-monthname-sl \
date-day-monthname-sv date-day-monthname-year-bg date-day-monthname-year-cs date-day-monthname-year-cy date-day-monthname-year-da \
date-day-monthname-year-de date-day-monthname-year-el date-day-monthname-year-en date-day-monthname-year-es \
date-day-monthname-year-et date-day-monthname-year-fi date-day-monthname-year-fr date-day-monthname-year-hi \
date-day-monthname-year-hr date-day-monthname-year-it date-day-monthname-year-nl date-day-monthname-year-no \
date-day-monthname-year-pl date-day-monthname-year-pt date-day-monthname-year-ro date-day-monthname-year-sk \
date-day-monthname-year-sl date-day-monthname-year-sv date-day-monthroman date-day-monthroman-year date-ind-day-monthname-year-hi \
date-jpn-era-year-month date-jpn-era-year-month-day date-month-day date-month-day-year date-month-year date-monthname-day-en \
date-monthname-day-hu date-monthname-day-lt date-monthname-day-year-en date-monthname-year-bg date-monthname-year-cs \
date-monthname-year-cy date-monthname-year-da date-monthname-year-de date-monthname-year-el date-monthname-year-en \
date-monthname-year-es date-monthname-year-et date-monthname-year-fi date-monthname-year-fr date-monthname-year-hi \
date-monthname-year-hr date-monthname-year-it date-monthname-year-nl date-monthname-year-no date-monthname-year-pl \
date-monthname-year-pt date-monthname-year-ro date-monthname-year-sk date-monthname-year-sl date-monthname-year-sv \
date-monthroman-year date-year-day-monthname-lv date-year-month date-year-month-day date-year-monthname-day-hu \
date-year-monthname-day-lt date-year-monthname-en date-year-monthname-hu date-year-monthname-lt date-year-monthname-lv fixed-empty \
fixed-false fixed-true fixed-zero num-comma-decimal num-comma-decimal-apos num-dot-decimal num-dot-decimal-apos num-unit-decimal \
num-unit-decimal-apos";

const V2_NAMES: &str = "booleanfalse booleantrue datedaymonth datedaymonthen datedaymonthyear datedaymonthyearen \
dateerayearmonthdayjp dateerayearmonthjp datemonthday datemonthdayen datemonthdayyear datemonthdayyearen datemonthyearen \
dateyearmonthcjk dateyearmonthdaycjk dateyearmonthen nocontent numcommadecimal numdotdecimal numunitdecimal zerodash";

/// What version 3 added to version 2.
const V3_MORE: &str = "calindaymonthyear datedaymonthdk datedaymonthyeardk datedaymonthyearin datemonthyear datemonthyeardk \
datemonthyearin dateyearmonthday numdotdecimalin numunitdecimalin";

fn known(namespace: &str, name: &str) -> bool {
    apply(namespace, name, "zzz") != Err(Refused::Unknown)
}

#[test]
fn every_name_of_each_registry_is_known_in_it_and_only_there() {
    let v5: Vec<&str> = V5_NAMES.split(' ').collect();
    assert_eq!(v5.len(), 100);
    assert!(v5.iter().all(|n| known(V5, n)), "{:?}", v5.iter().filter(|n| !known(V5, n)).collect::<Vec<_>>());
    // Version 4 has all but the Welsh names and those with apostrophes.
    for name in &v5 {
        let later = name.ends_with("-cy") || name.ends_with("-apos");
        assert_eq!(known(V4, name), !later, "{name}");
    }
    let v2: Vec<&str> = V2_NAMES.split(' ').collect();
    let more: Vec<&str> = V3_MORE.split(' ').collect();
    assert_eq!((v2.len(), v2.len() + more.len()), (21, 31));
    assert!(v2.iter().all(|n| known(V2, n) && known(V3, n)));
    assert!(more.iter().all(|n| known(V3, n) && !known(V2, n)));
    for (namespace, name) in [
        (V1, "numcommadot"),
        (V1, "numdotdecimal"),
        (V3, "date-day-month"),
        (V5, "numdotdecimal"),
        (V5, "date-day-monthname-xx"),
        (V5, "date-monthname-day-fr"),
        (V5, "fixed-zero-apos"),
        ("http://www.sec.gov/inlineXBRL/transformation/2015-08-31", "numwordsen"),
    ] {
        assert!(!known(namespace, name), "{namespace} {name}");
    }
}

fn check(namespace: &str, cases: &[(&str, &str, &str)]) {
    for (name, input, value) in cases {
        assert_eq!(apply(namespace, name, input).as_deref(), Ok(*value), "{name} of {input:?}");
    }
}

#[test]
fn numeric_dates_are_read_in_their_order_with_the_digits_the_rule_takes() {
    check(
        V5,
        &[
            ("date-day-month", "30/4", "--04-30"),
            ("date-day-month", "29.02", "--02-29"),
            ("date-day-month-year", "1.2.8", "2008-02-01"),
            ("date-day-month-year", "०१-०२-२०२५", "2025-02-01"),
            ("date-month-day", "4/30", "--04-30"),
            ("date-month-day-year", " 12/31/2025 ", "2025-12-31"),
            ("date-month-year", "12 / 25", "2025-12"),
            ("date-year-month", "2025-12", "2025-12"),
            ("date-year-month-day", "2025年12月31日", "2025-12-31"),
            ("date-year-month-day", "２０２５-１２-３１", "2025-12-31"),
        ],
    );
}

#[test]
fn month_names_in_their_languages_and_roman_months_are_read() {
    check(
        V5,
        &[
            ("date-day-monthname-en", "3rd March", "--03-03"),
            ("date-day-monthname-year-en", "31st December 2025", "2025-12-31"),
            ("date-monthname-day-en", "February 28th", "--02-28"),
            ("date-monthname-day-year-en", "Dec 31, 2025", "2025-12-31"),
            ("date-monthname-year-en", "SEPTEMBER 25", "2025-09"),
            ("date-year-monthname-en", "2025 June", "2025-06"),
            ("date-day-monthname-year-de", "31. März 2025", "2025-03-31"),
            ("date-day-monthname-year-fr", "1er janvier 2025", "2025-01-01"),
            ("date-day-monthname-year-es", "30 de abril de 2025", "2025-04-30"),
            ("date-day-monthname-year-cs", "1. června 2025", "2025-06-01"),
            ("date-day-monthname-year-cs", "1. července 2025", "2025-07-01"),
            ("date-day-monthname-year-el", "31 Δεκεμβρίου 2025", "2025-12-31"),
            ("date-day-monthname-year-pl", "1 października 2025", "2025-10-01"),
            ("date-day-monthname-year-hi", "१५ अगस्त २०२५", "2025-08-15"),
            ("date-year-monthname-day-hu", "2025. március 15.", "2025-03-15"),
            ("date-monthname-day-hu", "március 15-én", "--03-15"),
            ("date-year-day-monthname-lv", "2025. gada 30. aprīlis", "2025-04-30"),
            ("date-year-monthname-day-lt", "2025 m. vasario 16 d.", "2025-02-16"),
            ("date-day-monthroman", "15.VIII", "--08-15"),
            ("date-day-monthroman-year", "15 xi 2025", "2025-11-15"),
            ("date-monthroman-year", "IV/25", "2025-04"),
        ],
    );
}

#[test]
fn japanese_eras_and_the_indian_calendar_are_turned_into_gregorian_dates() {
    check(
        V5,
        &[
            ("date-jpn-era-year-month-day", "令和元年5月1日", "2019-05-01"),
            ("date-jpn-era-year-month", "平成 31 年 4 月", "2019-04"),
            ("date-jpn-era-year-month-day", "昭64年１月７日", "1989-01-07"),
            // (The example of the specification, and a first of the year of the Indian calendar.)
            ("date-ind-day-monthname-year-hi", "11 Pausha 1921", "2000-01-01"),
            ("date-ind-day-monthname-year-hi", "११ पौष १९२१", "2000-01-01"),
            ("date-ind-day-monthname-year-hi", "11 Pausha 21", "2000-01-01"),
            ("date-ind-day-monthname-year-hi", "1 Chaitra 1947", "2025-03-22"),
            ("date-ind-day-monthname-year-hi", "31 Chaitra 1946", "2024-04-20"),
        ],
    );
}

#[test]
fn numbers_lose_their_grouping_and_surplus_zeros_and_fixed_rules_say_their_value() {
    check(
        V5,
        &[
            ("num-dot-decimal", "1,234,567.50", "1234567.5"),
            ("num-dot-decimal", " 007 ", "7"),
            ("num-dot-decimal", ".5", "0.5"),
            ("num-dot-decimal", "1\u{a0}234", "1234"),
            ("num-comma-decimal", "1.234,50", "1234.5"),
            ("num-dot-decimal-apos", "1'234'567.5", "1234567.5"),
            ("num-comma-decimal-apos", "1’234,5", "1234.5"),
            ("num-unit-decimal", "1.234 Euro 5 Cent", "1234.05"),
            ("num-unit-decimal", "３円５０銭", "3.5"),
            ("num-unit-decimal-apos", "1'000 Fr 50", "1000.5"),
            ("fixed-zero", "—", "0"),
            ("fixed-empty", "anything", ""),
            ("fixed-true", "☒", "true"),
            ("fixed-false", "☐", "false"),
        ],
    );
}

#[test]
fn the_older_registries_have_their_own_names_and_stricter_numbers() {
    check(
        V3,
        &[
            ("numdotdecimal", "1,234.5", "1234.5"),
            ("numcommadecimal", "1.234,5", "1234.5"),
            ("numunitdecimal", "3 euro 50", "3.5"),
            ("numdotdecimalin", "1,00,000.5", "100000.5"),
            ("numunitdecimalin", "1,00,000 rupees 50 paise", "100000.5"),
            ("zerodash", "–", "0"),
            ("nocontent", "n/a", ""),
            ("booleanfalse", "x", "false"),
            ("datedaymonthyearen", "31 December 2025", "2025-12-31"),
            ("datedaymonthyeardk", "31. maj 2025", "2025-05-31"),
            ("dateerayearmonthdayjp", "平成3年1月2日", "1991-01-02"),
            ("dateyearmonthdaycjk", "2025年1月2日", "2025-01-02"),
            ("dateyearmonthcjk", "25年1月", "2025-01"),
            ("calindaymonthyear", "11 Pausha 1921", "2000-01-01"),
            ("datedaymonthyearin", "१५ अगस्त २०२५", "2025-08-15"),
            ("datemonthyearin", "अगस्त २०२५", "2025-08"),
        ],
    );
}

#[test]
fn a_text_the_rule_does_not_take_is_refused() {
    let long = "1".repeat(2000);
    for (namespace, name, input) in [
        (V5, "date-day-month", "30/02"),
        (V5, "date-day-month-year", "29.02.2025"),
        (V5, "date-day-month-year", "1.2.025"),
        (V5, "date-day-month-year", "2025-12-31"),
        (V5, "date-day-month-year", "1 2 3 4"),
        (V5, "date-month-year", "13 2025"),
        (V5, "date-day-monthname-year-en", "31 december 2025"),
        (V5, "date-day-monthname-year-de", "31. Brumaire 2025"),
        (V5, "date-day-monthroman", "15 Vi"),
        (V5, "date-day-monthroman", "15 XIII"),
        (V5, "date-jpn-era-year-month-day", "令和1年2月30日"),
        (V5, "date-jpn-era-year-month", "令和0年5月"),
        (V5, "date-jpn-era-year-month-day", "令和1年2月3日 頃"),
        (V5, "date-ind-day-monthname-year-hi", "31 Chaitra 1947"),
        (V5, "num-dot-decimal", "1.234,50"),
        (V5, "num-dot-decimal", "-5"),
        (V5, "num-dot-decimal", ""),
        (V5, "num-dot-decimal", "12."),
        (V5, "num-dot-decimal", &long),
        (V5, "num-comma-decimal", "12 EUR"),
        (V5, "num-unit-decimal", "12"),
        (V5, "num-unit-decimal", "1 Euro 123 Cent"),
        (V3, "numdotdecimal", "12,34.5"),
        (V3, "dateerayearmonthdayjp", "令和元年5月1日"),
        (V3, "zerodash", "0"),
    ] {
        assert_eq!(apply(namespace, name, input), Err(Refused::Invalid), "{name} of {input:?}");
    }
}

#[test]
fn the_facts_of_an_inline_document_are_read_through_their_formats() {
    let xml = format!(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:ix=\"http://www.xbrl.org/2013/inlineXBRL\" xmlns:ixt=\"{V5}\" \
         xmlns:other=\"urn:other\" xmlns:e=\"urn:e\"><body>\
         <ix:nonFraction name=\"e:A\" contextRef=\"c\" unitRef=\"u\" decimals=\"0\" format=\"ixt:num-comma-decimal\" scale=\"3\" sign=\"-\">1.234,5</ix:nonFraction>\
         <ix:nonNumeric name=\"e:D\" contextRef=\"c\" format=\"ixt:date-day-monthname-year-en\" continuedAt=\"more\">31 December </ix:nonNumeric>\
         <ix:continuation id=\"more\"><ix:exclude>page 2</ix:exclude>2025</ix:continuation>\
         <ix:nonNumeric name=\"e:T\" contextRef=\"c\" continuedAt=\"t2\">Ships <ix:exclude>(3)</ix:exclude>and</ix:nonNumeric>\
         <ix:continuation id=\"t2\" continuedAt=\"t2\"> boats</ix:continuation>\
         <ix:nonFraction name=\"e:B\" contextRef=\"c\" unitRef=\"u\" decimals=\"0\" format=\"other:thing\">1.234</ix:nonFraction>\
         <ix:nonFraction name=\"e:C\" contextRef=\"c\" unitRef=\"u\" decimals=\"0\" format=\"ixt:num-dot-decimal\">twelve</ix:nonFraction>\
         <ix:nonNumeric name=\"e:E\" contextRef=\"c\" format=\"ixt:date-day-month\">30/02</ix:nonNumeric>\
         <ix:fraction name=\"e:F\" contextRef=\"c\" unitRef=\"u\"><ix:numerator name=\"e:n\">1</ix:numerator>/<ix:denominator name=\"e:d\">3</ix:denominator></ix:fraction>\
         </body></html>"
    );
    let instance = xmlcraft_xbrl::read(&xml).expect("reads");
    let values: Vec<(&str, &str)> = instance.facts.iter().map(|f| (f.name.as_str(), f.value.as_str())).collect();
    assert_eq!(
        values,
        [
            ("e:A", "-1234500"),
            ("e:D", "2025-12-31"),
            ("e:T", "Ships and boats"),
            ("e:B", "1.234"),
            ("e:C", "twelve"),
            ("e:E", "30/02"),
            ("e:F", "1/3")
        ]
    );
    let findings = xmlcraft_xbrl::check(&instance);
    let about = |name: &str| -> Vec<&str> {
        findings
            .iter()
            .filter(|f| f.message.contains(name) && f.code != "xbrl.unknown-context" && f.code != "xbrl.unknown-unit")
            .map(|f| f.code)
            .collect()
    };
    assert_eq!(about("e:A"), [""; 0]);
    assert_eq!(about("e:B"), ["xbrl.value-not-read"], "a format of another registry is not guessed at");
    assert_eq!(about("e:C"), ["xbrl.bad-number"]);
    assert_eq!(about("e:E"), ["xbrl.bad-value"]);
    assert_eq!(about("e:F"), ["xbrl.value-not-read"]);
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(600))]

    /// Texts made of what dates and numbers are made of, and any text at all.
    #[test]
    fn no_text_panics_any_rule(input in "[0-9０-９०-९ .,'/()年月日令和元明治平成IVXivxJanMärΜαΐम\u{a0}-]{0,40}|\\PC{0,30}") {
        for name in V5_NAMES.split(' ') {
            let _ = apply(V5, name, &input);
        }
        for name in V2_NAMES.split(' ').chain(V3_MORE.split(' ')) {
            let _ = apply(V3, name, &input);
        }
    }
}
