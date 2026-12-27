//! Writing a UN/CEFACT Cross Industry Invoice (D16B) of the EN 16931 or XRechnung profile from a [`Draft`]: what a person says about
//! an invoice. The sums (line amounts, the VAT breakdown, the totals) are computed here, in exact decimals, and never taken from the
//! draft. The text is XML 1.0 in UTF-8 with `\n` line endings; an element with nothing to say is left out.
//!
//! Whether the result keeps the rules is [`crate::validate`]'s to say: a draft with things missing is written as it is, and the rules
//! name what is missing. What cannot be written at all (a character XML has no place for, a number that does not fit) is a
//! [`WriteError`].

use std::fmt;

use chrono::NaiveDate;

use crate::model::{Decimal, MAX_FIELD_CHARS};

/// The most lines of a draft.
pub const MAX_DRAFT_LINES: usize = 10_000;
/// The most notes, and the most allowances and charges, of a draft.
pub const MAX_DRAFT_ROWS: usize = 100;

const EN16931_GUIDELINE: &str = "urn:cen.eu:en16931:2017";
const XRECHNUNG_GUIDELINE: &str = "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0";
const PEPPOL_BILLING: &str = "urn:fdc:peppol.eu:2017:poacc:billing:01:1.0";

/// What the invoice says it follows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    /// EN 16931 (the Factur-X / ZUGFeRD profile of that name).
    #[default]
    En16931,
    /// XRechnung 3.0.
    XRechnung,
}

/// A seller or a buyer. Empty text is a term the invoice does not have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftParty {
    pub name: String,
    pub trading_name: String,
    /// The party's identifier (a customer number, a supplier number).
    pub id: String,
    /// Street lines; at most three are written.
    pub lines: Vec<String>,
    pub postcode: String,
    pub city: String,
    /// The ISO 3166-1 code (`DE`).
    pub country: String,
    pub vat_id: String,
    /// The tax number that is not a VAT identifier (`Steuernummer`).
    pub tax_number: String,
    /// The commercial register number.
    pub legal_id: String,
    pub contact_name: String,
    pub phone: String,
    pub email: String,
    /// The electronic address invoices are sent to (an e-mail address).
    pub electronic_address: String,
}

/// How to pay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftPayment {
    /// UNTDID 4461; empty means a SEPA credit transfer (`58`) when there is an IBAN.
    pub means_code: String,
    pub iban: String,
    pub bic: String,
    pub account_name: String,
    /// What to write in the transfer (the remittance information).
    pub reference: String,
    /// The direct debit mandate reference.
    pub mandate: String,
}

/// One line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftLine {
    pub name: String,
    pub description: String,
    pub seller_item_id: String,
    pub quantity: Decimal,
    /// UN/ECE Recommendation 20 (`C62` piece, `HUR` hour, `DAY` day).
    pub unit: String,
    /// The price of one, without VAT.
    pub net_price: Decimal,
    /// `S` standard or reduced rate, `Z` zero rated, `E` exempt, `AE` reverse charge, `K` intra-community, `G` export, `O` not subject.
    pub vat_category: String,
    /// In percent.
    pub vat_rate: Decimal,
}

impl Default for DraftLine {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            seller_item_id: String::new(),
            quantity: Decimal { mantissa: 1, scale: 0 },
            unit: "C62".to_owned(),
            net_price: Decimal::ZERO,
            vat_category: "S".to_owned(),
            vat_rate: Decimal { mantissa: 19, scale: 0 },
        }
    }
}

/// An allowance or a charge on the whole invoice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftCharge {
    /// `true` adds (a charge), `false` takes off (an allowance).
    pub charge: bool,
    /// Without VAT.
    pub amount: Decimal,
    pub reason: String,
    pub vat_category: String,
    pub vat_rate: Decimal,
}

/// What a person says about an invoice.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub profile: Profile,
    pub number: String,
    /// UNTDID 1001; empty means `380`, an invoice (`381` credit note, `384` corrected invoice).
    pub type_code: String,
    pub issue_date: Option<NaiveDate>,
    pub delivery_date: Option<NaiveDate>,
    /// The country goods went to, when it matters (the rules ask for it on an intra-community supply).
    pub delivery_country: String,
    pub due_date: Option<NaiveDate>,
    /// ISO 4217; empty means `EUR`.
    pub currency: String,
    /// The buyer reference (the Leitweg-ID of XRechnung).
    pub buyer_reference: String,
    pub order_reference: String,
    pub notes: Vec<String>,
    pub seller: DraftParty,
    pub buyer: DraftParty,
    pub payment: DraftPayment,
    pub payment_terms: String,
    pub lines: Vec<DraftLine>,
    pub charges: Vec<DraftCharge>,
    /// Why no VAT is charged, for lines of category `E` (needed), `AE`, `K`, `G` and `O` (these have a standard wording).
    pub exemption_reason: String,
    /// What has been paid already.
    pub prepaid: Option<Decimal>,
}

/// One row of the VAT breakdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftVat {
    pub category: String,
    pub rate: Decimal,
    pub basis: Decimal,
    pub tax: Decimal,
}

/// The sums of a draft, each amount with two digits after the point.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftTotals {
    /// The net amount of each line, in order.
    pub line_amounts: Vec<Decimal>,
    pub line_total: Decimal,
    pub allowance_total: Decimal,
    pub charge_total: Decimal,
    pub tax_basis: Decimal,
    pub vat: Vec<DraftVat>,
    pub tax_total: Decimal,
    pub grand_total: Decimal,
    pub prepaid: Decimal,
    pub payable: Decimal,
}

/// Why a draft cannot be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// A character XML 1.0 has no place for.
    Character { field: &'static str, character: char },
    /// A text over [`MAX_FIELD_CHARS`] characters.
    TooLong(&'static str),
    /// A number that does not fit.
    TooLarge(&'static str),
    /// An amount of money with more than two digits after the point.
    Decimals(&'static str),
    /// Over [`MAX_DRAFT_LINES`] lines or [`MAX_DRAFT_ROWS`] notes, allowances and charges.
    TooMany(&'static str),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Character { field, character } => {
                write!(f, "{field} has the character U+{:04X}, which an XML file cannot hold", u32::from(*character))
            }
            WriteError::TooLong(field) => write!(f, "{field} is over {MAX_FIELD_CHARS} characters"),
            WriteError::TooLarge(field) => write!(f, "{field} is too large a number"),
            WriteError::Decimals(field) => write!(f, "{field} is an amount of money and has at most two digits after the point"),
            WriteError::TooMany(what) => write!(f, "too many {what}"),
        }
    }
}

impl std::error::Error for WriteError {}

/// The category of a line or charge, `S` when none is given.
fn category(text: &str) -> &str {
    match text.trim() {
        "" => "S",
        c => c,
    }
}

/// An amount the person gave: at most two digits after the point, and two are written.
fn given_amount(value: Decimal, field: &'static str) -> Result<Decimal, WriteError> {
    if value.normalized().scale > 2 {
        return Err(WriteError::Decimals(field));
    }
    value.round(2).ok_or(WriteError::TooLarge(field))
}

fn add(a: Decimal, b: Decimal, field: &'static str) -> Result<Decimal, WriteError> {
    a.checked_add(b).ok_or(WriteError::TooLarge(field))
}

fn sub(a: Decimal, b: Decimal, field: &'static str) -> Result<Decimal, WriteError> {
    a.checked_sub(b).ok_or(WriteError::TooLarge(field))
}

/// The sums of `draft`.
pub fn totals(draft: &Draft) -> Result<DraftTotals, WriteError> {
    if draft.lines.len() > MAX_DRAFT_LINES {
        return Err(WriteError::TooMany("lines"));
    }
    if draft.charges.len() > MAX_DRAFT_ROWS || draft.notes.len() > MAX_DRAFT_ROWS {
        return Err(WriteError::TooMany("notes, allowances or charges"));
    }
    let zero = Decimal { mantissa: 0, scale: 2 };
    let mut t = DraftTotals { line_total: zero, allowance_total: zero, charge_total: zero, prepaid: zero, ..DraftTotals::default() };
    // One row per category and rate, in the order they first appear.
    let mut groups: Vec<(String, Decimal, Decimal)> = Vec::new();
    let mut into = |category: &str, rate: Decimal, amount: Decimal| -> Result<(), WriteError> {
        let rate = rate.normalized();
        match groups.iter_mut().find(|(c, r, _)| c == category && *r == rate) {
            Some(group) => group.2 = add(group.2, amount, "the VAT basis")?,
            None => groups.push((category.to_owned(), rate, amount)),
        }
        Ok(())
    };
    for line in &draft.lines {
        let amount = line.quantity.checked_mul(line.net_price).and_then(|a| a.round(2)).ok_or(WriteError::TooLarge("a line amount"))?;
        t.line_amounts.push(amount);
        t.line_total = add(t.line_total, amount, "the sum of the lines")?;
        into(category(&line.vat_category), line.vat_rate, amount)?;
    }
    for charge in &draft.charges {
        let amount = given_amount(charge.amount, "an allowance or charge")?;
        let signed = if charge.charge {
            t.charge_total = add(t.charge_total, amount, "the charges")?;
            amount
        } else {
            t.allowance_total = add(t.allowance_total, amount, "the allowances")?;
            sub(zero, amount, "the allowances")?
        };
        into(category(&charge.vat_category), charge.vat_rate, signed)?;
    }
    t.tax_basis = add(sub(t.line_total, t.allowance_total, "the total")?, t.charge_total, "the total")?;
    t.tax_total = zero;
    let percent = Decimal { mantissa: 1, scale: 2 };
    for (category, rate, basis) in groups {
        let tax = basis.checked_mul(rate).and_then(|a| a.checked_mul(percent)).and_then(|a| a.round(2)).ok_or(WriteError::TooLarge("the VAT"))?;
        t.tax_total = add(t.tax_total, tax, "the VAT")?;
        t.vat.push(DraftVat { category, rate, basis, tax });
    }
    t.grand_total = add(t.tax_basis, t.tax_total, "the total")?;
    if let Some(prepaid) = draft.prepaid {
        t.prepaid = given_amount(prepaid, "what was paid already")?;
    }
    t.payable = sub(t.grand_total, t.prepaid, "the amount due")?;
    Ok(t)
}

/// Whether XML 1.0 allows `c` in a document.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// The XML being written. An element is put down only when something is written inside it.
struct Out {
    text: String,
    open: Vec<&'static str>,
    /// Elements opened and not yet written: the last of `open`.
    pending: usize,
}

impl Out {
    fn indent(&mut self, depth: usize) {
        for _ in 0..depth {
            self.text.push_str("  ");
        }
    }

    fn start(&mut self, name: &'static str) {
        self.open.push(name);
        self.pending = self.pending.saturating_add(1);
    }

    fn flush(&mut self) {
        let first = self.open.len().saturating_sub(self.pending);
        for depth in first..self.open.len() {
            if let Some(name) = self.open.get(depth).copied() {
                self.indent(depth);
                self.text.push('<');
                self.text.push_str(name);
                self.text.push_str(">\n");
            }
        }
        self.pending = 0;
    }

    fn end(&mut self) {
        let Some(name) = self.open.pop() else { return };
        if self.pending > 0 {
            self.pending = self.pending.saturating_sub(1);
            return;
        }
        self.indent(self.open.len());
        self.text.push_str("</");
        self.text.push_str(name);
        self.text.push_str(">\n");
    }

    fn escape(&mut self, value: &str, field: &'static str) -> Result<(), WriteError> {
        for (count, c) in value.chars().enumerate() {
            if count >= MAX_FIELD_CHARS {
                return Err(WriteError::TooLong(field));
            }
            match c {
                '&' => self.text.push_str("&amp;"),
                '<' => self.text.push_str("&lt;"),
                '>' => self.text.push_str("&gt;"),
                '"' => self.text.push_str("&quot;"),
                '\r' => self.text.push_str("&#13;"),
                c if is_xml_char(c) => self.text.push(c),
                character => return Err(WriteError::Character { field, character }),
            }
        }
        Ok(())
    }

    /// `<name attribute="…">value</name>`; nothing when the value is blank.
    fn leaf_with(&mut self, name: &'static str, attribute: Option<(&'static str, &str)>, value: &str, field: &'static str) -> Result<(), WriteError> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(());
        }
        self.flush();
        self.indent(self.open.len());
        self.text.push('<');
        self.text.push_str(name);
        if let Some((attribute, v)) = attribute {
            self.text.push(' ');
            self.text.push_str(attribute);
            self.text.push_str("=\"");
            self.escape(v.trim(), field)?;
            self.text.push('"');
        }
        self.text.push('>');
        self.escape(value, field)?;
        self.text.push_str("</");
        self.text.push_str(name);
        self.text.push_str(">\n");
        Ok(())
    }

    fn leaf(&mut self, name: &'static str, value: &str, field: &'static str) -> Result<(), WriteError> {
        self.leaf_with(name, None, value, field)
    }

    fn date(&mut self, name: &'static str, date: Option<NaiveDate>) -> Result<(), WriteError> {
        let Some(date) = date else { return Ok(()) };
        self.start(name);
        self.leaf_with("udt:DateTimeString", Some(("format", "102")), &date.format("%Y%m%d").to_string(), "a date")?;
        self.end();
        Ok(())
    }
}

fn party(o: &mut Out, element: &'static str, p: &DraftParty) -> Result<(), WriteError> {
    o.start(element);
    o.leaf("ram:ID", &p.id, "a party's identifier")?;
    o.leaf("ram:Name", &p.name, "a name")?;
    o.start("ram:SpecifiedLegalOrganization");
    o.leaf("ram:ID", &p.legal_id, "a register number")?;
    o.leaf("ram:TradingBusinessName", &p.trading_name, "a trading name")?;
    o.end();
    o.start("ram:DefinedTradeContact");
    o.leaf("ram:PersonName", &p.contact_name, "a contact's name")?;
    o.start("ram:TelephoneUniversalCommunication");
    o.leaf("ram:CompleteNumber", &p.phone, "a telephone number")?;
    o.end();
    o.start("ram:EmailURIUniversalCommunication");
    o.leaf("ram:URIID", &p.email, "an e-mail address")?;
    o.end();
    o.end();
    o.start("ram:PostalTradeAddress");
    o.leaf("ram:PostcodeCode", &p.postcode, "a postcode")?;
    let street = p.lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty());
    for (element, line) in ["ram:LineOne", "ram:LineTwo", "ram:LineThree"].into_iter().zip(street) {
        o.leaf(element, line, "an address line")?;
    }
    o.leaf("ram:CityName", &p.city, "a city")?;
    o.leaf("ram:CountryID", &p.country, "a country code")?;
    o.end();
    o.start("ram:URIUniversalCommunication");
    o.leaf_with("ram:URIID", Some(("schemeID", "EM")), &p.electronic_address, "an electronic address")?;
    o.end();
    for (scheme, value) in [("VA", &p.vat_id), ("FC", &p.tax_number)] {
        o.start("ram:SpecifiedTaxRegistration");
        o.leaf_with("ram:ID", Some(("schemeID", scheme)), value, "a tax number")?;
        o.end();
    }
    o.end();
    Ok(())
}

/// The VAT category and rate of a line or charge; a category that is not subject to VAT has no rate.
fn tax_of(o: &mut Out, element: &'static str, category: &str, rate: Decimal) -> Result<(), WriteError> {
    o.start(element);
    o.leaf("ram:TypeCode", "VAT", "the tax type")?;
    o.leaf("ram:CategoryCode", category, "a VAT category")?;
    if category != "O" {
        o.leaf("ram:RateApplicablePercent", &rate.normalized().to_string(), "a VAT rate")?;
    }
    o.end();
    Ok(())
}

fn exemption_reason<'a>(draft: &'a Draft, category: &str) -> &'a str {
    let standard = match category {
        "AE" => "Reverse charge",
        "K" => "Intra-community supply",
        "G" => "Export outside the EU",
        "O" => "Not subject to VAT",
        "E" => "",
        // Standard, reduced and zero rates have no reason.
        _ => return "",
    };
    match draft.exemption_reason.trim() {
        "" => standard,
        given => given,
    }
}

/// The invoice of `draft` as XML.
pub fn cii(draft: &Draft) -> Result<String, WriteError> {
    let t = totals(draft)?;
    let mut o = Out { text: String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"), open: Vec::new(), pending: 0 };
    let currency = match draft.currency.trim() {
        "" => "EUR",
        c => c,
    };
    // (The root's start tag carries the namespaces, so it is written by hand.)
    o.text.push_str(
        "<rsm:CrossIndustryInvoice xmlns:rsm=\"urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100\"\n                          \
         xmlns:ram=\"urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100\"\n                          \
         xmlns:udt=\"urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100\">\n",
    );
    o.open.push("rsm:CrossIndustryInvoice");

    o.start("rsm:ExchangedDocumentContext");
    if draft.profile == Profile::XRechnung {
        o.start("ram:BusinessProcessSpecifiedDocumentContextParameter");
        o.leaf("ram:ID", PEPPOL_BILLING, "the business process")?;
        o.end();
    }
    o.start("ram:GuidelineSpecifiedDocumentContextParameter");
    let guideline = match draft.profile {
        Profile::En16931 => EN16931_GUIDELINE,
        Profile::XRechnung => XRECHNUNG_GUIDELINE,
    };
    o.leaf("ram:ID", guideline, "the guideline")?;
    o.end();
    o.end();

    o.start("rsm:ExchangedDocument");
    o.leaf("ram:ID", &draft.number, "the invoice number")?;
    let type_code = match draft.type_code.trim() {
        "" => "380",
        c => c,
    };
    o.leaf("ram:TypeCode", type_code, "the type code")?;
    o.date("ram:IssueDateTime", draft.issue_date)?;
    for note in &draft.notes {
        o.start("ram:IncludedNote");
        o.leaf("ram:Content", note, "a note")?;
        o.end();
    }
    o.end();

    o.start("rsm:SupplyChainTradeTransaction");
    for (i, (line, amount)) in draft.lines.iter().zip(&t.line_amounts).enumerate() {
        o.start("ram:IncludedSupplyChainTradeLineItem");
        o.start("ram:AssociatedDocumentLineDocument");
        o.leaf("ram:LineID", &i.saturating_add(1).to_string(), "a line number")?;
        o.end();
        o.start("ram:SpecifiedTradeProduct");
        o.leaf("ram:SellerAssignedID", &line.seller_item_id, "an item number")?;
        o.leaf("ram:Name", &line.name, "an item name")?;
        o.leaf("ram:Description", &line.description, "an item description")?;
        o.end();
        o.start("ram:SpecifiedLineTradeAgreement");
        o.start("ram:NetPriceProductTradePrice");
        let price = line.net_price.normalized();
        let price = if price.scale < 2 { price.round(2).ok_or(WriteError::TooLarge("a price"))? } else { price };
        o.leaf("ram:ChargeAmount", &price.to_string(), "a price")?;
        o.end();
        o.end();
        o.start("ram:SpecifiedLineTradeDelivery");
        let unit = match line.unit.trim() {
            "" => "C62",
            u => u,
        };
        o.leaf_with("ram:BilledQuantity", Some(("unitCode", unit)), &line.quantity.to_string(), "a quantity")?;
        o.end();
        o.start("ram:SpecifiedLineTradeSettlement");
        tax_of(&mut o, "ram:ApplicableTradeTax", category(&line.vat_category), line.vat_rate)?;
        o.start("ram:SpecifiedTradeSettlementLineMonetarySummation");
        o.leaf("ram:LineTotalAmount", &amount.to_string(), "a line amount")?;
        o.end();
        o.end();
        o.end();
    }

    o.start("ram:ApplicableHeaderTradeAgreement");
    o.leaf("ram:BuyerReference", &draft.buyer_reference, "the buyer reference")?;
    party(&mut o, "ram:SellerTradeParty", &draft.seller)?;
    party(&mut o, "ram:BuyerTradeParty", &draft.buyer)?;
    o.start("ram:BuyerOrderReferencedDocument");
    o.leaf("ram:IssuerAssignedID", &draft.order_reference, "the order reference")?;
    o.end();
    o.end();

    // The schema wants this element even when it says nothing.
    if draft.delivery_date.is_some() || !draft.delivery_country.trim().is_empty() {
        o.start("ram:ApplicableHeaderTradeDelivery");
        o.start("ram:ShipToTradeParty");
        o.start("ram:PostalTradeAddress");
        o.leaf("ram:CountryID", &draft.delivery_country, "a country code")?;
        o.end();
        o.end();
        o.start("ram:ActualDeliverySupplyChainEvent");
        o.date("ram:OccurrenceDateTime", draft.delivery_date)?;
        o.end();
        o.end();
    } else {
        o.flush();
        o.indent(o.open.len());
        o.text.push_str("<ram:ApplicableHeaderTradeDelivery/>\n");
    }

    o.start("ram:ApplicableHeaderTradeSettlement");
    let p = &draft.payment;
    o.leaf("ram:PaymentReference", &p.reference, "the payment reference")?;
    o.leaf("ram:InvoiceCurrencyCode", currency, "the currency")?;
    let iban: String = p.iban.chars().filter(|c| !c.is_whitespace()).collect();
    let means = match p.means_code.trim() {
        "" if !iban.is_empty() => "58",
        code => code,
    };
    o.start("ram:SpecifiedTradeSettlementPaymentMeans");
    o.leaf("ram:TypeCode", means, "the payment means")?;
    o.start("ram:PayeePartyCreditorFinancialAccount");
    o.leaf("ram:IBANID", &iban, "the IBAN")?;
    o.leaf("ram:AccountName", &p.account_name, "the account name")?;
    o.end();
    o.start("ram:PayeeSpecifiedCreditorFinancialInstitution");
    o.leaf("ram:BICID", &p.bic, "the BIC")?;
    o.end();
    o.end();
    for row in &t.vat {
        o.start("ram:ApplicableTradeTax");
        o.leaf("ram:CalculatedAmount", &row.tax.to_string(), "the VAT")?;
        o.leaf("ram:TypeCode", "VAT", "the tax type")?;
        o.leaf("ram:ExemptionReason", exemption_reason(draft, &row.category), "the reason for no VAT")?;
        o.leaf("ram:BasisAmount", &row.basis.to_string(), "the VAT basis")?;
        o.leaf("ram:CategoryCode", &row.category, "a VAT category")?;
        if row.category != "O" {
            o.leaf("ram:RateApplicablePercent", &row.rate.to_string(), "a VAT rate")?;
        }
        o.end();
    }
    for charge in &draft.charges {
        o.start("ram:SpecifiedTradeAllowanceCharge");
        o.start("ram:ChargeIndicator");
        o.leaf("udt:Indicator", if charge.charge { "true" } else { "false" }, "the charge indicator")?;
        o.end();
        o.leaf("ram:ActualAmount", &given_amount(charge.amount, "an allowance or charge")?.to_string(), "an amount")?;
        o.leaf("ram:Reason", &charge.reason, "a reason")?;
        tax_of(&mut o, "ram:CategoryTradeTax", category(&charge.vat_category), charge.vat_rate)?;
        o.end();
    }
    o.start("ram:SpecifiedTradePaymentTerms");
    o.leaf("ram:Description", &draft.payment_terms, "the payment terms")?;
    o.date("ram:DueDateDateTime", draft.due_date)?;
    o.leaf("ram:DirectDebitMandateID", &p.mandate, "the mandate reference")?;
    o.end();
    o.start("ram:SpecifiedTradeSettlementHeaderMonetarySummation");
    o.leaf("ram:LineTotalAmount", &t.line_total.to_string(), "the sum of the lines")?;
    o.leaf("ram:ChargeTotalAmount", &t.charge_total.to_string(), "the charges")?;
    o.leaf("ram:AllowanceTotalAmount", &t.allowance_total.to_string(), "the allowances")?;
    o.leaf("ram:TaxBasisTotalAmount", &t.tax_basis.to_string(), "the total without VAT")?;
    o.leaf_with("ram:TaxTotalAmount", Some(("currencyID", currency)), &t.tax_total.to_string(), "the VAT total")?;
    o.leaf("ram:GrandTotalAmount", &t.grand_total.to_string(), "the total")?;
    o.leaf("ram:TotalPrepaidAmount", &t.prepaid.to_string(), "what was paid already")?;
    o.leaf("ram:DuePayableAmount", &t.payable.to_string(), "the amount due")?;
    o.end();
    o.end();
    o.end();
    o.end();
    Ok(o.text)
}
