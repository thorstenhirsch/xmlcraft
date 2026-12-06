//! The Profile mode of the Query tool's XQuery tab in the real shell: the declared functions, the FLWOR clauses and the parts of a
//! query listed with their counts, and a row selected in the query (the `.xq` document shown, or the query field).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use xmlcraft_ui_egui::XmlCraftApp;

const QUERY: &str = "declare function local:fact($n) {
  if ($n le 1) then 1 else $n * local:fact($n - 1)
};
for $x in (3, 4)
where $x > 1
return local:fact($x)
";

fn shell() -> Harness<'static, XmlCraftApp> {
    let mut h = Harness::builder().with_size(egui::vec2(1280.0, 900.0)).build_eframe(|cc| XmlCraftApp::new(cc));
    h.run_steps(4);
    h
}

fn file(dir: &Path, name: &str, text: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("writes");
    path
}

fn open(h: &mut Harness<'static, XmlCraftApp>, path: &Path) {
    assert!(h.state_mut().open_path(path));
    let started = Instant::now();
    while h.state().problems().is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for the first analysis");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(2);
}

fn wait_for(h: &mut Harness<'static, XmlCraftApp>, text: &str) {
    let started = Instant::now();
    while h.query_by_label_contains(text).is_none() {
        assert!(started.elapsed() < Duration::from_secs(10), "waiting for {text:?}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn selected(h: &Harness<'static, XmlCraftApp>) -> String {
    let doc = h.state().session.active_document().expect("shown");
    let text = doc.editor().text();
    let s = doc.editor().selections()[0];
    text.get(s.start().min(s.end())..s.start().max(s.end())).unwrap_or_default().to_owned()
}

/// The row whose label starts with `text`.
fn starting<'h>(h: &'h Harness<'static, XmlCraftApp>, text: &'h str) -> Option<egui_kittest::Node<'h>> {
    h.query_all_by_label_contains(text).find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with(text)))
}

#[test]
fn a_profile_of_a_query_document_lists_functions_clauses_and_parts_and_a_click_selects_the_place() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "fact.xq", QUERY));
    assert!(h.state_mut().execute("xml.xquery"));
    wait_for(&mut h, "2 items.");
    h.get_by_label("Profile").click();
    h.run_steps(2);
    h.get_by_label("Profile the query").click();
    wait_for(&mut h, "1: local:fact#1  7 hits");
    assert!(h.query_by_label_contains("4: for $x in (3, 4)  2 hits").is_some(), "the for clause bound two items");
    assert!(h.query_by_label_contains("6: return local:fact($x)  2 hits").is_some(), "the return was evaluated twice");
    assert!(starting(&h, "local:fact($n - 1)  5 hits").is_some(), "the recursive call, a part");
    h.get_by_label_contains("4: for $x in (3, 4)  2 hits").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "$x in (3, 4)", "the clause is selected in the query document");
    // (The row is below the tables: scrolled to first.)
    starting(&h, "local:fact($n - 1)  5 hits").expect("the row").scroll_to_me();
    h.run_steps(3);
    starting(&h, "local:fact($n - 1)  5 hits").expect("the row").click();
    h.run_steps(3);
    assert_eq!(selected(&h), "local:fact($n - 1)");
    h.get_by_label_contains("1: local:fact#1  7 hits").click();
    h.run_steps(3);
    assert!(selected(&h).starts_with("declare function local:fact($n)"), "the declaration is selected");
    assert_eq!(h.state().session.documents().len(), 1, "a profile opens no result document");
}

#[test]
fn a_profile_of_a_typed_query_on_a_document_counts_the_items() {
    let dir = tempfile::tempdir().expect("dir");
    let mut h = shell();
    open(&mut h, &file(dir.path(), "shop.xml", "<shop><item n=\"2\">Pear</item><item n=\"1\">Apple</item></shop>"));
    assert!(h.state_mut().execute("xml.xquery"));
    h.run_steps(3);
    h.get_by_label("Profile").click();
    h.run_steps(2);
    h.get_by_label("The XQuery query").focus();
    h.run_steps(1);
    h.get_by_label("The XQuery query").type_text("for $i in //item[@n > 0] order by $i/@n return string($i)");
    h.run_steps(2);
    h.get_by_label("Profile the query").click();
    wait_for(&mut h, "@n > 0  2 hits");
    assert!(h.query_by_label_contains("1: order by $i/@n  2 hits").is_some(), "the order by went through two tuples");
    assert!(h.query_by_label("Functions").is_none(), "no functions table without declared functions");
    h.get_by_label_contains("@n > 0  2 hits").click();
    h.run_steps(3);
    assert!(selected(&h).is_empty(), "the place is marked in the query field, not selected in the document");
}
