//! `cargo xtask conformance yaml`: the YAML Test Suite (MIT, by the YAML organisation; the data release `data-2022-01-17`) against
//! XmlCraft's YAML reader, with the ratchet of `xtask/baselines/yaml.txt`.
//!
//! A test case is a folder with `in.yaml`, its name in `===`, the parse events in `test.event`, and either `error` (the text is not
//! YAML) or, for most valid cases, the data as JSON in `in.json`. Two things are measured with `xmlcraft_yaml_syntax::parse`, the reader
//! behind the editor's problems, outline, conversion and JSON Schema checks:
//!
//! - **the verdict**: a case without `error` must read with no problem of severity error (`accept`), and a case with `error` must give
//!   one (`reject`);
//! - **the data**: where the case has `in.json` and its stream is one document (one `+DOC` in `test.event`), the document read must be
//!   the JSON's value (`json`): the same kinds, strings, numbers by value, and mappings with the same keys and values (in any order).
//!
//! The event stream itself (`test.event`) is not compared: the reader keeps no events, only the value tree. A panic while reading one
//! case is that case's failure.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use xmlcraft_json_syntax::{Data, Value};

use crate::conformance::{Tally, fetch_archive, read_baseline, suite_dir, write_baseline_of};
use crate::gates::root;
use crate::jsonschema::QuietPanics;

const URL: &str = "https://github.com/yaml/yaml-test-suite/archive/refs/tags/data-2022-01-17.tar.gz";
const SHA256: &str = "ccae49c1d010d27c20d315969a97752f95b14642fc1e73755db4eb2df4bb0256";
const ARCHIVE: &str = "yaml-test-suite-data-2022-01-17.tar.gz";
const FOLDER: &str = "yaml-test-suite-data-2022-01-17";

/// One test case: its id (the folder, `2G84/00` for the cases of a folder with several) and its folder.
struct Case {
    id: String,
    dir: PathBuf,
}

/// The test cases of the suite, in the order of their ids. The `name/` and `tags/` folders are links to the cases and are not cases.
fn cases(suite: &Path) -> Result<Vec<Case>> {
    let mut cases = Vec::new();
    for entry in fs::read_dir(suite).with_context(|| format!("reading {}", suite.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "name" || name == "tags" || !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.path();
        if dir.join("in.yaml").is_file() {
            cases.push(Case { id: name, dir });
            continue;
        }
        for sub in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
            let sub = sub?;
            if sub.file_type()?.is_dir() && sub.path().join("in.yaml").is_file() {
                cases.push(Case { id: format!("{name}/{}", sub.file_name().to_string_lossy()), dir: sub.path() });
            }
        }
    }
    cases.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(cases)
}

fn read_text(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// What one case gives: whether the reader found an error (and the first one), and the documents it read.
struct Read {
    error: Option<String>,
    documents: Vec<Value>,
}

fn read_yaml(text: &str) -> Read {
    let read = xmlcraft_yaml_syntax::parse(text, &xmlcraft_yaml_syntax::Options::default());
    let error = read.diagnostics.iter().find(|d| d.severity() == xmlcraft_yaml_syntax::Severity::Error).map(|d| {
        let message = d.message();
        format!("{} at {}..{}: {}", d.code.key(), d.span.start, d.span.end, message.lines().next().unwrap_or_default())
    });
    Read { error, documents: read.documents }
}

/// The value of a JSON text, when it is one value and has no error.
fn read_json(text: &str) -> Option<Value> {
    let read = xmlcraft_json_syntax::parse(text, &xmlcraft_json_syntax::Options::default());
    read.root.filter(|_| read.diagnostics.iter().all(|d| d.severity() != xmlcraft_json_syntax::Severity::Error))
}

/// Where two values first differ (`None` when they are the same data). Numbers are compared by value; mappings by key, in any order.
fn difference(ours: &Data, expected: &Data, at: &str) -> Option<String> {
    let same = match (ours, expected) {
        (Data::Null, Data::Null) => true,
        (Data::Bool(a), Data::Bool(b)) => a == b,
        (Data::String(a), Data::String(b)) => a == b,
        (Data::Number(a), Data::Number(b)) => a == b || matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(x), Ok(y)) if x == y),
        (Data::Array(a), Data::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{at}: {} items, expected {}", a.len(), b.len()));
            }
            return a.iter().zip(b).enumerate().find_map(|(i, (x, y))| difference(&x.data, &y.data, &format!("{at}/{i}")));
        }
        (Data::Object(a), Data::Object(b)) => {
            let keys = |members: &[xmlcraft_json_syntax::Member]| members.iter().map(|m| m.key.clone()).collect::<BTreeSet<_>>();
            let (ka, kb) = (keys(a), keys(b));
            if ka != kb || a.len() != b.len() {
                return Some(format!("{at}: keys {ka:?}, expected {kb:?}"));
            }
            return b.iter().find_map(|expected| {
                let mine = a.iter().find(|m| m.key == expected.key)?;
                difference(&mine.value.data, &expected.value.data, &format!("{at}/{}", expected.key))
            });
        }
        _ => false,
    };
    (!same).then(|| format!("{at}: {} , expected {}", shown(ours), shown(expected)))
}

fn shown(data: &Data) -> String {
    match data {
        Data::Null => "null".to_owned(),
        Data::Bool(b) => b.to_string(),
        Data::Number(n) => n.clone(),
        Data::String(s) => format!("{s:?}"),
        Data::Array(_) => "a list".to_owned(),
        Data::Object(_) => "a mapping".to_owned(),
    }
}

/// The checks of the run, in the order they are printed.
const CHECKS: &[(&str, &str)] =
    &[("accept", "valid YAML read with no error"), ("reject", "invalid YAML reported as an error"), ("json", "one-document data equal to in.json")];

pub fn run(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    let dir = suite_dir();
    let suite = dir.join(FOLDER);
    if fetch && !suite.join("229Q").exists() {
        fetch_archive(&dir, URL, SHA256, ARCHIVE)?;
    }
    if !suite.join("229Q").exists() {
        eprintln!("yaml is not fetched; run `cargo xtask conformance yaml --fetch` (skipping)");
        return Ok(());
    }
    let cases = cases(&suite)?;
    if cases.is_empty() {
        bail!("{} has no test cases", suite.display());
    }

    // A panic is a failure like any other, listed in the baseline, not a reason to stop (and not noise).
    let _quiet = QuietPanics::new();
    let mut tallies: BTreeMap<&str, Tally> = BTreeMap::new();
    let mut not_measured: BTreeMap<&str, usize> = BTreeMap::new();
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let mut details: BTreeMap<String, String> = BTreeMap::new();
    for case in &cases {
        let name = read_text(&case.dir.join("===")).map(|n| n.trim().to_owned()).unwrap_or_default();
        let Some(text) = read_text(&case.dir.join("in.yaml")) else { bail!("{} has no readable in.yaml", case.dir.display()) };
        let invalid = case.dir.join("error").exists();
        let mut fail = |check: &'static str, detail: String| {
            let id = format!("{} | {check} | {name}", case.id);
            failed.insert(id.clone());
            details.insert(id, detail);
        };

        let read = catch_unwind(AssertUnwindSafe(|| read_yaml(&text)));
        let check = if invalid { "reject" } else { "accept" };
        let tally = tallies.entry(check).or_default();
        tally.run += 1;
        let read = match read {
            Ok(read) => read,
            Err(_) => {
                fail(check, "PANIC".to_owned());
                if !invalid && case.dir.join("in.json").exists() {
                    tallies.entry("json").or_default().run += 1;
                    fail("json", "PANIC".to_owned());
                }
                continue;
            }
        };
        match (&read.error, invalid) {
            (None, false) | (Some(_), true) => tally.passed += 1,
            (Some(error), false) => fail(check, format!("expected no error, got {error}")),
            (None, true) => fail(check, "expected an error, got none".to_owned()),
        }

        if invalid {
            continue;
        }
        let Some(json) = read_text(&case.dir.join("in.json")) else {
            *not_measured.entry("no in.json").or_default() += 1;
            continue;
        };
        let documents = read_text(&case.dir.join("test.event")).map_or(0, |events| events.lines().filter(|l| l.starts_with("+DOC")).count());
        if documents != 1 {
            *not_measured.entry("not one document").or_default() += 1;
            continue;
        }
        let Some(expected) = read_json(&json) else {
            *not_measured.entry("in.json not one JSON value").or_default() += 1;
            continue;
        };
        let tally = tallies.entry("json").or_default();
        tally.run += 1;
        let compared = catch_unwind(AssertUnwindSafe(|| match read.documents.as_slice() {
            [document] => difference(&document.data, &expected.data, ""),
            other => Some(format!("{} documents read, expected 1", other.len())),
        }));
        match compared {
            Ok(None) => tally.passed += 1,
            Ok(Some(difference)) => fail("json", format!("differs at {difference}")),
            Err(_) => fail("json", "PANIC".to_owned()),
        }
    }

    println!("yaml (YAML Test Suite, data-2022-01-17, {} cases):", cases.len());
    for (check, what) in CHECKS {
        let t = tallies.get(check).map_or((0, 0), |t| (t.passed, t.run));
        println!("  {check:<7} {:>4} / {:<4} {:6.2}%  {what}", t.0, t.1, 100.0 * t.0 as f64 / t.1.max(1) as f64);
    }
    let (run, ok) = tallies.values().fold((0, 0), |(r, p), t| (r + t.run, p + t.passed));
    println!("  all     {ok:>4} / {run:<4} {:6.2}%", 100.0 * ok as f64 / run.max(1) as f64);
    for (reason, n) in &not_measured {
        println!("  json not measured: {n} valid cases ({reason})");
    }

    let baseline_path = root().join("xtask/baselines/yaml.txt");
    let baseline = read_baseline(&baseline_path)?;
    if write {
        write_baseline_of(&baseline_path, &failed, "yaml", "check per line (the case, the check: accept, reject or json, and its name)")?;
        println!("wrote {} ({} failing checks)", baseline_path.display(), failed.len());
        return Ok(());
    }
    let regressions: Vec<&String> = failed.difference(&baseline).collect();
    let fixed: Vec<&String> = baseline.difference(&failed).collect();
    for id in regressions.iter().take(200) {
        eprintln!("  NEW FAILURE {id}: {}", details.get(*id).map_or("", String::as_str));
    }
    for id in fixed.iter().take(200) {
        eprintln!("  now passes  {id}: remove it from xtask/baselines/yaml.txt (or run with --write)");
    }
    if verbose {
        for id in failed.intersection(&baseline) {
            println!("  known       {id}: {}", details.get(id).map_or("", String::as_str));
        }
    }
    if !regressions.is_empty() || !fixed.is_empty() {
        bail!("{} new failure(s), {} fixed check(s) not yet removed from the baseline", regressions.len(), fixed.len());
    }
    println!("  baseline holds: {} known failures", baseline.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(json: &str) -> Data {
        read_json(json).map(|v| v.data).unwrap_or(Data::Null)
    }

    #[test]
    fn data_is_compared_by_value_and_mappings_in_any_order() {
        assert_eq!(difference(&data(r#"{"a": 1.0, "b": [true, null]}"#), &data(r#"{"b": [true, null], "a": 1}"#), ""), None);
        assert!(difference(&data(r#"{"a": 1}"#), &data(r#"{"a": "1"}"#), "").is_some());
        assert!(difference(&data(r#"{"a": 1}"#), &data(r#"{"a": 1, "b": 2}"#), "").is_some());
        assert!(difference(&data("[1, 2]"), &data("[2, 1]"), "").is_some());
    }

    #[test]
    fn the_verdict_is_the_readers_errors() {
        assert!(read_yaml("a: 1\n").error.is_none());
        assert!(read_yaml("a: [1\n").error.is_some());
        // A repeated key is a warning in the editor, not an error.
        assert!(read_yaml("a: 1\na: 2\n").error.is_none());
    }

    #[test]
    fn the_cases_of_a_folder_with_several_are_found_and_links_are_not_cases() {
        let dir = tempfile::tempdir().unwrap();
        for case in ["AAAA", "BBBB/00", "BBBB/01"] {
            fs::create_dir_all(dir.path().join(case)).unwrap();
            fs::write(dir.path().join(case).join("in.yaml"), "a\n").unwrap();
        }
        fs::create_dir_all(dir.path().join("tags/x/AAAA")).unwrap();
        fs::write(dir.path().join("tags/x/AAAA/in.yaml"), "a\n").unwrap();
        let ids: Vec<String> = cases(dir.path()).unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, ["AAAA", "BBBB/00", "BBBB/01"]);
    }
}
