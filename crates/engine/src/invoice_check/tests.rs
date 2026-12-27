use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use xmlcraft_invoice_pdf::{Options, TemplateSource};
use xmlcraft_pdf_render::text::{DocumentText, Line, PageText, text};

use super::*;

const CII: &str = include_str!("../../../einvoice/tests/fixtures/xrechnung-cii.xml");

/// The pages of the PDF made of `xml` with the built-in German template.
fn pages_of(xml: &str) -> DocumentText {
    let options = Options { template: TemplateSource::De, time: 1_794_441_600, icc_profile: None, branding: Default::default() };
    let bytes = xmlcraft_invoice_pdf::render(xml, xml.as_bytes(), &options).expect("renders").bytes;
    text(Arc::new(bytes), Arc::new(AtomicBool::new(false))).expect("read")
}

fn read(xml: &str) -> Invoice {
    xmlcraft_einvoice::model::read(xml).expect("an invoice")
}

fn row<'a>(check: &'a Check, path: &str) -> &'a Row {
    check.rows.iter().find(|r| r.path == path).unwrap_or_else(|| panic!("no row {path} in {:?}", check.rows))
}

/// Lines of text, one below the other, every character 5 points wide.
fn written(lines: &[&str]) -> DocumentText {
    let lines = lines
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let spans = (0..text.chars().count()).map(|n| (20.0 + 5.0 * n as f32, 25.0 + 5.0 * n as f32)).collect();
            let top = 20.0 + 14.0 * i as f32;
            Line { text: (*text).to_owned(), spans, top, bottom: top + 10.0 }
        })
        .collect();
    DocumentText { pages: vec![PageText { points: (595.0, 842.0), lines }], ..DocumentText::default() }
}

#[test]
fn a_pdf_made_from_the_xml_agrees_with_it() {
    let check = compare(CII, &read(CII), &pages_of(CII));
    let wrong: Vec<String> = check
        .rows
        .iter()
        .filter(|r| r.status != Status::Found)
        .map(|r| format!("{} {:?} {} {:?}", r.path, r.status, r.value, r.page_value))
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(check.extra.is_empty() && check.notes.is_empty(), "{:?} {:?}", check.extra, check.notes);
    assert!(check.agrees() && check.rows.len() > 20, "{}", check.rows.len());
    // Where a value is said to be, and the bytes of the XML it came from.
    let number = row(&check, "number");
    assert_eq!(&CII[number.range.clone()], "RE-2026-0001");
    let place = number.place.expect("a place");
    assert!(place.page == 0 && place.rect[2] > place.rect[0] && place.rect[3] > place.rect[1], "{place:?}");
}

#[test]
fn what_was_changed_in_the_xml_is_shown_as_different() {
    let pages = pages_of(CII);
    let changed = CII
        .replace("<ram:DuePayableAmount>119.00<", "<ram:DuePayableAmount>219.00<")
        .replace("RE-2026-0001", "RE-2026-0002")
        .replace("DE02120300000000202051", "DE89370400440532013000")
        .replace(">20261101<", ">20261102<");
    let check = compare(&changed, &read(&changed), &pages);
    for (path, page) in
        [("totals.payable", "119,00"), ("number", "RE-2026-0001"), ("payment.iban", "DE02120300000000202051"), ("issue_date", "01.11.2026")]
    {
        let found = row(&check, path);
        assert_eq!(found.status, Status::Different, "{path}: {found:?}");
        assert_eq!(found.page_value.as_deref(), Some(page), "{path}");
        assert!(found.place.is_some(), "{path}");
    }
    let extra: Vec<&str> = check.extra.iter().map(|e| e.value.as_str()).collect();
    assert_eq!(extra, ["DE02120300000000202051"]);
    assert!(!check.agrees());
}

#[test]
fn values_are_recognised_however_the_page_writes_them() {
    let xml = CII.replace("Beispiel Lieferant GmbH", "Müller &amp; Söhne Präzisionstechnik GmbH").replace("119.00", "1190.00");
    let pages = written(&[
        "MÜLLER & SÖHNE PRÄZISIONSTECHNIK",
        "GmbH",
        "Invoice no.: RE 2026 0001   Date: November 1, 2026",
        "Due date: 1. Dezember 2026",
        "Total (EUR) 1,190.00",
        "Amount due 1 190,00 EUR",
        "VAT ID: DE 123 456 789",
        "IBAN DE02120300000000202051",
    ]);
    let check = compare(&xml, &read(&xml), &pages);
    for path in ["seller.name", "number", "issue_date", "due_date", "totals.tax_inclusive", "totals.payable", "seller.vat_id", "payment.iban"] {
        assert_eq!(row(&check, path).status, Status::Found, "{path}: {:?}", row(&check, path));
    }
    // What is not there is missing, not different.
    assert_eq!(row(&check, "buyer.name").status, Status::Missing);
    assert!(check.extra.is_empty());
}

#[test]
fn a_number_of_a_line_counts_only_beside_the_item_it_belongs_to() {
    // The quantity 2 and the amount 100,00 are on the page, far from the item's row.
    let far = written(&["Seite 2", "", "", "", "1 Beratung 3 Std 50,00 150,00", "", "", "", "Summe netto 100,00"]);
    let check = compare(CII, &read(CII), &far);
    assert_eq!(row(&check, "lines.1.name").status, Status::Found);
    assert_eq!(row(&check, "lines.1.net_price").status, Status::Found);
    assert_eq!(row(&check, "lines.1.quantity").status, Status::Missing);
    assert_eq!(row(&check, "lines.1.line_total").status, Status::Missing);
    assert_eq!(row(&check, "totals.tax_exclusive").status, Status::Found);
    // A second item of the same name is on its own row.
    let twice = written(&["1 Beratung 1 Std 50,00 50,00", "", "", "", "", "2 Beratung 2 Std 50,00 100,00"]);
    let check = compare(CII, &read(CII), &twice);
    assert_eq!((row(&check, "lines.1.quantity").status, row(&check, "lines.1.line_total").status), (Status::Found, Status::Found));
    // `ss` and `ß` are one spelling.
    let street = written(&["Musterstraße 1"]);
    assert_eq!(row(&compare(CII, &read(CII), &street), "seller.address.lines.1").status, Status::Found);
}

#[test]
fn a_second_bank_account_of_the_xml_is_not_one_it_lacks() {
    let second = "<ram:SpecifiedTradeSettlementPaymentMeans><ram:TypeCode>58</ram:TypeCode><ram:PayeePartyCreditorFinancialAccount>\
                  <ram:IBANID>DE89370400440532013000</ram:IBANID></ram:PayeePartyCreditorFinancialAccount>\
                  </ram:SpecifiedTradeSettlementPaymentMeans><ram:ApplicableTradeTax>";
    let xml = CII.replacen(
        "</ram:SpecifiedTradeSettlementPaymentMeans>\n      <ram:ApplicableTradeTax>",
        &format!("</ram:SpecifiedTradeSettlementPaymentMeans>{second}"),
        1,
    );
    assert_ne!(xml, CII, "the fixture has the place this test adds to");
    let pages = written(&["IBAN DE02 1203 0000 0000 2020 51", "IBAN DE89 3704 0044 0532 0130 00"]);
    let check = compare(&xml, &read(&xml), &pages);
    assert!(check.extra.is_empty(), "{:?}", check.extra);
    assert_eq!(compare(CII, &read(CII), &pages).extra.len(), 1);
}

#[test]
fn a_page_without_text_is_said_to_be_a_scan() {
    let check = compare(CII, &read(CII), &written(&[]));
    assert!(check.rows.iter().all(|r| r.status == Status::Missing), "{:?}", check.rows);
    assert!(check.notes.iter().any(|n| n.contains("scan")), "{:?}", check.notes);
    let hidden = DocumentText { hidden: 40, ..written(&["x"]) };
    assert!(compare(CII, &read(CII), &hidden).notes.iter().any(|n| n.starts_with("40 characters")));
}

#[test]
fn numbers_dates_and_accounts_are_read_from_text() {
    let doc = written(&[
        "1.234,50 € and 1,234.50 and 1 234,50 and -7,00 and 1.234",
        "1.11.26 2026-11-03 04/05/2026 3. März 2026",
        "IBAN: DE02 1203 0000 0000 2020 51, BIC",
        "DE00 1203 0000 0000 2020 51",
        "3 150,00 und 50,00 120,00 und Konto 2026 100",
    ]);
    let pages = Pages::new(&doc);
    let all = numbers(&pages);
    let has = |s: &str, line: usize| all.iter().any(|n| n.hit.index == line && same(n.value, Decimal::parse(s).expect("a number")));
    assert!(has("1234.50", 0) && has("-7", 0) && has("1234", 0) && has("1.234", 0), "{}", all.len());
    assert_eq!(all.iter().filter(|n| n.hit.index == 0 && same(n.value, Decimal::parse("1234.50").expect("a number"))).count(), 3);
    // Columns side by side are not one number, unless they can be read as thousands (then both readings count).
    for number in ["3150", "3", "150", "50", "120", "2026", "100"] {
        assert!(has(number, 4), "{number}");
    }
    assert!(!has("2026100", 4) && !has("50120", 4) && all.iter().filter(|n| n.hit.index == 4).count() == 7);
    // "150,00" is no fifteen thousand, and a date is no number.
    assert!(!has("15000", 4) && !has("11126", 1) && !has("3052026", 1));
    let days: Vec<String> = dates(&pages).iter().map(|d| d.date.to_string()).collect();
    for day in ["2026-11-01", "2026-11-03", "2026-05-04", "2026-04-05", "2026-03-03"] {
        assert!(days.iter().any(|d| d == day), "{day} not in {days:?}");
    }
    let accounts: Vec<String> = ibans(&pages).into_iter().map(|(_, a)| a).collect();
    assert_eq!(accounts, ["DE02120300000000202051"]);
    assert_eq!(written_amount(Decimal::parse("-1234567.50").expect("a number")), "-1.234.567,50");
}
