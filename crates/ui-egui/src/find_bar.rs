//! The find and replace bar above the editor: what to look for, the options, how many matches there are, and next/previous/replace.
//!
//! The search itself is the editor crate's (`xmlcraft_editor::find`); this is the state of the bar and how it is drawn. All the matches
//! are shown in the editor (the styler's highlights), and the bar says which one is selected out of how many.

use std::ops::Range;
use std::sync::Arc;

use egui::{Key, vec2};
use xmlcraft_editor::Editor;
use xmlcraft_editor::find::{Direction, MAX_MATCHES, Matcher, Query, QueryError, Refused};
use xmlcraft_text::Side;

use crate::XmlCraftApp;
use crate::editor_view::Matches;
use crate::i18n::{fmt, plural, tl};
use crate::kit;
use crate::theme::{self, Tokens};
use crate::{icons, widgets};

/// Documents larger than this are not searched for a live match count (it would read the whole text after every edit).
const COUNT_UP_TO: usize = 4 * 1024 * 1024;

/// The matches in one version of one document for one query: what the bar's counter is worked out from.
#[derive(Clone, Debug)]
pub(crate) struct FindStats {
    document: u64,
    version: u64,
    query: Query,
    /// The part of the text looked through, with Find in selection on.
    within: Option<Range<usize>>,
    /// The matches (at most [`MAX_MATCHES`]), in order, and whether there were more.
    matches: Arc<Vec<Range<usize>>>,
    more: bool,
    /// The text was small enough to look through (otherwise `matches` is empty and the bar does not count).
    counted: bool,
}

/// The part of a document that Find and Replace are kept in (Find in selection).
#[derive(Clone, Debug)]
struct Scope {
    document: u64,
    /// The version of the text that `range` is a place in.
    version: u64,
    range: Range<usize>,
}

#[derive(Default)]
pub(crate) struct FindBar {
    pub open: bool,
    pub show_replace: bool,
    pub query: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    /// Give the keyboard to the find box in the next frame (the bar was just opened or asked for again).
    pub focus: bool,
    /// The same for the replacement box (Enter in it replaces and stays there).
    focus_replacement: bool,
    /// The query as compiled; changes with the text and the options. Shared, so a frame hands it on without compiling it again.
    compiled: Option<(Query, Result<Arc<Matcher>, QueryError>)>,
    stats: Option<FindStats>,
    scope: Option<Scope>,
}

impl FindBar {
    /// Where Find is kept in this document, after following what has been changed since it was last asked. It is forgotten when that
    /// cannot be followed, or when nothing of it is left.
    pub fn scope_in(&mut self, document: u64, editor: &Editor) -> Option<Range<usize>> {
        let scope = self.scope.as_mut().filter(|scope| scope.document == document)?;
        if scope.version != editor.version() {
            let range = editor.shift_since(scope.version).map(|shift| {
                // What is typed or written at the edges belongs to it, as what replaces its first or last match does.
                shift.map(scope.range.start, Side::Before)..shift.map(scope.range.end, Side::After)
            });
            match range {
                Some(range) if !range.is_empty() => {
                    scope.range = range;
                    scope.version = editor.version();
                }
                _ => {
                    self.scope = None;
                    return None;
                }
            }
        }
        Some(scope.range.clone())
    }

    /// The compiled search as it applies to this document: kept in the selection when that is asked for.
    fn matcher_in(&mut self, document: u64, editor: &Editor) -> Option<Arc<Matcher>> {
        let scope = self.scope_in(document, editor);
        let matcher = self.matcher()?;
        Some(match scope {
            Some(range) => Arc::new(matcher.kept_within(range)),
            None => matcher.clone(),
        })
    }

    fn current_query(&self) -> Query {
        Query { pattern: self.query.clone(), regex: self.regex, case_sensitive: self.case_sensitive, whole_word: self.whole_word }
    }

    /// The compiled search for what is typed, if it is a valid one. Empty text is no search.
    pub fn matcher(&mut self) -> Option<&Arc<Matcher>> {
        let query = self.current_query();
        if self.compiled.as_ref().is_none_or(|(compiled_for, _)| *compiled_for != query) {
            let result = Matcher::new(&query).map(Arc::new);
            self.compiled = Some((query, result));
        }
        self.compiled.as_ref().and_then(|(_, result)| result.as_ref().ok())
    }

    /// What the editor highlights for the typed query in this version of this document, if the bar is open and has worked it out: the
    /// matches the counter counts and Next goes to, or, in a text too large to count, what each line shown has.
    pub fn shown_matches(&self, document: u64, version: u64) -> Option<Matches> {
        let stats = self.stats.as_ref().filter(|s| self.open && s.document == document && s.version == version && s.query == self.current_query())?;
        if stats.counted {
            return Some(Matches::Ranges(stats.matches.clone()));
        }
        self.compiled.as_ref().and_then(|(_, result)| result.as_ref().ok()).map(|matcher| Matches::Lines(matcher.clone()))
    }

    /// Why the typed query cannot be used (not for an empty one: that is just no search).
    fn error(&mut self) -> Option<String> {
        let _ = self.matcher();
        match self.compiled.as_ref().map(|(_, r)| r) {
            Some(Err(QueryError::Invalid(message))) => Some(message.clone()),
            _ => None,
        }
    }
}

/// The hint of a Replace field, for the way the search looks: `new text` for text, `new word` for whole words, and for a regular
/// expression how to use its groups, from `matcher` (the pattern compiled, when it is valid): its first group by number (`hello $1`)
/// or, when that one has a name, by name (`hello ${name}`); `new text` when it has none. The Search tool window and the find bar share it.
pub(crate) fn replacement_hint(query: &Query, matcher: Option<&Matcher>) -> String {
    let hello = |group: &str| fmt(tl!("hello {group}"), &[("group", group)]);
    if !query.regex {
        return if query.whole_word { tl!("new word") } else { tl!("new text") }.to_owned();
    }
    let Some(matcher) = matcher else { return hello("$1") };
    match matcher.first_group() {
        None => tl!("new text").to_owned(),
        Some(Some(name)) => hello(&format!("${{{name}}}")),
        Some(None) => hello("$1"),
    }
}

/// Why nothing was replaced.
fn refused_text(refused: &Refused) -> String {
    match refused {
        Refused::NoSuchGroup(name) => fmt(tl!("The pattern has no group {name}: nothing was replaced"), &[("name", name)]),
        Refused::TooManyMatches => fmt(tl!("More than {n} matches: nothing was replaced"), &[("n", &MAX_MATCHES.to_string())]),
        Refused::TooMuchText => fmt(
            tl!("The replacements would be more than {n} MiB: nothing was replaced"),
            &[("n", &(xmlcraft_editor::find::MAX_REPLACED_BYTES / (1024 * 1024)).to_string())],
        ),
    }
}

/// How a replacement refers to the groups of a regular expression (the regex crate's syntax), in one line.
pub(crate) fn group_help() -> &'static str {
    tl!("$1 · ${1} · ${name} group · $0 whole match · $$ a dollar sign")
}

impl XmlCraftApp {
    /// Show the bar (with the replace row when `replace`) and give it the keyboard. A selection on one line is put into the find box; one
    /// over several lines is what Find and Replace are kept in (typing would otherwise move the selection before it could be asked for).
    pub(crate) fn open_find(&mut self, replace: bool) {
        self.find.open = true;
        self.find.focus = true;
        self.find.show_replace |= replace;
        if let Some(doc) = self.session.active_document() {
            let selection = doc.editor().primary();
            if selection.is_empty() {
                return;
            }
            let buffer = doc.editor().buffer();
            if buffer.line_of(selection.start()) != buffer.line_of(selection.end()) {
                self.find.scope = Some(Scope { document: doc.id(), version: doc.editor().version(), range: selection.start()..selection.end() });
            } else if let Ok(text) = buffer.slice(selection.start()..selection.end())
                && text.chars().count() <= 200
            {
                // In a regular-expression search the selected text is looked for as it is, not as a pattern.
                self.find.query = if self.find.regex { xmlcraft_editor::find::escape(&text) } else { text };
            }
        }
    }

    pub(crate) fn close_find(&mut self) {
        self.find.open = false;
        self.find.stats = None;
        self.find.scope = None;
        self.focus_editor = true;
    }

    /// Select the next or previous match of the typed query (opening the bar when there is none yet).
    pub(crate) fn find_step(&mut self, direction: Direction) {
        // With a query typed before, F3 goes on with it even though the bar was closed; with none (or one that does not work) the bar opens.
        if self.find.query.is_empty() || self.find.matcher().is_none() {
            self.open_find(false);
            return;
        }
        let Some(doc) = self.session.active_document_mut() else { return };
        let Some(matcher) = self.find.matcher_in(doc.id(), doc.editor()) else { return };
        if doc.editor_mut().select_match(&matcher, direction).is_none() {
            self.status = fmt(tl!("No matches for “{text}”"), &[("text", &self.find.query)]);
        }
    }

    /// Replace the selected match and select the next one (the Replace button).
    pub(crate) fn replace_one(&mut self) {
        let replacement = self.find.replacement.clone();
        let Some(doc) = self.session.active_document_mut() else { return };
        let Some(matcher) = self.find.matcher_in(doc.id(), doc.editor()) else { return };
        if let Err(refused) = doc.editor_mut().replace_next(&matcher, &replacement) {
            self.status = refused_text(&refused);
        }
    }

    /// Replace every match (the Replace All button), and say how many.
    pub(crate) fn replace_everything(&mut self) {
        let replacement = self.find.replacement.clone();
        let Some(doc) = self.session.active_document_mut() else { return };
        let Some(matcher) = self.find.matcher_in(doc.id(), doc.editor()) else { return };
        self.status = match doc.editor_mut().replace_all(&matcher, &replacement, false) {
            Ok(0) => fmt(tl!("No matches for “{text}”"), &[("text", &self.find.query)]),
            Ok(n) => plural(n, tl!("Replaced {count} match"), tl!("Replaced {count} matches")),
            Err(refused) => refused_text(&refused),
        };
    }

    /// ⌘⇧L: a caret on every match of the typed query, or of the selected text (or word) when nothing is typed.
    pub(crate) fn select_all_occurrences(&mut self) {
        let typed = self.find.open && !self.find.query.is_empty();
        if !typed && self.select_declared_occurrences() {
            return;
        }
        // A query that is typed but does not work selects nothing: the occurrences of something else would be a surprise.
        let Some(doc) = self.session.active_document_mut() else { return };
        let matcher = if typed {
            let Some(matcher) = self.find.matcher_in(doc.id(), doc.editor()) else { return };
            Some(matcher)
        } else {
            None
        };
        let matcher = matcher.or_else(|| {
            let editor = doc.editor_mut();
            if editor.primary().is_empty() {
                editor.select_next_occurrence();
            }
            let primary = editor.primary();
            let text = editor.buffer().slice(primary.start()..primary.end()).ok()?;
            Matcher::new(&Query::text(&text)).ok().map(Arc::new)
        });
        if let Some(matcher) = matcher
            && doc.editor_mut().select_all_matches(&matcher).is_none()
        {
            self.status = fmt(tl!("More than {n} matches: no carets were added"), &[("n", &MAX_MATCHES.to_string())]);
        }
    }

    /// In a DTD file the occurrences of a name are the places that name the same thing: not the word in a comment, or an attribute
    /// value that happens to read the same. False when the caret is on no such name.
    fn select_declared_occurrences(&mut self) -> bool {
        let Some(doc) = self.session.active_document_mut() else { return false };
        if doc.language() != xmlcraft_engine::language::Language::Dtd {
            return false;
        }
        let text = doc.editor().text();
        let at = doc.editor().primary().start();
        let Some(found) = xmlcraft_engine::guard(|| xmlcraft_engine::dtd_refs::occurrences(&text, at)).ok().flatten() else { return false };
        if found.ranges.is_empty() || found.partial {
            return false;
        }
        let selections: Vec<xmlcraft_text::Selection> =
            found.ranges.iter().map(|r| xmlcraft_text::Selection { anchor: r.start, head: r.end }).collect();
        doc.editor_mut().set_selections(&selections);
        self.status = fmt(
            tl!("Selected the places of the {kind} {name}: {n}"),
            &[("kind", found.kind), ("name", &found.name), ("n", &selections.len().to_string())],
        );
        true
    }

    /// How many matches the typed query has in the document being shown (and whether there are more), and which one is selected
    /// (counted from 1). The matches are found again only when the text or the query changed.
    fn find_summary(&mut self) -> Option<(usize, bool, Option<usize>)> {
        let query = self.find.current_query();
        let doc = self.session.active_document()?;
        let (document, version) = (doc.id(), doc.editor().version());
        let within = self.find.scope_in(document, doc.editor());
        let matcher = self.find.matcher_in(document, doc.editor())?;
        let fresh =
            self.find.stats.as_ref().is_some_and(|s| s.document == document && s.version == version && s.query == query && s.within == within);
        if !fresh {
            let len = doc.editor().buffer().len();
            let counted = len <= COUNT_UP_TO;
            let (matches, more) = if counted { matcher.find_all(&doc.editor().text(), 0..len, MAX_MATCHES) } else { (Vec::new(), true) };
            self.find.stats = Some(FindStats { document, version, query, within, matches: Arc::new(matches), more, counted });
        }
        let stats = self.find.stats.as_ref()?;
        let selection = doc.editor().primary();
        let current = stats
            .matches
            .binary_search_by_key(&selection.start(), |m| m.start)
            .ok()
            .filter(|i| stats.matches.get(*i).is_some_and(|m| m.end == selection.end()))
            .map(|i| i + 1);
        Some((stats.matches.len(), stats.more, current))
    }

    /// Draw the bar above the editor. Returns nothing: what the user does is carried out at once.
    pub(crate) fn find_bar(&mut self, ui: &mut egui::Ui) {
        if !self.find.open {
            return;
        }
        let t = Tokens::get(ui.ctx());
        // The two fields are the same width, so that they line up; they give way in a narrow window, down to a few characters, so that the
        // buttons after them stay in reach (the rest of a row is about 350 points).
        let field_width = (ui.available_width() - 420.0).clamp(48.0, 340.0);
        let before = self.find.current_query();
        // Whether the switch for the selection is on, and whether it could be turned on.
        let (scoped, selected) = match self.session.active_document() {
            Some(doc) => (self.find.scope_in(doc.id(), doc.editor()).is_some(), !doc.editor().primary().is_empty()),
            None => (false, false),
        };
        let mut keep_to_selection = scoped;
        let stats = self.find_summary();
        let error = self.find.error();
        let mut action: Option<Action> = None;
        egui::Frame::NONE.fill(t.panel).stroke(egui::Stroke::new(1.0, t.divider)).inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            ui.horizontal(|ui| {
                icons::paint(ui, egui::Rect::from_min_size(ui.cursor().min + vec2(0.0, 7.0), vec2(16.0, 16.0)), "search", 15.0, t.text_muted);
                ui.add_space(20.0);
                let field = ui.add(
                    widgets::line(&mut self.find.query).id(egui::Id::unique("xmlcraft-find-query")).hint_text(tl!("Find")).desired_width(field_width),
                );
                widgets::name_for_assistive_technology(ui, &field, tl!("Find"));
                if std::mem::take(&mut self.find.focus) {
                    field.request_focus();
                }
                // A single-line field gives up the keyboard at Enter and at Escape, in the frame of the key.
                if field.lost_focus() || field.has_focus() {
                    let (enter, escape, shift) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape), i.modifiers.shift));
                    if escape {
                        action = Some(Action::Close);
                    } else if enter && field.lost_focus() {
                        action = Some(Action::Step(if shift { Direction::PREVIOUS } else { Direction::NEXT }));
                    }
                }
                kit::mark_toggle(ui, &mut self.find.case_sensitive, "Aa", tl!("Match case"));
                kit::mark_toggle(ui, &mut self.find.whole_word, "W", tl!("Whole word"));
                kit::mark_toggle(ui, &mut self.find.regex, ".*", tl!("Regular expression"));
                ui.add_enabled_ui(scoped || selected, |ui| kit::mark_toggle(ui, &mut keep_to_selection, "Sel", tl!("Find in selection")));
                let summary = match (&error, stats, self.find.query.is_empty()) {
                    (_, _, true) => String::new(),
                    (Some(message), _, _) => message.clone(),
                    (None, Some((0, false, _)), _) => tl!("No results").to_owned(),
                    // A text too large to count (it is not read after every edit): matches are still found and highlighted.
                    (None, Some((0, true, _)), _) => tl!("Too large to count").to_owned(),
                    (None, Some((count, more, current)), _) => {
                        let total = if more { format!("{count}+") } else { count.to_string() };
                        match current {
                            Some(i) => fmt(tl!("{i} of {total}"), &[("i", &i.to_string()), ("total", &total)]),
                            None => fmt(tl!("{total} matches"), &[("total", &total)]),
                        }
                    }
                    (None, None, _) => String::new(),
                };
                let color = if error.is_some() {
                    crate::editor_view::SyntaxTokens::for_kind(t.kind).error
                } else if summary == tl!("No results") {
                    crate::editor_view::SyntaxTokens::for_kind(t.kind).warning
                } else {
                    t.text_muted
                };
                // The count has room of its own, so that the controls after it do not move as the numbers change.
                ui.add_sized(vec2(84.0, 26.0), egui::Label::new(egui::RichText::new(summary).font(theme::medium(12.0)).color(color)).truncate());
                for (icon, name, step) in
                    [("chevron-up", tl!("Previous match"), Direction::PREVIOUS), ("chevron-down", tl!("Next match"), Direction::NEXT)]
                {
                    if icons::button(ui, icon, 26.0, false, name).clicked() {
                        action = Some(Action::Step(step));
                    }
                }
                let (swap_icon, swap) = if self.find.show_replace { ("chevron-up", tl!("Hide replace")) } else { ("replace", tl!("Show replace")) };
                if icons::button(ui, swap_icon, 26.0, self.find.show_replace, swap).clicked() {
                    self.find.show_replace = !self.find.show_replace;
                }
                if icons::button(ui, "x", 26.0, false, tl!("Close")).clicked() {
                    action = Some(Action::Close);
                }
            });
            if self.find.show_replace {
                let query = self.find.current_query();
                let hint = replacement_hint(&query, self.find.matcher().map(|m| m.as_ref()));
                ui.horizontal(|ui| {
                    icons::paint(ui, egui::Rect::from_min_size(ui.cursor().min + vec2(0.0, 7.0), vec2(16.0, 16.0)), "replace", 15.0, t.text_muted);
                    ui.add_space(20.0);
                    let field = ui.add(
                        widgets::line(&mut self.find.replacement)
                            .id(egui::Id::unique("xmlcraft-find-replacement"))
                            .hint_text(hint.as_str())
                            .desired_width(field_width),
                    );
                    widgets::name_for_assistive_technology(ui, &field, tl!("Replace with"));
                    if std::mem::take(&mut self.find.focus_replacement) {
                        field.request_focus();
                    }
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        action = Some(Action::Replace);
                        self.find.focus_replacement = true; // Enter replaces and stays in the box, as Enter in the find box stays there
                    }
                    if kit::pill_sized(ui, kit::PillKind::Secondary, None, tl!("Replace"), 28.0).clicked() {
                        action = Some(Action::Replace);
                    }
                    if kit::pill_sized(ui, kit::PillKind::Secondary, None, tl!("Replace All"), 28.0).clicked() {
                        action = Some(Action::ReplaceAll);
                    }
                });
            }
        });
        if keep_to_selection != scoped {
            self.find.scope = self.session.active_document().filter(|_| keep_to_selection).map(|doc| {
                let selection = doc.editor().primary();
                Scope { document: doc.id(), version: doc.editor().version(), range: selection.start()..selection.end() }
            });
        }
        // A switch of the bar leaves the keyboard in the find box, where it was.
        let options = |query: &Query| (query.case_sensitive, query.whole_word, query.regex);
        if keep_to_selection != scoped || options(&self.find.current_query()) != options(&before) {
            self.find.focus = true;
        }
        match action {
            Some(Action::Close) => self.close_find(),
            Some(Action::Step(direction)) => {
                self.find.focus = true; // the keyboard stays in the bar while stepping through the matches
                self.find_step(direction);
            }
            Some(Action::Replace) => self.replace_one(),
            Some(Action::ReplaceAll) => self.replace_everything(),
            None => {
                // What was typed (or an option) changed: go to the first match at or after the caret, so the search follows the typing.
                if (self.find.current_query() != before || (keep_to_selection && !scoped))
                    && let Some(doc) = self.session.active_document_mut()
                    && let Some(matcher) = self.find.matcher_in(doc.id(), doc.editor())
                {
                    doc.editor_mut().select_match_at_or_after_caret(&matcher);
                }
            }
        }
    }
}

enum Action {
    Close,
    Step(Direction),
    Replace,
    ReplaceAll,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_replace_hint_follows_the_search_mode_and_the_groups() {
        let hint = |pattern: &str, regex, whole_word| {
            let query = Query { pattern: pattern.to_owned(), regex, case_sensitive: true, whole_word };
            replacement_hint(&query, Matcher::new(&query).ok().as_ref())
        };
        assert_eq!(hint("ab", false, false), "new text");
        assert_eq!(hint("ab", false, true), "new word");
        assert_eq!(hint(r"<(\w+)>", true, false), "hello $1");
        assert_eq!(hint(r"<(?<tag>\w+)>(\d)", true, true), "hello ${tag}", "the first group, by its name");
        assert_eq!(hint(r"<(\w+)(?<n>\d)", true, false), "hello $1", "the first group has no name");
        assert_eq!(hint(r"\d+", true, false), "new text", "no groups to use");
        assert_eq!(hint("(", true, false), "hello $1", "not valid yet: still how groups are used");
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // a list of ranges with one range in it is what is being compared
    fn what_the_editor_highlights_depends_on_whether_the_text_could_be_counted() {
        let mut bar = FindBar { open: true, query: "ab".into(), ..FindBar::default() };
        assert!(bar.matcher().is_some());
        let query = bar.current_query();
        let stats =
            |counted| FindStats { document: 1, version: 2, query: query.clone(), within: None, matches: Arc::new(vec![0..2]), more: false, counted };
        bar.stats = Some(stats(true));
        assert!(matches!(bar.shown_matches(1, 2), Some(Matches::Ranges(r)) if *r == vec![0..2]));
        // Too large to count: the matches are looked for on the lines that are drawn.
        bar.stats = Some(stats(false));
        assert!(matches!(bar.shown_matches(1, 2), Some(Matches::Lines(_))));
        // Never for another version or document, or with the bar closed, or for a query that was changed since.
        assert!(bar.shown_matches(1, 3).is_none() && bar.shown_matches(2, 2).is_none());
        bar.query = "abc".into();
        assert!(bar.shown_matches(1, 2).is_none());
        bar.query = "ab".into();
        bar.open = false;
        assert!(bar.shown_matches(1, 2).is_none());
    }
}
