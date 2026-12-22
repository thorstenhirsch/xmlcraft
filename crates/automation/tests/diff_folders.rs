//! `diff_folders`: two folders inside the root, compared file by file.

use serde_json::{Value, json};
use xmlcraft_automation::{Automation, Content};

fn call(a: &mut Automation, tool: &str, args: Value) -> Result<Value, String> {
    match a.call(tool, &args).map_err(|e| e.to_string())?.into_iter().next() {
        Some(Content::Json(v)) => Ok(v),
        None => Ok(Value::Null),
    }
}

#[test]
fn folders_inside_the_root_are_compared_and_nothing_outside_is() {
    let dir = tempfile::tempdir().expect("dir");
    for (name, text) in [
        ("old/a.xml", "<r><i>1</i></r>"),
        ("new/a.xml", "<r><i>2</i></r>"),
        ("old/b.xml", "<r><!-- x --></r>"),
        ("new/b.xml", "<r></r>"),
        ("old/c.xml", "<r/>"),
        ("new/c.xml", "<r/>"),
        ("new/d.xsd", "<s/>"),
    ] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        std::fs::write(path, text).expect("writes");
    }
    let outside = tempfile::tempdir().expect("outside");
    let mut a = Automation::with_root(dir.path()).expect("root");
    let r = call(&mut a, "diff_folders", json!({ "first": "old", "second": "new", "ignore_comments": true })).expect("compares");
    let count = |key: &str| r[key].as_u64();
    assert_eq!(
        [count("same"), count("equivalent"), count("different"), count("only_first"), count("only_second")],
        [Some(1), Some(1), Some(1), Some(0), Some(1)],
        "{r}"
    );
    let entries: Vec<(&str, &str)> =
        r["entries"].as_array().expect("entries").iter().filter_map(|e| Some((e["path"].as_str()?, e["status"].as_str()?))).collect();
    assert_eq!(entries, [("a.xml", "different"), ("b.xml", "equivalent"), ("d.xsd", "only_second")]);
    let r = call(&mut a, "diff_folders", json!({ "first": "old", "second": "new", "all": true, "glob": "*.xml" })).expect("compares");
    assert_eq!(r["entries"].as_array().map(Vec::len), Some(3), "{r}");
    let e = call(&mut a, "diff_folders", json!({ "first": "old", "second": outside.path() })).expect_err("outside the root");
    assert!(e.contains("root"), "{e}");
    let e = call(&mut a, "diff_folders", json!({ "first": "old", "second": "new", "mode": "words" })).expect_err("no such mode");
    assert!(e.contains("mode"), "{e}");
}
