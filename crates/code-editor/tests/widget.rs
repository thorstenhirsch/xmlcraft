//! The editor widget under egui_kittest: typing, keys, the mouse, the clipboard, input methods, and that only what is on screen is
//! laid out.

use egui::{Event, Id, ImeEvent, Key, Modifiers, PointerButton};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_code_editor::{CodeEditor, EditorColors, FoldRegion, LineStyler, MAX_WINDOW, StyleSpan, ViewState};
use xmlcraft_editor::Editor;

/// Records what the widget asks of a styler, and colours the first byte of every line.
#[derive(Default)]
struct Recorder {
    changed: Vec<usize>,
    styled: std::collections::BTreeSet<usize>,
    /// The lines that can be folded: (the line, the last line it would hide).
    foldable: Vec<(usize, usize)>,
    /// A background and a wavy underline under these bytes of line 0.
    marked: Option<std::ops::Range<usize>>,
}

const HIGHLIGHT: egui::Color32 = egui::Color32::from_rgb(1, 200, 3);
const MARK: egui::Color32 = egui::Color32::from_rgb(4, 5, 220);

impl LineStyler for Recorder {
    fn text_changed(&mut self, first_line: usize) {
        self.changed.push(first_line);
        self.styled.clear();
    }

    fn style_line(&mut self, _buffer: &xmlcraft_text::Buffer, line: usize, text: &str) -> Vec<StyleSpan> {
        self.styled.insert(line);
        if text.is_empty() { Vec::new() } else { vec![StyleSpan { range: 0..1, color: egui::Color32::RED }] }
    }

    fn highlights(&mut self, _buffer: &xmlcraft_text::Buffer, line: usize) -> Vec<xmlcraft_code_editor::Highlight> {
        self.marked.iter().filter(|_| line == 0).map(|range| xmlcraft_code_editor::Highlight { range: range.clone(), color: HIGHLIGHT }).collect()
    }

    fn marks(&mut self, _buffer: &xmlcraft_text::Buffer, line: usize) -> Vec<xmlcraft_code_editor::Mark> {
        self.marked.iter().filter(|_| line == 0).map(|range| xmlcraft_code_editor::Mark { range: range.clone(), color: MARK }).collect()
    }

    fn fold_at(&mut self, _buffer: &xmlcraft_text::Buffer, line: usize) -> Option<FoldRegion> {
        self.foldable.iter().find(|(first, _)| *first == line).map(|(_, last)| FoldRegion { last_line: *last })
    }
}

struct App {
    editor: Editor,
    view: ViewState,
    read_only: bool,
    recorder: Recorder,
    /// Whether the recorder is attached as the styler this frame.
    styled: bool,
    /// The lines whose fold marks were clicked, in order.
    fold_clicks: Vec<usize>,
    /// Soft wrap is on.
    wrap: bool,
    /// Show Whitespace and Indentation Guides are on.
    marks: bool,
    /// The editor's area in the last frame (as wide as the view when nothing scrolls sideways).
    rect: Option<egui::Rect>,
}

fn harness(text: &str) -> Harness<'static, App> {
    harness_with_step(text, 0.25)
}

/// A harness whose frames are `step_dt` seconds apart (two clicks must come within 0.3 s to be a double click).
fn harness_with_step(text: &str, step_dt: f32) -> Harness<'static, App> {
    let app = App {
        editor: Editor::new(text),
        view: ViewState::new(),
        read_only: false,
        recorder: Recorder::default(),
        styled: true,
        fold_clicks: Vec::new(),
        wrap: false,
        marks: false,
        rect: None,
    };
    // The input-method test composes Japanese, which the default fonts cannot draw: a box is what is expected there.
    let mut h = Harness::builder().with_size(egui::vec2(640.0, 360.0)).with_step_dt(step_dt).allow_missing_glyphs().build_ui_state(
        |ui, app: &mut App| {
            let editor = CodeEditor::new(Id::unique("editor"), &mut app.editor, &mut app.view, EditorColors::light())
                .blink(false)
                .read_only(app.read_only)
                .soft_wrap(app.wrap)
                .show_whitespace(app.marks)
                .indent_guides(app.marks);
            let output = if app.styled { editor.styler(&mut app.recorder).show(ui) } else { editor.show(ui) };
            app.fold_clicks.extend(output.fold_clicked);
            app.rect = Some(output.response.rect);
        },
        app,
    );
    h.run_steps(3);
    h.get_by_label("XML editor").focus();
    h.run_steps(3);
    h
}

fn text(h: &Harness<'_, App>) -> String {
    h.state().editor.text()
}

/// The text the last frame asked egui to put on the clipboard.
fn copied(h: &Harness<'_, App>) -> Option<String> {
    h.output().platform_output.commands.iter().find_map(|command| match command {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

fn carets(h: &Harness<'_, App>) -> Vec<(usize, usize)> {
    h.state().editor.carets().iter().map(|c| (c.sel.anchor, c.sel.head)).collect()
}

#[test]
fn typing_inserts_text_at_the_caret() {
    let mut h = harness("");
    h.get_by_label("XML editor").type_text("abc");
    h.run_steps(2);
    assert_eq!(text(&h), "abc");
    assert_eq!(carets(&h), vec![(3, 3)]);
    h.key_press(Key::Enter);
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("x");
    h.run_steps(2);
    assert_eq!(text(&h), "abc\nx");
    h.key_press(Key::Backspace);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    assert_eq!(text(&h), "abc");
}

#[test]
fn a_quote_typed_in_a_tag_is_paired_but_what_an_input_method_commits_is_not() {
    let mut h = harness("");
    h.get_by_label("XML editor").type_text("<a b=");
    h.get_by_label("XML editor").type_text("\"");
    h.run_steps(2);
    assert_eq!((text(&h).as_str(), carets(&h)), ("<a b=\"\"", vec![(6, 6)]), "the pair, the caret between");
    h.get_by_label("XML editor").type_text("x");
    h.get_by_label("XML editor").type_text("\"");
    h.run_steps(2);
    assert_eq!((text(&h).as_str(), carets(&h)), ("<a b=\"x\"", vec![(8, 8)]), "the closing quote is stepped over");
    // Backspace between the two quotes of an empty value takes both.
    let mut h = harness("");
    h.get_by_label("XML editor").type_text("<a b=");
    h.get_by_label("XML editor").type_text("\"");
    h.run_steps(2);
    assert_eq!(text(&h), "<a b=\"\"", "the pair is there");
    h.key_press(Key::Backspace);
    h.run_steps(2);
    assert_eq!(text(&h), "<a b=", "and Backspace takes both");
    // The same text arriving in one event is text, not typing: no pair.
    let mut literal = harness("");
    literal.get_by_label("XML editor").type_text("<a b=\"");
    literal.run_steps(2);
    assert_eq!(text(&literal), "<a b=\"");
    // A quote committed by an input method is text, and so is a paste.
    h.event(Event::Ime(ImeEvent::Commit("\"".to_owned())));
    h.run_steps(2);
    assert_eq!(text(&h), "<a b=\"");
    h.event(Event::Paste("'".to_owned()));
    h.run_steps(2);
    assert_eq!(text(&h), "<a b=\"'");
}

#[test]
fn typing_a_start_tag_writes_its_end_tag_and_enter_splits_the_pair() {
    let mut h = harness("");
    for key in ["<", "a", ">"] {
        h.get_by_label("XML editor").type_text(key);
    }
    h.run_steps(2);
    assert_eq!((text(&h).as_str(), carets(&h)), ("<a></a>", vec![(3, 3)]), "the end tag follows, the caret between");
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!((text(&h).as_str(), carets(&h)), ("<a>\n  \n</a>", vec![(6, 6)]), "a line for the content, the end tag on its own");
    // `</` completes the end tag of the element that is open.
    let mut h = harness("<a><b>x");
    h.state_mut().editor.set_selection(7, 7);
    h.run_steps(2);
    for key in ["<", "/"] {
        h.get_by_label("XML editor").type_text(key);
    }
    h.run_steps(2);
    assert_eq!(text(&h), "<a><b>x</b>");
    // The text of an input method is text: no end tag.
    let mut h = harness("");
    h.get_by_label("XML editor").type_text("<a");
    h.event(Event::Ime(ImeEvent::Commit(">".to_owned())));
    h.run_steps(2);
    assert_eq!(text(&h), "<a>");
}

#[test]
fn keys_move_select_and_delete() {
    let mut h = harness("one two\nthree");
    h.key_press(Key::ArrowRight);
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(2, 2)]);
    h.key_press_modifiers(Modifiers::SHIFT, Key::End);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(2, 7)]);
    h.key_press(Key::Delete);
    h.run_steps(2);
    assert_eq!(text(&h), "on\nthree");
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(5, 5)], "Down keeps the column");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(0, 8)]);
}

#[test]
fn undo_and_redo_through_the_keyboard() {
    let mut h = harness("");
    h.get_by_label("XML editor").type_text("abc");
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(text(&h), "");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    assert_eq!(text(&h), "abc");
}

#[test]
fn clicking_places_the_caret() {
    let mut h = harness("alpha beta\ngamma");
    let g = h.state().view.geometry().expect("drawn");
    // Between `be` and `ta` on the first line: column 8.
    let at = g.point(0, 8) + egui::vec2(0.0, g.row_height / 2.0);
    h.hover_at(at);
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert_eq!(carets(&h), vec![(8, 8)]);
    // A click on the second line, far to the right of its text: the end of the line.
    let at = g.point(1, 40) + egui::vec2(0.0, g.row_height / 2.0);
    h.hover_at(at);
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
    assert_eq!(carets(&h), vec![(16, 16)]);
}

fn click(h: &mut Harness<'_, App>, at: egui::Pos2) {
    h.hover_at(at);
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

/// Twelve lines `a0` … `a11`.
fn twelve() -> String {
    (0..12).map(|i| format!("a{i}")).collect::<Vec<_>>().join("\n")
}

#[test]
fn hidden_lines_have_no_row_and_a_click_goes_to_the_line_on_the_row() {
    let mut h = harness(&twelve());
    h.state_mut().editor.fold_lines(2, 6); // lines 3 to 6 are hidden
    h.run_steps(3);
    assert_eq!(h.state().view.laid_out_lines(), 8, "twelve lines, four of them hidden");
    // Laid out again from scratch, the lines that are drawn are the ones that are not hidden.
    h.state_mut().view.reset();
    h.state_mut().recorder.styled.clear();
    h.run_steps(3);
    assert_eq!(h.state().recorder.styled.iter().copied().collect::<Vec<_>>(), [0, 1, 2, 7, 8, 9, 10, 11]);
    let g = h.state().view.geometry().expect("drawn");
    // Rows 0, 1, 2 are lines 0, 1, 2 and row 3 is line 7 (bytes 21 and on): a click on the second letter of row 3.
    click(&mut h, g.point(3, 1) + egui::vec2(0.0, g.row_height / 2.0));
    assert_eq!(carets(&h), vec![(22, 22)]);
    // Typing goes where the caret is, below the fold.
    h.get_by_label("XML editor").type_text("X");
    h.run_steps(2);
    assert_eq!(h.state().editor.text().lines().nth(7), Some("aX7"));
    assert_eq!(h.state().editor.folds().len(), 1, "the fold is still there");
    // Keys move over it: Up from line 7 goes to the line that stands for the fold, not into it.
    h.key_press(Key::ArrowUp);
    h.run_steps(2);
    assert_eq!(h.state().editor.buffer().line_of(carets(&h)[0].1), 2);
}

#[test]
fn the_mark_of_a_fold_opens_it_when_clicked() {
    let mut h = harness(&twelve());
    h.state_mut().editor.fold_lines(2, 6);
    h.run_steps(3);
    let g = h.state().view.geometry().expect("drawn");
    // Line 2 is `a2`: its text ends at column 2 and the mark follows a little later.
    click(&mut h, g.point(2, 4) + egui::vec2(0.0, g.row_height / 2.0));
    assert!(h.state().editor.folds().is_empty(), "the fold is open");
    assert_eq!(h.state().view.laid_out_lines(), 12);
}

#[test]
fn the_gutter_has_a_mark_where_something_can_be_folded_and_a_click_on_it_is_reported_or_opens() {
    let mut h = harness(&twelve());
    h.state_mut().recorder.foldable = vec![(2, 6)];
    h.run_steps(3);
    let g = h.state().view.geometry().expect("drawn");
    // The strip at the right of the gutter (16 points wide) is left of the text margin (8 points).
    let strip = |row: usize| g.point(row, 0) + egui::vec2(-8.0 - 8.0, g.row_height / 2.0);
    click(&mut h, strip(2));
    assert_eq!(h.state().fold_clicks, [2], "the host is asked to fold it");
    assert!(h.state().editor.folds().is_empty(), "the widget does not know how far a fold goes");
    // A line without a mark: a click there does nothing (it does not select the line, as a click on the numbers does).
    click(&mut h, strip(4));
    assert_eq!(h.state().fold_clicks, [2]);
    assert_eq!(carets(&h), vec![(0, 0)]);
    // The host folds it; the mark now says "folded", and a click on it opens the fold itself.
    h.state_mut().editor.fold_lines(2, 6);
    h.run_steps(3);
    click(&mut h, strip(2));
    assert!(h.state().editor.folds().is_empty());
    assert_eq!(h.state().fold_clicks, [2], "not reported: it was an opening");
    // A click on the numbers part of the gutter still selects the line.
    let numbers = g.point(1, 0) + egui::vec2(-8.0 - 16.0 - 12.0, g.row_height / 2.0);
    click(&mut h, numbers);
    assert_eq!(carets(&h), vec![(3, 6)], "line 1 with its break");
}

#[test]
fn double_clicking_selects_the_word_under_the_pointer() {
    let mut h = harness_with_step("alpha beta\ngamma", 0.05);
    let g = h.state().view.geometry().expect("drawn");
    // On `beta` (columns 6 to 10): two clicks, each in a frame of its own, as a pointer delivers them.
    let at = g.point(0, 8) + egui::vec2(0.0, g.row_height / 2.0);
    h.hover_at(at);
    for _ in 0..2 {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(6, 10)], "the word, not just a caret");
}

#[test]
fn dragging_selects() {
    let mut h = harness("alpha beta");
    let g = h.state().view.geometry().expect("drawn");
    let y = g.row_height / 2.0;
    let from = g.point(0, 2) + egui::vec2(0.0, y);
    let to = g.point(0, 7) + egui::vec2(0.0, y);
    h.hover_at(from);
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    h.hover_at(to);
    h.run_steps(2);
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(2, 7)]);
}

#[test]
fn copy_cut_and_paste_events() {
    let mut h = harness("hello world");
    h.state_mut().editor.set_selection(0, 5);
    h.run_steps(2);
    h.event(Event::Copy);
    h.step();
    assert!(copied(&h).as_deref() == Some("hello"), "copy hands egui the selection: {:?}", copied(&h));
    h.run_steps(2);
    assert_eq!(text(&h), "hello world");
    h.event(Event::Cut);
    h.step();
    assert!(copied(&h).as_deref() == Some("hello"), "cut hands egui the selection too: {:?}", copied(&h));
    h.run_steps(2);
    assert_eq!(text(&h), " world");
    h.event(Event::Paste("Goodbye".to_owned()));
    h.run_steps(2);
    assert_eq!(text(&h), "Goodbye world");
    assert_eq!(carets(&h), vec![(7, 7)]);
}

#[test]
fn an_input_method_composes_without_touching_the_document_until_it_commits() {
    let mut h = harness("ab");
    h.state_mut().editor.set_selection(1, 1);
    h.run_steps(2);
    h.event(Event::Ime(ImeEvent::Preedit { text: "にほ".to_owned(), active_range_chars: Some(0..1) }));
    h.run_steps(2);
    assert!(h.state().view.is_composing());
    assert_eq!(text(&h), "ab", "the composition is not in the text yet");
    h.event(Event::Ime(ImeEvent::Commit("日本".to_owned())));
    h.run_steps(2);
    assert!(!h.state().view.is_composing());
    assert_eq!(text(&h), "a日本b");
    assert_eq!(carets(&h), vec![(7, 7)]);
    // Ending a composition with nothing clears it.
    h.event(Event::Ime(ImeEvent::Preedit { text: "x".to_owned(), active_range_chars: None }));
    h.run_steps(2);
    assert!(h.state().view.is_composing());
    h.event(Event::Ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None }));
    h.run_steps(2);
    assert!(!h.state().view.is_composing());
}

#[test]
fn a_read_only_editor_moves_and_selects_but_does_not_change() {
    let mut h = harness("abc");
    h.state_mut().read_only = true;
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("x");
    h.key_press(Key::Backspace);
    h.event(Event::Paste("y".to_owned()));
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert_eq!(text(&h), "abc");
    assert_eq!(carets(&h), vec![(1, 1)]);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(0, 3)]);
}

#[test]
fn only_the_lines_on_screen_are_laid_out() {
    let text = (0..200_000).map(|i| format!("<line n=\"{i}\"/>")).collect::<Vec<_>>().join("\n");
    let mut h = harness(&text);
    h.run_steps(3);
    let laid_out = h.state().view.laid_out_lines();
    assert!(laid_out > 5 && laid_out < 60, "{laid_out} lines laid out for a 640x360 view");
    // Jump to the end: the caret is scrolled into view and the view lays out lines near the end.
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    h.run_steps(8);
    assert!(h.state().view.laid_out_lines() < 60);
    let g = h.state().view.geometry().expect("drawn");
    assert!(g.origin.y < -1_000_000.0, "scrolled far down: {:?}", g.origin);
}

#[test]
fn a_very_long_line_is_laid_out_in_a_window() {
    let line = "<x a=\"1\"/>".repeat(100_000); // a megabyte on one line
    // Timed from the first frame, which is where laying out the whole line would show.
    let started = std::time::Instant::now();
    let mut h = harness(&line);
    h.run_steps(5);
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "took {:?}", started.elapsed());
    assert_eq!(h.state().view.laid_out_lines(), 1);
    let laid_out = h.state().view.laid_out_characters();
    assert!(laid_out > 0 && laid_out <= MAX_WINDOW, "{laid_out} of {} characters laid out", line.chars().count());
    // The caret can still be moved and the text edited at both ends.
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    h.run_steps(3);
    h.get_by_label("XML editor").type_text("!");
    h.run_steps(3);
    assert!(text(&h).ends_with("/>!"));
}

#[test]
fn the_styler_hears_about_edits_and_styles_only_what_is_on_screen() {
    let text = (0..100_000).map(|i| format!("<l n=\"{i}\"/>")).collect::<Vec<_>>().join("\n");
    let mut h = harness(&text);
    h.run_steps(3);
    assert!(h.state().recorder.changed.is_empty(), "nothing has changed yet: {:?}", h.state().recorder.changed);
    let styled = h.state().recorder.styled.clone();
    assert!(styled.len() > 5 && styled.len() < 60, "{} lines styled", styled.len());
    assert_eq!(styled.iter().next().copied(), Some(0));
    // An edit on the third line: the styler is told, once, and the lines are styled again.
    let third = text.lines().take(2).map(|l| l.len() + 1).sum::<usize>();
    h.state_mut().editor.set_selection(third, third);
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("x");
    h.run_steps(3);
    assert_eq!(h.state().recorder.changed, vec![2]);
    assert!(h.state().recorder.styled.contains(&2), "the edited line is styled again");
}

#[test]
fn a_reset_view_tells_the_styler_the_whole_text_changed() {
    let mut h = harness("<a>\n<b/>\n</a>");
    assert!(h.state().recorder.changed.is_empty());
    // Another document in the same view, with an editor whose version counts from zero again: nothing in the edit history says the text
    // changed, so only the reset can tell the styler its state from the old document is stale from the first line.
    h.state_mut().editor = Editor::new("<x>\n<y/>\n</x>");
    h.state_mut().view.reset();
    h.run_steps(2);
    assert_eq!(h.state().recorder.changed.first(), Some(&0), "{:?}", h.state().recorder.changed);
    // Told once: the next frames have nothing to report.
    let told = h.state().recorder.changed.len();
    h.run_steps(3);
    assert_eq!(h.state().recorder.changed.len(), told);
}

#[test]
fn a_styler_attached_again_hears_what_changed_while_it_was_away() {
    let mut h = harness("<a>\n<b/>\n</a>");
    h.state_mut().styled = false;
    h.run_steps(2);
    // An edit on the second line while no styler is attached.
    let second = "<a>\n".len();
    h.state_mut().editor.set_selection(second, second);
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("x");
    h.run_steps(3);
    assert!(h.state().recorder.changed.is_empty(), "no styler, nobody to tell");
    h.state_mut().styled = true;
    h.run_steps(3);
    assert_eq!(h.state().recorder.changed, vec![1], "the edit made while it was detached");
}

#[test]
fn dragging_with_alt_selects_a_rectangle_and_typing_edits_every_line_of_it() {
    let mut h = harness("abcdef\nab\n\nabcdefgh\nabcdefgh");
    let g = h.state().view.geometry().expect("drawn");
    let mid = |row: usize, column: usize| g.point(row, column) + egui::vec2(0.0, g.row_height / 2.0);
    let (from, to) = (mid(0, 1), mid(3, 3));
    h.hover_at(from);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::ALT });
    h.run_steps(1);
    h.event(Event::PointerMoved(mid(2, 2)));
    h.run_steps(2);
    h.event(Event::PointerMoved(to));
    h.run_steps(2);
    // Four lines, each from column 1 to column 3 (the short ones as far as they go).
    assert_eq!(carets(&h), vec![(1, 3), (8, 9), (10, 10), (12, 14)]);
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::ALT });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    h.get_by_label("XML editor").type_text("X");
    h.run_steps(2);
    assert_eq!(h.state().editor.text(), "aXdef\naX\nX\naXdefgh\nabcdefgh");
    // A drag without Alt is the stream selection again.
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::PointerMoved(to));
    h.run_steps(2);
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(1, 14)], "one selection from the first corner to the second");
}

/// The galleys of the text shapes of the last frame.
fn painted_galleys(h: &Harness<'_, App>) -> Vec<std::sync::Arc<egui::Galley>> {
    fn collect(shape: &egui::Shape, out: &mut Vec<std::sync::Arc<egui::Galley>>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.clone()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|clipped| collect(&clipped.shape, &mut out));
    out
}

#[test]
fn the_gutter_numbers_the_lines_and_marks_the_carets_line() {
    let mut h = harness("<a>\n<b/>\n</a>");
    let numbered = |h: &Harness<'_, App>| {
        let mut found: Vec<String> =
            painted_galleys(h).iter().map(|g| g.text().to_owned()).filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())).collect();
        found.sort();
        found
    };
    assert_eq!(numbered(&h), ["1", "2", "3"]);
    // The number of the line with the caret has a colour of its own.
    let colours = |h: &Harness<'_, App>| -> Vec<(String, egui::Color32)> {
        let mut found: Vec<(String, egui::Color32)> = painted_galleys(h)
            .iter()
            .filter(|g| g.text().bytes().all(|b| b.is_ascii_digit()) && !g.text().is_empty())
            .filter_map(|g| g.job.sections.first().map(|s| (g.text().to_owned(), s.format.color)))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    };
    let at_first = colours(&h);
    let current = EditorColors::light().gutter_text_current;
    assert_eq!(at_first.iter().filter(|(_, c)| *c == current).map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["1"], "{at_first:?}");
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert_eq!(colours(&h).iter().filter(|(_, c)| *c == current).map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["2"]);
}

#[test]
fn a_line_is_painted_with_a_galley_egui_still_stands_behind() {
    // A galley points into egui's glyph atlas, and egui starts the atlas over when the pixel density or the fonts change or the atlas
    // fills up: a galley kept from before then paints nothing. In the app a window that came up at one scale and moved to another
    // showed the line numbers and a blank editor. Installing the fonts again is the way to make egui forget in a test, with every
    // metric the same, so that only a galley that was kept shows it.
    let mut h = harness("<a>one</a>\n<b>two</b>\n");
    h.ctx.set_fonts(egui::FontDefinitions::default());
    h.run_steps(3);
    let painted = painted_galleys(&h);
    assert!(!painted.is_empty());
    for galley in painted {
        let current = h.ctx.fonts_mut(|fonts| fonts.layout_job(egui::text::LayoutJob::clone(&galley.job)));
        assert!(std::sync::Arc::ptr_eq(&galley, &current), "the galley of {:?} is not the one egui has now", galley.text());
    }
}

// --- soft wrap ---

/// A harness with soft wrap on, drawn a few frames so the rows are measured.
fn wrapping(text: &str) -> Harness<'static, App> {
    let mut h = harness(text);
    h.state_mut().wrap = true;
    h.run_steps(3);
    h
}

fn caret_rect(h: &Harness<'_, App>) -> egui::Rect {
    h.state().view.caret_rect().expect("the caret is drawn")
}

/// Words, about 1200 columns: far wider than the 640-point view.
fn long_line() -> String {
    "lorem ipsum dolor sit amet ".repeat(45)
}

#[test]
fn with_soft_wrap_a_long_line_takes_several_rows_and_nothing_scrolls_sideways() {
    let line = long_line();
    let mut h = harness(&format!("{line}\nnext"));
    let wide = h.state().app_rect_width();
    assert!(wide > 1000.0, "without wrapping the line is scrolled to: the area is {wide} wide");
    assert!(!h.state().view.is_wrapping());
    h.state_mut().wrap = true;
    h.run_steps(3);
    let App { view, editor, .. } = h.state_mut();
    assert!(view.is_wrapping());
    let rows = view.row_count(editor);
    assert!(rows > 10, "{rows} rows for two lines");
    assert!(h.state().app_rect_width() <= 640.0, "as wide as the view: no horizontal scroll bar");
    assert!(h.state().view.laid_out_rows() > h.state().view.laid_out_lines(), "the line is laid out row by row");
    // The text is what it was: wrapping is only how it is drawn.
    assert_eq!(text(&h), format!("{line}\nnext"));
    // Off again: one row per line, and the line scrolls sideways again.
    h.state_mut().wrap = false;
    h.run_steps(3);
    let App { view, editor, .. } = h.state_mut();
    assert!(!view.is_wrapping());
    assert_eq!(view.row_count(editor), 2);
    assert!(h.state().app_rect_width() > 1000.0);
}

#[test]
fn down_and_up_go_by_rows_on_the_screen_and_keep_the_column() {
    let mut h = wrapping(&long_line());
    h.state_mut().editor.set_selection(10, 10);
    h.run_steps(2);
    let before = caret_rect(&h);
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    let after = caret_rect(&h);
    let row_h = h.state().view.geometry().expect("drawn").row_height;
    assert!((after.min.y - before.min.y - row_h).abs() < 0.5, "one row down: {before:?} then {after:?}");
    assert!((after.min.x - before.min.x).abs() <= h.state().view.geometry().expect("drawn").column_width, "the same column");
    let head = h.state().editor.primary().head();
    assert!(head > 10 && head < long_line().len(), "still on the one line: {head}");
    h.key_press(Key::ArrowUp);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(10, 10)], "and back");
}

#[test]
fn end_goes_to_the_end_of_the_row_then_of_the_line_and_home_back() {
    let line = long_line();
    let mut h = wrapping(&line);
    h.state_mut().editor.set_selection(3, 3);
    h.run_steps(2);
    let start = caret_rect(&h);
    h.key_press(Key::End);
    h.run_steps(2);
    let row_end = caret_rect(&h);
    assert!((row_end.min.y - start.min.y).abs() < 0.5, "the same row");
    assert!(row_end.min.x > start.min.x + 300.0, "at its right end");
    let end_of_row = h.state().editor.primary().head();
    assert!(end_of_row < line.len());
    h.key_press(Key::End);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(line.len(), line.len())], "a second End: the end of the line");
    h.key_press(Key::Home);
    h.run_steps(2);
    let last_row_start = h.state().editor.primary().head();
    assert!(last_row_start > 0, "Home: the start of the last row");
    h.key_press(Key::Home);
    h.run_steps(2);
    assert_eq!(carets(&h), vec![(0, 0)], "a second Home: the start of the line");
}

#[test]
fn a_click_on_a_continuation_row_places_the_caret_on_that_row_and_typing_goes_there() {
    let line = long_line();
    let mut h = wrapping(&line);
    let g = h.state().view.geometry().expect("drawn");
    // The third row, near its start.
    let at = egui::pos2(g.text_x + g.column_width * 2.2, g.origin.y + g.row_height * 2.5);
    click(&mut h, at);
    let head = h.state().editor.primary().head();
    assert!(head > 100 && head < line.len(), "on the line, past its first rows: {head}");
    let rect = caret_rect(&h);
    assert!((rect.center().y - at.y).abs() < g.row_height / 2.0, "drawn on the clicked row");
    h.get_by_label("XML editor").type_text("X");
    h.run_steps(2);
    let typed = text(&h);
    assert_eq!(typed.len(), line.len() + 1);
    assert_eq!(&typed[head..head + 1], "X", "typed where the caret is");
}

#[test]
fn a_selection_across_rows_and_a_fold_in_wrapped_text() {
    let line = long_line();
    let mut h = wrapping(&format!("{line}\n{line}\nend"));
    let total = {
        let App { view, editor, .. } = h.state_mut();
        view.row_count(editor)
    };
    h.state_mut().editor.fold_lines(0, 1);
    h.run_steps(2);
    let App { view, editor, .. } = h.state_mut();
    let folded = view.row_count(editor);
    assert!(folded < total && folded > 2, "the hidden line's rows are gone: {total} then {folded}");
    // Select across several rows: Shift+Down twice.
    h.state_mut().editor.unfold_all();
    h.state_mut().editor.set_selection(5, 5);
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    h.run_steps(2);
    let (anchor, head) = carets(&h)[0];
    assert_eq!(anchor, 5);
    assert!(head > 5 && head < line.len(), "two rows down, still on the first line: {head}");
}

#[test]
fn a_two_megabyte_line_wraps_without_laying_out_more_than_the_screen() {
    let line = "<item name=\"x\">value</item>".repeat(80_000);
    let start = std::time::Instant::now();
    let mut h = wrapping(&line);
    h.run_steps(5);
    let laid_out = h.state().view.laid_out_characters();
    assert!(laid_out > 0 && laid_out < 20_000, "{laid_out} characters laid out of {}", line.len());
    // The end is reachable, and typing there works.
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    h.run_steps(3);
    assert!(h.state().view.caret_rect().is_some(), "the end of the line is scrolled to and drawn");
    h.get_by_label("XML editor").type_text("!");
    h.run_steps(2);
    assert!(text(&h).ends_with("</item>!"));
    assert!(start.elapsed() < std::time::Duration::from_secs(60), "{:?}", start.elapsed());
}

impl App {
    fn app_rect_width(&self) -> f32 {
        self.rect.map_or(0.0, |r| r.width())
    }
}

/// The filled rectangles and lines of the last frame: (rectangle, fill) and (points, stroke colour).
type Filled = Vec<(egui::Rect, egui::Color32)>;
type Stroked = Vec<(Vec<egui::Pos2>, egui::Color32)>;

fn painted_shapes(h: &Harness<'_, App>) -> (Filled, Stroked) {
    fn collect(shape: &egui::Shape, rects: &mut Filled, paths: &mut Stroked) {
        match shape {
            egui::Shape::Rect(r) => rects.push((r.rect, r.fill)),
            egui::Shape::Path(p) => {
                if let egui::epaint::ColorMode::Solid(color) = p.stroke.color {
                    paths.push((p.points.clone(), color));
                }
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, rects, paths)),
            _ => {}
        }
    }
    let (mut rects, mut paths) = (Vec::new(), Vec::new());
    h.output().shapes.iter().for_each(|clipped| collect(&clipped.shape, &mut rects, &mut paths));
    (rects, paths)
}

#[test]
fn backgrounds_underlines_and_the_current_line_are_drawn_on_the_rows_they_wrap_to() {
    let line = "lorem ipsum dolor sit amet ".repeat(10);
    let mut h = wrapping(&format!("{line}\nnext"));
    // A search match (or a matching tag name: both are backgrounds the host asks for) and a problem, well into the line.
    let word = line.match_indices("dolor").map(|(at, _)| at).find(|at| *at > 200).expect("a word past the first rows");
    h.state_mut().recorder.marked = Some(word..word + 5);
    h.state_mut().editor.set_selection(0, 0);
    h.run_steps(2);
    let g = h.state().view.geometry().expect("drawn");
    let (row, column) = {
        let App { view, editor, .. } = h.state_mut();
        view.row_and_column_of(editor, word)
    };
    assert!(row >= 2, "the word is on a continuation row: {row}");
    let at = g.point(row, column);
    let (rects, paths) = painted_shapes(&h);
    let highlight = rects.iter().find(|(_, fill)| *fill == HIGHLIGHT).map(|(r, _)| *r).expect("the background is drawn");
    assert!(highlight.min.y >= at.y && highlight.max.y <= at.y + g.row_height, "on the word's row: {highlight:?} at {at:?}");
    assert!((highlight.min.x - at.x).abs() < g.column_width, "from the word's column: {highlight:?} at {at:?}");
    let mark = paths.iter().find(|(_, color)| *color == MARK).map(|(p, _)| p.clone()).expect("the underline is drawn");
    assert!(mark.iter().all(|p| p.y > at.y && p.y < at.y + g.row_height + 1.0), "under the word's row: {mark:?} at {at:?}");
    assert!((mark[0].x - at.x).abs() < g.column_width, "from the word's column");
    // The caret's line is lit on every row it wraps to, and the next line is not.
    let rows = {
        let App { view, editor, .. } = h.state_mut();
        view.row_count(editor) - 1
    };
    assert!(rows >= 3);
    let lit: Vec<f32> = rects.iter().filter(|(_, fill)| *fill == EditorColors::light().current_line).map(|(r, _)| r.min.y).collect();
    assert_eq!(lit.len(), rows, "one band per row of the line: {lit:?}");
    assert!(lit.iter().all(|y| *y < g.origin.y + rows as f32 * g.row_height), "not the next line");
}

#[test]
fn the_row_and_column_of_an_offset_are_where_its_caret_is_drawn() {
    let line = format!("    {}", "lorem ipsum dolor sit amet ".repeat(10));
    let mut h = wrapping(&line);
    for at in [0, 7, 150, line.len() - 3] {
        h.state_mut().editor.set_selection(at, at);
        h.run_steps(2);
        let g = h.state().view.geometry().expect("drawn");
        let drawn = caret_rect(&h);
        let (row, column) = {
            let App { view, editor, .. } = h.state_mut();
            view.row_and_column_of(editor, at)
        };
        let point = g.point(row, column);
        assert!((point.y - drawn.min.y).abs() <= 1.5 && (point.x - drawn.min.x).abs() < 1.0, "{at}: {point:?} and {drawn:?}");
    }
}

#[test]
fn going_to_a_line_waits_until_the_rows_before_it_are_counted() {
    // Over 4 MB of long lines before the one gone to (line 40 of 51): counting their rows takes more than one frame.
    let long = "lorem ipsum dolor sit amet ".repeat(4_000);
    let text = format!("{}target", format!("{long}\n").repeat(50));
    let mut h = wrapping("short");
    let top = h.state().view.geometry().expect("drawn").origin.y;
    // A document loaded again and a line gone to at once (as a reload or Go to Line does).
    {
        let app = h.state_mut();
        app.editor = Editor::new(&text);
        app.view.reset();
        app.view.scroll_to_line(40);
    }
    h.run_steps(6);
    let App { view, editor, .. } = h.state_mut();
    let line_start = editor.buffer().line_start(40).expect("line 40");
    let first_row = view.row_and_column_of(editor, line_start).0;
    assert!(first_row > 5_000, "the rows before the line: {first_row}");
    let g = view.geometry().expect("drawn");
    let scrolled = top - g.origin.y;
    assert!((scrolled - first_row as f32 * g.row_height).abs() < 1.0, "the line is at the top: {scrolled} for row {first_row}");
}

#[test]
fn a_caret_in_blanks_that_hang_past_the_edge_stays_in_view() {
    let mut h = wrapping("x");
    let g = h.state().view.geometry().expect("drawn");
    let edge = h.state().rect.expect("drawn").max.x;
    // A word that nearly fills the first row, then 40 blanks: they hang past the edge, and the next row starts with the word after.
    let columns = ((edge - g.text_x) / g.column_width) as usize;
    let line = format!("{}{}word", "x".repeat(columns.saturating_sub(4)), " ".repeat(40));
    {
        let app = h.state_mut();
        app.editor = Editor::new(&line);
        app.view.reset();
    }
    h.run_steps(3);
    let word = line.find("word").expect("the word");
    let rows = {
        let App { view, editor, .. } = h.state_mut();
        (view.row_and_column_of(editor, word - 1).0, view.row_and_column_of(editor, word).0)
    };
    assert_eq!(rows, (0, 1), "the blanks hang on the first row");
    for at in word - 40..word {
        h.state_mut().editor.set_selection(at, at);
        h.run_steps(1);
        let drawn = caret_rect(&h);
        assert!(drawn.max.x <= edge + 0.5, "{at}: the caret is drawn inside the view: {drawn:?}, edge {edge}");
    }
}

// --- whitespace marks and indentation guides ---

/// What of the marks is painted: the space dots, the tab arrows' lines, the rings, the line-ending tags and the guides, by colour.
#[derive(Default, Debug)]
struct Painted {
    dots: Vec<egui::Pos2>,
    rings: Vec<egui::Pos2>,
    /// The line segments in the whitespace colour (three for a tab arrow).
    strokes: usize,
    tags: Vec<(String, egui::Pos2)>,
    guides: Vec<egui::Rect>,
    active_guides: Vec<egui::Rect>,
}

fn painted(h: &Harness<'_, App>) -> Painted {
    fn walk(shape: &egui::Shape, colors: &EditorColors, out: &mut Painted) {
        match shape {
            egui::Shape::Circle(c) if c.fill == colors.whitespace => out.dots.push(c.center),
            egui::Shape::Circle(c) if c.stroke.color == colors.whitespace => out.rings.push(c.center),
            egui::Shape::LineSegment { stroke, .. } if stroke.color == colors.whitespace => out.strokes += 1,
            egui::Shape::Rect(r) if r.fill == colors.indent_guide => out.guides.push(r.rect),
            egui::Shape::Rect(r) if r.fill == colors.indent_guide_active => out.active_guides.push(r.rect),
            egui::Shape::Text(text) if text.galley.job.sections.iter().all(|s| s.format.color == colors.whitespace) => {
                out.tags.push((text.galley.text().to_owned(), text.pos));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, colors, out)),
            _ => {}
        }
    }
    let (colors, mut out) = (EditorColors::light(), Painted::default());
    h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &colors, &mut out));
    out
}

fn marked(text: &str) -> Harness<'static, App> {
    let mut h = harness(text);
    h.state_mut().marks = true;
    h.run_steps(3);
    h
}

#[test]
fn whitespace_is_marked_only_when_asked_for_and_the_text_stays_as_it_is() {
    let text = "<a>\r\n\t<b>x y</b>\u{a0}\n</a>";
    let h = harness(text);
    let off = painted(&h);
    assert!(off.dots.is_empty() && off.rings.is_empty() && off.tags.is_empty() && off.strokes == 0 && off.guides.is_empty(), "{off:?}");
    let h = marked(text);
    let on = painted(&h);
    assert_eq!(on.dots.len(), 1, "one space: {on:?}");
    assert_eq!(on.rings.len(), 1, "one no-break space");
    assert_eq!(on.strokes, 3, "one tab arrow");
    let tags: Vec<&str> = on.tags.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(tags, ["CRLF", "LF"], "the last line ends without a break");
    let g = h.state().view.geometry().expect("drawn");
    // Each mark is on its row and after the column before it.
    let tag = on.tags.iter().find(|(t, _)| t == "LF").map(|(_, p)| *p).expect("the LF tag");
    assert!(tag.y >= g.point(1, 0).y && tag.y < g.point(2, 0).y, "{tag:?}");
    assert!(tag.x > g.point(1, 14).x, "after the line's last character: {tag:?}");
    assert!((on.dots[0].x - g.point(1, 8).x).abs() < g.column_width, "the space is between x and y: {:?}", on.dots);
    assert_eq!(h.state().editor.text(), text);
}

#[test]
fn guides_stand_at_each_indentation_level_and_the_carets_block_is_stronger() {
    //             0      1          2            3       4          5
    let text = "<a>\n  <b>\n    <c/>\n\n  </b>\n</a>";
    let h = marked(text);
    let p = painted(&h);
    let g = h.state().view.geometry().expect("drawn");
    let at = |rects: &[egui::Rect]| {
        let mut places: Vec<(usize, usize)> = rects
            .iter()
            .map(|r| (((r.center().y - g.origin.y) / g.row_height).floor() as usize, ((r.min.x - g.text_x) / g.column_width).round() as usize))
            .collect();
        places.sort_unstable();
        places
    };
    // The caret is on line 0, `<a>`: the guide of its content (column 0) is the stronger one.
    assert_eq!(at(&p.active_guides), [(1, 0), (2, 0), (3, 0), (4, 0)]);
    // Line 2 is at column 4: guides at 0 and 2; the blank line 3 takes the depth between.
    assert_eq!(at(&p.guides), [(2, 2), (3, 2)]);
    assert_eq!(h.state().editor.text(), text);
}

#[test]
fn a_guide_does_not_run_through_the_tag_of_a_line_ending() {
    let text = "<a>\r\n  <b>\r\n\r\n    <c/>\r\n  </b>\r\n</a>";
    let h = marked(text);
    let p = painted(&h);
    let g = h.state().view.geometry().expect("drawn");
    // Line 2 is empty: its tag stands at its start, and the guide two columns in, which would cross it, is left out.
    let (_, tag) = p.tags.get(2).expect("the tag of the empty line");
    let crosses = |rects: &[egui::Rect]| {
        rects.iter().any(|r| {
            r.center().y > tag.y - g.row_height / 2.0
                && r.center().y < tag.y + g.row_height / 2.0
                && r.min.x > tag.x
                && r.min.x < tag.x + 2.5 * g.column_width
        })
    };
    assert!(!crosses(&p.guides) && !crosses(&p.active_guides), "{p:?}");
    assert!(
        p.active_guides.iter().any(|r| (r.min.x - g.text_x).abs() < 0.5 && (r.center().y - tag.y).abs() < g.row_height),
        "the first guide goes on: {p:?}"
    );
}

#[test]
fn folded_lines_have_no_marks_and_the_fold_mark_stays_after_the_line_ending_tag() {
    let text = "<a>\n <b/>\n <c/>\n</a>\n";
    let mut h = marked(text);
    assert_eq!(painted(&h).tags.len(), 4);
    h.state_mut().editor.fold_lines(0, 3);
    h.run_steps(3);
    let p = painted(&h);
    assert_eq!(p.tags.len(), 1, "{p:?}");
    let g = h.state().view.geometry().expect("drawn");
    let (tag, at) = p.tags.first().expect("the tag of line 0");
    assert_eq!(tag, "LF");
    // The mark of the fold is right of the tag, so neither covers the other; a click on it opens the fold.
    let galleys = painted_galleys(&h);
    assert!(galleys.iter().any(|galley| galley.text() == "…"), "the fold mark is drawn");
    assert!(p.guides.is_empty() && p.active_guides.is_empty(), "no line below to guide: {p:?}");
    assert!(at.x > g.point(0, 3).x);
}

#[test]
fn marks_follow_soft_wrap_and_every_caret_and_only_what_is_on_screen_is_marked() {
    let line = "word ".repeat(100);
    let text = format!("  {line}\n{}", "  x\n".repeat(500));
    let mut h = marked(&text);
    h.state_mut().wrap = true;
    h.run_steps(4);
    let p = painted(&h);
    // Far fewer than the 500 lines: only the rows on screen.
    assert!(p.tags.len() < 40, "{}", p.tags.len());
    let g = h.state().view.geometry().expect("drawn");
    let width = h.state().rect.map_or(0.0, |r| r.width());
    for (_, at) in &p.tags {
        assert!(at.x < g.origin.x + width, "no tag past the right edge: {at:?}");
    }
    // Continuation rows are indented like the line, so their guide (column 0) is left of the text.
    assert!(!p.guides.is_empty() || !p.active_guides.is_empty());
    h.state_mut().editor.set_selections(&[xmlcraft_text::Selection::caret(3), xmlcraft_text::Selection { anchor: 4, head: 20 }]);
    h.run_steps(3);
    assert!(!painted(&h).dots.is_empty(), "marks are drawn over selections");
}

#[test]
fn right_to_left_text_has_its_marks_between_its_words() {
    // Two Hebrew words in an element: the space between them is marked between the glyphs, not where the cursor before it would be.
    let h = marked("<a>\u{5d0}\u{5d1} \u{5d2}\u{5d3}</a>");
    let p = painted(&h);
    assert_eq!(p.dots.len(), 1, "{p:?}");
    let g = h.state().view.geometry().expect("drawn");
    let dot = p.dots[0];
    assert!(dot.x > g.point(0, 3).x && dot.x < g.point(0, 9).x, "inside the content: {dot:?}");
}

/// The bookmark ribbons drawn: the filled ones and the hollow ones.
fn ribbons(h: &Harness<'_, App>) -> (usize, usize) {
    fn walk(shape: &egui::Shape, colors: &EditorColors, out: &mut (usize, usize)) {
        match shape {
            // (The caret has the same colour in the light theme, and is thinner.)
            egui::Shape::Rect(r) if r.fill == colors.bookmark && (r.rect.width() - 6.0).abs() < 0.01 => out.0 += 1,
            egui::Shape::Path(p) if p.closed && p.stroke.color == egui::epaint::ColorMode::Solid(colors.bookmark) => out.1 += 1,
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, colors, out)),
            _ => {}
        }
    }
    let (colors, mut out) = (EditorColors::light(), (0, 0));
    h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &colors, &mut out));
    out
}

#[test]
fn bookmarked_lines_have_a_ribbon_and_a_fold_over_one_a_hollow_ribbon() {
    let mut h = harness("<a>\n <b/>\n <c/>\n</a>\n");
    assert_eq!(ribbons(&h), (0, 0));
    h.state_mut().editor.add_bookmark(1).expect("room");
    h.state_mut().editor.add_bookmark(2).expect("room");
    h.run_steps(2);
    assert_eq!(ribbons(&h), (2, 0));
    // Folded away, the line that stands for them has a hollow ribbon.
    h.state_mut().editor.fold_lines(0, 3);
    h.run_steps(2);
    assert_eq!(ribbons(&h), (0, 1));
    // A bookmarked line that is folded over keeps its own, filled.
    h.state_mut().editor.add_bookmark(0).expect("room");
    h.run_steps(2);
    assert_eq!(ribbons(&h), (1, 0));
}

/// What a screen reader has of the editor: its text, and what is selected in it (nothing if it is not told where the caret is).
fn read_aloud(h: &Harness<'_, App>) -> (String, Option<String>) {
    let node = h.get_by_label("XML editor");
    let node = node.accesskit_node();
    assert!(node.supports_text_ranges());
    (node.document_range().text(), node.text_selection().map(|selection| selection.text()))
}

#[test]
fn a_screen_reader_gets_the_text_and_what_is_selected_in_it() {
    let text = "<a>\r\n  <b c=\"é\">x</b>\r\n</a>\r\n";
    let mut h = harness(text);
    assert_eq!(read_aloud(&h), (text.replace("\r\n", "\n"), Some(String::new())));
    let (from, to) = (text.find("<b").expect("b"), text.find("x<").expect("x"));
    h.state_mut().editor.set_selection(from, to);
    h.run_steps(2);
    assert_eq!(read_aloud(&h).1.as_deref(), Some("<b c=\"é\">"));
    let boxes = h.get_by_label("XML editor").accesskit_node().text_selection().expect("selected").bounding_boxes();
    assert!(boxes.len() == 1 && boxes.iter().all(|b| b.x1 > b.x0 && b.y1 > b.y0), "{boxes:?}");
    // Backwards, across a line break.
    h.state_mut().editor.set_selection(to, 0);
    h.run_steps(2);
    assert_eq!(read_aloud(&h).1.as_deref(), Some("<a>\n  <b c=\"é\">"));
}

#[test]
fn only_the_rows_on_screen_are_told_and_the_caret_only_when_it_is_among_them() {
    let text: String = (0..500).map(|i| format!("<line n=\"{i}\"/>\n")).collect();
    let mut h = harness(&text);
    let (shown, selected) = read_aloud(&h);
    assert!(shown.starts_with("<line n=\"0\"/>\n") && !shown.contains("n=\"100\""), "{shown}");
    assert_eq!(selected.as_deref(), Some(""));
    h.state_mut().view.scroll_to_line(250);
    h.run_steps(4);
    let (shown, selected) = read_aloud(&h);
    assert!(shown.contains("<line n=\"250\"/>\n") && !shown.contains("n=\"0\""), "{shown}");
    assert_eq!(selected, None, "the caret is at the start of the document, which is not on screen");
    let at = text.find("n=\"250\"").expect("there");
    h.state_mut().editor.set_selection(at, at + "n=\"250\"".len());
    h.run_steps(2);
    assert_eq!(read_aloud(&h).1.as_deref(), Some("n=\"250\""));
}

#[test]
fn long_and_wrapped_lines_are_told_whole() {
    let line: String = (0..90).map(|i| format!("word{i} ")).collect();
    assert!(line.len() > 512, "more than two runs");
    for wrap in [false, true] {
        let mut h = harness(&line);
        h.state_mut().wrap = wrap;
        h.run_steps(4);
        assert_eq!(read_aloud(&h).0, line, "wrap {wrap}");
        // Over the boundary between two runs (and, wrapped, between rows).
        h.state_mut().editor.set_selection(250, 262);
        h.run_steps(2);
        assert_eq!(read_aloud(&h).1.as_deref(), line.get(250..262), "wrap {wrap}");
    }
}
