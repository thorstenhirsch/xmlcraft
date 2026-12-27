//! ZUGFeRD / Factur-X EXTENDED goes beyond EN 16931: the CEN rules and the CII D16B schema that ship judge parts of such an invoice
//! wrongly, and FeRD's own rules for the profile do not ship. Where that is so, a finding is still reported, with the severity it can
//! carry and the reason. A sum is only excused after it was added up again the way the profile counts it. (Found on FeRD's own example
//! invoices for ZUGFeRD 2.5 and 2.6.)

use std::ops::Range;

use xmlcraft_syntax::Parse;
use xmlcraft_xsd::dom::{self, Dom};

use crate::model::Decimal;
use crate::validate::Severity;
use crate::{Detection, Standard, Syntax};

const RAM: &str = "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100";

/// The rules that add up the lines, charges and allowances of a VAT category.
const CATEGORY_SUMS: [&str; 9] = ["BR-S-08", "BR-Z-08", "BR-E-08", "BR-AE-08", "BR-IC-08", "BR-G-08", "BR-O-08", "BR-AF-08", "BR-AG-08"];

/// What every line of EN 16931 has and a group or information line need not have.
const LINE_CONTENT: [&str; 5] = ["BR-22", "BR-23", "BR-26", "BR-27", "BR-CO-04"];

/// An amount taxed in a VAT category.
struct Taxed {
    amount: Option<Decimal>,
    category: String,
    rate: Option<Decimal>,
}

/// A row of the VAT breakdown, and whether its taxable amount is the sum of what the invoice counts in it.
struct Row {
    range: Range<usize>,
    adds_up: bool,
}

/// What an EXTENDED invoice uses that EN 16931 does not know.
#[derive(Default)]
pub(crate) struct Extended {
    /// Lines that head a group or only inform (`GROUP`, `INFORMATION`): the profile does not count them.
    other_lines: Vec<Range<usize>>,
    /// Whether there are charges for logistics services.
    logistics: bool,
    /// Whether the counted lines add up to the invoice's line total.
    lines_add_up: bool,
    /// Whether the charges, those for logistics included, add up to the invoice's charge total.
    charges_add_up: bool,
    rows: Vec<Row>,
    /// The names of the references from an advance payment to its invoice, which D22B has there and D16B does not.
    advance_references: Vec<Range<usize>>,
}

impl Extended {
    /// What `parsed` uses, when it claims the EXTENDED profile.
    pub(crate) fn of(detection: &Detection, parsed: &Parse) -> Option<Self> {
        let claimed = matches!(detection.standard, Standard::FacturX | Standard::Zugferd2) && detection.profile.as_deref() == Some("extended");
        (claimed && detection.syntax == Syntax::Cii).then(|| Self::read(&dom::build(&parsed.syntax())))
    }

    fn read(tree: &Dom) -> Self {
        let mut found = Self::default();
        let (mut lines, mut adjustments, mut services, mut rows) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut line_total, mut charge_total) = (None, None);
        for (at, element) in tree.elements.iter().enumerate() {
            if element.namespace.as_deref() != Some(RAM) {
                continue;
            }
            let parent = element.parent.and_then(|p| tree.elements.get(p)).map(|p| p.local.as_str()).unwrap_or_default();
            match (parent, element.local.as_str()) {
                ("SupplyChainTradeTransaction", "IncludedSupplyChainTradeLineItem") => {
                    let status = text(tree, at, &["AssociatedDocumentLineDocument", "LineStatusReasonCode"]);
                    if matches!(status, Some("GROUP" | "INFORMATION")) {
                        found.other_lines.push(element.range.clone());
                        continue;
                    }
                    let settlement = child(tree, at, "SpecifiedLineTradeSettlement");
                    lines.push(Taxed {
                        amount: settlement.and_then(|s| number(tree, s, &["SpecifiedTradeSettlementLineMonetarySummation", "LineTotalAmount"])),
                        ..taxed(tree, settlement.and_then(|s| child(tree, s, "ApplicableTradeTax")))
                    });
                }
                ("ApplicableHeaderTradeSettlement", "SpecifiedTradeAllowanceCharge") => {
                    let charge = child(tree, at, "ChargeIndicator")
                        .and_then(|i| tree.elements.get(i)?.children.first().copied())
                        .and_then(|i| tree.elements.get(i))
                        .is_some_and(|i| matches!(i.text.trim(), "true" | "1"));
                    let amount = number(tree, at, &["ActualAmount"]);
                    adjustments.push((charge, Taxed { amount, ..taxed(tree, child(tree, at, "CategoryTradeTax")) }));
                }
                ("ApplicableHeaderTradeSettlement", "SpecifiedLogisticsServiceCharge") => {
                    let amount = number(tree, at, &["AppliedAmount"]);
                    services.push(Taxed { amount, ..taxed(tree, child(tree, at, "AppliedTradeTax")) });
                }
                ("ApplicableHeaderTradeSettlement", "ApplicableTradeTax") => {
                    rows.push((element.range.clone(), Taxed { amount: number(tree, at, &["BasisAmount"]), ..taxed(tree, Some(at)) }));
                }
                ("ApplicableHeaderTradeSettlement", "SpecifiedTradeSettlementHeaderMonetarySummation") => {
                    line_total = number(tree, at, &["LineTotalAmount"]);
                    charge_total = number(tree, at, &["ChargeTotalAmount"]);
                }
                ("SpecifiedAdvancePayment", "InvoiceSpecifiedReferencedDocument") => {
                    found.advance_references.push(element.name_range.clone());
                }
                _ => {}
            }
        }
        found.logistics = !services.is_empty();
        found.lines_add_up = adds_up(line_total, lines.iter().map(|l| (false, l.amount)));
        let charges = adjustments.iter().filter(|(charge, _)| *charge).map(|(_, c)| c).chain(&services);
        found.charges_add_up = adds_up(charge_total, charges.map(|c| (false, c.amount)));
        found.rows = rows
            .into_iter()
            .map(|(range, row)| {
                let within = |t: &Taxed| t.category == row.category && row.rate.is_none_or(|r| t.rate.is_some_and(|own| same(r, own)));
                let terms = lines
                    .iter()
                    .chain(&services)
                    .filter(|t| within(t))
                    .map(|t| (false, t.amount))
                    .chain(adjustments.iter().filter(|(_, t)| within(t)).map(|(charge, t)| (!charge, t.amount)));
                Row { range, adds_up: adds_up(row.amount, terms) }
            })
            .collect();
        found
    }

    /// The severity a finding of rule `id` at the byte `at` can carry, and why; `None` when the rule judges as it does elsewhere.
    pub(crate) fn rule(&self, id: &str, at: usize) -> Option<(Severity, &'static str)> {
        const COUNTED: &str = "it is right when added up as the profile counts: without group and information lines, with logistics charges";
        // The CII binding of EN 16931 forbids every element its own model has no term for.
        if id.starts_with("CII-SR-") || id.starts_with("CII-DT-") {
            return Some((Severity::Information, "the profile uses more of CII than the EN 16931 model does"));
        }
        let grouped = !self.other_lines.is_empty();
        if grouped && LINE_CONTENT.contains(&id) && self.other_lines.iter().any(|line| line.contains(&at)) {
            return Some((Severity::Warning, "a group or information line may leave this out"));
        }
        let excused = match id {
            "BR-CO-10" => grouped && self.lines_add_up,
            "BR-CO-12" => self.logistics && self.charges_add_up,
            _ => (grouped || self.logistics) && CATEGORY_SUMS.contains(&id) && self.rows.iter().any(|r| r.adds_up && r.range.contains(&at)),
        };
        excused.then_some((Severity::Information, COUNTED))
    }

    /// Whether [`Extended::rule`] can lower a finding of rule `id` of this invoice.
    pub(crate) fn judges(&self, id: &str) -> bool {
        let grouped = !self.other_lines.is_empty();
        id.starts_with("CII-SR-")
            || id.starts_with("CII-DT-")
            || (grouped && (id == "BR-CO-10" || LINE_CONTENT.contains(&id)))
            || (self.logistics && id == "BR-CO-12")
            || ((grouped || self.logistics) && CATEGORY_SUMS.contains(&id))
    }

    /// The same as [`Extended::rule`] for an element the schema does not allow, whose name is at `at`.
    pub(crate) fn not_in_schema(&self, at: &Range<usize>) -> Option<(Severity, &'static str)> {
        self.advance_references
            .iter()
            .any(|name| name.start <= at.start && at.start < name.end)
            .then_some((Severity::Warning, "CII D22B, which the profile is built on, has this element; the bundled schema is D16B"))
    }
}

/// The first child of element `at` with the local name `name` in the RAM namespace.
fn child(tree: &Dom, at: usize, name: &str) -> Option<usize> {
    let children = &tree.elements.get(at)?.children;
    children.iter().copied().find(|c| tree.elements.get(*c).is_some_and(|e| e.local == name && e.namespace.as_deref() == Some(RAM)))
}

/// The text of the element reached from `at` by the children `path`.
fn text<'t>(tree: &'t Dom, at: usize, path: &[&str]) -> Option<&'t str> {
    let end = path.iter().try_fold(at, |at, name| child(tree, at, name))?;
    tree.elements.get(end).map(|e| e.text.trim())
}

fn number(tree: &Dom, at: usize, path: &[&str]) -> Option<Decimal> {
    text(tree, at, path).and_then(Decimal::parse)
}

/// The category and rate of a tax element; no amount yet.
fn taxed(tree: &Dom, tax: Option<usize>) -> Taxed {
    Taxed {
        amount: None,
        category: tax.and_then(|t| text(tree, t, &["CategoryCode"])).unwrap_or_default().to_owned(),
        rate: tax.and_then(|t| number(tree, t, &["RateApplicablePercent"])),
    }
}

/// `value` as a multiple of 10^−`scale`, which is at least its own scale.
fn at_scale(value: Decimal, scale: u32) -> Option<i128> {
    10i128.checked_pow(scale.checked_sub(value.scale)?)?.checked_mul(value.mantissa)
}

fn same(a: Decimal, b: Decimal) -> bool {
    let scale = a.scale.max(b.scale);
    at_scale(a, scale).is_some_and(|a| at_scale(b, scale) == Some(a))
}

/// Whether `total` is the sum of `terms` (each added, or subtracted when its flag is set), rounded to cents as the rules round. A term
/// that is no number, or a sum too large to hold, does not add up. A missing total stands for zero.
fn adds_up(total: Option<Decimal>, mut terms: impl Iterator<Item = (bool, Option<Decimal>)>) -> bool {
    let zero = Decimal { mantissa: 0, scale: 2 };
    let sum = terms.try_fold(zero, |sum, (minus, term)| {
        let term = term?;
        let scale = sum.scale.max(term.scale);
        let own = at_scale(term, scale)?;
        let mantissa = at_scale(sum, scale)?.checked_add(if minus { own.checked_neg()? } else { own })?;
        Some(Decimal { mantissa, scale })
    });
    let cents = sum.and_then(|s| {
        let unit = 10i128.checked_pow(s.scale.checked_sub(2)?)?;
        // XPath rounds halves up.
        Some(Decimal { mantissa: s.mantissa.checked_add(unit / 2)?.div_euclid(unit), scale: 2 })
    });
    cents.is_some_and(|c| same(total.unwrap_or(zero), c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_total_is_the_sum_of_its_terms_to_the_cent() {
        let d = |text: &str| Decimal::parse(text);
        let terms = |all: &[(bool, &str)]| all.iter().map(|(minus, t)| (*minus, d(t))).collect::<Vec<_>>().into_iter();
        assert!(adds_up(d("120"), terms(&[(false, "90.00"), (false, "40.000"), (true, "10")])));
        assert!(!adds_up(d("120.01"), terms(&[(false, "90.00"), (false, "30")])));
        // Halves are rounded up, as XPath's `round` does.
        assert!(adds_up(d("0.13"), terms(&[(false, "0.125")])));
        assert!(adds_up(d("-0.12"), terms(&[(true, "0.125")])));
        assert!(adds_up(None, terms(&[])));
        assert!(!adds_up(d("0"), [(false, None)].into_iter()), "a term that is no number");
        let huge = "9".repeat(36);
        assert!(!adds_up(d("1"), terms(&[(false, huge.as_str()), (false, "0.00000000000000000000000000000000001")])));
    }
}
