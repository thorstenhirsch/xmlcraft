//! The Overview tab: the summary card of an invoice and the invoice as a person reads it.

use super::*;

/// Side by side in a wide panel (each with its own scroll area), else one scroll area with the first above the second.
pub(super) fn split(ui: &mut egui::Ui, id: &str, first: impl FnOnce(&mut egui::Ui), second: impl FnOnce(&mut egui::Ui)) {
    if ui.available_width() < tools::TWO_COLUMNS {
        egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, |ui| {
            first(ui);
            second(ui);
        });
        return;
    }
    tools::columns(
        ui,
        &mut (),
        |ui, _| {
            egui::ScrollArea::vertical().id_salt((id, 0)).auto_shrink([false, false]).show(ui, first);
        },
        |ui, _| {
            egui::ScrollArea::vertical().id_salt((id, 1)).auto_shrink([false, false]).show(ui, second);
        },
    );
}

pub(super) fn caption(ui: &mut egui::Ui, text: &str) {
    let t = Tokens::get(ui.ctx());
    ui.label(egui::RichText::new(text).font(theme::medium(11.5)).color(t.text_muted));
}

/// A value of the invoice: a click selects it in the text when `live` (the reading is of the text as it is). Missing: a faint dash.
pub(super) fn value(ui: &mut egui::Ui, field: Option<&Field>, live: bool, strong: bool, jump: &mut Option<Range<usize>>) {
    match field {
        Some(f) => {
            if let Some(range) = text_value(ui, &field_text(f), live.then_some(&f.range), strong) {
                *jump = Some(range);
            }
        }
        None => missing(ui),
    }
}

/// A value that is not in the text (what was worked out from it): not clickable.
pub(super) fn label_value(ui: &mut egui::Ui, text: &str) {
    let _ = text_value(ui, text, None, false);
}

pub(super) fn missing(ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    ui.label(egui::RichText::new("—").font(theme::regular(12.5)).color(t.text_faint));
}

/// A text that selects `range` when clicked (when there is one). Returns the range when it was clicked.
pub(super) fn text_value(ui: &mut egui::Ui, text: &str, range: Option<&Range<usize>>, strong: bool) -> Option<Range<usize>> {
    let t = Tokens::get(ui.ctx());
    let font = if strong { theme::semibold(13.0) } else { theme::regular(12.5) };
    let galley = ui.painter().layout(text.to_owned(), font, t.text, ui.available_width().max(24.0));
    let sense = if range.is_some() { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(galley.size(), sense);
    let clickable = range.is_some();
    response.widget_info(|| egui::WidgetInfo::labeled(if clickable { egui::Role::Button } else { egui::Role::Label }, true, text));
    if clickable && response.hovered() {
        ui.painter().rect_filled(rect.expand2(egui::vec2(3.0, 1.0)), 3.0, t.hover);
    }
    ui.painter().galley(rect.min, galley, if clickable { t.text } else { t.text_muted });
    if clickable && theme::hand(response).on_hover_text(tl!("Select it in the text")).clicked() {
        return range.cloned();
    }
    None
}

/// A form of `label: value` rows.
pub(super) fn rows(ui: &mut egui::Ui, id: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Grid::new(id).num_columns(2).spacing(egui::vec2(12.0, 4.0)).show(ui, add);
}

pub(super) fn row(ui: &mut egui::Ui, label: &str, field: Option<&Field>, live: bool, jump: &mut Option<Range<usize>>) {
    caption(ui, label);
    value(ui, field, live, false, jump);
    ui.end_row();
}

/// The Overview tab.
pub(super) fn overview(ui: &mut egui::Ui, tool: &EInvoiceTool, key: Key, asked: &mut Asked) {
    let state = &tool.model;
    let updating = state.waiting.is_some() || state.due.is_some() || state.shown.as_ref().is_none_or(|(k, _)| *k != key);
    // Another document's reading is not shown; one of an older text is, without its clicks.
    let shown = state.shown.as_ref().filter(|(k, _)| k.0 == key.0);
    if updating {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Reading the invoice…"));
        });
    }
    let Some((at, shown)) = shown else { return };
    let live = *at == key;
    let reading = match shown {
        Err(message) => {
            kit::banner(ui, Tone::Bad, message);
            return;
        }
        Ok(reading) => reading,
    };
    if !live {
        kit::help(ui, tl!("The text changed since: the values are updated in a moment."));
    }
    let (mut first, mut second) = (None, None);
    split(
        ui,
        "xmlcraft-einvoice-overview",
        |ui| card(ui, reading, live, &mut first),
        |ui| match &reading.invoice {
            Some(invoice) => readable(ui, invoice, live, &mut second),
            None => {
                ui.add_space(kit::GAP);
                kit::help(ui, tl!("The readable view is not available for this syntax yet: the invoice model reads UBL and UN/CEFACT CII invoices."));
            }
        },
    );
    asked.jump = first.or(second);
}

/// The summary card.
pub(super) fn card(ui: &mut egui::Ui, reading: &Reading, live: bool, jump: &mut Option<Range<usize>>) {
    let inv = reading.invoice.as_ref();
    kit::card(ui, false, |ui| {
        rows(ui, "xmlcraft-einvoice-card", |ui| {
            caption(ui, tl!("Syntax"));
            match &reading.detection {
                Some(d) => {
                    let version = d.syntax_version.as_deref().map(|v| format!(" {v}")).unwrap_or_default();
                    label_value(ui, &format!("{}{version} · {}", syntax_name(d.syntax), d.document));
                }
                None => missing(ui),
            }
            ui.end_row();
            caption(ui, tl!("Standard"));
            match &reading.detection {
                Some(d) => label_value(ui, &standard_line(d)),
                None => missing(ui),
            }
            ui.end_row();
            caption(ui, tl!("Number"));
            value(ui, inv.and_then(|i| i.number.as_ref()), live, true, jump);
            ui.end_row();
            row(ui, tl!("Issued"), inv.and_then(|i| i.issue_date.as_ref()), live, jump);
            row(ui, tl!("Due"), inv.and_then(|i| i.due_date.as_ref()), live, jump);
            caption(ui, tl!("Seller → buyer"));
            ui.vertical(|ui| {
                value(ui, inv.and_then(|i| i.seller.name.as_ref()), live, false, jump);
                ui.horizontal(|ui| {
                    ui.label("→");
                    value(ui, inv.and_then(|i| i.buyer.name.as_ref()), live, false, jump);
                });
            });
            ui.end_row();
            row(ui, tl!("Currency"), inv.and_then(|i| i.currency.as_ref()), live, jump);
            caption(ui, tl!("Amount due"));
            value(ui, inv.and_then(|i| i.totals.payable.as_ref()), live, true, jump);
            ui.end_row();
            caption(ui, tl!("Lines"));
            match inv {
                Some(i) => label_value(ui, &i.lines_total.to_string()),
                None => missing(ui),
            }
            ui.end_row();
        });
    });
}

/// The invoice as a person reads it.
pub(super) fn readable(ui: &mut egui::Ui, inv: &Invoice, live: bool, jump: &mut Option<Range<usize>>) {
    kit::section(ui, tl!("Parties"), |ui| {
        let wide = ui.available_width() >= 520.0;
        let party_card = |ui: &mut egui::Ui, title: &str, id: &str, p: &Party, jump: &mut Option<Range<usize>>| {
            kit::card(ui, false, |ui| {
                caption(ui, title);
                party(ui, id, p, live, jump);
            });
        };
        if wide {
            ui.columns(2, |cols| {
                if let [left, right] = cols {
                    party_card(left, tl!("Seller"), "xmlcraft-einvoice-seller", &inv.seller, jump);
                    party_card(right, tl!("Buyer"), "xmlcraft-einvoice-buyer", &inv.buyer, jump);
                }
            });
        } else {
            party_card(ui, tl!("Seller"), "xmlcraft-einvoice-seller", &inv.seller, jump);
            ui.add_space(kit::GAP);
            party_card(ui, tl!("Buyer"), "xmlcraft-einvoice-buyer", &inv.buyer, jump);
        }
    });
    kit::section(ui, tl!("Lines"), |ui| {
        egui::ScrollArea::horizontal().id_salt("xmlcraft-einvoice-lines").show(ui, |ui| {
            egui::Grid::new("xmlcraft-einvoice-lines-grid").num_columns(6).striped(true).spacing(egui::vec2(12.0, 4.0)).show(ui, |ui| {
                for head in [tl!("Pos."), tl!("Item"), tl!("Quantity"), tl!("Unit price"), tl!("VAT %"), tl!("Amount")] {
                    caption(ui, head);
                }
                ui.end_row();
                for line in inv.lines.iter().take(LINES_SHOWN) {
                    value(ui, line.id.as_ref(), live, false, jump);
                    value(ui, line.name.as_ref(), live, false, jump);
                    value(ui, line.quantity.as_ref(), live, false, jump);
                    value(ui, line.net_price.as_ref(), live, false, jump);
                    value(ui, line.vat_rate.as_ref(), live, false, jump);
                    value(ui, line.line_total.as_ref(), live, false, jump);
                    ui.end_row();
                }
            });
        });
        let listed = inv.lines.len().min(LINES_SHOWN);
        if inv.lines_total > listed {
            kit::help(
                ui,
                &fmt(
                    tl!("The first {shown} of {total} lines are listed."),
                    &[("shown", &listed.to_string()), ("total", &inv.lines_total.to_string())],
                ),
            );
        }
    });
    if !inv.vat_breakdown.is_empty() {
        kit::section(ui, tl!("VAT breakdown"), |ui| {
            egui::Grid::new("xmlcraft-einvoice-vat").num_columns(4).spacing(egui::vec2(12.0, 4.0)).show(ui, |ui| {
                for head in [tl!("Category"), tl!("Rate"), tl!("Taxable amount"), tl!("VAT")] {
                    caption(ui, head);
                }
                ui.end_row();
                for r in &inv.vat_breakdown {
                    value(ui, r.category.as_ref(), live, false, jump);
                    value(ui, r.rate.as_ref(), live, false, jump);
                    value(ui, r.taxable.as_ref(), live, false, jump);
                    value(ui, r.tax.as_ref(), live, false, jump);
                    ui.end_row();
                }
            });
        });
    }
    kit::section(ui, tl!("Totals"), |ui| {
        let t = &inv.totals;
        rows(ui, "xmlcraft-einvoice-totals", |ui| {
            row(ui, tl!("Sum of the lines"), t.line_total.as_ref(), live, jump);
            row(ui, tl!("Allowances"), t.allowance_total.as_ref(), live, jump);
            row(ui, tl!("Charges"), t.charge_total.as_ref(), live, jump);
            row(ui, tl!("Total without VAT"), t.tax_exclusive.as_ref(), live, jump);
            row(ui, tl!("VAT"), t.tax_total.as_ref(), live, jump);
            row(ui, tl!("Total with VAT"), t.tax_inclusive.as_ref(), live, jump);
            row(ui, tl!("Paid in advance"), t.prepaid.as_ref(), live, jump);
            row(ui, tl!("Rounding"), t.rounding.as_ref(), live, jump);
            caption(ui, tl!("Amount due"));
            value(ui, t.payable.as_ref(), live, true, jump);
            ui.end_row();
        });
    });
    kit::section(ui, tl!("Payment"), |ui| {
        let p = &inv.payment;
        rows(ui, "xmlcraft-einvoice-payment", |ui| {
            row(ui, tl!("Means (code)"), p.means_code.as_ref(), live, jump);
            row(ui, tl!("IBAN"), p.iban.as_ref(), live, jump);
            row(ui, tl!("BIC"), p.bic.as_ref(), live, jump);
            row(ui, tl!("Account name"), p.account_name.as_ref(), live, jump);
            row(ui, tl!("Reference"), p.reference.as_ref(), live, jump);
            row(ui, tl!("Mandate"), p.mandate.as_ref(), live, jump);
            row(ui, tl!("Terms"), inv.payment_terms.as_ref(), live, jump);
            row(ui, tl!("Buyer reference"), inv.buyer_reference.as_ref(), live, jump);
        });
    });
    if !inv.notes.is_empty() {
        kit::section(ui, tl!("Notes"), |ui| {
            for note in &inv.notes {
                value(ui, Some(note), live, false, jump);
            }
        });
    }
    if !inv.cut.is_empty() {
        ui.add_space(kit::GAP);
        kit::help(ui, &fmt(tl!("Shortened: {what}"), &[("what", &inv.cut.join(", "))]));
    }
}

pub(super) fn party(ui: &mut egui::Ui, id: &str, p: &Party, live: bool, jump: &mut Option<Range<usize>>) {
    value(ui, p.name.as_ref(), live, true, jump);
    if p.trading_name.is_some() {
        value(ui, p.trading_name.as_ref(), live, false, jump);
    }
    address(ui, &p.address, live, jump);
    rows(ui, id, |ui| {
        row(ui, tl!("VAT ID"), p.vat_id.as_ref(), live, jump);
        if p.legal_id.is_some() {
            row(ui, tl!("Register"), p.legal_id.as_ref(), live, jump);
        }
        if p.contact.name.is_some() {
            row(ui, tl!("Contact"), p.contact.name.as_ref(), live, jump);
        }
        if p.contact.email.is_some() {
            row(ui, tl!("E-mail"), p.contact.email.as_ref(), live, jump);
        }
        if p.contact.phone.is_some() {
            row(ui, tl!("Phone"), p.contact.phone.as_ref(), live, jump);
        }
        if p.electronic_address.is_some() {
            row(ui, tl!("Electronic address"), p.electronic_address.as_ref(), live, jump);
        }
    });
}

pub(super) fn address(ui: &mut egui::Ui, a: &Address, live: bool, jump: &mut Option<Range<usize>>) {
    if a.is_empty() {
        missing(ui);
        return;
    }
    for line in &a.lines {
        value(ui, Some(line), live, false, jump);
    }
    ui.horizontal_wrapped(|ui| {
        for f in [a.postcode.as_ref(), a.city.as_ref(), a.subdivision.as_ref(), a.country.as_ref()].into_iter().flatten() {
            value(ui, Some(f), live, false, jump);
        }
    });
}
