//! What the form of an invoice holds: each term as the text that was typed, under the name the invoice draft gives it
//! (`xmlcraft_engine::einvoice_draft`). Numbers and dates may be typed as they are written in German or in English; they become what
//! the draft takes on the way out.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use xmlcraft_engine::einvoice_draft::{iso_date, plain_number};

use crate::i18n::tl;

/// How a term is typed, and what becomes of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    /// A date, as 2026-11-30 or 30.11.2026.
    Date,
    /// A number, with a decimal point or comma.
    Number,
    /// Lines of text, one entry each.
    Lines,
}

/// One term of the form.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spec {
    /// Its name in the draft.
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: Kind,
    /// Shown only when asked for, or when it holds something.
    pub more: bool,
}

const fn main(key: &'static str, label: &'static str, hint: &'static str, kind: Kind) -> Spec {
    Spec { key, label, hint, kind, more: false }
}

const fn more(key: &'static str, label: &'static str, hint: &'static str, kind: Kind) -> Spec {
    Spec { key, label, hint, kind, more: true }
}

pub(super) const INVOICE: &[Spec] = &[
    main("number", "Invoice number", "e.g. RE-2026-0001", Kind::Text),
    main("issue_date", "Invoice date", "dd.mm.yyyy", Kind::Date),
    main("delivery_date", "Delivery date", "dd.mm.yyyy", Kind::Date),
    main("due_date", "Due date", "dd.mm.yyyy", Kind::Date),
    main("buyer_reference", "Buyer reference", "Leitweg-ID", Kind::Text),
    main("payment_terms", "Payment terms", "", Kind::Text),
    more("type_code", "Type", "380 invoice, 381 credit note", Kind::Text),
    more("currency", "Currency", "EUR", Kind::Text),
    more("order_reference", "Order reference", "", Kind::Text),
    more("delivery_country", "Delivery country", "DE", Kind::Text),
    more("prepaid", "Paid already", "0,00", Kind::Number),
    more("exemption_reason", "Why no VAT", "Kein Ausweis der Umsatzsteuer …", Kind::Text),
    more("notes", "Notes", "", Kind::Lines),
];

pub(super) const PARTY: &[Spec] = &[
    main("name", "Name", "", Kind::Text),
    main("street", "Street", "", Kind::Lines),
    main("postcode", "Postcode", "", Kind::Text),
    main("city", "City", "", Kind::Text),
    main("country", "Country", "2 letters", Kind::Text),
    main("vat_id", "VAT ID", "", Kind::Text),
    more("tax_number", "Tax number", "", Kind::Text),
    more("contact_name", "Contact", "", Kind::Text),
    more("phone", "Phone", "", Kind::Text),
    more("email", "E-mail", "", Kind::Text),
    more("electronic_address", "Electronic address", "e.g. an e-mail address", Kind::Text),
    more("trading_name", "Trading name", "", Kind::Text),
    more("id", "Identifier", "", Kind::Text),
    more("legal_id", "Register number", "", Kind::Text),
];

pub(super) const PAYMENT: &[Spec] = &[
    main("iban", "IBAN", "", Kind::Text),
    main("bic", "BIC", "", Kind::Text),
    main("account_name", "Account holder", "", Kind::Text),
    more("reference", "Payment reference", "", Kind::Text),
    more("means_code", "Payment means", "58 credit transfer", Kind::Text),
    more("mandate", "Mandate", "", Kind::Text),
];

pub(super) const LINE: &[Spec] = &[
    main("name", "Item", "", Kind::Text),
    main("quantity", "Quantity", "1", Kind::Number),
    main("unit", "Unit", "C62", Kind::Text),
    main("net_price", "Unit price (net)", "0,00", Kind::Number),
    main("vat_rate", "VAT %", "19", Kind::Number),
    more("description", "Description", "", Kind::Text),
    more("seller_item_id", "Item number", "", Kind::Text),
    more("vat_category", "VAT category", "S", Kind::Text),
];

pub(super) const CHARGE: &[Spec] = &[
    main("reason", "Reason", "Rabatt", Kind::Text),
    main("amount", "Amount", "0,00", Kind::Number),
    main("vat_rate", "VAT %", "19", Kind::Number),
    more("vat_category", "VAT category", "S", Kind::Text),
];

/// The terms of one group, by their names.
pub(super) type Terms = BTreeMap<String, String>;

/// A discount or a surcharge on the whole invoice.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Charge {
    /// It adds; else it takes off.
    pub adds: bool,
    pub terms: Terms,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Fields {
    pub xrechnung: bool,
    pub invoice: Terms,
    pub seller: Terms,
    pub buyer: Terms,
    pub payment: Terms,
    pub lines: Vec<Terms>,
    pub charges: Vec<Charge>,
}

/// The value of the draft a typed text stands for; none for an empty one.
fn value_of(kind: Kind, text: &str) -> Option<Value> {
    if text.trim().is_empty() {
        return None;
    }
    Some(match kind {
        Kind::Text => Value::String(text.trim().to_owned()),
        Kind::Date => Value::String(iso_date(text)),
        Kind::Number => Value::String(plain_number(text)),
        Kind::Lines => Value::Array(text.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| Value::String(l.to_owned())).collect()),
    })
}

fn group(specs: &[Spec], terms: &Terms) -> Map<String, Value> {
    specs.iter().filter_map(|spec| Some((spec.key.to_owned(), value_of(spec.kind, terms.get(spec.key)?)?))).collect()
}

/// A value of a reading as the text of a field.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(list) => list.iter().map(text_of).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn terms_of(specs: &[Spec], value: Option<&Value>) -> Terms {
    let Some(map) = value.and_then(Value::as_object) else { return Terms::new() };
    specs.iter().filter_map(|spec| Some((spec.key.to_owned(), text_of(map.get(spec.key)?)))).filter(|(_, text)| !text.is_empty()).collect()
}

impl Fields {
    /// An empty invoice with one line to fill.
    pub(super) fn new() -> Self {
        Self { lines: vec![Terms::new()], ..Self::default() }
    }

    /// The terms of a reading, or of anything `draft_from_json` takes.
    pub(super) fn of(terms: &Value) -> Self {
        let list = |key: &str| terms.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        Self {
            xrechnung: terms.get("profile").and_then(Value::as_str).is_some_and(|p| p.eq_ignore_ascii_case("xrechnung")),
            invoice: terms_of(INVOICE, Some(terms)),
            seller: terms_of(PARTY, terms.get("seller")),
            buyer: terms_of(PARTY, terms.get("buyer")),
            payment: terms_of(PAYMENT, terms.get("payment")),
            lines: list("lines").iter().map(|line| terms_of(LINE, Some(line))).collect(),
            charges: list("charges")
                .iter()
                .map(|c| Charge { adds: c.get("charge").and_then(Value::as_bool).unwrap_or(false), terms: terms_of(CHARGE, Some(c)) })
                .collect(),
        }
    }

    /// The terms as `draft_from_json` takes them. A line that holds nothing is left out.
    pub(super) fn json(&self) -> Value {
        let mut root = group(INVOICE, &self.invoice);
        if self.xrechnung {
            root.insert("profile".into(), Value::String("xrechnung".into()));
        }
        for (key, specs, terms) in [("seller", PARTY, &self.seller), ("buyer", PARTY, &self.buyer), ("payment", PAYMENT, &self.payment)] {
            let map = group(specs, terms);
            if !map.is_empty() {
                root.insert(key.into(), Value::Object(map));
            }
        }
        let lines: Vec<Value> = self.lines.iter().map(|line| group(LINE, line)).filter(|m| !m.is_empty()).map(Value::Object).collect();
        root.insert("lines".into(), Value::Array(lines));
        let charges: Vec<Value> = self
            .charges
            .iter()
            .map(|c| {
                let mut map = group(CHARGE, &c.terms);
                map.insert("charge".into(), Value::Bool(c.adds));
                Value::Object(map)
            })
            .collect();
        if !charges.is_empty() {
            root.insert("charges".into(), Value::Array(charges));
        }
        Value::Object(root)
    }
}

/// The place of a term in the checked XML (`xmlcraft_engine::invoice_check` names the values of the invoice model).
pub(super) fn check_path(group: &str, key: &str) -> String {
    match (group, key) {
        ("", "delivery_date") => "delivery.date".to_owned(),
        ("", "prepaid") => "totals.prepaid".to_owned(),
        ("", key) => key.to_owned(),
        (party @ ("seller" | "buyer"), "street") => format!("{party}.address.lines.1"),
        (party @ ("seller" | "buyer"), key @ ("postcode" | "city")) => format!("{party}.address.{key}"),
        (party @ ("seller" | "buyer"), "tax_number") => format!("{party}.tax_registration"),
        (group, key) => format!("{group}.{key}"),
    }
}

/// The label of a term, translated.
pub(super) fn label(spec: &Spec) -> &'static str {
    tl!(spec.label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reading_fills_the_form_and_the_form_gives_the_same_draft() {
        let terms = json!({
            "number": "RE-1", "issue_date": "2026-11-01", "notes": ["a", "b"],
            "seller": { "name": "A", "street": ["Weg 1", "Hof"] }, "buyer": { "name": "B" },
            "payment": { "iban": "DE02120300000000202051" },
            "lines": [{ "name": "Arbeit", "quantity": 2, "net_price": "80.50", "vat_rate": 19 }],
            "charges": [{ "charge": true, "amount": 5, "vat_rate": 19 }],
        });
        let fields = Fields::of(&terms);
        assert_eq!(fields.seller["street"], "Weg 1\nHof");
        let draft = |v: &Value| xmlcraft_engine::einvoice_draft::draft_from_json(v).expect("a draft");
        assert_eq!(draft(&fields.json()), draft(&terms));
        // An empty line is no line, and an empty form says nothing but that.
        assert_eq!(Fields::new().json(), json!({ "lines": [] }));
    }
}
