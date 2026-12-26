//! Using the panels without a mouse: F6 and Shift+F6 go from the editor through every open panel and back, Escape returns to the
//! editor, and what a panel lists is chosen with the arrows and Enter.

use std::collections::BTreeSet;
use std::fs;

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use xmlcraft_ui_egui::{Panel, XmlCraftApp};

type Shell = Harness<'static, XmlCraftApp>;

/// The window with a folder open as the project, a broken document of it shown and analysed, and more panels open than usual.
fn shell(dir: &tempfile::TempDir) -> Shell {
    // Two problems: an attribute without quotes, and an element that is not closed.
    fs::write(dir.path().join("a.xml"), "<order>\n  <item n=1/>\n  <item>\n</order>\n").expect("writes");
    fs::write(dir.path().join("b.xml"), "<b/>").expect("writes");
    let mut h = Harness::builder().with_size(egui::vec2(1500.0, 950.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    assert!(h.state_mut().open_project_folder(dir.path()));
    assert!(h.state_mut().open_path(&dir.path().join("a.xml")));
    for panel in [Panel::Project, Panel::Outline, Panel::Search, Panel::Problems, Panel::EntryHelpers] {
        h.state_mut().set_panel_visible(panel, true);
    }
    let started = std::time::Instant::now();
    while h.state().problems().is_none() && started.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(6);
    assert!(h.state().editor_focused(), "a document that was just opened takes the keyboard");
    h
}

fn key(h: &mut Shell, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(5);
}

/// F6 until `panel` has the keyboard.
fn go_to(h: &mut Shell, panel: Panel) {
    for _ in 0..16 {
        if h.state().focused_pane() == Some(panel) {
            return;
        }
        key(h, Modifiers::NONE, Key::F6);
    }
    panic!("F6 never reached {panel:?}");
}

#[test]
fn f6_goes_through_every_open_panel_and_comes_back_and_escape_returns_to_the_editor() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    let open: Vec<Panel> = [Panel::Editor].into_iter().chain(Panel::tools().filter(|p| h.state().panel_visible(*p))).collect();
    assert!(open.len() >= 6, "{open:?}");

    let mut seen = Vec::new();
    for _ in 0..open.len() {
        key(&mut h, Modifiers::NONE, Key::F6);
        seen.push(h.state().focused_pane().unwrap_or_else(|| panic!("nothing has the keyboard after {seen:?}")));
    }
    let names = |panels: &[Panel]| panels.iter().map(|p| p.key()).collect::<BTreeSet<_>>();
    assert_eq!(names(&seen), names(&open), "every open panel once: {seen:?}");
    assert_eq!(seen.last(), Some(&Panel::Editor), "and round to the editor");

    // Backwards is the same round the other way.
    let mut back = Vec::new();
    for _ in 0..open.len() {
        key(&mut h, Modifiers::SHIFT, Key::F6);
        back.push(h.state().focused_pane().expect("a panel"));
    }
    let mut expected: Vec<Panel> = seen.iter().rev().skip(1).copied().collect();
    expected.push(Panel::Editor);
    assert_eq!(back, expected);

    for panel in open.iter().copied().filter(|p| *p != Panel::Editor) {
        go_to(&mut h, panel);
        key(&mut h, Modifiers::NONE, Key::Escape);
        assert!(h.state().editor_focused(), "Escape from {panel:?}");
    }
}

#[test]
fn a_row_of_the_outline_is_chosen_with_the_keyboard() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    let caret = |h: &Shell| h.state().session.active_document().map(|d| d.editor().primary().head());
    assert_eq!(caret(&h), Some(0));
    go_to(&mut h, Panel::Outline);
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state().editor_focused(), "Enter goes to the editor");
    assert!(caret(&h).is_some_and(|at| at > 0), "at the element of the row: {:?}", caret(&h));
}

#[test]
fn a_panel_behind_another_tab_gives_a_row_the_keyboard_the_first_time() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    // The Project panel was opened after the Outline, or before it: either way one of them has not been drawn.
    h.state_mut().set_panel_visible(Panel::Outline, true);
    h.run_steps(4);
    for (panel, row) in [(Panel::Project, "File a.xml"), (Panel::Outline, "order")] {
        go_to(&mut h, panel);
        let focused: Vec<String> = h.query_all_by_label_contains(row).filter(|n| n.is_focused()).map(|n| format!("{n:?}")).collect();
        assert_eq!(focused.len(), 1, "a row of {panel:?} has the keyboard");
    }
}

#[test]
fn a_file_of_the_project_tree_is_opened_with_the_keyboard() {
    let dir = tempfile::tempdir().expect("dir");
    fs::create_dir(dir.path().join("sub")).expect("folder");
    fs::write(dir.path().join("sub").join("c.xml"), "<c/>").expect("writes");
    let mut h = shell(&dir);
    go_to(&mut h, Panel::Project);
    // The folder comes first and has the keyboard: Enter opens it, Enter closes it, Enter opens it again.
    let inside = |h: &Shell| h.query_by_label("File c.xml").is_some();
    assert!(!inside(&h));
    for open in [true, false, true] {
        key(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(inside(&h), open);
    }
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(h.state().editor_focused(), "a file that Enter opens takes the keyboard");
    assert!(h.state().session.active_document().and_then(|d| d.path()).is_some_and(|p| p.ends_with("c.xml")));
}

#[test]
fn a_problem_is_gone_to_with_the_keyboard() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    let caret = |h: &Shell| h.state().session.active_document().map_or(0, |d| d.editor().primary().head());
    // F6 gives the keyboard to a problem, not to the buttons above the list, and the arrows stay among the problems.
    go_to(&mut h, Panel::Problems);
    key(&mut h, Modifiers::NONE, Key::Enter);
    let first = caret(&h);
    assert!(first > 0, "the caret is at the problem");
    go_to(&mut h, Panel::Problems);
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    key(&mut h, Modifiers::NONE, Key::ArrowDown);
    assert_eq!(h.state().focused_pane(), Some(Panel::Problems), "Down does not leave the list");
    key(&mut h, Modifiers::NONE, Key::Enter);
    assert!(caret(&h) != first, "the other problem: {first} {}", caret(&h));
}

#[test]
fn f6_gets_round_with_the_grid_shown() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    assert!(h.state_mut().open_path(&dir.path().join("b.xml")));
    h.run_steps(5);
    key(&mut h, Modifiers::COMMAND | Modifiers::ALT, Key::G);
    // The grid is where the editor was: F6 comes to it once in every round, as any panel.
    let open: Vec<Panel> = [Panel::Editor].into_iter().chain(Panel::tools().filter(|p| h.state().panel_visible(*p))).collect();
    let mut seen = Vec::new();
    for _ in 0..open.len() * 2 {
        key(&mut h, Modifiers::NONE, Key::F6);
        seen.push(h.state().focused_pane().unwrap_or_else(|| panic!("nothing has the keyboard after {seen:?}")));
    }
    let (first, second) = seen.split_at(open.len());
    assert_eq!(first, second, "round and round");
    assert_eq!(first.iter().map(|p| p.key()).collect::<BTreeSet<_>>(), open.iter().map(|p| p.key()).collect::<BTreeSet<_>>(), "{seen:?}");
}

#[test]
fn f6_works_on_the_start_page() {
    let dir = tempfile::tempdir().expect("dir");
    fs::write(dir.path().join("a.xml"), "<a/>").expect("writes");
    let mut h = Harness::builder().with_size(egui::vec2(1500.0, 950.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    assert!(h.state_mut().open_project_folder(dir.path()));
    h.state_mut().set_panel_visible(Panel::Project, true);
    h.run_steps(6);
    let mut seen = Vec::new();
    for _ in 0..4 {
        key(&mut h, Modifiers::NONE, Key::F6);
        seen.push(h.state().focused_pane().unwrap_or_else(|| panic!("nothing has the keyboard after {seen:?}")));
    }
    assert!(seen.contains(&Panel::Editor) && seen.contains(&Panel::Project), "{seen:?}");
}

/// Whether a line is drawn just outside the control that has the keyboard: its ring.
fn ringed(h: &Shell) -> bool {
    fn around(shape: &egui::Shape, control: egui::Rect) -> bool {
        match shape {
            egui::Shape::Rect(r) => {
                let larger = r.rect.width() - control.width();
                r.stroke.width >= 1.0 && r.rect.contains_rect(control) && (1.0..=8.0).contains(&larger)
            }
            egui::Shape::Vec(shapes) => shapes.iter().any(|s| around(s, control)),
            _ => false,
        }
    }
    let focused = h.ctx.memory(|m| m.focused()).and_then(|id| h.ctx.read_response(id)).map(|r| r.rect);
    focused.is_some_and(|control| h.output().shapes.iter().any(|s| around(&s.shape, control)))
}

/// Let what a panel reads on a worker arrive (the schema of the Schema panel): until then it has no control to give the keyboard to.
fn settle(h: &mut Shell) {
    let started = std::time::Instant::now();
    while h.query_all_by_label("Reading the schema…").next().is_some() && started.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(3);
}

#[test]
fn the_control_that_has_the_keyboard_is_ringed() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    // The first control of these is a segment of a segmented control (Query, Compare) or a pill button (Schema, Info).
    for panel in [Panel::Query, Panel::Compare, Panel::Schema, Panel::Info] {
        for other in Panel::tools() {
            h.state_mut().set_panel_visible(other, other == panel);
        }
        h.run_steps(6);
        settle(&mut h);
        go_to(&mut h, panel);
        assert!(ringed(&h), "the first control of {panel:?}");
        key(&mut h, Modifiers::NONE, Key::Escape);
        assert!(h.state().editor_focused());
    }
}

#[test]
fn the_keyboard_goes_to_a_field_not_to_the_button_below_it() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    let has_keyboard = |h: &Shell, label: &str| h.query_all_by_label(label).any(|node| node.is_focused());
    // A footer is laid out before the fields above it.
    for panel in Panel::tools() {
        h.state_mut().set_panel_visible(panel, panel == Panel::Transform);
    }
    h.run_steps(6);
    go_to(&mut h, Panel::Transform);
    assert!(!has_keyboard(&h, "Open as New Document"));
    assert!(has_keyboard(&h, "XML"), "the first choice of the form");
    // A search that can be started has a button in its footer too.
    for panel in Panel::tools() {
        h.state_mut().set_panel_visible(panel, panel == Panel::Search);
    }
    h.run_steps(6);
    go_to(&mut h, Panel::Search);
    h.get_by_label("What to find").type_text("item");
    h.run_steps(5);
    key(&mut h, Modifiers::NONE, Key::Escape);
    go_to(&mut h, Panel::Search);
    assert!(has_keyboard(&h, "What to find"));
}

#[test]
fn f6_steps_the_debugger_while_it_has_the_keyboard_and_not_once_its_panel_is_closed() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell(&dir);
    h.state_mut().set_panel_visible(Panel::Query, true);
    h.run_steps(6);
    go_to(&mut h, Panel::Query);
    h.get_by_label("Debug").focus();
    h.run_steps(2);
    key(&mut h, Modifiers::NONE, Key::Enter);
    key(&mut h, Modifiers::NONE, Key::F6);
    assert_eq!(h.state().focused_pane(), Some(Panel::Query), "F6 is Step Over here");
    // Shift+F6 still leaves.
    key(&mut h, Modifiers::SHIFT, Key::F6);
    assert_ne!(h.state().focused_pane(), Some(Panel::Query));
    go_to_back(&mut h, Panel::Query);
    // Closed while it has the keyboard: F6 goes round again.
    h.state_mut().set_panel_visible(Panel::Query, false);
    h.run_steps(6);
    key(&mut h, Modifiers::NONE, Key::F6);
    let first = h.state().focused_pane();
    key(&mut h, Modifiers::NONE, Key::F6);
    assert!(first.is_some() && h.state().focused_pane() != first, "{first:?}");
}

/// Shift+F6 until `panel` has the keyboard.
fn go_to_back(h: &mut Shell, panel: Panel) {
    for _ in 0..16 {
        if h.state().focused_pane() == Some(panel) {
            return;
        }
        key(h, Modifiers::SHIFT, Key::F6);
    }
    panic!("Shift+F6 never reached {panel:?}");
}
