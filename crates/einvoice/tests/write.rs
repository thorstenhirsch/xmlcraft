//! Invoices written from a draft: the sums are exact, every text survives, and what is written passes the schema, the EN 16931 rules
//! and, for that profile, the XRechnung rules.

use std::sync::Arc;

use chrono::NaiveDate;
use xmlcraft_einvoice::model::{Decimal, read};
use xmlcraft_einvoice::validate::{Options, Severity, Status, validate};
use xmlcraft_einvoice::write::{Draft, DraftCharge, DraftLine, DraftParty, DraftPayment, Profile, WriteError, cii, totals};
use xmlcraft_resolve::{Environment, FixedClock, NoBuffers, NoFiles, Policy, Resolver};

fn resolver() -> Resolver {
    let env = Environment { buffers: Arc::new(NoBuffers), files: Arc::new(NoFiles), fetcher: None, cache: None, clock: Arc::new(FixedClock(0)) };
    Resolver::new(env, Policy { auto_download: false, ..Policy::default() }, &[])
}

fn d(text: &str) -> Decimal {
    Decimal::parse(text).expect("a decimal")
}

fn day(month: u32, day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(2026, month, day)
}

fn line(name: &str, quantity: &str, price: &str, rate: &str) -> DraftLine {
    DraftLine { name: name.into(), quantity: d(quantity), net_price: d(price), vat_rate: d(rate), ..DraftLine::default() }
}

fn draft() -> Draft {
    Draft {
        number: "RE-2026-0300".into(),
        issue_date: day(11, 1),
        delivery_date: day(10, 30),
        due_date: day(12, 1),
        buyer_reference: "04011000-12345-67".into(),
        notes: vec!["Vielen Dank für Ihren Auftrag & bis bald <3".into()],
        seller: DraftParty {
            name: "Beispiel Lieferant GmbH".into(),
            lines: vec!["Musterstraße 1".into()],
            postcode: "10115".into(),
            city: "Berlin".into(),
            country: "DE".into(),
            vat_id: "DE123456789".into(),
            legal_id: "HRB 12345".into(),
            contact_name: "Erika Muster".into(),
            phone: "+49 30 1234567".into(),
            email: "erika@example.com".into(),
            electronic_address: "rechnung@example.com".into(),
            ..DraftParty::default()
        },
        buyer: DraftParty {
            name: "Beispiel \"Kunde\" AG".into(),
            lines: vec!["Kundenweg 2".into(), "".into(), "Haus B".into()],
            postcode: "20095".into(),
            city: "Hamburg".into(),
            country: "DE".into(),
            vat_id: "DE987654321".into(),
            electronic_address: "einkauf@example.org".into(),
            ..DraftParty::default()
        },
        payment: DraftPayment { iban: "DE02 1203 0000 0000 2020 51".into(), reference: "RE-2026-0300".into(), ..DraftPayment::default() },
        payment_terms: "Zahlbar innerhalb von 30 Tagen ohne Abzug.".into(),
        lines: vec![line("Beratung", "2", "50", "19"), line("Fachbuch", "3", "0.335", "7"), line("Anfahrt", "1.5", "12.3456", "19.00")],
        charges: vec![
            DraftCharge { charge: false, amount: d("10"), reason: "Rabatt".into(), vat_category: "S".into(), vat_rate: d("19") },
            DraftCharge { charge: true, amount: d("4.50"), reason: "Versand".into(), vat_category: "".into(), vat_rate: d("19") },
        ],
        prepaid: Some(d("20")),
        ..Draft::default()
    }
}

/// Every stage passes and nothing is fatal or left unevaluated.
fn assert_passes(xml: &str) {
    let report = validate(xml, "", &resolver(), &Options::default());
    let fatal: Vec<_> = report.findings.iter().filter(|f| f.severity == Severity::Fatal).collect();
    assert!(fatal.is_empty() && report.valid(), "{fatal:#?}\n{xml}");
    assert!(report.stages.iter().all(|s| matches!(s.status, Status::Passed | Status::NotRun(_))), "{:?}", report.stages);
    assert_eq!(report.not_evaluated_total, 0, "{:?}", report.not_evaluated);
}

#[test]
fn the_sums_are_exact_and_one_row_per_rate() {
    let t = totals(&draft()).expect("sums");
    let amounts: Vec<String> = t.line_amounts.iter().map(Decimal::to_string).collect();
    // 3 × 0.335 = 1.005 rounds up; 1.5 × 12.3456 = 18.5184.
    assert_eq!(amounts, ["100.00", "1.01", "18.52"]);
    assert_eq!(
        (t.line_total.to_string(), t.allowance_total.to_string(), t.charge_total.to_string()),
        ("119.53".into(), "10.00".into(), "4.50".into())
    );
    let vat: Vec<String> = t.vat.iter().map(|v| format!("{} {} {} {}", v.category, v.rate, v.basis, v.tax)).collect();
    // 19 and 19.00 are one rate: 100 + 18.52 - 10 + 4.50 = 113.02, and 19 % of it is 21.4738.
    assert_eq!(vat, ["S 19 113.02 21.47", "S 7 1.01 0.07"]);
    assert_eq!((t.tax_basis.to_string(), t.tax_total.to_string()), ("114.03".into(), "21.54".into()));
    assert_eq!((t.grand_total.to_string(), t.payable.to_string()), ("135.57".into(), "115.57".into()));
}

#[test]
fn what_is_written_is_read_back_and_passes_the_rules() {
    for profile in [Profile::En16931, Profile::XRechnung] {
        let xml = cii(&Draft { profile, ..draft() }).expect("written");
        assert_passes(&xml);
        let invoice = read(&xml).expect("an invoice");
        let text = |f: &Option<xmlcraft_einvoice::model::Field>| f.as_ref().map(|f| f.text.clone()).unwrap_or_default();
        assert_eq!(text(&invoice.number), "RE-2026-0300");
        assert_eq!(text(&invoice.seller.name), "Beispiel Lieferant GmbH");
        assert_eq!(text(&invoice.buyer.name), "Beispiel \"Kunde\" AG");
        assert_eq!(invoice.buyer.address.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Kundenweg 2", "Haus B"]);
        assert_eq!(invoice.notes.first().map(|n| n.text.as_str()), Some("Vielen Dank für Ihren Auftrag & bis bald <3"));
        assert_eq!(text(&invoice.payment.iban), "DE02120300000000202051");
        assert_eq!(text(&invoice.payment.means_code), "58");
        assert_eq!(invoice.lines.len(), 3);
        assert_eq!(invoice.issue_date.and_then(|f| f.date), day(11, 1));
        assert_eq!(text(&invoice.totals.payable), "115.57");
        assert!(!xml.contains("<ram:ID></ram:ID>") && !xml.contains("LineThree"), "nothing empty is written\n{xml}");
    }
}

#[test]
fn every_way_of_charging_no_vat_passes_the_rules() {
    for (category, reason) in [("Z", ""), ("E", "Kleinunternehmer nach § 19 UStG"), ("AE", ""), ("K", ""), ("G", ""), ("O", "")] {
        let mut invoice = draft();
        invoice.charges.clear();
        invoice.prepaid = None;
        invoice.exemption_reason = reason.into();
        for line in &mut invoice.lines {
            line.vat_category = category.into();
            line.vat_rate = Decimal::ZERO;
        }
        if category == "K" {
            invoice.buyer.country = "AT".into();
            invoice.buyer.vat_id = "ATU12345678".into();
            invoice.delivery_country = "AT".into();
        }
        if category == "O" {
            // Not subject to VAT: no VAT identifiers.
            invoice.seller.vat_id.clear();
            invoice.buyer.vat_id.clear();
            invoice.seller.tax_number = "12/345/67890".into();
        }
        assert_passes(&cii(&invoice).expect("written"));
    }
}

#[test]
fn a_draft_with_things_missing_is_written_and_the_rules_name_them() {
    let xml = cii(&Draft::default()).expect("written");
    let report = validate(&xml, "", &resolver(), &Options::default());
    let rules: Vec<_> = report.findings.iter().filter_map(|f| f.rule.clone()).collect();
    for rule in ["BR-02", "BR-06", "BR-07", "BR-16"] {
        assert!(rules.iter().any(|r| r == rule), "{rule}: {rules:?}");
    }
}

#[test]
fn what_cannot_be_written_is_said() {
    let mut bad = draft();
    bad.seller.name = "A\u{1}B".into();
    assert_eq!(cii(&bad), Err(WriteError::Character { field: "a name", character: '\u{1}' }));
    let mut long = draft();
    long.number = "x".repeat(20_000);
    assert_eq!(cii(&long), Err(WriteError::TooLong("the invoice number")));
    let mut fine = draft();
    fine.prepaid = Some(d("1.005"));
    assert_eq!(cii(&fine), Err(WriteError::Decimals("what was paid already")));
    let mut large = draft();
    large.lines = vec![line("x", "99999999999999999999", "99999999999999999999", "19")];
    assert_eq!(totals(&large), Err(WriteError::TooLarge("a line amount")));
    let mut many = draft();
    many.lines = vec![DraftLine::default(); 10_001];
    assert_eq!(totals(&many), Err(WriteError::TooMany("lines")));
}

proptest::proptest! {
    #[test]
    fn any_text_is_written_as_well_formed_xml_or_refused(name in ".{0,60}", note in ".{0,60}") {
        let mut invoice = draft();
        invoice.seller.name = name.clone();
        invoice.notes = vec![note];
        if let Ok(xml) = cii(&invoice) {
            let parsed = xmlcraft_syntax::parse(&xml);
            proptest::prop_assert!(!parsed.has_errors(), "{:?}\n{xml}", parsed.diagnostics());
            let read = read(&xml).expect("an invoice");
            let got = read.seller.name.map(|f| f.text).unwrap_or_default();
            proptest::prop_assert_eq!(got, name.trim());
        }
    }
}
