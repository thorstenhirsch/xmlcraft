//! `cargo xtask conformance xslt`: the W3C XSLT 3.0 test suite (`github.com/w3c/xslt30-test`, under the W3C test suite licences: the
//! W3C Test Suite Licence and the W3C 3-clause BSD Licence) run through XmlCraft's XSLT engine (`xmlcraft-query`), with the ratchet
//! of `xtask/baselines/xslt.txt`.
//!
//! The suite is downloaded into `conformance/` (never committed), pinned to one commit and checked by its SHA-256. A test case runs
//! when it is in the scope of the engine: its spec dependency is `XSLT10+`, `XSLT20+` or `XSLT30+` (a test only for one version's
//! behaviour is not ours), it needs no feature the engine leaves out (schema awareness, streaming, the namespace axis, DTD processing,
//! XML 1.1, disabling output escaping, dynamic evaluation, …; a feature marked `satisfied="false"` is for processors without it, so
//! that test runs when the engine lacks it), and it is started the way the engine starts: template rules applied to the context
//! document, no initial template, mode or function, no stylesheet parameters and no packages. The assertions are those of the
//! catalog: `assert-xml`, `assert` (an XPath expression with the result document as its context), `assert-string-value`, `error`
//! (the same code, or any for `*`), `serialization-matches`, `assert-serialization`, `all-of`, `any-of`, `not`; the others
//! (`assert-message`, `assert-result-document`, …) fail.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use xmlcraft_query::{Sources, XsltFile, XsltFiles};
use xmlcraft_xquery::{Check, Options, evaluate_and_check};
use xot::{Node, Xot};

use crate::conformance::{Tally, fetch_archive, read_baseline, suite_dir, write_baseline_of};
use crate::gates::root;

const COMMIT: &str = "fddf1cf920087e791f13315d68dfbe874d97dc56";
const URL: &str = "https://github.com/w3c/xslt30-test/archive/fddf1cf920087e791f13315d68dfbe874d97dc56.tar.gz";
const SHA256: &str = "59cc7c49c3b2b00b7115f4721a2d6a579aab129b53834b8a197e8b87e1b7a86e";
const ARCHIVE: &str = "xslt30-test-fddf1cf9.tar.gz";
const FOLDER: &str = "xslt30-test-fddf1cf920087e791f13315d68dfbe874d97dc56";
/// The most engine instructions one test may take.
const MAX_STEPS: u64 = 100_000_000;
/// The largest file of the suite read.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// Cases whose expected result has stopped being true, which says nothing about an engine: `date/date-018`, written in 2012, takes
/// `2026-12-23T13:13:00` to be in the future.
const EXPIRED: &[&str] = &["date/date-018"];

/// The features the engine has (a test needing another is skipped).
const FEATURES: &[&str] = &["higher_order_functions", "serialization", "XPath_3.1", "backwards_compatibility", "HTML5"];

fn parse(xot: &mut Xot, path: &Path) -> Result<Node> {
    let text = read(path)?;
    xot.parse(&text).with_context(|| format!("parsing {}", path.display()))
}

fn read(path: &Path) -> Result<String> {
    let len = fs::metadata(path).with_context(|| format!("reading {}", path.display()))?.len();
    if len > MAX_FILE {
        bail!("{} is larger than {MAX_FILE} bytes", path.display());
    }
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn local(xot: &Xot, node: Node) -> &str {
    xot.element(node).map_or("", |e| xot.local_name_str(e.name()))
}

fn elements(xot: &Xot, node: Node) -> impl Iterator<Item = Node> + '_ {
    xot.children(node).filter(|c| xot.is_element(*c))
}

fn children<'a>(xot: &'a Xot, node: Node, name: &'a str) -> impl Iterator<Item = Node> + 'a {
    elements(xot, node).filter(move |c| local(xot, *c) == name)
}

fn attr(xot: &Xot, node: Node, name: &str) -> Option<String> {
    xot.attributes(node).iter().find(|(n, _)| xot.local_name_str(*n) == name).map(|(_, v)| v.clone())
}

fn text_of(xot: &Xot, node: Node) -> String {
    xot.descendants(node).filter_map(|d| xot.text_str(d)).collect()
}

/// A path of the suite, relative to `dir`, kept inside the suite.
fn inside(suite: &Path, dir: &Path, relative: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in dir.join(relative).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out.starts_with(suite).then_some(out)
}

/// The files of the suite, for the modules and documents a test's stylesheet names (nothing outside it).
struct SuiteFiles(PathBuf);

impl XsltFiles for SuiteFiles {
    fn read(&self, href: &str, base: &str) -> std::result::Result<XsltFile, String> {
        let dir = Path::new(base).parent().unwrap_or(&self.0);
        let path = inside(&self.0, dir, href).ok_or("it is outside the test suite")?;
        let len = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        if len > MAX_FILE {
            return Err("it is too large".to_owned());
        }
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        Ok(XsltFile { location: path.to_string_lossy().into_owned(), bytes })
    }
}

/// The context document of an environment and its location (`set`, the test set's file, for one written in it), or why the test
/// cannot run.
fn environment(xot: &Xot, node: Node, suite: &Path, set: &Path) -> Result<Option<(String, PathBuf)>, &'static str> {
    let dir = set.parent().unwrap_or(suite);
    let mut context = None;
    for c in elements(xot, node) {
        match local(xot, c) {
            "source" if attr(xot, c, "role").as_deref() == Some(".") => {
                if attr(xot, c, "validation").is_some_and(|v| v != "skip" && v != "strip") {
                    return Err("a validated source");
                }
                if let Some(content) = children(xot, c, "content").next() {
                    context = Some((text_of(xot, content), set.to_path_buf()));
                } else if let Some(file) = attr(xot, c, "file").and_then(|f| inside(suite, dir, &f)) {
                    context = Some((read(&file).map_err(|_| "a source that cannot be read")?, file));
                } else {
                    return Err("a source with no file");
                }
            }
            "source" => {}
            "stylesheet" => return Err("a stylesheet in the environment"),
            "schema" => return Err("a schema"),
            "collection" => return Err("a collection"),
            "param" => return Err("parameters"),
            "context-item" => return Err("a context item expression"),
            "collation" => return Err("a collation"),
            "decimal-format" => return Err("a decimal format"),
            "package" => return Err("a package"),
            _ => {}
        }
    }
    Ok(context)
}

/// Why the dependencies of a test set or test case keep it from running here, if they do.
fn skip_reason(xot: &Xot, node: Node) -> Option<String> {
    for deps in children(xot, node, "dependencies") {
        for d in elements(xot, deps) {
            let kind = local(xot, d);
            let value = attr(xot, d, "value").unwrap_or_default();
            let satisfied = attr(xot, d, "satisfied").is_none_or(|s| s != "false");
            match kind {
                "spec" => {
                    if !value.split_whitespace().any(|v| matches!(v, "XSLT10+" | "XSLT20+" | "XSLT30+")) {
                        return Some(format!("spec {value}"));
                    }
                }
                "feature" => {
                    let have = FEATURES.contains(&value.as_str());
                    if have != satisfied {
                        return Some(format!("feature {value}{}", if satisfied { "" } else { " (for processors without it)" }));
                    }
                }
                other if satisfied => return Some(format!("{other} {value}")),
                _ => {}
            }
        }
    }
    None
}

/// An XPath string literal of `s`.
fn literal(s: &str) -> String {
    format!("\"{}\"", s.replace('&', "&amp;").replace('"', "\"\""))
}

/// What a test case expects.
#[derive(Debug)]
enum Expect {
    Xml(String),
    Assert(String),
    StringValue(String, bool),
    Error(String),
    Matches(String, String),
    Serialization(String),
    AllOf(Vec<Expect>),
    AnyOf(Vec<Expect>),
    Not(Box<Expect>),
    Unsupported(String),
}

fn expectation(xot: &Xot, node: Node, dir: &Path, suite: &Path) -> Expect {
    match local(xot, node) {
        "assert-xml" | "assert-serialization" if attr(xot, node, "file").is_some() => {
            let file = attr(xot, node, "file").and_then(|f| inside(suite, dir, &f));
            match file.map(|f| read(&f)) {
                Some(Ok(text)) if local(xot, node) == "assert-xml" => Expect::Xml(strip_declaration(&text).to_owned()),
                Some(Ok(text)) => Expect::Serialization(text),
                _ => Expect::Unsupported("an expected result file that cannot be read".to_owned()),
            }
        }
        "assert-xml" => Expect::Xml(text_of(xot, node)),
        "assert" => Expect::Assert(text_of(xot, node)),
        "assert-string-value" => Expect::StringValue(text_of(xot, node), attr(xot, node, "normalize-space").is_some_and(|v| v == "true" || v == "1")),
        "error" => Expect::Error(attr(xot, node, "code").unwrap_or_else(|| "*".to_owned())),
        "serialization-matches" => Expect::Matches(text_of(xot, node), attr(xot, node, "flags").unwrap_or_default()),
        "assert-serialization" => Expect::Serialization(text_of(xot, node)),
        "all-of" => Expect::AllOf(elements(xot, node).map(|c| expectation(xot, c, dir, suite)).collect()),
        "any-of" => Expect::AnyOf(elements(xot, node).map(|c| expectation(xot, c, dir, suite)).collect()),
        "not" => match elements(xot, node).next() {
            Some(c) => Expect::Not(Box::new(expectation(xot, c, dir, suite))),
            None => Expect::Unsupported("an empty not".to_owned()),
        },
        other => Expect::Unsupported(other.to_owned()),
    }
}

/// The outcome of a run: the result as the stylesheet writes it and as XML, or the error.
type Outcome = Result<(String, String), String>;

/// An XPath check holds over a value given as an XQuery expression (`query`, with `context` as its context document).
fn holds(query: &str, context: Option<&str>, check: Check) -> bool {
    let options = Options { max_steps: 5_000_000, ..Options::default() };
    matches!(evaluate_and_check(query, context, &options, &[check]).as_deref(), Ok([Ok(true)]))
}

fn judge(expect: &Expect, outcome: &Outcome) -> Result<(), String> {
    let ok = |b: bool, why: &dyn Fn() -> String| if b { Ok(()) } else { Err(why()) };
    match (expect, outcome) {
        (Expect::Error(code), Err(message)) => ok(code == "*" || message.contains(code.as_str()), &|| format!("expected {code}, got: {message}")),
        (Expect::Error(code), Ok((text, _))) => Err(format!("expected the error {code}, got {text:.200}")),
        (Expect::AnyOf(all), _) => {
            let mut why = Vec::new();
            for e in all {
                match judge(e, outcome) {
                    Ok(()) => return Ok(()),
                    Err(w) => why.push(w),
                }
            }
            Err(format!("none of: {}", why.join("; ")))
        }
        (Expect::AllOf(all), _) => all.iter().try_for_each(|e| judge(e, outcome)),
        (Expect::Not(e), _) => ok(judge(e, outcome).is_err(), &|| "a not that holds".to_owned()),
        (Expect::Unsupported(what), _) => Err(format!("the assertion {what} is not supported by the runner")),
        (_, Err(message)) => Err(message.chars().take(300).collect()),
        (Expect::Xml(expected), Ok((_, tree))) => {
            ok(holds(".", Some(&wrap(tree.trim())), Check::SerializesAs(format!("<w>{}</w>", expected.trim()))), &|| format!("got {tree:.300}"))
        }
        (Expect::Assert(xpath), Ok((_, tree))) => {
            ok(holds(".", Some(tree), Check::Holds(format!("$result ! ({xpath})"))), &|| format!("{xpath:.100} is false on {tree:.200}"))
        }
        (Expect::StringValue(expected, normalize), Ok((_, tree))) => {
            let check = if *normalize {
                format!("normalize-space(string($result)) = normalize-space({})", literal(expected))
            } else {
                format!("string($result) = {}", literal(expected))
            };
            ok(holds(".", Some(&wrap(tree)), Check::Holds(check)), &|| format!("got {tree:.300}"))
        }
        (Expect::Matches(regex, flags), Ok((text, _))) => {
            ok(holds(&literal(text), None, Check::Holds(format!("matches($result, {}, {})", literal(regex), literal(flags)))), &|| {
                format!("{regex:.80} does not match {text:.200}")
            })
        }
        (Expect::Serialization(expected), Ok((text, _))) => {
            let same = text.trim() == expected.trim()
                || holds(".", Some(&wrap(strip_declaration(text))), Check::SerializesAs(format!("<w>{}</w>", strip_declaration(expected))));
            ok(same, &|| format!("serialized as {text:.300}"))
        }
    }
}

/// The result tree in an element, so that a result of several elements or text reads as XML (the comparison writes the expected
/// value in the same element).
fn wrap(tree: &str) -> String {
    format!("<w>{tree}</w>")
}

fn strip_declaration(text: &str) -> &str {
    let t = text.trim_start();
    if t.starts_with("<?xml")
        && let Some(end) = t.find("?>")
    {
        return t.get(end + 2..).unwrap_or_default();
    }
    t
}

pub fn run(fetch: bool, write: bool, verbose: bool) -> Result<()> {
    let dir = suite_dir();
    let suite = dir.join(FOLDER);
    if fetch && !suite.join("catalog.xml").exists() {
        fetch_archive(&dir, URL, SHA256, ARCHIVE)?;
    }
    if !suite.join("catalog.xml").exists() {
        eprintln!("xslt (xslt30-test) is not fetched; run `cargo xtask conformance xslt --fetch` (skipping)");
        return Ok(());
    }
    let mut xot = Xot::new();
    let catalog = parse(&mut xot, &suite.join("catalog.xml"))?;
    let top = xot.document_element(catalog)?;
    let mut skipped = 0usize;
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    let mut failed: BTreeSet<String> = BTreeSet::new();
    let mut details: BTreeMap<String, String> = BTreeMap::new();
    for set in children(&xot, top, "test-set").collect::<Vec<_>>() {
        let Some(file) = attr(&xot, set, "file") else { continue };
        let set_path = suite.join(&file);
        let set_dir = set_path.parent().map(Path::to_path_buf).unwrap_or_else(|| suite.clone());
        let group = file.split('/').nth(1).unwrap_or("").to_owned();
        let mut set_xot = Xot::new();
        let set_doc = parse(&mut set_xot, &set_path)?;
        let set_top = set_xot.document_element(set_doc)?;
        let set_name = attr(&set_xot, set_top, "name").unwrap_or_default();
        let environments: HashMap<String, Node> =
            children(&set_xot, set_top, "environment").filter_map(|e| attr(&set_xot, e, "name").map(|n| (n, e))).collect();
        let set_skip = skip_reason(&set_xot, set_top);
        for case in children(&set_xot, set_top, "test-case").collect::<Vec<_>>() {
            let name = attr(&set_xot, case, "name").unwrap_or_default();
            let id = format!("{set_name}/{name}");
            let mut skip = |why: String| {
                skipped += 1;
                *reasons.entry(why).or_default() += 1;
            };
            if EXPIRED.contains(&id.as_str()) {
                skip("an expected result that is no longer true".to_owned());
                continue;
            }
            if let Some(why) = set_skip.clone().or_else(|| skip_reason(&set_xot, case)) {
                skip(why);
                continue;
            }
            let Some(test) = children(&set_xot, case, "test").next() else { continue };
            if let Some(other) = elements(&set_xot, test).map(|c| local(&set_xot, c)).find(|l| !matches!(*l, "stylesheet" | "output")) {
                skip(format!("test {other}"));
                continue;
            }
            // (The others are modules the principal one includes or imports.)
            let sheets: Vec<Node> =
                children(&set_xot, test, "stylesheet").filter(|s| attr(&set_xot, *s, "role").is_none_or(|r| r != "secondary")).collect();
            let [sheet] = sheets.as_slice() else {
                skip("several stylesheets".to_owned());
                continue;
            };
            let Some(sheet_path) = attr(&set_xot, *sheet, "file").and_then(|f| inside(&suite, &set_dir, &f)) else {
                skip("a stylesheet with no file".to_owned());
                continue;
            };
            let env_node = children(&set_xot, case, "environment").next();
            let env = match env_node {
                Some(e) => match attr(&set_xot, e, "ref") {
                    Some(r) => environments.get(&r).copied(),
                    None => Some(e),
                },
                None => None,
            };
            let context = match env.map(|e| environment(&set_xot, e, &suite, &set_path)) {
                Some(Err(why)) => {
                    skip(why.to_owned());
                    continue;
                }
                Some(Ok(c)) => c,
                None => None,
            };
            let Some((context, context_path)) = context else {
                skip("no context document".to_owned());
                continue;
            };
            let Some(result) = children(&set_xot, case, "result").next() else { continue };
            let Some(first) = elements(&set_xot, result).next() else { continue };
            let expect = expectation(&set_xot, first, &set_dir, &suite);
            let Ok(xslt) = read(&sheet_path) else {
                skip("a stylesheet that cannot be read".to_owned());
                continue;
            };
            let tally = tallies.entry(format!("{group}/{set_name}")).or_default();
            tally.run += 1;
            let sources = Sources {
                stylesheet: sheet_path.to_string_lossy().into_owned(),
                document: context_path.to_string_lossy().into_owned(),
                files: Some(Arc::new(SuiteFiles(suite.clone()))),
            };
            let run = || xmlcraft_query::transform_for_conformance(&context, &xslt, MAX_STEPS, &sources);
            let outcome: Outcome = match catch_unwind(AssertUnwindSafe(run)) {
                Ok(Ok((t, tree))) => Ok((t.text, tree)),
                Ok(Err(e)) => Err(e.message),
                Err(_) => Err("PANIC".to_owned()),
            };
            match catch_unwind(AssertUnwindSafe(|| judge(&expect, &outcome))) {
                Ok(Ok(())) => tally.passed += 1,
                Ok(Err(why)) => {
                    failed.insert(id.clone());
                    details.insert(id, why);
                }
                Err(_) => {
                    failed.insert(id.clone());
                    details.insert(id, "PANIC in the runner".to_owned());
                }
            }
        }
    }

    println!("xslt (xslt30-test {}, the test cases in the engine's scope):", &COMMIT[..8]);
    let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for (set, t) in &tallies {
        let g = set.split('/').next().unwrap_or("").to_owned();
        let e = groups.entry(g).or_default();
        e.0 += t.passed;
        e.1 += t.run;
        if verbose {
            println!("  {set:<40} {:>5} / {:<5}", t.passed, t.run);
        }
    }
    for (g, (ok, run)) in &groups {
        println!("  {g:<6} {ok:>6} / {run:<6} {:6.2}%", 100.0 * *ok as f64 / (*run).max(1) as f64);
    }
    let (run, ok) = tallies.values().fold((0, 0), |(r, p), t| (r + t.run, p + t.passed));
    println!("  all    {ok:>6} / {run:<6} {:6.2}%   ({skipped} skipped: out of scope)", 100.0 * ok as f64 / run.max(1) as f64);
    if verbose {
        let mut by_count: Vec<(&String, &usize)> = reasons.iter().collect();
        by_count.sort_by(|a, b| b.1.cmp(a.1));
        for (why, n) in by_count.iter().take(30) {
            println!("  skipped {n:>5}: {why}");
        }
        for (id, why) in &details {
            println!("  FAIL {id}: {}", why.replace('\n', " "));
        }
    }

    let baseline_path = root().join("xtask/baselines/xslt.txt");
    let baseline = read_baseline(&baseline_path)?;
    if write {
        write_baseline_of(&baseline_path, &failed, "xslt", "test case per line (test set/test case)")?;
        println!("wrote {} ({} failing tests)", baseline_path.display(), failed.len());
        return Ok(());
    }
    let regressions: Vec<&String> = failed.difference(&baseline).collect();
    let fixed: Vec<&String> = baseline.difference(&failed).collect();
    for id in regressions.iter().take(200) {
        eprintln!("  NEW FAILURE {id}: {}", details.get(*id).map_or("", String::as_str));
    }
    for id in fixed.iter().take(200) {
        eprintln!("  now passes  {id}: remove it from xtask/baselines/xslt.txt (or run with --write)");
    }
    if !regressions.is_empty() || !fixed.is_empty() {
        bail!("{} new failure(s), {} fixed test(s) not yet removed from the baseline", regressions.len(), fixed.len());
    }
    println!("  baseline holds: {} known failures", baseline.len());
    Ok(())
}
