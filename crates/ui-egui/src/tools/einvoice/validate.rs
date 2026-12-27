//! The Validate tab: the stages of the e-invoice validation and their findings.

use super::*;

/// The Validate tab: the stages (and the report to copy) beside or above the findings, which fill the rest of the panel.
pub(super) fn validate(ui: &mut egui::Ui, tool: &mut EInvoiceTool, key: Key, name: &str, asked: &mut Asked) {
    if tool.waiting.is_some_and(|(doc, _)| doc == key.0) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Validating… the rules of a long invoice take a few seconds."));
        });
    }
    let EInvoiceTool { report, filter, waiting, .. } = tool;
    let Some(((_, version), report)) = report.as_ref().filter(|((doc, _), _)| *doc == key.0) else {
        if waiting.is_none() {
            kit::help(
                ui,
                tl!(
                    "Validate checks the invoice stage by stage: its XML Schema, the EN 16931 rules and those of the CIUS it claims (F8 does the same)."
                ),
            );
        }
        return;
    };
    let live = *version == key.1;
    if !live {
        kit::banner(ui, Tone::Warn, tl!("The document changed since: validate again."));
        ui.add_space(kit::GAP);
    }
    let mut copy = None;
    let mut left = |ui: &mut egui::Ui| {
        stages(ui, report);
        ui.add_space(kit::GAP);
        if ui.button(tl!("Copy report")).clicked() {
            copy = Some(report_text(name, report));
        }
        not_evaluated(ui, report);
    };
    let jump = if ui.available_width() < tools::TWO_COLUMNS {
        left(ui);
        ui.add_space(kit::GAP);
        findings(ui, filter, report, live)
    } else {
        tools::columns(ui, &mut (), |ui, _| left(ui), |ui, _| findings(ui, filter, report, live)).1
    };
    asked.jump = jump;
    asked.copy = copy;
}

pub(super) fn stages(ui: &mut egui::Ui, report: &Report) {
    for s in &report.stages {
        let name = stage_name(s.stage, report.detection.as_ref());
        let (tone, chip) = stage_chip(s);
        ui.horizontal(|ui| {
            let t = Tokens::get(ui.ctx());
            ui.label(egui::RichText::new(&name).font(theme::medium(12.5)).color(t.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                kit::chip(ui, tone, None, &chip, false);
            });
        });
        match &s.status {
            Status::NotRun(why) | Status::Error(why) => kit::help(ui, why),
            _ => {
                if let Some(against) = &s.against {
                    kit::help(ui, against);
                }
            }
        }
    }
    ui.add_space(kit::GAP);
    kit::help(ui, &counts_line(report));
}

pub(super) fn not_evaluated(ui: &mut egui::Ui, report: &Report) {
    if report.not_evaluated_total == 0 {
        return;
    }
    ui.add_space(kit::GAP);
    let title = fmt(tl!("{count} rules not evaluated"), &[("count", &report.not_evaluated_total.to_string())]);
    egui::CollapsingHeader::new(title).id_salt("xmlcraft-einvoice-not-evaluated").default_open(false).show(ui, |ui| {
        kit::help(ui, tl!("These checks are not counted as passed or failed: the engine could not evaluate them."));
        for n in &report.not_evaluated {
            let rule = n.rule.as_deref().unwrap_or(&n.test);
            kit::help(ui, &format!("{rule}: {}", n.reason));
        }
        if report.not_evaluated_total > report.not_evaluated.len() {
            kit::help(ui, &fmt(tl!("and {more} more"), &[("more", &(report.not_evaluated_total - report.not_evaluated.len()).to_string())]));
        }
    });
}

/// The findings, filling the rest of the panel. Returns the range of the one clicked.
pub(super) fn findings(ui: &mut egui::Ui, filter: &mut String, report: &Report, live: bool) -> Option<Range<usize>> {
    let response = ui.add(widgets::line(filter).hint_text(tl!("Filter by rule or text")).desired_width(f32::INFINITY));
    widgets::name_for_assistive_technology(ui, &response, tl!("Filter the findings"));
    let listed: Vec<&xmlcraft_einvoice::validate::Finding> =
        report.findings.iter().filter(|f| admits(filter, f.rule.as_deref(), &f.message)).collect();
    let summary = if report.findings_total == 0 {
        tl!("No findings.").to_owned()
    } else if listed.len() == report.findings.len() {
        fmt(tl!("{count} findings. Click one to select its element in the text."), &[("count", &report.findings_total.to_string())])
    } else {
        fmt(tl!("{shown} of {count} findings."), &[("shown", &listed.len().to_string()), ("count", &report.findings_total.to_string())])
    };
    kit::help(ui, &summary);
    let t = Tokens::get(ui.ctx());
    let syntax = crate::editor_view::SyntaxTokens::for_kind(t.kind);
    let mut jump = None;
    egui::ScrollArea::vertical().id_salt("xmlcraft-einvoice-findings").auto_shrink([false, false]).show_rows(ui, ROW, listed.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for f in listed.get(range).unwrap_or_default() {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), egui::Sense::click());
            let rule = f.rule.as_deref().unwrap_or("—");
            let message = xmlcraft_engine::validation::plain_message(rule, &f.message);
            let label = format!("{rule}: {message}");
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, live, label.clone()));
            if live && response.hovered() {
                ui.painter().rect_filled(rect, 4.0, t.hover);
            }
            let color = match f.severity {
                Severity::Fatal => syntax.error,
                Severity::Warning => syntax.warning,
                Severity::Information => syntax.info,
            };
            // The rule id as a chip, then the message.
            let chip = ui.painter().layout_no_wrap(rule.to_owned(), theme::semibold(11.0), color);
            let chip_rect = egui::Rect::from_min_size(rect.left_center() + egui::vec2(4.0, -9.0), egui::vec2(chip.size().x + 12.0, 18.0));
            ui.painter().rect_filled(chip_rect, 9.0, color.gamma_multiply(if t.dark() { 0.22 } else { 0.12 }));
            ui.painter().galley(chip_rect.center() - chip.size() / 2.0, chip, color);
            let text_left = chip_rect.right() + 8.0;
            let text_rect = egui::Rect::from_min_max(egui::pos2(text_left, rect.top()), rect.right_bottom());
            ui.painter().with_clip_rect(text_rect).text(
                egui::pos2(text_left, rect.center().y),
                egui::Align2::LEFT_CENTER,
                shown(&message),
                theme::regular(12.0),
                if live { t.text } else { t.text_muted },
            );
            let place = fmt(tl!("Ln {line}, Col {col}"), &[("line", &f.line.to_string()), ("col", &f.column.to_string())]);
            let response = response.on_hover_text(format!("{} · {place}\n{}", severity_word(f.severity), f.message));
            if live && theme::hand(response).clicked() {
                jump = Some(f.span.clone());
            }
        }
    });
    jump
}
