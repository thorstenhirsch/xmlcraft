//! The query fields of the Query tool in the real shell: completion while typing, in the XPath expression and the XQuery query.

use std::path::Path;
use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::XmlCraftApp;

const DOC: &str = "<catalog><book id=\"1\"><title>Tea</title><author>A</author></book><magazine issue=\"2\"><price>3</price></magazine></catalog>";
const XPATH: &str = "The XPath expression";
const XQUERY: &str = "The XQuery query";

fn shell(dir: &Path) -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    let path = dir.join("catalog.xml");
    std::fs::write(&path, DOC).expect("writes");
    assert!(h.state_mut().open_path(&path));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the first analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.state_mut().execute("xml.xpath"));
    h.run_steps(3);
    h
}

fn value(h: &Harness<'static, XmlCraftApp>, field: &str) -> String {
    h.get_by_label(field).accesskit_node().value().unwrap_or_default()
}

fn focused(h: &Harness<'static, XmlCraftApp>, field: &str) -> bool {
    h.get_by_label(field).accesskit_node().is_focused()
}

fn type_in(h: &mut Harness<'static, XmlCraftApp>, field: &str, text: &str) {
    h.get_by_label(field).focus();
    h.run_steps(1);
    for c in text.chars() {
        h.get_by_label(field).type_text(&c.to_string());
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn press(h: &mut Harness<'static, XmlCraftApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

fn offered(h: &Harness<'static, XmlCraftApp>, name: &str) -> bool {
    h.query_by_label(&format!("Complete {name}")).is_some()
}

fn any_list(h: &Harness<'static, XmlCraftApp>) -> bool {
    h.query_by_label_contains("Complete ").is_some()
}

#[test]
fn a_path_offers_the_names_at_that_step_and_enter_writes_the_chosen_one() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    type_in(&mut h, XPATH, "/catalog/book/");
    assert!(offered(&h, "title") && offered(&h, "author"), "the children of book");
    assert!(!offered(&h, "price"), "not what a magazine holds");
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    assert_eq!(value(&h, XPATH), "/catalog/book/author");
    assert!(!any_list(&h), "the list is gone");
    assert!(focused(&h, XPATH), "and the field keeps the keyboard");
    // With no list, Enter is the field's (a new line), and ⌘+Enter runs.
    press(&mut h, Key::Enter);
    assert_eq!(value(&h, XPATH), "/catalog/book/author\n");
}

#[test]
fn tab_writes_the_choice_and_escape_closes_the_list_but_keeps_the_keyboard() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    type_in(&mut h, XPATH, "//magazine[@");
    assert!(offered(&h, "issue") && !offered(&h, "id"));
    press(&mut h, Key::Tab);
    assert_eq!(value(&h, XPATH), "//magazine[@issue");
    type_in(&mut h, XPATH, "] | //boo");
    assert!(offered(&h, "book"));
    press(&mut h, Key::Escape);
    assert!(!any_list(&h));
    assert!(focused(&h, XPATH), "Escape closed the list only");
    assert_eq!(value(&h, XPATH), "//magazine[@issue] | //boo");
    press(&mut h, Key::Escape);
    assert!(!focused(&h, XPATH), "the next Escape leaves the field, as before");
}

#[test]
fn a_function_shows_its_signature_command_enter_runs_and_a_click_writes() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    type_in(&mut h, XPATH, "string-le");
    assert!(offered(&h, "string-length"));
    assert!(h.query_by_label_contains("string-length($arg").is_some(), "its signature is shown");
    h.get_by_label("Complete string-length").hover();
    h.run_steps(2);
    h.get_by_label("Complete string-length").click();
    h.run_steps(3);
    assert_eq!(value(&h, XPATH), "string-length()");
    assert!(focused(&h, XPATH));
    type_in(&mut h, XPATH, "//tit");
    assert!(offered(&h, "title"), "the caret is inside the parentheses");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    let started = Instant::now();
    while h.query_by_label_contains("xs:integer").is_none() && h.query_by_label_contains("failed").is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the answer");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!any_list(&h), "running closes the list");
    assert_eq!(value(&h, XPATH), "string-length(//tit)", "and writes nothing");
}

#[test]
fn the_xquery_field_offers_names_variables_and_keywords() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    h.get_by_label("XQuery").click();
    h.run_steps(3);
    type_in(&mut h, XQUERY, "for $b in //book return $b/");
    assert!(offered(&h, "title") && !offered(&h, "price"));
    press(&mut h, Key::Enter);
    assert_eq!(value(&h, XQUERY), "for $b in //book return $b/title");
    type_in(&mut h, XQUERY, ", $");
    assert!(offered(&h, "$b"));
    press(&mut h, Key::Tab);
    assert_eq!(value(&h, XQUERY), "for $b in //book return $b/title, $b");
}

#[test]
fn edit_complete_lists_what_fits_in_the_focused_field() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    h.get_by_label(XPATH).focus();
    h.run_steps(2);
    assert!(!any_list(&h));
    h.key_press_modifiers(Modifiers::COMMAND, Key::I);
    h.run_steps(3);
    assert!(offered(&h, "catalog"), "asked for before anything is typed");
}

/// Put `text` in place of what the field holds and run it (⌘/Ctrl+Enter).
fn run(h: &mut Harness<'static, XmlCraftApp>, field: &str, text: &str) {
    h.get_by_label(field).focus();
    h.run_steps(1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.get_by_label(field).type_text(text);
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    h.run_steps(3);
}

#[test]
fn up_at_the_start_of_the_field_goes_back_through_what_was_run() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    run(&mut h, XPATH, "count(//book)");
    run(&mut h, XPATH, "count(//title)");
    // In the middle of the text ↑ only moves the caret to the start; there it goes back.
    press(&mut h, Key::ArrowUp);
    assert_eq!(value(&h, XPATH), "count(//title)");
    press(&mut h, Key::ArrowUp);
    assert_eq!(value(&h, XPATH), "count(//book)");
    press(&mut h, Key::ArrowDown);
    assert_eq!(value(&h, XPATH), "count(//title)");
    assert!(focused(&h, XPATH));
}

#[test]
fn the_history_menu_writes_an_earlier_expression_and_can_be_cleared() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    run(&mut h, XPATH, "count(//book)");
    run(&mut h, XPATH, "count(//title)");
    h.get_by_label("History").click();
    h.run_steps(3);
    h.get_by_label("count(//book)").click();
    h.run_steps(3);
    assert_eq!(value(&h, XPATH), "count(//book)");
    assert!(focused(&h, XPATH), "ready to be run again");
    h.get_by_label("History").click();
    h.run_steps(3);
    h.get_by_label("Clear history").click();
    h.run_steps(3);
    h.get_by_label("History").click();
    h.run_steps(3);
    assert!(h.query_by_label("count(//title)").is_none());
    assert!(h.query_by_label("Nothing has been run yet.").is_some());
}

#[test]
fn the_xquery_field_has_its_own_history() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(dir.path());
    run(&mut h, XPATH, "count(//book)");
    h.get_by_label("XQuery").click();
    h.run_steps(3);
    run(&mut h, XQUERY, "1 + 1");
    run(&mut h, XQUERY, "2 + 2");
    press(&mut h, Key::Home);
    press(&mut h, Key::ArrowUp);
    assert_eq!(value(&h, XQUERY), "1 + 1");
    press(&mut h, Key::ArrowUp);
    assert_eq!(value(&h, XQUERY), "1 + 1", "the XPath field's are not its own");
}
