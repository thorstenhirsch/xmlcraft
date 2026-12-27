//! An invoice draft from JSON: what the `einvoice_create` tool takes, and what an AI reading of an invoice answers with. Strict: a
//! key that means nothing is an error, so a misspelt term is not silently left out of the invoice.

use chrono::NaiveDate;
use serde_json::{Map, Value};
use xmlcraft_einvoice::model::Decimal;
use xmlcraft_einvoice::write::{Draft, DraftCharge, DraftLine, DraftParty, DraftPayment, MAX_DRAFT_LINES, MAX_DRAFT_ROWS, Profile};

/// One object being read: the keys asked for so far, so the others can be named.
struct Object<'a> {
    what: String,
    map: &'a Map<String, Value>,
    asked: Vec<&'static str>,
}

impl<'a> Object<'a> {
    fn new(what: impl Into<String>, value: &'a Value) -> Result<Self, String> {
        let what = what.into();
        match value {
            Value::Object(map) => Ok(Self { what, map, asked: Vec::new() }),
            _ => Err(format!("{what} is an object")),
        }
    }

    /// The value of `key`; `null` is the same as leaving it out.
    fn get(&mut self, key: &'static str) -> Option<&'a Value> {
        self.asked.push(key);
        self.map.get(key).filter(|v| !v.is_null())
    }

    fn name(&self, key: &str) -> String {
        format!("{}.{key}", self.what)
    }

    fn text(&mut self, key: &'static str) -> Result<String, String> {
        match self.get(key) {
            None => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(Value::Number(n)) => Ok(n.to_string()),
            Some(_) => Err(format!("{} is text", self.name(key))),
        }
    }

    fn date(&mut self, key: &'static str) -> Result<Option<NaiveDate>, String> {
        let wrong = format!("{} is a date written 2026-11-30", self.name(key));
        let text = self.text(key).map_err(|_| wrong.clone())?;
        match text.trim() {
            "" => Ok(None),
            t => NaiveDate::parse_from_str(t, "%Y-%m-%d").map(Some).map_err(|_| wrong),
        }
    }

    fn decimal(&mut self, key: &'static str) -> Result<Option<Decimal>, String> {
        let wrong = format!("{} is a number with a decimal point, such as 1234.50", self.name(key));
        let text = self.text(key).map_err(|_| wrong.clone())?;
        match text.trim() {
            "" => Ok(None),
            t => Decimal::parse(t).map(Some).ok_or(wrong),
        }
    }

    fn texts(&mut self, key: &'static str, most: usize) -> Result<Vec<String>, String> {
        let list = match self.get(key) {
            None => return Ok(Vec::new()),
            Some(Value::String(s)) => return Ok(vec![s.clone()]),
            Some(Value::Array(a)) => a,
            Some(_) => return Err(format!("{} is a list of texts", self.name(key))),
        };
        if list.len() > most {
            return Err(format!("{} has more than {most} entries", self.name(key)));
        }
        list.iter().map(|v| v.as_str().map(str::to_owned).ok_or_else(|| format!("{} is a list of texts", self.name(key)))).collect()
    }

    fn objects(&mut self, key: &'static str, most: usize) -> Result<&'a [Value], String> {
        match self.get(key) {
            None => Ok(&[]),
            Some(Value::Array(a)) if a.len() <= most => Ok(a),
            Some(Value::Array(_)) => Err(format!("{} has more than {most} entries", self.name(key))),
            Some(_) => Err(format!("{} is a list", self.name(key))),
        }
    }

    /// Every key of the object has been asked for.
    fn done(self) -> Result<(), String> {
        match self.map.keys().find(|k| !self.asked.contains(&k.as_str())) {
            Some(unknown) => Err(format!("{} has no `{unknown}`; it has {}", self.what, self.asked.join(", "))),
            None => Ok(()),
        }
    }
}

fn party(what: &str, value: Option<&Value>) -> Result<DraftParty, String> {
    let Some(value) = value else { return Ok(DraftParty::default()) };
    let mut o = Object::new(what, value)?;
    let p = DraftParty {
        name: o.text("name")?,
        trading_name: o.text("trading_name")?,
        id: o.text("id")?,
        lines: o.texts("street", 3)?,
        postcode: o.text("postcode")?,
        city: o.text("city")?,
        country: o.text("country")?,
        vat_id: o.text("vat_id")?,
        tax_number: o.text("tax_number")?,
        legal_id: o.text("legal_id")?,
        contact_name: o.text("contact_name")?,
        phone: o.text("phone")?,
        email: o.text("email")?,
        electronic_address: o.text("electronic_address")?,
    };
    o.done()?;
    Ok(p)
}

/// The draft `value` describes.
pub fn draft_from_json(value: &Value) -> Result<Draft, String> {
    let mut o = Object::new("invoice", value)?;
    let profile = match o.text("profile")?.trim().to_ascii_lowercase().as_str() {
        "" | "en16931" => Profile::En16931,
        "xrechnung" => Profile::XRechnung,
        other => return Err(format!("invoice.profile is en16931 or xrechnung, not {other}")),
    };
    let mut draft = Draft {
        profile,
        number: o.text("number")?,
        type_code: o.text("type_code")?,
        issue_date: o.date("issue_date")?,
        delivery_date: o.date("delivery_date")?,
        delivery_country: o.text("delivery_country")?,
        due_date: o.date("due_date")?,
        currency: o.text("currency")?,
        buyer_reference: o.text("buyer_reference")?,
        order_reference: o.text("order_reference")?,
        notes: o.texts("notes", MAX_DRAFT_ROWS)?,
        seller: party("invoice.seller", o.get("seller"))?,
        buyer: party("invoice.buyer", o.get("buyer"))?,
        payment_terms: o.text("payment_terms")?,
        exemption_reason: o.text("exemption_reason")?,
        prepaid: o.decimal("prepaid")?,
        ..Draft::default()
    };
    if let Some(value) = o.get("payment") {
        let mut p = Object::new("invoice.payment", value)?;
        draft.payment = DraftPayment {
            means_code: p.text("means_code")?,
            iban: p.text("iban")?,
            bic: p.text("bic")?,
            account_name: p.text("account_name")?,
            reference: p.text("reference")?,
            mandate: p.text("mandate")?,
        };
        p.done()?;
    }
    for (i, value) in o.objects("lines", MAX_DRAFT_LINES)?.iter().enumerate() {
        let mut l = Object::new(format!("invoice.lines[{i}]"), value)?;
        let blank = DraftLine::default();
        let or = |text: String, standard: &str| if text.trim().is_empty() { standard.to_owned() } else { text };
        draft.lines.push(DraftLine {
            name: l.text("name")?,
            description: l.text("description")?,
            seller_item_id: l.text("seller_item_id")?,
            quantity: l.decimal("quantity")?.unwrap_or(blank.quantity),
            unit: or(l.text("unit")?, &blank.unit),
            net_price: l.decimal("net_price")?.ok_or_else(|| format!("invoice.lines[{i}].net_price is needed"))?,
            vat_category: or(l.text("vat_category")?, &blank.vat_category),
            vat_rate: l.decimal("vat_rate")?.ok_or_else(|| format!("invoice.lines[{i}].vat_rate is needed (0 for no VAT)"))?,
        });
        l.done()?;
    }
    for (i, value) in o.objects("charges", MAX_DRAFT_ROWS)?.iter().enumerate() {
        let mut c = Object::new(format!("invoice.charges[{i}]"), value)?;
        draft.charges.push(DraftCharge {
            charge: match c.get("charge") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err(format!("invoice.charges[{i}].charge is true (adds) or false (takes off)")),
            },
            amount: c.decimal("amount")?.ok_or_else(|| format!("invoice.charges[{i}].amount is needed"))?,
            reason: c.text("reason")?,
            vat_category: c.text("vat_category")?,
            vat_rate: c.decimal("vat_rate")?.ok_or_else(|| format!("invoice.charges[{i}].vat_rate is needed (0 for no VAT)"))?,
        });
        c.done()?;
    }
    o.done()?;
    Ok(draft)
}

/// A date as a draft takes it: `30.11.2026` becomes `2026-11-30`. Anything else stays, for [`draft_from_json`] to say what is wrong.
pub fn iso_date(text: &str) -> String {
    let text = text.trim();
    NaiveDate::parse_from_str(text, "%d.%m.%Y").map_or_else(|_| text.to_owned(), |date| date.format("%Y-%m-%d").to_string())
}

/// A number as a draft takes it: `1.234,50` and `1,234.50` become `1234.50`. Where both signs are there, the last one is the
/// decimal one; a single comma is a decimal comma.
pub fn plain_number(text: &str) -> String {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    match (text.rfind(','), text.rfind('.')) {
        (Some(comma), Some(point)) if comma > point => text.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => text.replace(',', ""),
        (Some(_), None) if text.matches(',').count() == 1 => text.replace(',', "."),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_and_dates_are_taken_as_they_are_written() {
        for (typed, plain) in
            [("1.234,50", "1234.50"), ("1,234.50", "1234.50"), ("12,5", "12.5"), ("19", "19"), ("-3,00", "-3.00"), ("1 000", "1000")]
        {
            assert_eq!(plain_number(typed), plain, "{typed}");
        }
        assert_eq!((iso_date("30.11.2026").as_str(), iso_date(" 2026-11-30 ").as_str()), ("2026-11-30", "2026-11-30"));
        assert_eq!(iso_date("31.02.2026"), "31.02.2026", "kept, so that the draft says it is no date");
    }

    #[test]
    fn an_invoice_is_read_from_json_and_nothing_is_passed_over() {
        let value = json!({
            "profile": "XRechnung", "number": 17, "issue_date": "2026-11-01",
            "seller": { "name": "A", "street": "Weg 1" }, "buyer": { "name": "B", "street": ["x", "y"] },
            "lines": [{ "name": "Arbeit", "quantity": 1.5, "net_price": "80.00", "vat_rate": 19 }],
            "charges": [{ "amount": 5, "vat_rate": 19, "reason": "Rabatt" }],
            "prepaid": null
        });
        let draft = draft_from_json(&value).expect("a draft");
        assert_eq!((draft.profile, draft.number.as_str()), (Profile::XRechnung, "17"));
        assert_eq!((draft.seller.lines.len(), draft.buyer.lines.len()), (1, 2));
        let line = draft.lines.first().expect("a line");
        assert_eq!(
            (line.quantity.to_string(), line.net_price.to_string(), line.unit.as_str(), line.vat_category.as_str()),
            ("1.5".into(), "80.00".into(), "C62", "S")
        );
        assert!(draft.charges.first().is_some_and(|c| !c.charge));
        for (bad, say) in [
            (json!({ "numbr": "1" }), "invoice has no `numbr`"),
            (json!({ "seller": { "nme": "A" } }), "invoice.seller has no `nme`"),
            (json!({ "issue_date": "1.11.2026" }), "invoice.issue_date is a date"),
            (json!({ "lines": [{ "name": "x", "net_price": "1,50", "vat_rate": 19 }] }), "invoice.lines[0].net_price is a number"),
            (json!({ "lines": [{ "name": "x", "net_price": 1 }] }), "vat_rate is needed"),
            (json!({ "profile": "basic" }), "en16931 or xrechnung"),
            (json!([]), "invoice is an object"),
        ] {
            let error = draft_from_json(&bad).expect_err("refused");
            assert!(error.contains(say), "{bad}: {error}");
        }
    }
}
