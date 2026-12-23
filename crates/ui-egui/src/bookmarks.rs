//! Bookmarks in the shell: the commands and the list to jump from. The bookmarks themselves belong to the editor
//! (`xmlcraft_editor`): they move with the text and live as long as the document is open.

use egui::epaint::text::{ByteIndex, LayoutJob, LayoutSection, TextFormat};
use egui::{Align2, Key, Modifiers, Rect, Sense, pos2, vec2};

use crate::dialog::Dialog;
use crate::i18n::{fmt, plural, tl};
use crate::kit::{self, PillKind};
use crate::theme::{self, Tokens};
use crate::{XmlCraftApp, icons, widgets};

/// The height of a row of the list.
const ROW: f32 = 30.0;
/// The most characters of a line that a row of the list reads.
const PREVIEW_CHARS: usize = 200;

/// What the Bookmarks list keeps while it is open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BookmarkList {
    selected: usize,
    /// The selected row is scrolled into view (the keys moved it).
    follow: bool,
}

/// One bookmarked line of an open document.
struct Entry {
    document: u64,
    name: String,
    line: usize,
    text: String,
}

/// The start of a line's text without its indent, cut at [`PREVIEW_CHARS`] characters.
fn preview(editor: &xmlcraft_editor::Editor, line: usize) -> String {
    let buffer = editor.buffer();
    let Some(range) = buffer.line_range(line) else { return String::new() };
    let from = editor.bookmark_offset(line);
    // (Cut in bytes first: a line can be megabytes, and the cut is put back onto a character boundary.)
    let mut to = range.end.min(from.saturating_add(PREVIEW_CHARS * 4));
    while to > from && !buffer.is_boundary(to) {
        to -= 1;
    }
    let text = buffer.slice(from..to).unwrap_or_default();
    text.chars().take(PREVIEW_CHARS).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// The bookmarks of the open documents: the document being shown first, the others in tab order.
fn entries(app: &XmlCraftApp) -> Vec<Entry> {
    let active = app.session.active_document().map(|d| d.id());
    let documents = app.session.documents();
    let shown = documents.iter().filter(|d| Some(d.id()) == active);
    let others = documents.iter().filter(|d| Some(d.id()) != active);
    shown
        .chain(others)
        .flat_map(|doc| {
            doc.editor().bookmarked_lines().into_iter().map(move |line| Entry {
                document: doc.id(),
                name: doc.name().to_owned(),
                line,
                text: preview(doc.editor(), line),
            })
        })
        .collect()
}

impl XmlCraftApp {
    /// Edit ▸ Bookmarks ▸ Toggle Bookmark: the lines of the carets.
    pub(crate) fn toggle_bookmark(&mut self) {
        let Some(doc) = self.session.active_document_mut() else { return };
        let editor = doc.editor_mut();
        let line = editor.buffer().line_of(editor.primary().head()).saturating_add(1);
        let carets = editor.carets().len();
        self.status = match editor.toggle_bookmarks_at_carets() {
            Ok(true) if carets > 1 => tl!("Bookmarked the lines of the carets").to_owned(),
            Ok(true) => fmt(tl!("Bookmarked line {line}"), &[("line", &line.to_string())]),
            Ok(false) if carets > 1 => tl!("Removed the bookmarks of the lines of the carets").to_owned(),
            Ok(false) => fmt(tl!("Removed the bookmark of line {line}"), &[("line", &line.to_string())]),
            Err(_) => fmt(tl!("A document holds at most {count} bookmarks"), &[("count", &xmlcraft_editor::MAX_BOOKMARKS.to_string())]),
        };
    }

    /// Edit ▸ Bookmarks ▸ Next Bookmark and Previous Bookmark, wrapping round.
    pub(crate) fn step_bookmark(&mut self, forward: bool) {
        let Some(doc) = self.session.active_document() else { return };
        let editor = doc.editor();
        let line = editor.buffer().line_of(editor.primary().head());
        let found = if forward { editor.next_bookmark(line) } else { editor.previous_bookmark(line) };
        let Some(found) = found else {
            self.status = tl!("No bookmarks in this document").to_owned();
            return;
        };
        let lines = editor.bookmarked_lines();
        let number = lines.iter().position(|&l| l == found).map_or(1, |i| i + 1);
        let id = doc.id();
        self.status = fmt(tl!("Bookmark {n} of {total}"), &[("n", &number.to_string()), ("total", &lines.len().to_string())]);
        self.go_to_bookmark(id, found);
    }

    /// Edit ▸ Bookmarks ▸ Remove All Bookmarks, in the document being shown.
    pub(crate) fn clear_bookmarks(&mut self) {
        let Some(doc) = self.session.active_document_mut() else { return };
        let count = doc.editor_mut().clear_bookmarks();
        self.status = if count == 0 {
            tl!("No bookmarks in this document").to_owned()
        } else {
            plural(count, tl!("Removed {count} bookmark"), tl!("Removed {count} bookmarks"))
        };
    }

    /// Show document `id` with the caret on the bookmarked `line`, near the top of the view.
    pub(crate) fn go_to_bookmark(&mut self, id: u64, line: usize) {
        let Some(index) = self.session.position_of(id) else { return };
        self.session.set_active(Some(index));
        let Some(doc) = self.session.active_document() else { return };
        let at = doc.editor().bookmark_offset(line);
        self.jump_to(at..at);
        if let Some(view) = self.views.get_mut(&id) {
            view.view.scroll_to_line(line.saturating_sub(3));
        }
    }

    /// Edit ▸ Bookmarks ▸ Show Bookmarks…
    pub(crate) fn open_bookmarks(&mut self) {
        // Not over a question that is being asked: its answer would be lost.
        if self.dialog.is_some() {
            return;
        }
        let entries = entries(self);
        // Starts on the caret's own bookmark, or the next one after it.
        let selected = self.session.active_document().map_or(0, |doc| {
            let line = doc.editor().buffer().line_of(doc.editor().primary().head());
            let id = doc.id();
            entries.iter().position(|e| e.document == id && e.line >= line).unwrap_or(0)
        });
        self.dialog = Some(Dialog::Bookmarks(BookmarkList { selected, follow: true }));
    }

    pub(crate) fn show_bookmarks(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Bookmarks(mut list)) = self.dialog.take() else { return };
        let entries = entries(self);
        let last = entries.len().saturating_sub(1);
        list.selected = list.selected.min(last);
        // The keys of the list, taken before anything else can read them.
        let pressed = |key: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let before = list.selected;
        if pressed(Key::ArrowDown) {
            list.selected = list.selected.saturating_add(1).min(last);
        }
        if pressed(Key::ArrowUp) {
            list.selected = list.selected.saturating_sub(1);
        }
        if pressed(Key::PageDown) {
            list.selected = list.selected.saturating_add(10).min(last);
        }
        if pressed(Key::PageUp) {
            list.selected = list.selected.saturating_sub(10);
        }
        if pressed(Key::Home) {
            list.selected = 0;
        }
        if pressed(Key::End) {
            list.selected = last;
        }
        list.follow |= before != list.selected;
        let mut go: Option<usize> = pressed(Key::Enter).then_some(list.selected);
        let mut remove: Option<usize> = (pressed(Key::Delete) || pressed(Key::Backspace)).then_some(list.selected);
        let mut remove_all = false;
        let mut done = false;
        let several = entries.iter().any(|e| Some(e.document) != entries.first().map(|f| f.document));
        let t = Tokens::get(ctx);
        let subtitle = tl!("The marked lines of the open documents. They move with the text and are kept while a document is open.");
        let (_, closed) = kit::dialog(ctx, "xmlcraft-bookmarks", 560.0, "list", tl!("Bookmarks"), subtitle, |ui| {
            if entries.is_empty() {
                let keys = crate::commands::command_shortcut_label(ui.ctx(), "edit.toggle_bookmark");
                widgets::empty_state(
                    ui,
                    8.0,
                    tl!("No bookmarks yet"),
                    &fmt(tl!("Toggle Bookmark ({keys}) marks the caret's line."), &[("keys", &keys)]),
                );
                ui.add_space(kit::GAP);
            }
            let number_font = theme::regular(12.0);
            let numbers = entries.iter().map(|e| e.line).max().unwrap_or(0).saturating_add(1);
            let number_width = widgets::text_width(ui, &fmt(tl!("Ln {line}"), &[("line", &numbers.to_string())]), &number_font);
            ui.spacing_mut().item_spacing.y = 0.0;
            for (index, entry) in entries.iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                if index == list.selected && list.follow {
                    ui.scroll_to_rect(rect, None);
                    list.follow = false;
                }
                let place = fmt(tl!("Ln {line}"), &[("line", &(entry.line + 1).to_string())]);
                let label = fmt(tl!("{text} ({place}, {name})"), &[("text", &entry.text), ("place", &place), ("name", &entry.name)]);
                response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, index == list.selected, &label));
                if response.clicked() {
                    go = Some(index);
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let row = rect.shrink2(vec2(0.0, 1.0));
                if index == list.selected {
                    ui.painter().rect_filled(row, 6.0, t.accent_soft);
                } else if response.hovered() {
                    ui.painter().rect_filled(row, 6.0, t.hover);
                }
                let mid = rect.center().y;
                ribbon(ui, pos2(rect.left() + 12.0, mid - 7.0), t.accent);
                ui.painter().text(pos2(rect.left() + 28.0 + number_width, mid), Align2::RIGHT_CENTER, &place, number_font.clone(), t.text_faint);
                // The button that removes it, at the right of the row, and the document's name before it when more than one is listed.
                let close = Rect::from_center_size(pos2(rect.right() - 16.0, mid), vec2(22.0, 22.0));
                let mut right = close.left() - 8.0;
                if several {
                    let name = cut(ui, &entry.name, number_font.clone(), t.text_faint, 140.0);
                    right -= name.size().x;
                    ui.painter().galley(pos2(right, mid - name.size().y / 2.0), name, t.text_faint);
                    right -= 10.0;
                }
                let text_left = rect.left() + 40.0 + number_width;
                let text = cut(ui, &entry.text, theme::mono(12.5), t.text, right - text_left);
                ui.painter().galley(pos2(text_left, mid - text.size().y / 2.0), text, t.text);
                let remove_name =
                    fmt(tl!("Remove bookmark of line {line} of {name}"), &[("line", &(entry.line + 1).to_string()), ("name", &entry.name)]);
                let button = ui.interact(close, response.id.with("remove"), Sense::click());
                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, remove_name.clone()));
                if button.hovered() {
                    ui.painter().rect_filled(close, 5.0, t.hover);
                }
                icons::paint(ui, close.shrink(5.0), "x", 12.0, if button.hovered() { t.text } else { t.text_faint });
                if theme::hand(button).on_hover_text(tl!("Remove this bookmark")).clicked() {
                    remove = Some(index);
                    go = None;
                }
            }
            if !entries.is_empty() {
                ui.add_space(kit::GAP);
                ui.label(
                    egui::RichText::new(tl!("↑↓ move · Enter goes there · Delete removes · Esc closes"))
                        .font(theme::regular(11.5))
                        .color(t.text_faint),
                );
                match kit::actions(ui, &[(tl!("Go to Bookmark"), PillKind::Primary), (tl!("Remove All"), PillKind::Danger)]) {
                    Some(0) => go = Some(list.selected),
                    Some(_) => remove_all = true,
                    None => {}
                }
            } else if kit::actions(ui, &[(tl!("Done"), PillKind::Primary)]).is_some() {
                done = true;
            }
        });
        if remove_all {
            let ids: Vec<u64> = entries.iter().map(|e| e.document).collect();
            for index in 0..self.session.documents().len() {
                if let Some(doc) = self.session.document_mut(index)
                    && ids.contains(&doc.id())
                {
                    doc.editor_mut().clear_bookmarks();
                }
            }
        } else if let Some(entry) = remove.and_then(|i| entries.get(i))
            && let Some(index) = self.session.position_of(entry.document)
            && let Some(doc) = self.session.document_mut(index)
        {
            doc.editor_mut().remove_bookmark(entry.line);
        }
        if let Some(entry) = go.and_then(|i| entries.get(i)) {
            let (id, line) = (entry.document, entry.line);
            self.go_to_bookmark(id, line);
        } else if !closed && !done {
            self.dialog = Some(Dialog::Bookmarks(list));
        }
        // (A question that was waiting for this one to close goes on: a quit.)
        if self.dialog.is_none() {
            self.continue_quit(ctx);
        }
    }
}

/// `text` on one line, cut with "…" at `width`.
fn cut(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = one_by_one(text, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    ui.painter().layout_job(job)
}

/// A layout of `text` that sets adjacent punctuation in sections of its own, as the editor does, so that `<!--` is not drawn as
/// arrows. (`LayoutJob::append` would join sections of one format again.)
fn one_by_one(text: &str, font: egui::FontId, color: egui::Color32) -> LayoutJob {
    let format = TextFormat::simple(font, color);
    let section = |from: usize, to: usize| LayoutSection { leading_space: 0.0, byte_range: ByteIndex(from)..ByteIndex(to), format: format.clone() };
    let mut job = LayoutJob { text: text.to_owned(), ..LayoutJob::default() };
    let (mut start, mut previous) = (0, ' ');
    for (at, c) in text.char_indices() {
        if previous.is_ascii_punctuation() && c.is_ascii_punctuation() {
            job.sections.push(section(start, at));
            start = at;
        }
        previous = c;
    }
    if start < text.len() {
        job.sections.push(section(start, text.len()));
    }
    job
}

/// A small bookmark: a ribbon with a notch at the bottom, its top left at `at`.
fn ribbon(ui: &egui::Ui, at: egui::Pos2, color: egui::Color32) {
    let (w, h, notch) = (8.0, 14.0, 4.0);
    let painter = ui.painter();
    painter.rect_filled(Rect::from_min_size(at, vec2(w, h - notch)), 0.0, color);
    let base = at.y + h - notch;
    for x in [at.x, at.x + w] {
        painter.add(egui::Shape::convex_polygon(vec![pos2(x, base), pos2(x, at.y + h), pos2(at.x + w / 2.0, base)], color, egui::Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_punctuation_characters_share_a_section_so_none_are_joined() {
        for text in ["<!-- a -->", "a=\"b\"/>", "é<=ü!", ""] {
            let job = one_by_one(text, egui::FontId::monospace(12.0), egui::Color32::BLACK);
            let parts: Vec<&str> =
                job.sections.iter().map(|s| text.get(s.byte_range.start.0..s.byte_range.end.0).expect("whole characters")).collect();
            assert_eq!(parts.concat(), text, "every byte is in a section, in order");
            for part in parts {
                let together = part.chars().zip(part.chars().skip(1)).any(|(a, b)| a.is_ascii_punctuation() && b.is_ascii_punctuation());
                assert!(!together, "{part:?} of {text:?}");
            }
        }
    }
}
