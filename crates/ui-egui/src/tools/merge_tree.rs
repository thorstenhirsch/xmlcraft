//! The Merge tab's merge by elements and members ([`xmlcraft_diff::merge_trees`]): the result is a document again, and what both changed
//! is listed with its three texts; choosing otherwise for one merges again and writes the difference into the result as one undoable
//! edit. A result that was edited by hand since is left alone.

use std::hash::{DefaultHasher, Hash, Hasher};

use xmlcraft_diff::{Family, Take, TreeConflict, TreeMerge, merge_trees};
use xmlcraft_engine::compare::family_of;
use xmlcraft_engine::language::Language;

use crate::XmlCraftApp;
use crate::i18n::{fmt, tl};
use crate::kit::{self, Tone};

/// The most conflicts the list shows.
const SHOWN: usize = 200;
/// The most lines of each text of a conflict the list shows.
const PREVIEW_LINES: usize = 4;
/// The most earlier choices remembered, so that Undo and Redo of one are followed.
const REMEMBERED: usize = 100;

/// The last merge by tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TreeResult {
    /// Base, ours and theirs as they were merged.
    sources: [String; 3],
    family: Family,
    /// What is taken for each conflict.
    takes: Vec<Take>,
    conflicts: Vec<TreeConflict>,
    conflict_count: usize,
    from_theirs: usize,
    left_out: Vec<String>,
    /// The text the result document has from the merge: it is only written into while it has this.
    written: String,
    /// The choices made before, each with a hash of the text it gave.
    history: Vec<(Vec<Take>, u64)>,
    /// The result document has `written`.
    untouched: bool,
}

fn hash(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// The family the three are all of, if they are.
pub(crate) fn family(languages: [Language; 3]) -> Option<Family> {
    let [base, ours, theirs] = languages.map(family_of);
    (base == ours && ours == theirs).then_some(ours)
}

/// Merge the three by tree. The error says why it cannot be done.
pub(crate) fn merge(sources: &[String; 3], family: Family, takes: &[Take]) -> Result<TreeMerge, String> {
    let [base, ours, theirs] = sources;
    merge_trees(base, ours, theirs, family, &|n| takes.get(n).copied().unwrap_or(Take::Ours)).map_err(|e| e.to_string())
}

impl TreeResult {
    pub(crate) fn new(sources: [String; 3], family: Family, merged: TreeMerge) -> Self {
        let takes = vec![Take::Ours; merged.conflict_count];
        Self {
            sources,
            family,
            history: vec![(takes.clone(), hash(&merged.text))],
            takes,
            conflicts: merged.conflicts,
            conflict_count: merged.conflict_count,
            from_theirs: merged.from_theirs,
            left_out: merged.left_out,
            written: merged.text,
            untouched: true,
        }
    }

    fn choose(&mut self, takes: Vec<Take>) {
        for (conflict, take) in self.conflicts.iter_mut().zip(&takes) {
            // (There may be no base to take: what the merge took then stays listed.)
            conflict.taken = if *take == Take::Base && conflict.base.is_none() { Take::Ours } else { *take };
        }
        self.takes = takes;
    }

    /// The result document now has `text`: after Undo or Redo of a choice, the list says that choice again.
    pub(crate) fn follow(&mut self, text: &str) {
        if text == self.written {
            self.untouched = true;
            return;
        }
        let now = hash(text);
        match self.history.iter().rev().find(|(_, h)| *h == now).map(|(t, _)| t.clone()) {
            Some(takes) => {
                self.choose(takes);
                self.written = text.to_owned();
                self.untouched = true;
            }
            None => self.untouched = false,
        }
    }
}

/// The part of `old` to replace, and with what, to make it `new`.
fn difference<'a>(old: &str, new: &'a str) -> (std::ops::Range<usize>, &'a str) {
    let mut start = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(start) && new.is_char_boundary(start)) {
        start = start.saturating_sub(1);
    }
    let room = old.len().min(new.len()) - start;
    let mut end = old.bytes().rev().zip(new.bytes().rev()).take(room).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(old.len() - end) && new.is_char_boundary(new.len() - end)) {
        end = end.saturating_sub(1);
    }
    (start..old.len() - end, new.get(start..new.len() - end).unwrap_or_default())
}

impl XmlCraftApp {
    /// Take `take` for conflict `n` of the merge result in document `id`.
    pub(crate) fn settle_tree_conflict(&mut self, id: u64, n: usize, take: Take) {
        let Some(result) = self.compare.tree_result_mut() else { return };
        let mut takes = result.takes.clone();
        let Some(slot) = takes.get_mut(n) else { return };
        *slot = take;
        let merged = match merge(&result.sources, result.family, &takes) {
            Ok(merged) => merged,
            Err(why) => {
                self.status = why;
                return;
            }
        };
        let written = result.written.clone();
        let Some(doc) = self.session.position_of(id).and_then(|i| self.session.document_mut(i)) else { return };
        if doc.editor().text() != written {
            self.status = tl!("The merged document changed since: merge again.").to_owned();
            return;
        }
        let (range, text) = difference(&written, &merged.text);
        doc.editor_mut().break_undo_group();
        if doc.editor_mut().apply_edits(&[xmlcraft_text::Edit { range, text: text.to_owned() }]) {
            doc.editor_mut().break_undo_group();
        }
        let now = doc.editor().text();
        if let Some(result) = self.compare.tree_result_mut() {
            result.choose(takes.clone());
            if result.history.len() >= REMEMBERED {
                result.history.remove(0);
            }
            result.history.push((takes, hash(&now)));
            result.written = now;
        }
    }
}

/// What a click in the list asked for.
pub(crate) enum TreeClick {
    Settle(usize, Take),
    Save,
}

fn preview(text: Option<&str>) -> String {
    let Some(text) = text else { return tl!("(not there)").to_owned() };
    let lines: Vec<&str> = text.lines().collect();
    let mut shown: String = lines.iter().take(PREVIEW_LINES).map(|l| l.chars().take(200).collect::<String>()).collect::<Vec<_>>().join("\n");
    if lines.len() > PREVIEW_LINES {
        shown.push_str(&fmt(tl!("\n… {count} more lines"), &[("count", &(lines.len() - PREVIEW_LINES).to_string())]));
    }
    shown
}

/// The result of the last merge by tree, under a summary and Save result.
pub(crate) fn results(ui: &mut egui::Ui, result: &TreeResult, name: &str) -> Option<TreeClick> {
    let mut click = None;
    let untouched = result.untouched;
    ui.horizontal_wrapped(|ui| {
        let counter = match result.conflict_count {
            0 => tl!("No conflicts").to_owned(),
            1 => tl!("1 conflict").to_owned(),
            n => fmt(tl!("{count} conflicts"), &[("count", &n.to_string())]),
        };
        ui.label(egui::RichText::new(counter).font(crate::theme::medium(12.5)));
        if kit::pill_sized(ui, kit::PillKind::Secondary, Some("save"), tl!("Save result"), kit::TOOL_CONTROL).clicked() {
            click = Some(TreeClick::Save);
        }
        let changes = result.from_theirs.to_string();
        let summary = match result.from_theirs {
            0 => tl!("in {name}: ours, with nothing to add from theirs."),
            1 => tl!("in {name}: ours with 1 change of theirs made in it."),
            _ => tl!("in {name}: ours with {count} changes of theirs made in it."),
        };
        kit::help(ui, &fmt(summary, &[("name", name), ("count", &changes)]));
    });
    for note in &result.left_out {
        kit::banner(ui, Tone::Warn, note);
    }
    if result.conflicts.is_empty() {
        return click;
    }
    if !untouched {
        kit::help(ui, tl!("The merged document changed since: merge again."));
    }
    let t = crate::theme::Tokens::get(ui.ctx());
    egui::ScrollArea::vertical().id_salt("xmlcraft-merge-tree-conflicts").auto_shrink([false, false]).show(ui, |ui| {
        for (n, conflict) in result.conflicts.iter().enumerate().take(SHOWN) {
            kit::card(ui, false, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let title = fmt(tl!("Conflict {n} · {path}"), &[("n", &(n + 1).to_string()), ("path", &conflict.path)]);
                    ui.label(egui::RichText::new(title).font(crate::theme::medium(12.5)));
                    for (take, label) in [(Take::Ours, tl!("Keep ours")), (Take::Theirs, tl!("Take theirs")), (Take::Base, tl!("Take base"))] {
                        let enabled = untouched && (take != Take::Base || conflict.base.is_some());
                        let button = egui::Button::selectable(conflict.taken == take, label);
                        if ui.add_enabled(enabled, button).clicked() && conflict.taken != take {
                            click = Some(TreeClick::Settle(n, take));
                        }
                    }
                });
                ui.columns(3, |columns| {
                    let parts = [(tl!("Ours"), &conflict.ours), (tl!("Base"), &conflict.base), (tl!("Theirs"), &conflict.theirs)];
                    for (column, (title, text)) in columns.iter_mut().zip(parts) {
                        column.label(egui::RichText::new(title).font(crate::theme::medium(11.5)).color(t.text_muted));
                        column.spacing_mut().item_spacing.y = 0.0;
                        for line in preview(text.as_deref()).lines() {
                            column.add(
                                egui::Label::new(egui::RichText::new(line).font(egui::FontId::monospace(12.0)).color(t.text))
                                    .wrap_mode(egui::TextWrapMode::Truncate),
                            );
                        }
                    }
                });
            });
            ui.add_space(4.0);
        }
        if result.conflict_count > SHOWN.min(result.conflicts.len()) {
            let shown = SHOWN.min(result.conflicts.len()).to_string();
            kit::help(ui, &fmt(tl!("The first {shown} are listed."), &[("shown", &shown)]));
        }
    });
    click
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_undone_is_said_again_and_an_edit_by_hand_is_noticed() {
        let sources = ["<a v='1'/>", "<a v='2'/>", "<a v='3'/>"].map(str::to_owned);
        let merged = merge(&sources, Family::Xml, &[]).expect("merges");
        let mut result = TreeResult::new(sources.clone(), Family::Xml, merged);
        let theirs = merge(&sources, Family::Xml, &[Take::Theirs]).expect("merges").text;
        result.choose(vec![Take::Theirs]);
        result.history.push((vec![Take::Theirs], hash(&theirs)));
        result.written = theirs.clone();
        // Undo, then Redo, then typing.
        result.follow("<a v='2'/>");
        assert!(result.untouched && result.conflicts[0].taken == Take::Ours);
        result.follow(&theirs);
        assert!(result.untouched && result.conflicts[0].taken == Take::Theirs);
        result.follow("<a v='9'/>");
        assert!(!result.untouched);
    }

    #[test]
    fn the_difference_of_two_texts_is_one_range_at_characters() {
        for (old, new) in [("abc", "abc"), ("abc", "aXc"), ("aaa", "aaaa"), ("aé!", "aè!"), ("", "x"), ("x", ""), ("<a b='1'/>", "<a b='22'/>")] {
            let (range, text) = difference(old, new);
            let mut made = old.to_owned();
            made.replace_range(range, text);
            assert_eq!(made, new, "{old} → {new}");
        }
    }
}
