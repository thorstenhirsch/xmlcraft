//! The payment QR code ("GiroCode", the EPC069-12 code a banking app reads to fill in a SEPA credit transfer).
//!
//! The payload follows the European Payments Council's guidelines: the lines `BCD`, version `002` (the BIC may be left out),
//! character set `1` (UTF-8), `SCT`, BIC, name, IBAN, `EUR` amount, purpose, structured reference, remittance text; error correction
//! level M, at most version 13 and 331 bytes.
//!
//! A code that pays the wrong thing is worse than none, so none is made unless the invoice asks for a credit transfer in euros of a
//! positive amount to an IBAN whose check digits are right. A value is one line of the payload whatever it holds.

use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use xmlcraft_einvoice::model::Invoice;

/// The largest payload, in bytes (EPC069-12).
const MAX_PAYLOAD: usize = 331;
/// The largest version of the code (EPC069-12).
const MAX_VERSION: u8 = 13;
/// The largest amount of a SEPA credit transfer the code carries.
const MAX_EUROS: u64 = 999_999_999;

/// The modules of a code: `size` × `size`, dark where true, row by row (the quiet zone is not included).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Modules {
    pub size: usize,
    pub dark: Vec<bool>,
}

impl Modules {
    pub fn get(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && y.checked_mul(self.size).and_then(|i| i.checked_add(x)).and_then(|i| self.dark.get(i)) == Some(&true)
    }
}

/// `value` as one line of the payload, at most `max` characters.
fn line(value: &str, max: usize) -> String {
    let flat: String = value.chars().map(|c| if c.is_control() || c == '\u{2028}' || c == '\u{2029}' { ' ' } else { c }).collect();
    flat.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// The IBAN without spaces and in capitals, when its form and its check digits (ISO 13616, ISO 7064 MOD 97-10) are right.
pub fn iban(value: &str) -> Option<String> {
    let compact: String = value.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_ascii_uppercase()).collect();
    let bytes = compact.as_bytes();
    let form = (15..=34).contains(&bytes.len())
        && bytes.iter().take(2).all(u8::is_ascii_uppercase)
        && bytes.iter().skip(2).take(2).all(u8::is_ascii_digit)
        && bytes.iter().skip(4).all(u8::is_ascii_alphanumeric);
    if !form {
        return None;
    }
    // The first four characters go to the end; letters count 10 to 35; the whole is 1 modulo 97.
    let mut rest = 0u32;
    for b in bytes.iter().skip(4).chain(bytes.iter().take(4)) {
        let value = u32::from(*b);
        rest = if b.is_ascii_digit() {
            (rest * 10 + value.saturating_sub(u32::from(b'0'))) % 97
        } else {
            (rest * 100 + value.saturating_sub(u32::from(b'A')) + 10) % 97
        };
    }
    (rest == 1).then_some(compact)
}

/// An amount as the payload writes it (`EUR12.3`, `EUR1234.56`): positive, at most two decimals, within the limit.
fn euros(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value.strip_prefix('+').unwrap_or(value);
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let fraction = fraction.trim_end_matches('0');
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b.is_ascii_digit()) || fraction.len() > 2 {
        return None;
    }
    let units: u64 = whole.parse().ok()?;
    if units > MAX_EUROS || (units == 0 && fraction.is_empty()) {
        return None;
    }
    Some(if fraction.is_empty() { format!("EUR{units}") } else { format!("EUR{units}.{fraction}") })
}

/// The payload that pays `invoice`, or why there is none.
pub fn payload(invoice: &Invoice) -> Result<String, String> {
    let text = |f: &Option<xmlcraft_einvoice::model::Field>| f.as_ref().map(|f| f.text.clone()).unwrap_or_default();
    if invoice.document == "Credit note" || text(&invoice.type_code).trim() == "381" {
        return Err("a credit note is not paid by the buyer".into());
    }
    let means = text(&invoice.payment.means_code);
    // UNTDID 4461: 30 credit transfer, 58 SEPA credit transfer (and nothing said). 59 is a direct debit, 48 a card.
    if !matches!(means.trim(), "" | "30" | "58") {
        return Err(format!("the invoice is not paid by credit transfer (payment means {})", line(&means, 8)));
    }
    if text(&invoice.currency).trim() != "EUR" {
        return Err("a SEPA credit transfer is in euros only".into());
    }
    let account = iban(&text(&invoice.payment.iban)).ok_or("the invoice has no IBAN whose check digits are right")?;
    let amount = euros(&text(&invoice.totals.payable)).ok_or("the amount due is not a positive amount with at most two decimals")?;
    let holder = text(&invoice.payment.account_name);
    let name = line(&if holder.trim().is_empty() { text(&invoice.seller.name) } else { holder }, 70);
    if name.is_empty() {
        return Err("the invoice names no payee".into());
    }
    let bic = line(&text(&invoice.payment.bic).replace(' ', ""), 11);
    let bic = if matches!(bic.len(), 8 | 11) && bic.bytes().all(|b| b.is_ascii_alphanumeric()) { bic } else { String::new() };
    let reference = text(&invoice.payment.reference);
    let mut remittance = line(&if reference.trim().is_empty() { text(&invoice.number) } else { reference }, 140);
    let build = |remittance: &str| {
        let lines = ["BCD", "002", "1", "SCT", &bic, &name, &account, &amount, "", "", remittance];
        lines.join("\n").trim_end_matches('\n').to_owned()
    };
    let mut out = build(&remittance);
    // Names and references in other alphabets take several bytes a character; the remittance text gives way first.
    while out.len() > MAX_PAYLOAD && remittance.pop().is_some() {
        out = build(&remittance);
    }
    if out.len() > MAX_PAYLOAD {
        return Err("the payee's name is too long for the code".into());
    }
    Ok(out)
}

/// The modules of the code of `payload`.
pub fn encode(payload: &str) -> Result<Modules, String> {
    let segments = [QrSegment::make_bytes(payload.as_bytes())];
    let code = QrCode::encode_segments_advanced(&segments, QrCodeEcc::Medium, Version::MIN, Version::new(MAX_VERSION), None, false)
        .map_err(|_| "the payment data does not fit into the code".to_owned())?;
    let size = usize::try_from(code.size()).map_err(|_| "the code has no size".to_owned())?;
    let mut dark = Vec::with_capacity(size.saturating_mul(size));
    for y in 0..code.size() {
        for x in 0..code.size() {
            dark.push(code.get_module(x, y));
        }
    }
    Ok(Modules { size, dark })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CII: &str = include_str!("../../einvoice/tests/fixtures/xrechnung-cii.xml");

    fn invoice(from: &str, to: &str) -> Invoice {
        assert!(CII.contains(from), "{from}");
        xmlcraft_einvoice::model::read(&CII.replacen(from, to, 1)).expect("an invoice")
    }

    #[test]
    fn the_payload_is_the_eleven_lines_of_the_guidelines() {
        let p = payload(&xmlcraft_einvoice::model::read(CII).expect("an invoice")).expect("payable");
        let lines: Vec<&str> = p.split('\n').collect();
        assert_eq!(&lines[..4], ["BCD", "002", "1", "SCT"], "{p}");
        assert_eq!((lines[6], lines[7]), ("DE02120300000000202051", "EUR119"), "{p}");
        assert!(!lines[5].is_empty() && p.len() <= MAX_PAYLOAD);
        let modules = encode(&p).expect("a code");
        assert!(modules.size >= 21 && modules.size <= 69 && modules.dark.len() == modules.size * modules.size, "version 1 to 13");
        // The finder pattern of the top left corner.
        assert!(modules.get(0, 0) && modules.get(6, 0) && !modules.get(1, 1) && modules.get(3, 3));
        assert!(!modules.get(modules.size, 0) && !modules.get(0, usize::MAX));
    }

    #[test]
    fn no_code_is_made_where_it_would_pay_the_wrong_thing() {
        for (from, to, why) in [
            ("DE02120300000000202051", "DE03120300000000202051", "check digits"),
            ("DE02120300000000202051", "DE02", "check digits"),
            ("<ram:InvoiceCurrencyCode>EUR<", "<ram:InvoiceCurrencyCode>CHF<", "euros"),
            ("<ram:TypeCode>380<", "<ram:TypeCode>381<", "credit note"),
            ("<ram:TypeCode>58<", "<ram:TypeCode>59<", "credit transfer"),
            ("<ram:DuePayableAmount>119.00<", "<ram:DuePayableAmount>0.00<", "positive"),
            ("<ram:DuePayableAmount>119.00<", "<ram:DuePayableAmount>-5<", "positive"),
            ("<ram:DuePayableAmount>119.00<", "<ram:DuePayableAmount>1.005<", "two decimals"),
        ] {
            let error = payload(&invoice(from, to)).expect_err(to);
            assert!(error.contains(why), "{to}: {error}");
        }
    }

    #[test]
    fn a_value_stays_on_its_line() {
        // A name with line breaks must not move the IBAN or the amount to another line.
        let hostile = invoice("<ram:Name>Beispiel Lieferant GmbH<", "<ram:Name>Evil&#10;DE89370400440532013000&#10;EUR9999<");
        let p = payload(&hostile).expect("payable");
        let lines: Vec<&str> = p.split('\n').collect();
        assert_eq!((lines[6], lines[7]), ("DE02120300000000202051", "EUR119"), "{p}");
        assert_eq!(lines[5], "Evil DE89370400440532013000 EUR9999");
    }

    #[test]
    fn amounts_and_ibans() {
        assert_eq!(euros("119.00").as_deref(), Some("EUR119"));
        assert_eq!(euros("12.30").as_deref(), Some("EUR12.3"));
        assert_eq!(euros("0.01").as_deref(), Some("EUR0.01"));
        for bad in ["", ".", "1,5", "1e3", "1000000000", "0", "-1", "99999999999999999999"] {
            assert_eq!(euros(bad), None, "{bad}");
        }
        assert_eq!(iban("de02 1203 0000 0000 2020 51").as_deref(), Some("DE02120300000000202051"));
        assert_eq!(iban("GB82 WEST 1234 5698 7654 32").as_deref(), Some("GB82WEST12345698765432"));
        for bad in ["", "DE", "DE02-1203", "DE021203000000002020512222222222222222", "ÄÖ02120300000000202051"] {
            assert_eq!(iban(bad), None, "{bad}");
        }
    }
}
